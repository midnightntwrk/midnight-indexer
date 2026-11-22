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
    pipeline::sourcing::{
        AUTHORITY_SET_ITEMS, CNIGHT_MAPPINGS_ITEMS, Error, STATE_KEY_ITEM, SYSTEM_EVENTS_ITEM,
        SYSTEM_PARAMETERS_ITEMS, storage_key,
    },
};
use futures::StreamExt;
use indexer_common::domain::{BlockHash, ByteVec};
use parity_scale_codec::Encode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

/// One result of an `archive_v1_storage` query.
#[derive(Debug)]
pub(super) struct StorageItem {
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
) -> Result<Vec<StorageItem>, Error> {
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
                rpc.counters().record(
                    &format!("{} {}", method::ARCHIVE_STORAGE, storage_label(&key)),
                    1,
                    0,
                    bytes as u64,
                );

                if most.is_some_and(|most| items.len() == most) {
                    return Err(Error::Storage {
                        hash,
                        error: "more results than items queried".to_owned(),
                    });
                }
                items.push(StorageItem {
                    key,
                    value,
                    hash: value_hash,
                });
            }
            StorageError { error } => return Err(Error::Storage { hash, error }),
            StorageDone => return Ok(items),
        }
    }
}

/// The item a storage key belongs to, as `Pallet.Entry`.
fn storage_label(key: &[u8]) -> String {
    [SYSTEM_EVENTS_ITEM, STATE_KEY_ITEM]
        .into_iter()
        .chain(AUTHORITY_SET_ITEMS)
        .chain(SYSTEM_PARAMETERS_ITEMS)
        .chain(CNIGHT_MAPPINGS_ITEMS)
        .find(|&item| key.starts_with(&storage_key(item)))
        .map(|(pallet, entry)| format!("{pallet}.{entry}"))
        .unwrap_or_else(|| "other".to_owned())
}

/// An `archive_v1_storage` query item for the given storage item and query type.
pub(super) fn storage_query(item: (&str, &str), query_type: &str) -> Value {
    json!({ "key": hex(storage_key(item)), "type": query_type })
}

/// A block's storage query: its events and StateKey, and the hashes of its authority set and
/// system parameters.
pub(super) fn block_storage_items() -> Vec<Value> {
    [SYSTEM_EVENTS_ITEM, STATE_KEY_ITEM]
        .into_iter()
        .map(|item| storage_query(item, "value"))
        .chain(authority_set_items("hash"))
        .chain(system_parameter_items())
        .collect()
}

/// A parent's storage query: its authority set, and the hashes of its authority set and system
/// parameters.
pub(super) fn parent_storage_items() -> Vec<Value> {
    authority_set_items("value")
        .chain(authority_set_items("hash"))
        .chain(system_parameter_items())
        .collect()
}

/// Queries of the given type for every [AUTHORITY_SET_ITEMS] item.
pub(super) fn authority_set_items(query_type: &str) -> impl Iterator<Item = Value> {
    AUTHORITY_SET_ITEMS
        .into_iter()
        .map(move |item| storage_query(item, query_type))
}

fn system_parameter_items() -> impl Iterator<Item = Value> {
    SYSTEM_PARAMETERS_ITEMS
        .into_iter()
        .map(|item| storage_query(item, "hash"))
}

fn find_item<'a>(items: &'a [StorageItem], item: (&str, &str)) -> Option<&'a StorageItem> {
    let key = storage_key(item);
    items.iter().find(|stored| *stored.key == key)
}

/// The authority-set items present, as key and value, in [AUTHORITY_SET_ITEMS] order.
pub(super) fn authority_set_of(items: &[StorageItem]) -> Vec<(ByteVec, ByteVec)> {
    authority_set_entries(items, |item| item.value.as_ref())
}

/// The authority-set items present, as key and value hash, in [AUTHORITY_SET_ITEMS] order.
pub(super) fn authority_set_hashes(items: &[StorageItem]) -> Vec<(ByteVec, ByteVec)> {
    authority_set_entries(items, |item| item.hash.as_ref())
}

fn authority_set_entries(
    items: &[StorageItem],
    field: impl Fn(&StorageItem) -> Option<&ByteVec>,
) -> Vec<(ByteVec, ByteVec)> {
    AUTHORITY_SET_ITEMS
        .into_iter()
        .filter_map(|item| {
            let key = storage_key(item);
            items
                .iter()
                .filter(|stored| *stored.key == key)
                .find_map(|stored| {
                    field(stored).map(|bytes| (stored.key.to_owned(), bytes.to_owned()))
                })
        })
        .collect()
}

/// The value hashes of the [SYSTEM_PARAMETERS_ITEMS], `None` where absent.
pub(super) fn system_parameter_hashes(items: &[StorageItem]) -> [Option<ByteVec>; 2] {
    SYSTEM_PARAMETERS_ITEMS.map(|item| find_item(items, item).and_then(|item| item.hash.to_owned()))
}

/// The serialized `Midnight.StateKey` value.
pub(super) fn state_key_of(items: &[StorageItem]) -> Option<ByteVec> {
    find_item(items, STATE_KEY_ITEM).and_then(|item| item.value.to_owned())
}

/// The serialized `System.Events` value; absent storage means no events.
pub(super) fn events_of(items: &[StorageItem]) -> ByteVec {
    find_item(items, SYSTEM_EVENTS_ITEM)
        .and_then(|item| item.value.to_owned())
        .unwrap_or_else(|| Vec::<()>::new().encode().into())
}

#[cfg(test)]
mod tests {
    use crate::{
        infra::subxt_node::rpc::{NodeRpc, ReconnectPolicy, testing::FakeNode},
        pipeline::sourcing::{
            AURA_AUTHORITIES, BABE_AUTHORITIES, CNIGHT_MAPPINGS_ITEMS, Error, STATE_KEY_ITEM,
            SYSTEM_EVENTS_ITEM, SYSTEM_PARAMETERS_ITEMS, storage::query_storage, storage_key,
        },
    };
    use indexer_common::domain::ByteArray;
    use parity_scale_codec::Encode;
    use serde_json::{Value, json};
    use std::{fs, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
    use subxt::{Metadata, ext::scale_value::scale::decode_as_type};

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

    #[test]
    fn storage_keys() {
        // Published key of `System.Events`.
        assert_eq!(
            const_hex::encode(storage_key(SYSTEM_EVENTS_ITEM)),
            "26aa394eea5630e07c48ae0c9558cef780d41e5e16056765bc8461851072c9d7"
        );
        // The key the subxt-based node reads the StateKey from.
        assert_eq!(
            const_hex::encode(storage_key(STATE_KEY_ITEM)),
            "2a760f9a173a6df5cd4373ff49fa999bd3b3812d84b965be98ec477e3575379b"
        );

        let node_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node");
        let node_versions = fs::read_to_string(node_dir.join("../NODE_VERSIONS"))
            .expect("NODE_VERSIONS can be read");

        for node_version in node_versions
            .lines()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            let metadata = fs::read(node_dir.join(node_version).join("metadata.scale"))
                .expect("metadata can be read");
            let metadata = <Metadata as parity_scale_codec::Decode>::decode(&mut &*metadata)
                .expect("metadata can be decoded");

            let has = |(pallet, entry): (&str, &str)| {
                metadata
                    .pallet_by_name(pallet)
                    .and_then(|pallet| pallet.storage())
                    .and_then(|storage| storage.entry_by_name(entry))
                    .is_some()
            };

            assert!(has(SYSTEM_EVENTS_ITEM), "{node_version}: System.Events");
            assert!(has(STATE_KEY_ITEM), "{node_version}: Midnight.StateKey");
            // An authority-set item decodes as its value type, to the last byte.
            let decodes = |(pallet, entry): (&str, &str), value: Vec<u8>| {
                let ty = metadata
                    .pallet_by_name(pallet)
                    .and_then(|pallet| pallet.storage())
                    .and_then(|storage| storage.entry_by_name(entry))
                    .expect("storage item")
                    .value_ty();
                let mut input = &value[..];
                decode_as_type(&mut input, ty, metadata.types())
                    .unwrap_or_else(|error| panic!("{node_version}: {pallet}.{entry}: {error}"));
                input.is_empty()
            };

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
            for item in SYSTEM_PARAMETERS_ITEMS {
                assert!(has(item), "{node_version}: {item:?}");
            }
            assert!(
                CNIGHT_MAPPINGS_ITEMS.into_iter().any(has),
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
}
