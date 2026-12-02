// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// You may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! `archive_v1_storage` queries, and the storage items a block is sourced with.

use crate::{
    infra::subxt_node::rpc::{NodeRpc, Subscription, Transport, hex, method},
    pipeline::sourcing::Error,
};
use futures::StreamExt;
use indexer_common::domain::{BlockHash, ByteVec};
use log::warn;
use parity_scale_codec::Encode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};
use tokio::time::timeout;

/// Every storage item the pipeline reads.
pub const ALL: [StorageItem; 8] = [
    AURA_AUTHORITIES,
    BABE_AUTHORITIES,
    CNIGHT_MAPPINGS[0],
    CNIGHT_MAPPINGS[1],
    D_PARAMETER,
    STATE_KEY,
    SYSTEM_EVENTS,
    TERMS_AND_CONDITIONS,
];
/// The storage item holding Aura's authority set.
pub const AURA_AUTHORITIES: StorageItem = StorageItem::new(
    "Aura",
    "Authorities",
    b"57f8dc2f5ab09467896f47300f0424385e0621c4869aa60c02be9adcc98a0d1d",
);
/// Storage items holding a consensus engine's authority set. An item a runtime lacks is absent from
/// a block's authority set.
pub const AUTHORITY_SETS: [StorageItem; 2] = [AURA_AUTHORITIES, BABE_AUTHORITIES];
/// The storage item holding BABE's authority set.
pub const BABE_AUTHORITIES: StorageItem = StorageItem::new(
    "Babe",
    "Authorities",
    b"1cb6f36e027abb2091cfb5110ab5087f5e0621c4869aa60c02be9adcc98a0d1d",
);
/// Storage maps holding the genesis cNight registrations: `Mappings` up to node 1.0, `Mapping`
/// from node 2.0.
pub const CNIGHT_MAPPINGS: [StorageItem; 2] = [
    StorageItem::new(
        "CNightObservation",
        "Mappings",
        b"bbf4abef611bc3c9ca8cee3af9d8f7d14732239c3eff01cda7d8c21ecf067453",
    ),
    StorageItem::new(
        "CNightObservation",
        "Mapping",
        b"bbf4abef611bc3c9ca8cee3af9d8f7d1559191cdd22c99236677774060685a70",
    ),
];
/// The storage item holding the D-Parameter.
pub const D_PARAMETER: StorageItem = StorageItem::new(
    "SystemParameters",
    "DParameterStorage",
    b"462867ad150c161b21cfc4daf2b50054ae1794b069666d904bd292df2e73d2c7",
);
/// The storage item holding the key of a block's end-of-block ledger state.
pub const STATE_KEY: StorageItem = StorageItem::new(
    "Midnight",
    "StateKey",
    b"2a760f9a173a6df5cd4373ff49fa999bd3b3812d84b965be98ec477e3575379b",
);
/// The storage item holding a block's events.
pub const SYSTEM_EVENTS: StorageItem = StorageItem::new(
    "System",
    "Events",
    b"26aa394eea5630e07c48ae0c9558cef780d41e5e16056765bc8461851072c9d7",
);
/// The storage item holding the terms and conditions.
pub const TERMS_AND_CONDITIONS: StorageItem = StorageItem::new(
    "SystemParameters",
    "TermsAndConditionsStorage",
    b"462867ad150c161b21cfc4daf2b500547e8b6444f5b63d90c6c4456d11c0c7f5",
);

/// A storage item, read raw: its pallet and entry, and its storage key, `twox128(pallet) ++
/// twox128(entry)`, the key of a plain item or the key prefix of a map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageItem {
    pub pallet: &'static str,
    pub entry: &'static str,
    pub key: [u8; 32],
}

impl StorageItem {
    const fn new(pallet: &'static str, entry: &'static str, key: &[u8; 64]) -> Self {
        let key = match const_hex::const_decode_to_array(key) {
            Ok(key) => key,
            Err(_) => panic!("storage key is not hex"),
        };
        Self { pallet, entry, key }
    }
}

/// One result of an `archive_v1_storage` query.
#[derive(Debug)]
pub(super) struct StorageResult {
    pub(super) key: ByteVec,
    pub(super) value: Option<ByteVec>,
    pub(super) hash: Option<ByteVec>,
}

/// An `archive_v1_storage` event.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum StorageEvent {
    Storage {
        key: String,
        value: Option<String>,
        hash: Option<String>,
    },
    StorageError {
        error: String,
    },
    StorageDone,
    /// An event of a later version of the method, ignored.
    #[serde(other)]
    Other,
}

/// The longest wait for a storage query's next event: jsonrpsee's default request timeout, which
/// bounds every other call to the node.
const STORAGE_EVENT_TIMEOUT: Duration = Duration::from_secs(60);

/// Run an `archive_v1_storage` query at the given block and collect its results, failing if the
/// node stays silent for [STORAGE_EVENT_TIMEOUT] or, without a descendants query, returns more
/// results than items queried.
pub(super) async fn query_storage<T: Transport>(
    rpc: &NodeRpc<T>,
    hash: BlockHash,
    items: Vec<Value>,
) -> Result<Vec<StorageResult>, Error> {
    // Each item but a descendants query has at most one result.
    let most = items
        .iter()
        .all(|item| item["type"] != "descendantsValues")
        .then_some(items.len());
    let Subscription {
        mut notifications, ..
    } = rpc
        .subscribe(
            method::ARCHIVE_STORAGE,
            vec![hex(hash.0), items.into(), Value::Null],
            method::ARCHIVE_STOP_STORAGE,
        )
        .await?;

    let mut items = vec![];
    loop {
        let event = timeout(STORAGE_EVENT_TIMEOUT, notifications.next())
            .await
            .map_err(|_| Error::Storage {
                hash,
                error: format!("no event within {STORAGE_EVENT_TIMEOUT:?}"),
            })?
            .ok_or_else(|| Error::Storage {
                hash,
                error: "subscription ended before storageDone".to_owned(),
            })?
            .map_err(|error| Error::Storage {
                hash,
                error: error.to_string(),
            })?;

        let event = serde_json::from_value(event).map_err(|error| Error::Decode {
            what: "storage event",
            hash,
            source: error.into(),
        })?;
        use StorageEvent::*;
        match event {
            Storage {
                key,
                value,
                hash: value_hash,
            } => {
                let decode = |bytes: String| {
                    const_hex::decode(bytes)
                        .map(ByteVec::from)
                        .map_err(|error| Error::Decode {
                            what: "storage item",
                            hash,
                            source: error.into(),
                        })
                };
                let key = decode(key)?;
                let value = value.map(decode).transpose()?;
                let value_hash = value_hash.map(decode).transpose()?;

                let bytes = value
                    .as_ref()
                    .or(value_hash.as_ref())
                    .map(|v| v.len())
                    .unwrap_or(0);
                rpc.counters()
                    .record(storage_label(&key), 1, 0, bytes as u64);

                if most.is_some_and(|most| items.len() == most) {
                    return Err(Error::Storage {
                        hash,
                        error: "more results than items queried".to_owned(),
                    });
                }
                items.push(StorageResult {
                    key,
                    value,
                    hash: value_hash,
                });
            }
            StorageError { error } => return Err(Error::Storage { hash, error }),
            StorageDone => return Ok(items),
            Other => warn!(hash:%; "ignoring an unknown archive_v1_storage event"),
        }
    }
}

/// The counter key of a storage key's item, as `archive_v1_storage Pallet.Entry`.
fn storage_label(key: &[u8]) -> &'static str {
    static LABELS: LazyLock<Vec<([u8; 32], String)>> = LazyLock::new(|| {
        ALL.into_iter()
            .map(|StorageItem { pallet, entry, key }| {
                let label = format!("{} {pallet}.{entry}", method::ARCHIVE_STORAGE);
                (key, label)
            })
            .collect()
    });
    static OTHER: LazyLock<String> = LazyLock::new(|| format!("{} other", method::ARCHIVE_STORAGE));

    LABELS
        .iter()
        .find(|(prefix, _)| key.starts_with(prefix))
        .map_or(OTHER.as_str(), |(_, label)| label.as_str())
}

/// An `archive_v1_storage` query item for the given storage item and query type.
pub(super) fn storage_query(item: StorageItem, query_type: &str) -> Value {
    json!({ "key": hex(item.key), "type": query_type })
}

/// A block's storage query: its events, StateKey and D-Parameter, and the hashes of its authority
/// set and terms and conditions, each smaller than the value.
pub(super) fn block_storage_items() -> Vec<Value> {
    [SYSTEM_EVENTS, STATE_KEY, D_PARAMETER]
        .into_iter()
        .map(|item| storage_query(item, "value"))
        .chain(authority_set_items("hash"))
        .chain([storage_query(TERMS_AND_CONDITIONS, "hash")])
        .collect()
}

/// A parent's storage query: its authority set, and the hashes of its authority set and terms and
/// conditions.
pub(super) fn parent_storage_items() -> Vec<Value> {
    authority_set_items("value")
        .chain(authority_set_items("hash"))
        .chain([storage_query(TERMS_AND_CONDITIONS, "hash")])
        .collect()
}

/// Queries of the given type for every [AUTHORITY_SETS] item.
pub(super) fn authority_set_items(query_type: &str) -> impl Iterator<Item = Value> {
    AUTHORITY_SETS
        .into_iter()
        .map(move |item| storage_query(item, query_type))
}

fn find_item(items: &[StorageResult], item: StorageItem) -> Option<&StorageResult> {
    items.iter().find(|stored| *stored.key == item.key)
}

/// The authority-set items present, as key and value, in [AUTHORITY_SETS] order.
pub(super) fn authority_set_of(items: &[StorageResult]) -> Vec<(ByteVec, ByteVec)> {
    authority_set_entries(items, |item| item.value.as_ref())
}

/// The authority-set items present, as key and value hash, in [AUTHORITY_SETS] order.
pub(super) fn authority_set_hashes(items: &[StorageResult]) -> Vec<(ByteVec, ByteVec)> {
    authority_set_entries(items, |item| item.hash.as_ref())
}

fn authority_set_entries(
    items: &[StorageResult],
    field: impl Fn(&StorageResult) -> Option<&ByteVec>,
) -> Vec<(ByteVec, ByteVec)> {
    AUTHORITY_SETS
        .into_iter()
        .filter_map(|item| {
            items
                .iter()
                .filter(|stored| *stored.key == item.key)
                .find_map(|stored| {
                    field(stored).map(|bytes| (stored.key.to_owned(), bytes.to_owned()))
                })
        })
        .collect()
}

/// The serialized D-Parameter; absent storage means `(0, 0)`.
pub(super) fn d_parameter_of(items: &[StorageResult]) -> ByteVec {
    find_item(items, D_PARAMETER)
        .and_then(|item| item.value.to_owned())
        .unwrap_or_else(|| (0u16, 0u16).encode().into())
}

/// The value hash of the terms and conditions, if set.
pub(super) fn terms_and_conditions_hash_of(items: &[StorageResult]) -> Option<ByteVec> {
    find_item(items, TERMS_AND_CONDITIONS).and_then(|item| item.hash.to_owned())
}

/// The serialized terms and conditions, if set.
pub(super) fn terms_and_conditions_of(items: &[StorageResult]) -> Option<ByteVec> {
    find_item(items, TERMS_AND_CONDITIONS).and_then(|item| item.value.to_owned())
}

/// The serialized `Midnight.StateKey` value.
pub(super) fn state_key_of(items: &[StorageResult]) -> Option<ByteVec> {
    find_item(items, STATE_KEY).and_then(|item| item.value.to_owned())
}

/// The serialized `System.Events` value; absent storage means no events.
pub(super) fn events_of(items: &[StorageResult]) -> ByteVec {
    find_item(items, SYSTEM_EVENTS)
        .and_then(|item| item.value.to_owned())
        .unwrap_or_else(|| Vec::<()>::new().encode().into())
}

#[cfg(test)]
mod tests {
    use crate::{
        infra::subxt_node::rpc::{NodeRpc, ReconnectPolicy, testing::FakeNode},
        pipeline::sourcing::{
            Error,
            storage::{
                ALL, AURA_AUTHORITIES, BABE_AUTHORITIES, CNIGHT_MAPPINGS, D_PARAMETER, STATE_KEY,
                SYSTEM_EVENTS, StorageItem, TERMS_AND_CONDITIONS, query_storage,
            },
        },
    };
    use indexer_common::domain::ByteArray;
    use parity_scale_codec::Encode;
    use serde_json::{Value, json};
    use std::{fs, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
    use subxt::{
        Metadata,
        ext::{
            frame_decode::storage::encode_storage_key_prefix,
            scale_value::{Value as ScaleValue, ValueDef, scale::decode_as_type},
        },
    };

    #[tokio::test(start_paused = true)]
    async fn storage_error() {
        let node = FakeNode::new(|_| Ok(Value::Null)).with_subscriptions(vec![vec![
            json!({ "event": "storageError", "error": "state pruned" }),
        ]]);

        let error = query_storage(&node_rpc(node), ByteArray([1; 32]), vec![])
            .await
            .expect_err("the query fails");

        assert!(matches!(error, Error::Storage { ref error, .. } if error == "state pruned"));
    }

    #[tokio::test(start_paused = true)]
    async fn storage_ends_early() {
        let node = FakeNode::new(|_| Ok(Value::Null))
            .with_subscriptions(vec![vec![]])
            .with_ending_subscriptions();

        let error = query_storage(&node_rpc(node), ByteArray([1; 32]), vec![])
            .await
            .expect_err("the query fails");

        assert!(
            matches!(error, Error::Storage { ref error, .. } if error.contains("before storageDone"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn silent_storage_query_fails() {
        // Neither results nor storageDone, the subscription open.
        let node = FakeNode::new(|_| Ok(Value::Null)).with_subscriptions(vec![vec![]]);

        let error = query_storage(&node_rpc(node), ByteArray([1; 32]), vec![])
            .await
            .expect_err("the query fails");

        assert!(matches!(error, Error::Storage { ref error, .. } if error.starts_with("no event")));
    }

    #[tokio::test(start_paused = true)]
    async fn storage_results_beyond_the_items_fail() {
        let result = || json!({ "event": "storage", "key": "0x01", "value": "0x02" });
        let node =
            FakeNode::new(|_| Ok(Value::Null)).with_subscriptions(vec![vec![result(), result()]]);
        let items = vec![json!({ "key": "0x01", "type": "value" })];

        let error = query_storage(&node_rpc(node), ByteArray([1; 32]), items)
            .await
            .expect_err("the query fails");

        assert!(
            matches!(error, Error::Storage { ref error, .. } if error == "more results than items queried")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_storage_event_is_ignored() {
        // An event of a later version of the method, between the result and the end.
        let node = FakeNode::new(|_| Ok(Value::Null)).with_subscriptions(vec![vec![
            json!({ "event": "storage", "key": "0x01", "value": "0x02" }),
            json!({ "event": "storageWaitingForContinue" }),
            json!({ "event": "storageDone" }),
        ]]);
        let items = vec![json!({ "key": "0x01", "type": "value" })];

        let results = query_storage(&node_rpc(node), ByteArray([1; 32]), items)
            .await
            .expect("the query succeeds");

        assert_eq!(results.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn descendants_query_results_are_not_capped() {
        // A descendants query has any number of results, e.g. the genesis cNight mappings.
        let result = |key| json!({ "event": "storage", "key": key, "value": "0x02" });
        let node = FakeNode::new(|_| Ok(Value::Null)).with_subscriptions(vec![vec![
            result("0x0101"),
            result("0x0102"),
            result("0x0103"),
            json!({ "event": "storageDone" }),
        ]]);
        let items = vec![json!({ "key": "0x01", "type": "descendantsValues" })];

        let results = query_storage(&node_rpc(node), ByteArray([1; 32]), items)
            .await
            .expect("the query succeeds");

        assert_eq!(results.len(), 3);
    }

    #[test]
    fn system_parameters_storage_decodes_as_runtime_api() {
        // In every runtime, a system parameter's storage value decodes to what its runtime API
        // call returns: the same bytes, inside an `Option` for the terms and conditions.
        let d_parameter = (3u16, 5u16).encode();
        let terms_and_conditions = ([9u8; 32], b"https://example.com".to_vec()).encode();

        for (node_version, metadata) in metadata() {
            let storage_ty = |StorageItem { pallet, entry, .. }| {
                let entry = metadata
                    .pallet_by_name(pallet)
                    .and_then(|pallet| pallet.storage())
                    .and_then(|storage| storage.entry_by_name(entry))
                    .unwrap_or_else(|| panic!("{node_version}: {pallet}.{entry}"));
                (entry.value_ty(), entry.default_value().map(<[u8]>::to_vec))
            };
            let api_ty = |function| {
                metadata
                    .runtime_api_trait_by_name("SystemParametersApi")
                    .and_then(|api| api.method_by_name(function))
                    .unwrap_or_else(|| panic!("{node_version}: SystemParametersApi.{function}"))
                    .output_ty()
            };
            // The primitives a value decodes to, in order, whatever their names.
            let decoded = |bytes: &[u8], ty| {
                let mut input = bytes;
                let value = decode_as_type(&mut input, ty, metadata.types())
                    .unwrap_or_else(|error| panic!("{node_version}: {error}"));
                assert!(
                    input.is_empty(),
                    "{node_version}: {} bytes left",
                    input.len()
                );
                primitives(&value)
            };

            let (ty, default) = storage_ty(D_PARAMETER);
            let get_d_parameter = api_ty("get_d_parameter");
            assert_eq!(
                decoded(&d_parameter, ty),
                decoded(&d_parameter, get_d_parameter),
                "{node_version}: D-Parameter"
            );
            assert_eq!(
                default,
                Some((0u16, 0u16).encode()),
                "{node_version}: an unset D-Parameter is (0, 0), as get_d_parameter returns"
            );

            let (ty, default) = storage_ty(TERMS_AND_CONDITIONS);
            let get_terms_and_conditions = api_ty("get_terms_and_conditions");
            let some_terms_and_conditions = [&[1][..], &terms_and_conditions].concat();
            assert_eq!(
                decoded(&terms_and_conditions, ty),
                decoded(&some_terms_and_conditions, get_terms_and_conditions),
                "{node_version}: terms and conditions"
            );
            assert_eq!(
                default, None,
                "{node_version}: unset terms and conditions are absent, as get_terms_and_conditions returns None"
            );
        }
    }

    #[test]
    fn storage_keys() {
        // Each key is that of its names, and those of the published `System.Events` and of
        // `Midnight.StateKey`, which block sourcing reads raw, are as known.
        for StorageItem { pallet, entry, key } in ALL {
            assert_eq!(
                key,
                encode_storage_key_prefix(pallet, entry),
                "{pallet}.{entry}"
            );
        }
        assert_eq!(
            const_hex::encode(SYSTEM_EVENTS.key),
            "26aa394eea5630e07c48ae0c9558cef780d41e5e16056765bc8461851072c9d7"
        );
        assert_eq!(
            const_hex::encode(STATE_KEY.key),
            "2a760f9a173a6df5cd4373ff49fa999bd3b3812d84b965be98ec477e3575379b"
        );

        // Each key is that of the storage prefix and entry name of every runtime that has the
        // item, and some runtime has each.
        let metadata = metadata();
        for StorageItem { pallet, entry, key } in ALL {
            let keys = metadata
                .iter()
                .filter_map(|(node_version, metadata)| {
                    let storage = metadata.pallet_by_name(pallet)?.storage()?;
                    let entry = storage.entry_by_name(entry)?;
                    let key = encode_storage_key_prefix(storage.prefix(), entry.name());
                    Some((node_version, key))
                })
                .collect::<Vec<_>>();
            assert!(!keys.is_empty(), "no runtime has {pallet}.{entry}");
            for (node_version, runtime_key) in keys {
                assert_eq!(runtime_key, key, "{node_version}: {pallet}.{entry}");
            }
        }

        for (node_version, metadata) in metadata {
            let entry = |StorageItem { pallet, entry, .. }| {
                metadata
                    .pallet_by_name(pallet)
                    .and_then(|pallet| pallet.storage())
                    .and_then(|storage| storage.entry_by_name(entry))
            };
            let has = |item| entry(item).is_some();
            // A storage item decodes as its value type, to the last byte.
            let decodes = |item @ StorageItem {
                               pallet,
                               entry: name,
                               ..
                           },
                           value: Vec<u8>| {
                let ty = entry(item).expect("storage item").value_ty();
                let mut input = &value[..];
                decode_as_type(&mut input, ty, metadata.types())
                    .unwrap_or_else(|error| panic!("{node_version}: {pallet}.{name}: {error}"));
                input.is_empty()
            };

            assert!(has(SYSTEM_EVENTS), "{node_version}: System.Events");
            // Midnight.StateKey is read raw at its prefix: a plain value, not a map, holding the
            // SCALE-encoded byte vector decode reads.
            let state_key =
                entry(STATE_KEY).unwrap_or_else(|| panic!("{node_version}: Midnight.StateKey"));
            assert!(
                state_key.keys().len() == 0,
                "{node_version}: Midnight.StateKey is a plain value"
            );
            assert!(
                decodes(STATE_KEY, vec![1u8, 2, 3].encode()),
                "{node_version}: Midnight.StateKey is a byte vector"
            );

            // Aura.Authorities holds a sequence of 32-byte keys, as `decode_authorities` reads it.
            assert!(has(AURA_AUTHORITIES), "{node_version}: Aura.Authorities");
            assert!(
                decodes(AURA_AUTHORITIES, vec![[7u8; 32], [8; 32]].encode()),
                "{node_version}: Aura.Authorities is a sequence of 32-byte keys"
            );
            // Babe.Authorities, from node 3.0, holds a sequence of 32-byte keys with weights, as
            // `decode_babe_authorities` reads it.
            if has(BABE_AUTHORITIES) {
                assert!(
                    decodes(
                        BABE_AUTHORITIES,
                        vec![([7u8; 32], 1u64), ([8; 32], 2)].encode()
                    ),
                    "{node_version}: Babe.Authorities is a sequence of weighted 32-byte keys"
                );
            }
            // The system parameters decode as decode reads them, with no runtime's metadata.
            assert!(
                has(D_PARAMETER),
                "{node_version}: SystemParameters.DParameterStorage"
            );
            assert!(
                decodes(D_PARAMETER, (3u16, 5u16).encode()),
                "{node_version}: SystemParameters.DParameterStorage is a (u16, u16)"
            );
            assert!(
                has(TERMS_AND_CONDITIONS),
                "{node_version}: SystemParameters.TermsAndConditionsStorage"
            );
            assert!(
                decodes(
                    TERMS_AND_CONDITIONS,
                    ([9u8; 32], b"https://example.com".to_vec()).encode()
                ),
                "{node_version}: SystemParameters.TermsAndConditionsStorage is a hash and a URL"
            );
            assert!(
                CNIGHT_MAPPINGS.into_iter().any(has),
                "{node_version}: cNight mappings"
            );
        }
    }

    fn node_rpc(node: FakeNode) -> NodeRpc<Arc<FakeNode>> {
        NodeRpc::new(
            Arc::new(node),
            NonZeroUsize::new(64).unwrap(),
            NonZeroUsize::new(4).unwrap(),
            ReconnectPolicy {
                max_delay: Duration::from_millis(10),
                max_attempts: 3,
            },
        )
    }

    /// The metadata of every runtime in NODE_VERSIONS, by node version.
    fn metadata() -> Vec<(String, Metadata)> {
        let node_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node");
        let node_versions = fs::read_to_string(node_dir.join("../NODE_VERSIONS"))
            .expect("NODE_VERSIONS can be read");

        node_versions
            .lines()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|node_version| {
                let metadata = fs::read(node_dir.join(node_version).join("metadata.scale"))
                    .expect("metadata can be read");
                let metadata = <Metadata as parity_scale_codec::Decode>::decode(&mut &*metadata)
                    .expect("metadata can be decoded");
                (node_version.to_owned(), metadata)
            })
            .collect()
    }

    /// The primitive values in a decoded value, in order, without its names and variants.
    fn primitives<T>(value: &ScaleValue<T>) -> Vec<String> {
        use ValueDef::*;
        match &value.value {
            Composite(composite) => composite.values().flat_map(primitives).collect(),
            Variant(variant) => variant.values.values().flat_map(primitives).collect(),
            BitSequence(bits) => vec![format!("{bits:?}")],
            Primitive(primitive) => vec![format!("{primitive:?}")],
        }
    }
}
