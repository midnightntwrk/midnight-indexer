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

//! A scripted chain answering a [FakeNode]'s calls, and helpers around it.

use crate::{
    domain::BlockRef,
    infra::subxt_node::rpc::{
        Call, CallError, CallResult, NodeRpc, ReconnectPolicy, method, testing::FakeNode,
    },
    pipeline::sourcing::{
        Config,
        storage::{
            AURA_AUTHORITIES, BABE_AUTHORITIES, CNIGHT_MAPPINGS, D_PARAMETER, STATE_KEY,
            SYSTEM_EVENTS, StorageItem, TERMS_AND_CONDITIONS,
        },
    },
};
use indexer_common::domain::{BlockHash, BlockNumber, ByteArray};
use parity_scale_codec::Encode;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, LazyLock, OnceLock},
    time::Duration,
};
use subxt::{
    config::{
        Hasher,
        substrate::{BlakeTwo256, Digest, DigestItem, SubstrateHeader},
    },
    utils::H256,
};

/// The state root marking a fork block's header.
const FORK: H256 = H256::repeat_byte(0xff);
/// The last height of the fake chain.
const LAST_HEIGHT: BlockNumber = TWO_BLOCKS;
/// The height at which the node reports no block.
pub(crate) const NO_BLOCK: BlockNumber = 2_000;
/// The spec version of the 2.1 runtime.
pub(crate) const SPEC_VERSION: u32 = 2_001_000;
/// The spec version of the 1.0.300 runtime.
pub(crate) const SPEC_VERSION_1_0: u32 = 1_000_300;
/// The height at which the node reports two blocks.
pub(crate) const TWO_BLOCKS: BlockNumber = 2_001;

/// The chain of the free [hash], [fork] and [height_of].
static DEFAULT_CHAIN: LazyLock<Chain> = LazyLock::new(|| {
    let chain = Chain::default();
    chain.hash_blocks();
    chain
});
/// The height of every block hashed by any chain, and whether it is a fork block: a hash fixes its
/// header, so chains share it.
static HEIGHTS: LazyLock<Mutex<HashMap<BlockHash, (BlockNumber, bool)>>> =
    LazyLock::new(Default::default);
static METADATA: LazyLock<Vec<u8>> = LazyLock::new(|| node_metadata("2.1.0-rc.4"));
static METADATA_1_0: LazyLock<Vec<u8>> = LazyLock::new(|| node_metadata("1.0.400"));

pub(crate) fn bytes_of(param: &Value) -> Vec<u8> {
    const_hex::decode(param.as_str().expect("hex param")).expect("hex")
}

/// A chain answering archive calls for any height, with system parameters numbered by height in
/// `system_parameters` (1 beyond its end; 0 for neither item set), fork blocks resolved at the `forks` heights, and failing
/// headers at the `failing` heights. Blocks run the 2.1 runtime, except that headers below
/// `stamped_2_1_from` are stamped 1.0.300 and states below `state_2_1_from` run 1.0.300. A block's
/// hash is the Blake2b-256 of its header, as on chain.
#[derive(Default)]
pub(crate) struct Chain {
    pub(crate) system_parameters: Vec<u8>,
    /// The authority set at each height, as a set number; past the end, each block's own.
    pub(crate) authority_sets: Vec<u8>,
    pub(crate) forks: Vec<BlockNumber>,
    /// The node's finalized height; every height if none.
    pub(crate) finalized: Option<BlockNumber>,
    pub(crate) failing: Vec<BlockNumber>,
    pub(crate) stamped_2_1_from: Option<BlockNumber>,
    pub(crate) state_2_1_from: Option<BlockNumber>,
    pub(crate) calls: Mutex<Vec<Call>>,
    /// The heights at which authority-set values were queried.
    pub(crate) authority_set_reads: Mutex<Vec<BlockNumber>>,
    /// The heights at which terms-and-conditions values were queried.
    pub(crate) terms_and_conditions_reads: Mutex<Vec<BlockNumber>>,
    /// Heights whose header the node answers with another block's.
    pub(crate) wrong_headers: Vec<BlockNumber>,
    /// The canonical blocks' hashes by height, set once the chain's settings are final.
    pub(crate) hashes: OnceLock<Vec<BlockHash>>,
    /// The block of every storage query.
    pub(crate) storage_reads: Mutex<Vec<BlockHash>>,
}

impl Chain {
    /// The hash of the canonical block at height `n`.
    pub(crate) fn hash(&self, n: BlockNumber) -> BlockHash {
        *self
            .hashes
            .get()
            .expect("the chain's blocks are hashed")
            .get(n as usize)
            .expect("a height of the fake chain")
    }

    /// Hash every canonical block up to [LAST_HEIGHT], each header naming its parent's hash.
    fn hash_blocks(&self) {
        let hashes = (0..=LAST_HEIGHT).fold(vec![], |mut hashes: Vec<BlockHash>, height| {
            let hash = self.hash_header(height, hashes.last().copied(), false);
            hashes.push(hash);
            hashes
        });
        self.hashes
            .set(hashes)
            .expect("the chain's blocks are hashed once");
    }

    pub(crate) fn hashes(&self, heights: std::ops::RangeInclusive<BlockNumber>) -> Vec<BlockHash> {
        heights.map(|n| self.hash(n)).collect()
    }

    /// The hash of the fork block at height `n`: like the canonical block, with the same parent,
    /// but another state root.
    pub(crate) fn fork(&self, n: BlockNumber) -> BlockHash {
        let parent = n.checked_sub(1).map(|parent| self.hash(parent));
        self.hash_header(n, parent, true)
    }

    /// The height of the block with the given hash, which must have been hashed.
    pub(crate) fn height_of(&self, hash: &[u8]) -> BlockNumber {
        block_of(hash).0
    }

    fn header(&self, n: BlockNumber, parent: Option<BlockHash>, fork: bool) -> Vec<u8> {
        SubstrateHeader::<H256> {
            parent_hash: parent.map_or(H256::zero(), |parent| H256(parent.0)),
            number: n.into(),
            state_root: if fork { FORK } else { H256::zero() },
            extrinsics_root: H256::zero(),
            digest: Digest {
                logs: vec![DigestItem::Consensus(
                    *b"MNSV",
                    self.stamped_spec_version(n).encode(),
                )],
            },
        }
        .encode()
    }

    fn hash_header(&self, n: BlockNumber, parent: Option<BlockHash>, fork: bool) -> BlockHash {
        let hash = ByteArray(BlakeTwo256.hash(&self.header(n, parent, fork)).0);
        HEIGHTS.lock().insert(hash, (n, fork));
        hash
    }

    /// The authority set at the given block: one authority, the set number repeated or the
    /// block hash.
    pub(crate) fn authority_set(&self, n: BlockNumber, block: &[u8]) -> [u8; 32] {
        match self.authority_sets.get(n as usize) {
            Some(&set) => [set; 32],
            None => block.try_into().unwrap(),
        }
    }

    pub(crate) fn stamped_spec_version(&self, n: BlockNumber) -> u32 {
        match self.stamped_2_1_from {
            Some(from) if n < from => SPEC_VERSION_1_0,
            _ => SPEC_VERSION,
        }
    }

    pub(crate) fn state_metadata(&self, n: BlockNumber) -> &'static [u8] {
        match self.state_2_1_from {
            Some(from) if n < from => &METADATA_1_0,
            _ => &METADATA,
        }
    }

    pub(crate) fn respond(&self, call: &Call) -> CallResult {
        self.calls.lock().push(call.clone());
        match call.method {
            method::ARCHIVE_HASH_BY_HEIGHT => {
                let n = height(&call.params[0]);
                match n {
                    NO_BLOCK => Ok(json!([])),
                    TWO_BLOCKS => Ok(json!([hex(self.hash(n)), hex(self.fork(n))])),
                    n if self.forks.contains(&n) => Ok(json!([hex(self.fork(n))])),
                    n => Ok(json!([hex(self.hash(n))])),
                }
            }
            method::ARCHIVE_FINALIZED_HEIGHT => {
                Ok(json!(self.finalized.unwrap_or(BlockNumber::MAX)))
            }
            method::ARCHIVE_GENESIS_HASH => Ok(hex(self.hash(0))),
            method::ARCHIVE_HEADER => {
                let (n, fork) = block_of(&bytes_of(&call.params[0]));
                if self.failing.contains(&n) {
                    Err(CallError {
                        code: -32000,
                        message: "cannot build block".to_owned(),
                    })
                } else {
                    let parent = n.checked_sub(1).map(|parent| self.hash(parent));
                    // Another block's header: the fork's for a canonical block, and the other way.
                    let fork = fork != self.wrong_headers.contains(&n);
                    Ok(hex(self.header(n, parent, fork)))
                }
            }
            method::ARCHIVE_BODY => Ok(json!([hex(bytes_of(&call.params[0]))])),
            method::ARCHIVE_CALL => match call.params[1].as_str().expect("function") {
                "Metadata_metadata_versions" => success(vec![14u32, 15, u32::MAX].encode()),
                "Metadata_metadata_at_version" => {
                    let n = self.height_of(&bytes_of(&call.params[0]));
                    success(Some(self.state_metadata(n).to_vec()).encode())
                }
                function => success(function.as_bytes()),
            },
            method::CHAIN_SPEC_PROPERTIES => Ok(json!({ "genesis_state": "0xabcd" })),
            _ => Ok(Value::Null),
        }
    }

    pub(crate) fn storage(&self, params: &[Value]) -> Vec<Value> {
        let block = bytes_of(&params[0]);
        self.storage_reads
            .lock()
            .push(ByteArray(block.clone().try_into().expect("32-byte hash")));
        let n = self.height_of(&block);
        let system_parameters = self.system_parameters.get(n as usize).copied().unwrap_or(1);

        params[1]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|item| {
                let key = bytes_of(&item["key"]);
                let is = |item: StorageItem| key == item.key;

                if is(SYSTEM_EVENTS) {
                    Some(json!({ "event": "storage", "key": item["key"], "value": hex(&block) }))
                } else if is(STATE_KEY) {
                    Some(json!({ "event": "storage", "key": item["key"], "value": hex(block.encode()) }))
                } else if is(AURA_AUTHORITIES) || is(BABE_AUTHORITIES) {
                    let authority = self.authority_set(n, &block);
                    if item["type"] == "hash" {
                        Some(json!({ "event": "storage", "key": item["key"], "hash": hex(authority) }))
                    } else {
                        self.authority_set_reads.lock().push(n);
                        let authorities = vec![authority].encode();
                        Some(json!({ "event": "storage", "key": item["key"], "value": hex(authorities) }))
                    }
                } else if (is(D_PARAMETER) || is(TERMS_AND_CONDITIONS)) && system_parameters == 0 {
                    None
                } else if is(D_PARAMETER) {
                    let d_parameter = (u16::from(system_parameters), u16::from(system_parameters));
                    Some(json!({ "event": "storage", "key": item["key"], "value": hex(d_parameter.encode()) }))
                } else if is(TERMS_AND_CONDITIONS) {
                    if item["type"] == "hash" {
                        let value_hash = [system_parameters; 32];
                        Some(json!({ "event": "storage", "key": item["key"], "hash": hex(value_hash) }))
                    } else {
                        self.terms_and_conditions_reads.lock().push(n);
                        let terms = ([system_parameters; 32], b"https://example.com".to_vec());
                        Some(json!({ "event": "storage", "key": item["key"], "value": hex(terms.encode()) }))
                    }
                } else if is(CNIGHT_MAPPINGS[1]) {
                    let mut key = key.clone();
                    key.push(7);
                    Some(json!({ "event": "storage", "key": hex(key), "value": "0x05" }))
                } else {
                    None
                }
            })
            .chain([json!({ "event": "storageDone" })])
            .collect()
    }

    /// The chain, its blocks hashed, and a node answering from it.
    pub(crate) fn node(self) -> (Arc<Self>, FakeNode) {
        self.hash_blocks();
        let chain = Arc::new(self);
        let node = FakeNode::new({
            let chain = chain.clone();
            move |call| chain.respond(call)
        })
        .with_subscribe({
            let chain = chain.clone();
            move |method, params| (method == method::ARCHIVE_STORAGE).then(|| chain.storage(params))
        });

        (chain, node)
    }

    /// The block hashes of every call of the given runtime function.
    pub(crate) fn calls_of(&self, function: &str) -> Vec<BlockHash> {
        self.calls
            .lock()
            .iter()
            .filter(|call| call.method == method::ARCHIVE_CALL && call.params[1] == function)
            .map(|call| ByteArray(bytes_of(&call.params[0]).try_into().unwrap()))
            .collect()
    }

    /// The number of `archive_v1_header` calls.
    pub(crate) fn header_calls(&self) -> usize {
        self.calls
            .lock()
            .iter()
            .filter(|call| call.method == method::ARCHIVE_HEADER)
            .count()
    }
}

pub(crate) fn config(chunk_size: usize, chunks_ahead: usize) -> Config {
    Config {
        chunk_size: size(chunk_size),
        chunks_ahead: size(chunks_ahead),
        rpc_batch_size: size(64),
        rpc_batches_in_flight: size(4),
        recovery_timeout: Duration::from_secs(5),
        reconnect_policy: ReconnectPolicy {
            max_delay: Duration::from_millis(10),
            max_attempts: 3,
        },
    }
}

/// `chainHead_v1_follow` events: initialized at `tip`, then finalized one block at a time up
/// to `last`.
pub(crate) fn follow(tip: BlockNumber, last: BlockNumber) -> Vec<Value> {
    std::iter::once(json!({ "event": "initialized", "finalizedBlockHashes": [hex(hash(tip))] }))
        .chain((tip + 1..=last).map(|n| {
            json!({ "event": "finalized", "finalizedBlockHashes": [hex(hash(n))], "prunedBlockHashes": [] })
        }))
        .collect()
}

/// The height of the block with the given hash, which must have been hashed, and whether it is a
/// fork block.
fn block_of(hash: &[u8]) -> (BlockNumber, bool) {
    let hash = ByteArray(hash.try_into().expect("32-byte hash"));
    *HEIGHTS.lock().get(&hash).expect("a hashed block")
}

/// The fork block at height `n` of a chain with default settings.
pub(crate) fn fork(n: BlockNumber) -> BlockHash {
    DEFAULT_CHAIN.fork(n)
}

/// The canonical block at height `n` of a chain with default settings.
pub(crate) fn hash(n: BlockNumber) -> BlockHash {
    DEFAULT_CHAIN.hash(n)
}

pub(crate) fn hashes(heights: std::ops::RangeInclusive<BlockNumber>) -> Vec<BlockHash> {
    DEFAULT_CHAIN.hashes(heights)
}

/// The height of a block of a chain with default settings.
pub(crate) fn height_of(hash: &[u8]) -> BlockNumber {
    DEFAULT_CHAIN.height_of(hash)
}

pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> Value {
    const_hex::encode_prefixed(bytes).into()
}

fn node_metadata(node_version: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.node")
        .join(node_version)
        .join("metadata.scale");
    fs::read(path).expect("node metadata can be read")
}

pub(crate) fn node_rpc(
    node: Arc<FakeNode>,
    batch_size: usize,
    in_flight: usize,
) -> NodeRpc<Arc<FakeNode>> {
    NodeRpc::new(
        node,
        size(batch_size),
        size(in_flight),
        config(1, 1).reconnect_policy,
    )
}

fn size(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

pub(crate) fn start(height: BlockNumber) -> Option<BlockRef> {
    Some(BlockRef {
        hash: hash(height),
        height: height.into(),
    })
}

fn success(bytes: impl AsRef<[u8]>) -> CallResult {
    Ok(json!({ "success": true, "value": hex(bytes) }))
}

/// The height parameter of an `archive_v1_hashByHeight` call.
fn height(param: &Value) -> BlockNumber {
    let height = param.as_u64().expect("height");
    BlockNumber::try_from(height).expect("height is a block number")
}
