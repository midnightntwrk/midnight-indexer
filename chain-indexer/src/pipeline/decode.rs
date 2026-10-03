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

//! The decode stage: [source::Block]s into [node::Block]s, on a dedicated CPU pool.

use crate::{
    domain::{
        BlockRef,
        extrinsic::{EventIndex, Phase},
        node,
    },
    infra::subxt_node::{
        ConsensusEngine, SubxtNodeError, author_from_digest_logs, authoring_digest,
        header::SubstrateHeaderExt, runtimes,
    },
    pipeline::{
        metric::{self, Timer},
        source::{self, AUTHORITY_SET_ITEMS, Parent, storage_key},
    },
};
use futures::{Stream, StreamExt, TryStreamExt, executor::block_on, stream};
use indexer_common::domain::{
    BlockAuthor, BlockHash, ByteArray, ByteVec, NodeVersion, ProtocolVersion, ProtocolVersionError,
};
use parity_scale_codec::Decode;
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder, prelude::*};
use std::{num::NonZeroUsize, sync::Arc};
use subxt::{
    ArcMetadata, Metadata, OfflineClient, SubstrateConfig,
    config::substrate::{SpecVersionForRange, SubstrateHeader},
    utils::H256,
};
use thiserror::Error;
use tokio::sync::oneshot;

/// Error of the decode stage.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Source(#[from] source::Error),

    #[error("cannot decode block {hash} at height {height}")]
    Decode {
        hash: BlockHash,
        height: u64,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("block {0} has no protocol version header")]
    MissingProtocolVersion(BlockHash),

    #[error("unsupported protocol version in block {0}")]
    ProtocolVersion(BlockHash, #[source] ProtocolVersionError),

    #[error(
        "block {hash} is authored by {engine}, but the metadata of its runtime {spec_version} has \
         no {pallet}.{entry} storage"
    )]
    MissingAuthoritySet {
        hash: BlockHash,
        engine: &'static str,
        spec_version: u32,
        pallet: &'static str,
        entry: &'static str,
    },

    #[error("the decode pool is gone")]
    PoolGone,
}

/// A dedicated pool of threads for CPU-bound pipeline work.
pub struct CpuPool(ThreadPool);

impl CpuPool {
    pub fn new(threads: NonZeroUsize) -> Result<Self, ThreadPoolBuildError> {
        ThreadPoolBuilder::new()
            .num_threads(threads.get())
            .thread_name(|n| format!("decode-{n}"))
            .build()
            .map(Self)
    }

    pub fn threads(&self) -> usize {
        self.0.current_num_threads()
    }
}

/// The number of chunks decoding at once: two, so that threads freed by a chunk's last blocks pick
/// up the next chunk, and more only if one chunk has fewer blocks than the pool has threads.
pub fn chunks_in_decode(threads: usize, chunk_size: usize) -> usize {
    2.max(threads.div_ceil(chunk_size) + 1)
}

/// The decode stage: each chunk is one job on the pool, its blocks decoded in parallel; blocks come
/// out in height order.
pub fn decode<S>(
    chunks: S,
    pool: Arc<CpuPool>,
    chunk_size: NonZeroUsize,
) -> impl Stream<Item = Result<node::Block, Error>>
where
    S: Stream<Item = Result<source::Chunk, source::Error>>,
{
    let in_decode = chunks_in_decode(pool.threads(), chunk_size.get());

    chunks
        .map(move |chunk| {
            let pool = pool.clone();
            async move {
                let chunk = chunk?;
                let (blocks_tx, blocks_rx) = oneshot::channel();
                pool.0.spawn(move || {
                    let _timer = Timer::start(metric::DECODE_CHUNK_DURATION);
                    let blocks = chunk
                        .into_par_iter()
                        .map(|block| {
                            let _timer = Timer::start(metric::DECODE_BLOCK_DURATION);
                            node::Block::try_from(block)
                        })
                        .collect::<Result<Vec<_>, _>>();
                    let _ = blocks_tx.send(blocks);
                });
                blocks_rx.await.map_err(|_| Error::PoolGone)?
            }
        })
        .buffered(in_decode)
        .map_ok(|blocks| stream::iter(blocks).map(Ok))
        .try_flatten()
}

impl TryFrom<source::Block> for node::Block {
    type Error = Error;

    fn try_from(block: source::Block) -> Result<Self, Self::Error> {
        match block {
            source::Block::Genesis {
                hash,
                header,
                state_key,
                system_parameters,
                metadata,
                ledger_state,
                cnight_mappings,
                extrinsics,
                events,
            } => {
                let decoder = Decoder::new(hash, 0, &header, metadata)?;
                let details = decoder.details(
                    extrinsics.into_iter().map(Into::into).collect(),
                    events.into(),
                )?;
                let mut dust_registration_events = details.dust_registration_events;
                let cnight_mappings = cnight_mappings
                    .into_iter()
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect::<Vec<_>>();
                let genesis_registrations =
                    decoder.wrap(runtimes::decode_genesis_cnight_registrations(
                        decoder.node_version,
                        &decoder.client()?,
                        &cnight_mappings,
                    ))?;
                // Registrations read from storage are part of the genesis state, which is set
                // before any extrinsic; their index is their position in the read.
                dust_registration_events.extend(genesis_registrations.into_iter().enumerate().map(
                    |(position, event)| (Phase::Initialization, position as EventIndex, event),
                ));
                let (d_parameter, terms_and_conditions) =
                    decoder.system_parameters(Some(system_parameters))?;

                Ok(node::Block {
                    hash,
                    height: 0,
                    protocol_version: decoder.protocol_version,
                    parent_hash: ByteArray(decoder.header.parent_hash.0),
                    author: None,
                    timestamp: details.timestamp.unwrap_or(0),
                    state_key: decoder.state_key(&state_key)?,
                    transactions: details.transactions,
                    dust_registration_events,
                    bridge_events: details.bridge_events,
                    d_parameter,
                    terms_and_conditions,
                    genesis_ledger_state: Some(ledger_state),
                })
            }

            source::Block::Block {
                hash,
                height,
                header,
                state_key,
                system_parameters,
                metadata,
                parent,
                authority_set,
                extrinsics,
                events,
            } => {
                let decoder = Decoder::new(hash, height, &header, metadata)?;
                let details = decoder.details(
                    extrinsics.into_iter().map(Into::into).collect(),
                    events.into(),
                )?;
                let (d_parameter, terms_and_conditions) =
                    decoder.system_parameters(system_parameters)?;

                Ok(node::Block {
                    hash,
                    height,
                    protocol_version: decoder.protocol_version,
                    parent_hash: parent.hash,
                    author: decoder.author(&parent, &authority_set)?,
                    timestamp: details.timestamp.unwrap_or(0),
                    state_key: decoder.state_key(&state_key)?,
                    transactions: details.transactions,
                    dust_registration_events: details.dust_registration_events,
                    bridge_events: details.bridge_events,
                    d_parameter,
                    terms_and_conditions,
                    genesis_ledger_state: None,
                })
            }
        }
    }
}

/// Decodes one block against the metadata of the runtime that executed it.
struct Decoder {
    hash: BlockHash,
    height: u64,
    header: SubstrateHeader<H256>,
    protocol_version: ProtocolVersion,
    node_version: NodeVersion,
    metadata: ArcMetadata,
}

impl Decoder {
    fn new(
        hash: BlockHash,
        height: u64,
        header: &[u8],
        metadata: ArcMetadata,
    ) -> Result<Self, Error> {
        let header =
            SubstrateHeader::<H256>::decode(&mut &*header).map_err(|error| Error::Decode {
                hash,
                height,
                source: error.into(),
            })?;
        let protocol_version = header
            .protocol_version()
            .map_err(|error| Error::ProtocolVersion(hash, error))?
            .ok_or(Error::MissingProtocolVersion(hash))?;

        Ok(Self {
            hash,
            height,
            header,
            protocol_version,
            node_version: protocol_version.node_version(),
            metadata,
        })
    }

    /// An offline client at this block, decoding against its runtime's metadata.
    fn client(&self) -> Result<subxt::client::OfflineClientAtBlock<SubstrateConfig>, Error> {
        let spec_version = u32::from(self.protocol_version);
        let config = SubstrateConfig::builder()
            .set_metadata_for_spec_versions([(spec_version, self.metadata.clone())])
            .set_spec_version_for_block_ranges([SpecVersionForRange {
                block_range: self.height..self.height + 1,
                spec_version,
                transaction_version: 0,
            }])
            .build();

        OfflineClient::new_with_config(config)
            .at_block(self.height)
            .map_err(|error| self.error(error))
    }

    fn details(
        &self,
        extrinsics: Vec<Vec<u8>>,
        events: Vec<u8>,
    ) -> Result<runtimes::BlockDetails, Error> {
        let client = self.client()?;
        let block = BlockRef {
            hash: self.hash,
            height: self.height,
        };
        self.wrap(block_on(runtimes::decode_block_details(
            self.node_version,
            &client,
            block,
            extrinsics,
            events,
        )))
    }

    /// The node's StateKey, from the serialized `Midnight.StateKey` value.
    fn state_key(&self, value: &[u8]) -> Result<ByteVec, Error> {
        let state_key = Vec::<u8>::decode(&mut &*value).map_err(|error| self.error(error))?;
        Ok(state_key.into())
    }

    fn system_parameters(
        &self,
        results: Option<(ByteVec, ByteVec)>,
    ) -> Result<
        (
            Option<crate::domain::DParameter>,
            Option<crate::domain::TermsAndConditions>,
        ),
        Error,
    > {
        let Some((d_parameter, terms_and_conditions)) = results else {
            return Ok((None, None));
        };

        let client = self.client()?;
        let d_parameter = self.wrap(runtimes::decode_d_parameter(
            self.node_version,
            &client,
            &d_parameter,
        ))?;
        let terms_and_conditions = self.wrap(runtimes::decode_terms_and_conditions(
            self.node_version,
            &client,
            &terms_and_conditions,
        ))?;

        Ok((Some(d_parameter), terms_and_conditions))
    }

    /// The author, resolved from the authoring digest against the authority set of its consensus
    /// engine (see [block_authorities]).
    fn author(
        &self,
        parent: &Parent,
        authority_set: &[(ByteVec, ByteVec)],
    ) -> Result<Option<BlockAuthor>, Error> {
        let authorities = block_authorities(
            &self.header,
            self.protocol_version,
            &parent.authority_set,
            authority_set,
            |item| has_storage(&self.metadata, item),
        )
        .map_err(|error| match error {
            AuthoritySetError::Missing {
                engine,
                item: (pallet, entry),
            } => Error::MissingAuthoritySet {
                hash: self.hash,
                engine,
                spec_version: u32::from(self.protocol_version),
                pallet,
                entry,
            },
            AuthoritySetError::Decode(error) => self.error(error),
        })?;
        let Some(authorities) = authorities else {
            return Ok(None);
        };

        self.wrap(author_from_digest_logs(
            &self.header.digest.logs,
            &authorities,
            self.protocol_version,
        ))
    }

    fn wrap<T>(&self, result: Result<T, SubxtNodeError>) -> Result<T, Error> {
        result.map_err(|error| self.error(error))
    }

    fn error(&self, error: impl std::error::Error + Send + Sync + 'static) -> Error {
        Error::Decode {
            hash: self.hash,
            height: self.height,
            source: error.into(),
        }
    }
}

type StorageItem = (&'static str, &'static str);

/// Why a block's authority set is unavailable.
#[derive(Debug)]
enum AuthoritySetError {
    /// The block's runtime has no such storage item for its consensus engine.
    Missing {
        engine: &'static str,
        item: StorageItem,
    },

    Decode(SubxtNodeError),
}

impl From<SubxtNodeError> for AuthoritySetError {
    fn from(error: SubxtNodeError) -> Self {
        Self::Decode(error)
    }
}

/// The authority set that verifies a block's author: that of the consensus engine of its authoring
/// digest (see [authoring_digest]), an Aura block's from its parent's state and a BABE block's from
/// its own, which holds the set of the epoch it belongs to. `None` if the block has no authoring
/// digest. Fails with the engine and storage item if `has_storage` reports that the block's runtime
/// has no such item.
fn block_authorities(
    header: &SubstrateHeader<H256>,
    protocol_version: ProtocolVersion,
    parent_authority_set: &[(ByteVec, ByteVec)],
    authority_set: &[(ByteVec, ByteVec)],
    has_storage: impl Fn(StorageItem) -> bool,
) -> Result<Option<Vec<[u8; 32]>>, AuthoritySetError> {
    use ConsensusEngine::*;

    let (engine, item, authority_set) =
        match authoring_digest(&header.digest.logs, protocol_version) {
            None => return Ok(None),
            Some((Aura, _)) => ("Aura", AUTHORITY_SET_ITEMS[0], parent_authority_set),
            Some((Babe, _)) => ("BABE", AUTHORITY_SET_ITEMS[1], authority_set),
        };

    if !has_storage(item) {
        return Err(AuthoritySetError::Missing { engine, item });
    }

    let key = storage_key(item);
    let value = authority_set
        .iter()
        .find(|(stored_key, _)| **stored_key == key)
        .map(|(_, value)| value);

    let authorities = match (engine, value) {
        (_, None) => vec![],
        ("Aura", Some(value)) => runtimes::decode_authorities(value)?,
        (_, Some(value)) => decode_babe_authorities(value)?,
    };

    Ok(Some(authorities))
}

/// Decode a BABE authority set: SCALE-encoded `(public key, weight)` pairs, fixed by
/// `sp_consensus_babe`.
fn decode_babe_authorities(mut value: &[u8]) -> Result<Vec<[u8; 32]>, SubxtNodeError> {
    let authorities = Vec::<([u8; 32], u64)>::decode(&mut value)?;
    Ok(authorities.into_iter().map(|(key, _)| key).collect())
}

fn has_storage(metadata: &Metadata, (pallet, entry): StorageItem) -> bool {
    metadata
        .pallet_by_name(pallet)
        .and_then(|pallet| pallet.storage())
        .and_then(|storage| storage.entry_by_name(entry))
        .is_some()
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            BlockRef, DustRegistrationEvent,
            node::{self, Node},
        },
        infra::subxt_node::{
            AURA_ENGINE_ID, BABE_ENGINE_ID, Config, SubxtNode,
            rpc::{NodeRpc, ReconnectPolicy, WsTransport},
            runtimes,
        },
        pipeline::{
            decode::{AuthoritySetError, CpuPool, block_authorities, chunks_in_decode, decode},
            source::{self, AUTHORITY_SET_ITEMS, MetadataCache, Parent, resolve, storage_key},
        },
    };
    use futures::{TryStreamExt, stream};
    use indexer_common::domain::{BlockHash, ByteArray, ByteVec, ProtocolVersion};
    use parity_scale_codec::{Decode, Encode};
    use serde_json::{Value, json};
    use std::{
        env, fs,
        num::NonZeroUsize,
        path::{Path, PathBuf},
        pin::pin,
        sync::Arc,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };
    use subxt::{
        Metadata,
        config::substrate::{Digest, DigestItem, SubstrateHeader},
        utils::H256,
    };

    fn fixtures_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/decode")
    }

    fn hex(bytes: impl AsRef<[u8]>) -> Value {
        const_hex::encode_prefixed(bytes).into()
    }

    fn bytes(value: &Value) -> ByteVec {
        const_hex::decode(value.as_str().expect("hex string"))
            .expect("hex")
            .into()
    }

    fn block_hash(value: &Value) -> BlockHash {
        ByteArray(bytes(value).to_vec().try_into().expect("32 bytes"))
    }

    fn pairs(pairs: &[(ByteVec, ByteVec)]) -> Value {
        pairs
            .iter()
            .map(|(key, value)| json!([hex(key), hex(value)]))
            .collect()
    }

    fn pairs_of(value: &Value) -> Vec<(ByteVec, ByteVec)> {
        value
            .as_array()
            .expect("pairs")
            .iter()
            .map(|pair| (bytes(&pair[0]), bytes(&pair[1])))
            .collect()
    }

    /// A [node::Block], every byte field in full.
    fn render(block: &node::Block) -> Value {
        let transactions = block
            .transactions
            .iter()
            .map(|(_, transaction, _)| match transaction {
                runtimes::Transaction::Regular(bytes) => json!({ "regular": hex(bytes) }),
                runtimes::Transaction::System(bytes) => json!({ "system": hex(bytes) }),
            })
            .collect::<Vec<_>>();

        let outcomes = block
            .transactions
            .iter()
            .map(|(phase, _, outcome)| json!([format!("{phase:?}"), format!("{outcome:?}")]))
            .collect::<Vec<_>>();

        let dust_registration_events = block
            .dust_registration_events
            .iter()
            .map(|(_, _, event)| match event {
                DustRegistrationEvent::Registration {
                    cardano_stake_key,
                    dust_address,
                } => json!({ "registration": [hex(cardano_stake_key), hex(dust_address)] }),
                DustRegistrationEvent::Deregistration {
                    cardano_stake_key,
                    dust_address,
                } => json!({ "deregistration": [hex(cardano_stake_key), hex(dust_address)] }),
                DustRegistrationEvent::MappingAdded {
                    cardano_stake_key,
                    dust_address,
                    utxo_id,
                    utxo_index,
                } => json!({
                    "mapping_added": [hex(cardano_stake_key), hex(dust_address), hex(utxo_id), utxo_index]
                }),
                DustRegistrationEvent::MappingRemoved {
                    cardano_stake_key,
                    dust_address,
                    utxo_id,
                    utxo_index,
                } => json!({
                    "mapping_removed": [hex(cardano_stake_key), hex(dust_address), hex(utxo_id), utxo_index]
                }),
            })
            .collect::<Vec<_>>();

        let bridge_events = block
            .bridge_events
            .iter()
            .map(|(_, _, event)| event)
            .collect::<Vec<_>>();

        json!({
            "hash": hex(block.hash),
            "height": block.height,
            "protocol_version": u32::from(block.protocol_version),
            "parent_hash": hex(block.parent_hash),
            "author": block.author.map(hex),
            "timestamp": block.timestamp,
            "state_key": hex(&block.state_key),
            "transactions": transactions,
            "outcomes": outcomes,
            "dust_registration_events": dust_registration_events,
            "bridge_events": serde_json::to_value(&bridge_events).expect("bridge events serialize"),
            "d_parameter": block.d_parameter.as_ref().map(|d_parameter| json!([
                d_parameter.num_permissioned_candidates,
                d_parameter.num_registered_candidates,
            ])),
            "terms_and_conditions": block
                .terms_and_conditions
                .as_ref()
                .map(|terms| json!([hex(terms.hash), terms.url])),
        })
    }

    /// A [source::Block] as fixture JSON; its metadata by hash.
    fn sourced_json(block: &source::Block) -> Value {
        match block {
            source::Block::Genesis {
                hash,
                header,
                state_key,
                system_parameters: (d_parameter, terms_and_conditions),
                metadata,
                ledger_state: _,
                cnight_mappings,
                extrinsics,
                events,
            } => json!({
                "kind": "genesis",
                "extrinsics": extrinsics.iter().map(hex).collect::<Vec<_>>(),
                "events": hex(events),
                "hash": hex(hash),
                "header": hex(header),
                "state_key": hex(state_key),
                "system_parameters": [hex(d_parameter), hex(terms_and_conditions)],
                "metadata_hash": hex(metadata.hasher().hash()),
                "cnight_mappings": pairs(cnight_mappings),
            }),

            source::Block::Block {
                hash,
                height,
                header,
                state_key,
                system_parameters,
                metadata,
                parent,
                authority_set,
                extrinsics,
                events,
            } => json!({
                "kind": "block",
                "hash": hex(hash),
                "height": height,
                "header": hex(header),
                "state_key": hex(state_key),
                "system_parameters": system_parameters
                    .as_ref()
                    .map(|(d_parameter, terms)| json!([hex(d_parameter), hex(terms)])),
                "metadata_hash": hex(metadata.hasher().hash()),
                "parent": {
                    "hash": hex(parent.hash),
                    "authority_set": pairs(&parent.authority_set),
                },
                "authority_set": pairs(authority_set),
                "extrinsics": extrinsics.iter().map(hex).collect::<Vec<_>>(),
                "events": hex(events),
            }),
        }
    }

    /// The metadata with the given hash: from the `.node` directory, else from the fixtures.
    fn metadata_with_hash(hash: &Value) -> Metadata {
        let node_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node");
        let node_metadata = fs::read_dir(&node_dir)
            .expect(".node can be read")
            .filter_map(|entry| fs::read(entry.ok()?.path().join("metadata.scale")).ok());
        let fixture_metadata = fs::read_dir(fixtures_dir().join("metadata"))
            .into_iter()
            .flatten()
            .filter_map(|entry| fs::read(entry.ok()?.path()).ok());

        node_metadata
            .chain(fixture_metadata)
            .map(|bytes| Metadata::decode(&mut &bytes[..]).expect("metadata can be decoded"))
            .find(|metadata| hex(metadata.hasher().hash()) == *hash)
            .unwrap_or_else(|| panic!("no metadata with hash {hash}"))
    }

    fn sourced_of(sourced: &Value) -> source::Block {
        let metadata = Arc::new(metadata_with_hash(&sourced["metadata_hash"]));
        // Fixtures recorded before the StateKey was sourced carry an empty one.
        let state_key = || match &sourced["state_key"] {
            Value::Null => Vec::<u8>::new().encode().into(),
            state_key => bytes(state_key),
        };
        let system_parameters = |value: &Value| {
            value
                .as_array()
                .map(|results| (bytes(&results[0]), bytes(&results[1])))
        };

        match sourced["kind"].as_str() {
            Some("genesis") => source::Block::Genesis {
                hash: block_hash(&sourced["hash"]),
                header: bytes(&sourced["header"]),
                state_key: state_key(),
                system_parameters: system_parameters(&sourced["system_parameters"])
                    .expect("genesis system parameters"),
                metadata,
                ledger_state: vec![0xab].into(),
                cnight_mappings: pairs_of(&sourced["cnight_mappings"]),
                extrinsics: sourced["extrinsics"]
                    .as_array()
                    .expect("extrinsics")
                    .iter()
                    .map(bytes)
                    .collect(),
                events: bytes(&sourced["events"]),
            },

            _ => source::Block::Block {
                hash: block_hash(&sourced["hash"]),
                height: sourced["height"].as_u64().expect("height"),
                header: bytes(&sourced["header"]),
                state_key: state_key(),
                system_parameters: system_parameters(&sourced["system_parameters"]),
                metadata,
                parent: Parent {
                    hash: block_hash(&sourced["parent"]["hash"]),
                    authority_set: pairs_of(&sourced["parent"]["authority_set"]),
                },
                // Fixtures recorded before a block's own authority set was sourced carry none.
                authority_set: match &sourced["authority_set"] {
                    Value::Null => vec![],
                    authority_set => pairs_of(authority_set),
                },
                extrinsics: sourced["extrinsics"]
                    .as_array()
                    .expect("extrinsics")
                    .iter()
                    .map(bytes)
                    .collect(),
                events: bytes(&sourced["events"]),
            },
        }
    }

    fn fixtures() -> Vec<(String, Value)> {
        let mut fixtures = fs::read_dir(fixtures_dir())
            .expect("fixtures can be read")
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                (path.extension()? == "json").then_some(path)
            })
            .map(|path| {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                let fixture =
                    serde_json::from_slice(&fs::read(&path).expect("fixture can be read"))
                        .expect("fixture is JSON");
                (name, fixture)
            })
            .collect::<Vec<_>>();
        fixtures.sort_by(|(a, _), (b, _)| a.cmp(b));
        fixtures
    }

    /// Records decode fixtures: for each `label=height` in `FIXTURE_HEIGHTS`, the block at that
    /// height as the block sourcing pipeline sources it, and the [node::Block] the subxt-based node
    /// adapter makes from the same block. Metadata missing from `.node` is saved alongside.
    #[tokio::test]
    #[ignore = "records fixtures from the node at NODE_URL"]
    async fn record_decode_fixtures() {
        let url = env::var("NODE_URL").expect("NODE_URL");
        let name = env::var("FIXTURE_NAME").expect("FIXTURE_NAME");
        let heights = env::var("FIXTURE_HEIGHTS").expect("FIXTURE_HEIGHTS");

        let transport = WsTransport::new(url.as_str(), Default::default())
            .await
            .expect("node can be reached");
        let rpc = NodeRpc::new(
            transport,
            NonZeroUsize::new(64).unwrap(),
            NonZeroUsize::new(4).unwrap(),
            ReconnectPolicy {
                max_delay: Duration::from_secs(1),
                max_attempts: 3,
            },
        );
        let metadata = MetadataCache::default();
        let mut node = SubxtNode::new(Config {
            url: url.clone(),
            reconnect_max_delay: Duration::from_secs(1),
            reconnect_max_attempts: 3,
            subscription_recovery_timeout: Duration::from_secs(30),
            fetch_concurrency: 1,
        })
        .await
        .expect("node adapter connects");
        let genesis_hash = resolve(&rpc, 0..=0)
            .await
            .expect("genesis resolves")
            .pop()
            .flatten()
            .expect("genesis hash");

        fs::create_dir_all(fixtures_dir().join("metadata")).expect("fixtures dir");

        for label_height in heights.split(',') {
            let (label, height) = label_height.split_once('=').expect("label=height");
            let height = height.trim().parse::<u64>().expect("height");

            let (parent, hash) = if height == 0 {
                (None, genesis_hash)
            } else {
                let mut hashes = resolve(&rpc, height - 1..=height)
                    .await
                    .expect("hashes resolve")
                    .into_iter();
                let parent = hashes.next().flatten().expect("parent hash");
                (Some(parent), hashes.next().flatten().expect("hash"))
            };

            let sourced = source::source(&rpc, &metadata, height, &[hash], parent, true)
                .await
                .expect("block is sourced")
                .pop()
                .expect("one block");
            let made = {
                let after = parent.map(|parent| BlockRef {
                    hash: parent,
                    height: height - 1,
                });
                let blocks = node.finalized_blocks(after);
                let mut blocks = pin!(blocks);
                blocks
                    .try_next()
                    .await
                    .expect("node adapter makes block")
                    .expect("one block")
            };
            assert_eq!(made.hash, hash);

            let sourced_metadata = match &sourced {
                source::Block::Genesis { metadata, .. } | source::Block::Block { metadata, .. } => {
                    metadata.clone()
                }
            };
            let metadata_hash = hex(sourced_metadata.hasher().hash());
            if std::panic::catch_unwind(|| metadata_with_hash(&metadata_hash)).is_err() {
                // Not in `.node`: keep the node's metadata with the fixtures.
                let bytes = fetch_metadata_bytes(&rpc, hash).await;
                let file = format!("{}.scale", metadata_hash.as_str().unwrap());
                fs::write(fixtures_dir().join("metadata").join(file), bytes)
                    .expect("metadata can be written");
            }

            let recorded_at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("time after epoch")
                .as_secs();
            let fixture = json!({
                "provenance": {
                    "node_url": url,
                    "genesis_hash": hex(genesis_hash),
                    "height": height,
                    "recorded_at": recorded_at,
                },
                "sourced": sourced_json(&sourced),
                "made": render(&made),
            });
            let path = fixtures_dir().join(format!("{name}-{label}.json"));
            fs::write(&path, serde_json::to_string_pretty(&fixture).unwrap())
                .expect("fixture can be written");
            println!("recorded {}", path.display());
        }
    }

    /// The SCALE-encoded `RuntimeMetadataPrefixed` the node serves at the given block.
    async fn fetch_metadata_bytes(rpc: &NodeRpc<WsTransport>, at: BlockHash) -> Vec<u8> {
        use crate::infra::subxt_node::rpc::Batch;

        let mut batch = Batch::default();
        batch.call(at, "Metadata_metadata_at_version", &15u32.encode());
        let result = rpc
            .batch(batch)
            .await
            .expect("metadata call")
            .pop()
            .unwrap();
        let value = result.expect("metadata call succeeds")["value"]
            .as_str()
            .expect("value")
            .to_owned();
        let bytes = const_hex::decode(value).expect("hex");
        Option::<Vec<u8>>::decode(&mut &bytes[..])
            .expect("optional metadata")
            .expect("metadata v15")
    }

    #[test]
    fn test_decode_round_trip() {
        let fixtures = fixtures();
        assert!(!fixtures.is_empty(), "decode fixtures are present");

        for (name, fixture) in fixtures {
            let decoded = node::Block::try_from(sourced_of(&fixture["sourced"]))
                .unwrap_or_else(|error| panic!("{name}: cannot decode: {error:?}"));
            let decoded = render(&decoded);
            let made = &fixture["made"];

            for (field, expected) in made.as_object().expect("made fields") {
                // Fixtures recorded before #1724 hold the state roots the StateKey replaced.
                if field == "zswap_merkle_tree_root" || field == "ledger_state_root" {
                    continue;
                }
                assert_eq!(decoded[field], *expected, "{name}: {field}");
            }
        }
    }

    fn fixture_block(name: &str) -> source::Block {
        let (_, fixture) = fixtures()
            .into_iter()
            .find(|(fixture, _)| fixture == name)
            .unwrap_or_else(|| panic!("fixture {name}"));
        sourced_of(&fixture["sourced"])
    }

    /// The block with its header's `MNSV` stamp replaced.
    fn restamped(block: source::Block, spec_version: u32) -> source::Block {
        let source::Block::Block {
            hash,
            height,
            header,
            state_key,
            system_parameters,
            metadata,
            parent,
            authority_set,
            extrinsics,
            events,
        } = block
        else {
            panic!("not genesis");
        };
        let mut decoded = SubstrateHeader::<H256>::decode(&mut &header[..]).unwrap();
        for log in decoded.digest.logs.iter_mut() {
            if let DigestItem::Consensus(engine, data) = log
                && engine == b"MNSV"
            {
                *data = spec_version.encode();
            }
        }

        source::Block::Block {
            hash,
            height,
            header: decoded.encode().into(),
            state_key,
            system_parameters,
            metadata,
            parent,
            authority_set,
            extrinsics,
            events,
        }
    }

    #[test]
    fn test_unseen_runtime() {
        // A 2.1 spec version without a `.node` entry decodes with the metadata the block carries.
        let block = restamped(fixture_block("devnet-2.1"), 2_001_001);
        let decoded = node::Block::try_from(block).expect("in-range spec version decodes");
        assert_eq!(
            decoded.protocol_version,
            ProtocolVersion::try_from(2_001_001_u32).unwrap()
        );

        let block = restamped(fixture_block("devnet-2.1"), 2_002_000);
        assert!(matches!(
            node::Block::try_from(block),
            Err(super::Error::ProtocolVersion(..))
        ));
    }

    fn header_with(logs: Vec<DigestItem>) -> SubstrateHeader<H256> {
        SubstrateHeader {
            parent_hash: H256::zero(),
            number: 1,
            state_root: H256::zero(),
            extrinsics_root: H256::zero(),
            digest: Digest { logs },
        }
    }

    fn babe_pre_digest(authority_index: u32) -> DigestItem {
        let mut pre_digest = vec![2];
        pre_digest.extend(authority_index.encode());
        DigestItem::PreRuntime(BABE_ENGINE_ID, pre_digest)
    }

    fn aura_pre_digest() -> DigestItem {
        DigestItem::PreRuntime(AURA_ENGINE_ID, 4u64.encode())
    }

    /// A parent's authority set: Aura's `[1; 32], [2; 32]`, BABE's `[3; 32], [4; 32]`.
    fn parent_authority_set() -> Vec<(ByteVec, ByteVec)> {
        authority_set(vec![[1u8; 32], [2; 32]], vec![[3u8; 32], [4; 32]])
    }

    /// A block's own authority set: Aura's `[5; 32]`, BABE's `[6; 32], [7; 32]`.
    fn own_authority_set() -> Vec<(ByteVec, ByteVec)> {
        authority_set(vec![[5u8; 32]], vec![[6u8; 32], [7; 32]])
    }

    fn authority_set(aura: Vec<[u8; 32]>, babe: Vec<[u8; 32]>) -> Vec<(ByteVec, ByteVec)> {
        let babe = babe.into_iter().map(|key| (key, 1u64)).collect::<Vec<_>>();
        vec![
            (
                storage_key(AUTHORITY_SET_ITEMS[0]).to_vec().into(),
                aura.encode().into(),
            ),
            (
                storage_key(AUTHORITY_SET_ITEMS[1]).to_vec().into(),
                babe.encode().into(),
            ),
        ]
    }

    /// A protocol version before BABE digests are trusted, and one from then on.
    fn protocol_versions() -> (ProtocolVersion, ProtocolVersion) {
        (
            ProtocolVersion::try_from(2_001_000_u32).unwrap(),
            ProtocolVersion::try_from(3_000_000_u32).unwrap(),
        )
    }

    fn authorities(
        logs: Vec<DigestItem>,
        protocol_version: ProtocolVersion,
    ) -> Option<Vec<[u8; 32]>> {
        block_authorities(
            &header_with(logs),
            protocol_version,
            &parent_authority_set(),
            &own_authority_set(),
            |_| true,
        )
        .expect("authority set")
    }

    #[test]
    fn test_authorities_by_engine() {
        let (aura_only, babe_trusted) = protocol_versions();

        // Aura: the parent's set.
        let aura = vec![aura_pre_digest()];
        assert_eq!(
            authorities(aura.clone(), aura_only),
            Some(vec![[1; 32], [2; 32]])
        );
        assert_eq!(
            authorities(aura, babe_trusted),
            Some(vec![[1; 32], [2; 32]])
        );

        // BABE: the block's own set, once BABE digests are trusted; before that no author.
        let babe = vec![babe_pre_digest(1)];
        assert_eq!(
            authorities(babe.clone(), babe_trusted),
            Some(vec![[6; 32], [7; 32]])
        );
        assert_eq!(authorities(babe, aura_only), None);

        // The first authoring digest decides, without falling back.
        let mixed = vec![babe_pre_digest(1), aura_pre_digest()];
        assert_eq!(
            authorities(mixed.clone(), babe_trusted),
            Some(vec![[6; 32], [7; 32]])
        );
        assert_eq!(authorities(mixed, aura_only), Some(vec![[1; 32], [2; 32]]));

        assert_eq!(authorities(vec![], babe_trusted), None);
    }

    #[test]
    fn test_authority_set_guard() {
        let (_, babe_trusted) = protocol_versions();

        // A runtime without the digest engine's authority set storage fails, naming it.
        let babe = header_with(vec![babe_pre_digest(1)]);
        let error = block_authorities(
            &babe,
            babe_trusted,
            &parent_authority_set(),
            &own_authority_set(),
            |(pallet, _)| pallet != "Babe",
        )
        .expect_err("no BABE storage");
        assert!(matches!(
            error,
            AuthoritySetError::Missing {
                engine: "BABE",
                item: ("Babe", "Authorities")
            }
        ));

        // A present but empty set gives no author.
        let aura = header_with(vec![aura_pre_digest()]);
        let authorities =
            block_authorities(&aura, babe_trusted, &[], &[], |_| true).expect("authority set");
        assert_eq!(authorities, Some(vec![]));
    }

    #[test]
    fn test_chunks_in_decode() {
        assert_eq!(chunks_in_decode(15, 512), 2);
        assert_eq!(chunks_in_decode(15, 120), 2);
        assert_eq!(chunks_in_decode(32, 16), 3);
        assert_eq!(chunks_in_decode(32, 8), 5);
    }

    #[tokio::test]
    async fn test_decode_in_height_order() {
        let blocks = fixtures()
            .into_iter()
            .filter(|(name, _)| name.starts_with("devnet-"))
            .map(|(_, fixture)| fixture)
            .collect::<Vec<_>>();
        let expected = blocks
            .iter()
            .map(|fixture| fixture["made"]["hash"].clone())
            .collect::<Vec<_>>();
        let chunks = blocks
            .iter()
            .map(|fixture| Ok(vec![sourced_of(&fixture["sourced"])]))
            .collect::<Vec<_>>();

        let pool = Arc::new(CpuPool::new(NonZeroUsize::new(2).unwrap()).unwrap());
        let decoded = decode(stream::iter(chunks), pool, NonZeroUsize::new(1).unwrap())
            .map_ok(|block| hex(block.hash))
            .try_collect::<Vec<_>>()
            .await
            .expect("blocks decode");

        assert_eq!(decoded, expected);
    }
}
