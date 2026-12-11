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

//! The decode stage: [sourcing::Block]s into [node::Block]s, on a dedicated CPU pool.

use crate::{
    domain::{
        BlockRef, DParameter, TermsAndConditions,
        extrinsic::{Applied, EventIndex, Phase},
        node,
    },
    infra::subxt_node::{
        ConsensusEngine, SubxtNodeError, author_from_digest_logs, authoring_digest, runtimes,
    },
    pipeline::{
        metric::{self, Timer},
        sourcing::{
            self, Runtime,
            storage::{AURA_AUTHORITIES, BABE_AUTHORITIES, StorageItem},
        },
    },
};
use deserialize::{Deserialized, deserialize};
use futures::{Stream, StreamExt, TryStreamExt, executor::block_on, stream};
use indexer_common::domain::{
    BlockAuthor, BlockHash, BlockNumber, ByteArray, ByteVec, NodeVersion, ProtocolVersion, ledger,
};
use indexer_common::telemetry::component;
use parity_scale_codec::{Decode, DecodeAll};
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder, prelude::*};
use std::{
    num::NonZeroUsize,
    panic::{self, AssertUnwindSafe},
    sync::Arc,
};
use subxt::{
    Metadata, SubstrateConfig, client::OfflineClientAtBlock, config::substrate::SubstrateHeader,
    utils::H256,
};
use thiserror::Error;
use tokio::sync::oneshot;

mod deserialize;
#[cfg(test)]
mod tests;

/// A block's transactions in execution order, each with its phase and how it was applied or why it
/// failed.
type Transactions<T> = Vec<(Phase, T, Result<Applied, String>)>;

/// Error of the decode stage.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Source(#[from] sourcing::Error),
    #[error("cannot decode block {hash} at height {height}")]
    Decode {
        hash: BlockHash,
        height: BlockNumber,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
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
    #[error("cannot deserialize the transaction in {phase:?} of block {hash} at height {height}")]
    Transaction {
        hash: BlockHash,
        height: BlockNumber,
        phase: Phase,
        #[source]
        source: ledger::Error,
    },
}

/// The `thread_stack_size` of config.yaml, for a pool built without the configuration.
#[doc(hidden)]
pub const TEST_STACK_SIZE: usize = 24 * 1024 * 1024;

/// A dedicated pool of threads for CPU-bound pipeline work.
pub struct CpuPool(ThreadPool);

impl CpuPool {
    /// A pool of `threads` threads, each with a stack of `stack_size` bytes: ledger deserialization
    /// recurses deeply, so as much as the async runtime's threads have.
    pub fn new(threads: NonZeroUsize, stack_size: usize) -> Result<Self, ThreadPoolBuildError> {
        ThreadPoolBuilder::new()
            .num_threads(threads.get())
            .stack_size(stack_size)
            .thread_name(|n| format!("decode-{n}"))
            .build()
            .map(Self)
    }

    pub fn threads(&self) -> usize {
        self.0.current_num_threads()
    }

    /// Run the job on the pool and return its result; a panic in the job is raised in the caller,
    /// as if the job had run there, rather than aborting the process as rayon does.
    pub async fn run<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> T {
        let (result_tx, result_rx) = oneshot::channel();
        let component = component::current();
        self.0.spawn(move || {
            // A pool thread does not inherit the caller's component, so the job's logs would lose it.
            let job = || component::with_blocking(component, job);
            let _ = result_tx.send(panic::catch_unwind(AssertUnwindSafe(job)));
        });

        match result_rx.await.expect("a job on the pool sends its result") {
            Ok(result) => result,
            Err(panic) => panic::resume_unwind(panic),
        }
    }
}

/// The number of chunks decoding at once: two, so that threads freed by a chunk's last blocks pick
/// up the next chunk, and more only if one chunk has fewer blocks than the pool has threads.
fn chunks_in_decode(threads: usize, chunk_size: usize) -> usize {
    2.max(threads.div_ceil(chunk_size) + 1)
}

/// The decode stage: each chunk is one job on the pool, its blocks decoded in parallel; blocks come
/// out in height order. Dropping the stream stops pulling chunks, but jobs already on the pool, at
/// most the chunks decoding at once, finish and their blocks are discarded.
pub fn decode<S: Stream<Item = Result<sourcing::Chunk, sourcing::Error>>>(
    chunks: S,
    pool: Arc<CpuPool>,
    chunk_size: NonZeroUsize,
) -> impl Stream<Item = Result<node::Block, Error>> {
    let in_decode = chunks_in_decode(pool.threads(), chunk_size.get());

    chunks
        .map(move |chunk| {
            let pool = pool.clone();
            async move {
                let chunk = chunk?;
                pool.run(move || {
                    let _timer = Timer::start(metric::DECODE_CHUNK_DURATION);
                    chunk
                        .into_par_iter()
                        .map(|block| {
                            let _timer = Timer::start(metric::DECODE_BLOCK_DURATION);
                            node::Block::try_from(block)
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .await
            }
        })
        .buffered(in_decode)
        .map_ok(|blocks| stream::iter(blocks).map(Ok))
        .try_flatten()
}

impl TryFrom<sourcing::Block> for node::Block {
    type Error = Error;

    fn try_from(block: sourcing::Block) -> Result<Self, Self::Error> {
        use sourcing::Block::*;

        match block {
            Genesis {
                hash,
                header: (header, protocol_version),
                state_key,
                d_parameter,
                terms_and_conditions,
                runtime,
                ledger_state,
                cnight_mappings,
                extrinsics,
                events,
            } => {
                let decoder = Decoder::new(hash, 0, header, protocol_version, runtime)?;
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
                        &decoder.client,
                        &cnight_mappings,
                    ))?;
                // Registrations read from storage are part of the genesis state, which is set
                // before any extrinsic; their index is their position in the read.
                dust_registration_events.extend(genesis_registrations.into_iter().enumerate().map(
                    |(position, event)| (Phase::Initialization, position as EventIndex, event),
                ));
                let (d_parameter, terms_and_conditions) =
                    decoder.system_parameters(&d_parameter, terms_and_conditions.as_ref())?;

                Ok(node::Block {
                    hash,
                    height: 0,
                    protocol_version: decoder.protocol_version,
                    parent_hash: ByteArray(decoder.header.parent_hash.0),
                    author: None,
                    timestamp: details.timestamp.unwrap_or(0),
                    event_count: details.event_count,
                    state_key: decoder.state_key(&state_key)?,
                    transactions: decoder.transactions(details.transactions)?,
                    dust_registration_events,
                    bridge_events: details.bridge_events,
                    d_parameter,
                    terms_and_conditions,
                    genesis_ledger_state: Some(ledger_state),
                })
            }
            Block {
                hash,
                height,
                header: (header, protocol_version),
                state_key,
                d_parameter,
                terms_and_conditions,
                runtime,
                parent,
                authority_set,
                extrinsics,
                events,
            } => {
                let decoder = Decoder::new(hash, height, header, protocol_version, runtime)?;
                let details = decoder.details(
                    extrinsics.into_iter().map(Into::into).collect(),
                    events.into(),
                )?;
                let (d_parameter, terms_and_conditions) =
                    decoder.system_parameters(&d_parameter, terms_and_conditions.as_ref())?;

                Ok(node::Block {
                    hash,
                    height: height.into(),
                    protocol_version: decoder.protocol_version,
                    parent_hash: parent,
                    author: decoder.author(&authority_set)?,
                    timestamp: details.timestamp.unwrap_or(0),
                    event_count: details.event_count,
                    state_key: decoder.state_key(&state_key)?,
                    transactions: decoder.transactions(details.transactions)?,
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
    height: BlockNumber,
    header: SubstrateHeader<H256>,
    protocol_version: ProtocolVersion,
    node_version: NodeVersion,
    metadata: Arc<Metadata>,
    /// An offline client at this block, decoding against its runtime's metadata.
    client: OfflineClientAtBlock<SubstrateConfig>,
}

impl Decoder {
    /// The block's transactions with their hashes, and for regular transactions their identifiers
    /// and contract actions, deserialized on the calling thread.
    fn transactions(
        &self,
        transactions: Transactions<runtimes::Transaction>,
    ) -> Result<Transactions<node::Transaction>, Error> {
        let protocol_version = self.protocol_version;
        transactions
            .into_iter()
            .map(|(phase, transaction, outcome)| {
                let hash = transaction.hash(protocol_version.ledger_version());
                let transaction = match transaction {
                    runtimes::Transaction::Regular(raw) => {
                        let Deserialized {
                            identifiers,
                            contract_actions,
                        } = deserialize(&raw, protocol_version.ledger_version()).map_err(
                            |source| Error::Transaction {
                                hash: self.hash,
                                height: self.height,
                                phase,
                                source,
                            },
                        )?;
                        node::Transaction::Regular(node::RegularTransaction {
                            hash,
                            protocol_version,
                            raw,
                            identifiers,
                            contract_actions,
                        })
                    }
                    runtimes::Transaction::System(raw) => {
                        node::Transaction::System(node::SystemTransaction {
                            hash,
                            protocol_version,
                            raw,
                        })
                    }
                };
                Ok((phase, transaction, outcome))
            })
            .collect()
    }

    fn new(
        hash: BlockHash,
        height: BlockNumber,
        header: SubstrateHeader<H256>,
        protocol_version: ProtocolVersion,
        Runtime { metadata, client }: Runtime,
    ) -> Result<Self, Error> {
        let client = client
            .at_block(u64::from(height))
            .map_err(|error| Error::Decode {
                hash,
                height,
                source: error.into(),
            })?;

        Ok(Self {
            hash,
            height,
            header,
            protocol_version,
            node_version: protocol_version.node_version(),
            metadata,
            client,
        })
    }

    fn details(
        &self,
        extrinsics: Vec<Vec<u8>>,
        events: Vec<u8>,
    ) -> Result<runtimes::BlockDetails, Error> {
        let block = BlockRef {
            hash: self.hash,
            height: self.height.into(),
        };
        self.wrap(block_on(runtimes::decode_block_details(
            self.protocol_version,
            &self.client,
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

    /// The D-Parameter and the terms and conditions, from their serialized storage values, laid
    /// out the same in every runtime.
    fn system_parameters(
        &self,
        d_parameter: &[u8],
        terms_and_conditions: Option<&ByteVec>,
    ) -> Result<(Option<DParameter>, Option<TermsAndConditions>), Error> {
        let d_parameter = decode_d_parameter(d_parameter).map_err(|error| self.error(error))?;
        let terms_and_conditions = terms_and_conditions
            .map(|value| decode_terms_and_conditions(value))
            .transpose()
            .map_err(|error| self.error(error))?;

        Ok((Some(d_parameter), terms_and_conditions))
    }

    /// The author, resolved from the authoring digest against the authority set of its consensus
    /// engine (see [block_authorities]).
    fn author(&self, authority_set: &[(ByteVec, ByteVec)]) -> Result<Option<BlockAuthor>, Error> {
        let authorities = block_authorities(
            &self.header,
            self.protocol_version,
            authority_set,
            &self.metadata,
        )
        .map_err(|error| {
            use AuthoritySetError::*;
            match error {
                Missing {
                    engine,
                    item: StorageItem { pallet, entry, .. },
                } => Error::MissingAuthoritySet {
                    hash: self.hash,
                    engine: engine.into(),
                    spec_version: u32::from(self.protocol_version),
                    pallet,
                    entry,
                },
                Decode(error) => self.error(error),
            }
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

/// Why a block's authority set is unavailable.
#[derive(Debug)]
enum AuthoritySetError {
    /// The block's runtime has no such storage item for its consensus engine.
    Missing {
        engine: ConsensusEngine,
        item: StorageItem,
    },
    Decode(SubxtNodeError),
}

impl From<SubxtNodeError> for AuthoritySetError {
    fn from(error: SubxtNodeError) -> Self {
        Self::Decode(error)
    }
}

/// The authority set verifying a block's author: that of the engine of its authoring digest, from
/// the block's authority-set items (see [sourcing::Block]); `None` without a digest. Fails if the
/// block's runtime, by its metadata, has no authority-set item for that engine, as an absent item
/// would read as an empty set.
fn block_authorities(
    header: &SubstrateHeader<H256>,
    protocol_version: ProtocolVersion,
    authority_set: &[(ByteVec, ByteVec)],
    metadata: &Metadata,
) -> Result<Option<Vec<[u8; 32]>>, AuthoritySetError> {
    use ConsensusEngine::*;

    let (engine, item) = match authoring_digest(&header.digest.logs, protocol_version) {
        None => return Ok(None),
        Some((Aura, _)) => (Aura, AURA_AUTHORITIES),
        Some((Babe, _)) => (Babe, BABE_AUTHORITIES),
    };

    let has_item = metadata
        .pallet_by_name(item.pallet)
        .and_then(|pallet| pallet.storage())
        .and_then(|storage| storage.entry_by_name(item.entry))
        .is_some();
    if !has_item {
        return Err(AuthoritySetError::Missing { engine, item });
    }

    let value = authority_set
        .iter()
        .find(|(stored_key, _)| **stored_key == item.key)
        .map(|(_, value)| value);

    let authorities = match (engine, value) {
        (_, None) => vec![],
        (Aura, Some(value)) => runtimes::decode_authorities(value)?,
        (Babe, Some(value)) => decode_babe_authorities(value)?,
    };

    Ok(Some(authorities))
}

/// Decode a BABE authority set: SCALE-encoded `(public key, weight)` pairs, fixed by
/// `sp_consensus_babe`.
fn decode_babe_authorities(mut value: &[u8]) -> Result<Vec<[u8; 32]>, SubxtNodeError> {
    let authorities = Vec::<([u8; 32], u64)>::decode(&mut value)?;
    Ok(authorities.into_iter().map(|(key, _)| key).collect())
}

/// Decode a D-Parameter storage value: the numbers of permissioned and registered candidates.
fn decode_d_parameter(mut value: &[u8]) -> Result<DParameter, parity_scale_codec::Error> {
    let (num_permissioned_candidates, num_registered_candidates) =
        <(u16, u16)>::decode_all(&mut value)?;
    Ok(DParameter {
        num_permissioned_candidates,
        num_registered_candidates,
    })
}

/// Decode a terms-and-conditions storage value: the document's hash and its URL.
fn decode_terms_and_conditions(
    mut value: &[u8],
) -> Result<TermsAndConditions, parity_scale_codec::Error> {
    let (hash, url) = <([u8; 32], Vec<u8>)>::decode_all(&mut value)?;
    Ok(TermsAndConditions {
        hash: ByteArray(hash),
        url: String::from_utf8_lossy(&url).into_owned(),
    })
}
