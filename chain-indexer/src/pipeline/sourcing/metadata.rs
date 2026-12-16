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

//! Runtime metadata, fetched from the node once per runtime.

use crate::{
    infra::subxt_node::rpc::{Batch, NodeRpc, Transport},
    pipeline::sourcing::{Error, call_value},
};
use indexer_common::domain::BlockHash;
use parity_scale_codec::{Decode, Encode};
use parking_lot::Mutex;
use std::{collections::HashMap, sync::Arc};
use subxt::{
    Metadata, OfflineClient, SubstrateConfig, config::substrate::SpecVersionForRange,
    metadata::SUPPORTED_METADATA_VERSIONS,
};
use tokio::sync::OnceCell;

/// Runtimes by spec version, their metadata fetched from the node once per spec version. Only
/// lookups of a spec version being fetched wait for the fetch.
#[derive(Default)]
pub(super) struct MetadataCache(Mutex<HashMap<u32, Arc<OnceCell<Runtime>>>>);

/// A runtime: its metadata, and an offline client decoding against it at any height.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub metadata: Arc<Metadata>,
    pub client: OfflineClient<SubstrateConfig>,
}

impl Runtime {
    pub fn new(spec_version: u32, metadata: Arc<Metadata>) -> Self {
        let config = SubstrateConfig::builder()
            .set_metadata_for_spec_versions([(spec_version, metadata.clone())])
            .set_spec_version_for_block_ranges([SpecVersionForRange {
                // Every height: a block's runtime is chosen by the spec version in its header, not
                // by its height.
                block_range: 0..u64::MAX,
                spec_version,
                transaction_version: 0,
            }])
            .build();
        let client = OfflineClient::new_with_config(config);

        Self { metadata, client }
    }
}

impl MetadataCache {
    /// The metadata of the runtime with the given spec version, which executed the given block.
    /// Unless cached, it is fetched from the parent's state, which runs that runtime after a
    /// `set_code` upgrade, else from the block's own state, which runs it after a switch without
    /// one. Fetched metadata must declare the spec version.
    pub(super) async fn get<T: Transport>(
        &self,
        rpc: &NodeRpc<T>,
        spec_version: u32,
        block: BlockHash,
        parent: Option<BlockHash>,
    ) -> Result<Runtime, Error> {
        let cell = self.0.lock().entry(spec_version).or_default().clone();

        cell.get_or_try_init(|| async {
            let mut found = vec![];
            for at in parent.into_iter().chain([block]) {
                let metadata = fetch_metadata(rpc, at).await?;
                match metadata_spec_version(&metadata) {
                    Some(version) if version == spec_version => {
                        return Ok(Runtime::new(spec_version, Arc::new(metadata)));
                    }
                    version => found.push(version),
                }
            }

            Err(Error::MetadataVersion {
                hash: block,
                spec_version,
                found,
            })
        })
        .await
        .cloned()
    }
}

/// The spec version a runtime's metadata declares in its `System.Version` constant.
pub fn metadata_spec_version(metadata: &Metadata) -> Option<u32> {
    let version = metadata
        .pallet_by_name("System")?
        .constant_by_name("Version")?;
    // `RuntimeVersion` starts with `spec_name`, `impl_name`, `authoring_version`, `spec_version`.
    let (_, _, _, spec_version) =
        <(String, String, u32, u32)>::decode(&mut version.value()).ok()?;
    Some(spec_version)
}

/// Fetch metadata: the highest version `Metadata_metadata_versions` offers that subxt can decode.
/// Every runtime Midnight has run offers the call.
async fn fetch_metadata<T: Transport>(rpc: &NodeRpc<T>, at: BlockHash) -> Result<Metadata, Error> {
    let call = |function: &'static str, parameters: Vec<u8>| async move {
        let batch = Batch::default().call(at, function, &parameters);
        let result = rpc.batch(batch).await?.pop().expect("one result per call");
        call_value(result, function, at)
    };
    let decode_error = |error: parity_scale_codec::Error| Error::Decode {
        what: "metadata",
        hash: at,
        source: error.into(),
    };

    let versions = call("Metadata_metadata_versions", vec![]).await?;
    let versions = Vec::<u32>::decode(&mut &versions[..]).map_err(decode_error)?;
    let version = SUPPORTED_METADATA_VERSIONS
        .into_iter()
        .find(|supported| versions.contains(supported))
        .ok_or_else(|| Error::Decode {
            what: "metadata",
            hash: at,
            source: format!("no version subxt decodes among {versions:?}").into(),
        })?;

    let metadata = call("Metadata_metadata_at_version", version.encode()).await?;
    let metadata = Option::<Vec<u8>>::decode(&mut &metadata[..])
        .map_err(decode_error)?
        .ok_or_else(|| Error::RuntimeCall {
            function: "Metadata_metadata_at_version",
            hash: at,
            error: format!("no metadata of version {version}"),
        })?;

    Metadata::decode(&mut &*metadata).map_err(decode_error)
}

#[cfg(test)]
mod tests {
    use crate::{
        infra::subxt_node::rpc::{
            CallError, CallResult, NodeRpc, ReconnectPolicy, method, testing::FakeNode,
        },
        pipeline::sourcing::{
            Error,
            metadata::{MetadataCache, Runtime, fetch_metadata},
            tests::chain::node_rpc,
        },
    };
    use indexer_common::domain::ByteArray;
    use parity_scale_codec::{Decode, Encode};
    use serde_json::{Value, json};
    use std::{fs, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
    use subxt::Metadata;
    use tokio::{
        sync::OnceCell,
        task,
        time::{Instant, sleep},
    };

    #[tokio::test(start_paused = true)]
    async fn highest_supported_version() {
        // The node offers V17, which subxt cannot decode, besides V14 to V16 and the unstable one.
        let metadata = node_metadata();
        let node = Arc::new(FakeNode::new(move |call| {
            let function = call.params[1].as_str().expect("function");
            let parameters = const_hex::decode(call.params[2].as_str().expect("hex")).unwrap();
            let value = match function {
                "Metadata_metadata_versions" => vec![14u32, 15, 16, 17, u32::MAX].encode(),
                "Metadata_metadata_at_version" => {
                    match u32::decode(&mut &parameters[..]).expect("version") {
                        16 => Some(metadata.clone()).encode(),
                        _ => None::<Vec<u8>>.encode(),
                    }
                }
                _ => return Ok(Value::Null),
            };
            assert_eq!(call.method, method::ARCHIVE_CALL);
            Ok(json!({ "success": true, "value": const_hex::encode_prefixed(value) }))
        }));
        let rpc = NodeRpc::new(
            node,
            NonZeroUsize::new(64).unwrap(),
            NonZeroUsize::new(4).unwrap(),
            ReconnectPolicy {
                max_delay: Duration::from_millis(10),
                max_attempts: 3,
            },
        );

        fetch_metadata(&rpc, ByteArray([1; 32]))
            .await
            .expect("V16 metadata is fetched and decodes");
    }

    #[test]
    fn every_runtime_offers_the_versions_call() {
        let node_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node");
        let runtimes = fs::read_dir(node_dir)
            .expect(".node can be read")
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let metadata = fs::read(path.join("metadata.scale")).ok()?;
                Some((
                    path,
                    Metadata::decode(&mut &metadata[..]).expect("metadata decodes"),
                ))
            })
            .collect::<Vec<_>>();
        assert!(!runtimes.is_empty(), "runtimes are committed");

        for (path, metadata) in runtimes {
            let offered = metadata
                .runtime_api_trait_by_name("Metadata")
                .and_then(|api| api.method_by_name("metadata_versions"))
                .is_some();
            assert!(offered, "{}", path.display());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failed_versions_call_is_an_error() {
        let node = metadata_node(Err(CallError {
            code: -32000,
            message: "unavailable".to_owned(),
        }));

        let error = fetch_metadata(&node_rpc(node, 64, 4), ByteArray([1; 32]))
            .await
            .expect_err("the failed call is an error");
        assert!(matches!(error, Error::Rpc(_)), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn versions_call_failing_in_the_runtime_is_an_error() {
        let node = metadata_node(Ok(json!({ "success": false, "error": "no such function" })));

        let error = fetch_metadata(&node_rpc(node, 64, 4), ByteArray([1; 32]))
            .await
            .expect_err("the failed call is an error");
        assert!(matches!(error, Error::RuntimeCall { .. }), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn no_supported_version_is_an_error() {
        let versions = vec![17u32, u32::MAX].encode();
        let node = metadata_node(Ok(
            json!({ "success": true, "value": const_hex::encode_prefixed(versions) }),
        ));

        let error = fetch_metadata(&node_rpc(node, 64, 4), ByteArray([1; 32]))
            .await
            .expect_err("no supported version");
        assert!(matches!(error, Error::Decode { .. }), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn missing_block_is_an_error() {
        // A null result: the node has no such block, which a runtime lacking the call is not.
        let node = metadata_node(Ok(Value::Null));

        let error = fetch_metadata(&node_rpc(node, 64, 4), ByteArray([1; 32]))
            .await
            .expect_err("the missing block is an error");
        assert!(matches!(error, Error::MissingBlock(_)), "{error:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn cached_metadata_does_not_wait_for_another_fetch() {
        // Spec version 1 is cached; fetching version 2 waits on a node answering after 10 s.
        let node = FakeNode::new(|_| Ok(Value::Null)).with_delay(Duration::from_secs(10));
        let rpc = Arc::new(node_rpc(Arc::new(node), 64, 4));
        let metadata = Metadata::decode(&mut &node_metadata()[..]).expect("metadata decodes");
        let cache = Arc::new(MetadataCache::default());
        cache.0.lock().insert(
            1,
            Arc::new(OnceCell::new_with(Some(Runtime::new(
                1,
                Arc::new(metadata),
            )))),
        );
        let block = ByteArray([1; 32]);

        let fetch = task::spawn({
            let (rpc, cache) = (rpc.clone(), cache.clone());
            async move { cache.get(&rpc, 2, block, None).await }
        });
        sleep(Duration::from_secs(1)).await;

        let started = Instant::now();
        cache.get(&rpc, 1, block, None).await.expect("cached");
        assert_eq!(started.elapsed(), Duration::ZERO);
        fetch.abort();
    }

    /// A node answering `Metadata_metadata_versions` with `versions`.
    fn metadata_node(versions: CallResult) -> Arc<FakeNode> {
        Arc::new(FakeNode::new(move |call| {
            match call.params[1].as_str().expect("function") {
                "Metadata_metadata_versions" => versions.clone(),
                _ => Ok(Value::Null),
            }
        }))
    }

    /// The SCALE-encoded `RuntimeMetadataPrefixed` of the 2.1 node.
    fn node_metadata() -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node/2.1.0-rc.4/metadata.scale");
        fs::read(path).expect("node metadata can be read")
    }
}
