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

//! The block sourcing pipeline: Finalized → Chunk → Resolve → Source → Verify → Emit. It sources
//! raw node data through [NodeRpc] and decodes nothing but block headers.

use crate::{
    domain::BlockRef,
    infra::subxt_node::{
        self,
        rpc::{
            self, Batch, CallResult, Counters, NodeRpc, ReconnectPolicy, Transport, WsTransport,
            method,
        },
    },
    pipeline::{metric, sourcing::finalized::follow_finalized},
};
use async_stream::stream;
use futures::{
    StreamExt,
    stream::{BoxStream, FuturesOrdered},
};
use http::{HeaderMap, HeaderValue, header::USER_AGENT};
use indexer_common::domain::{
    BlockHash, BlockNumber, ByteArray, ByteVec, ProtocolVersion, ProtocolVersionError,
};
use log::{error, warn};
use metrics::{counter, gauge};
use parity_scale_codec::Decode;
use serde::Deserialize;
use std::{
    mem,
    num::NonZeroUsize,
    panic,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use subxt::{
    config::{
        Hasher,
        substrate::{BlakeTwo256, SubstrateHeader},
    },
    utils::H256,
};
use thiserror::Error;
use tokio::{
    select,
    sync::{mpsc, watch},
    task::{self, JoinError, JoinHandle},
    time::sleep,
};

mod chunk;
mod emit;
mod finalized;
mod metadata;
mod resolve;
mod source;
pub mod storage;
#[cfg(test)]
mod tests;
mod verify;

pub(crate) use self::metadata::MetadataCache;
#[cfg(test)]
pub(crate) use self::source::source;
use self::verify::verify;
pub use self::{
    metadata::{Runtime, metadata_spec_version},
    resolve::resolve,
};

/// A contiguous, verified run of blocks in ascending height order.
pub type Chunk = Vec<Block>;
/// The verified chunks in height order, ending with any error a retry cannot fix.
pub type Chunks = BoxStream<'static, Result<Chunk, Error>>;

/// Raw node data for one block.
#[derive(Debug)]
pub enum Block {
    /// The genesis block: it has no parent and no author.
    Genesis {
        hash: BlockHash,
        /// The header, and the protocol version in it.
        header: (SubstrateHeader<H256>, ProtocolVersion),
        /// The serialized `Midnight.StateKey` value.
        state_key: ByteVec,
        /// The serialized [storage::D_PARAMETER] value.
        d_parameter: ByteVec,
        /// The serialized [storage::TERMS_AND_CONDITIONS] value, if set.
        terms_and_conditions: Option<ByteVec>,
        /// The runtime that executed this block.
        runtime: Runtime,
        /// The chain spec's serialized genesis ledger state.
        ledger_state: ByteVec,
        /// Serialized key-value pairs of the cNight mapping storage.
        cnight_mappings: Vec<(ByteVec, ByteVec)>,
        extrinsics: Vec<ByteVec>,
        /// The serialized `System.Events` value.
        events: ByteVec,
    },
    Block {
        hash: BlockHash,
        height: BlockNumber,
        /// The header, and the protocol version in it.
        header: (SubstrateHeader<H256>, ProtocolVersion),
        /// The serialized `Midnight.StateKey` value.
        state_key: ByteVec,
        /// The serialized [storage::D_PARAMETER] value.
        d_parameter: ByteVec,
        /// The serialized [storage::TERMS_AND_CONDITIONS] value, if set and read: at a run's first
        /// block and where it changed.
        terms_and_conditions: Option<ByteVec>,
        /// The runtime that executed this block.
        runtime: Runtime,
        /// The parent's hash.
        parent: BlockHash,
        /// The [storage::AUTHORITY_SETS] present for this block, as storage key and value, each
        /// from the state holding the set that verifies its author.
        authority_set: Vec<(ByteVec, ByteVec)>,
        extrinsics: Vec<ByteVec>,
        /// The serialized `System.Events` value.
        events: ByteVec,
    },
}

impl Block {
    pub fn hash(&self) -> BlockHash {
        match self {
            Self::Genesis { hash, .. } | Self::Block { hash, .. } => *hash,
        }
    }

    pub fn height(&self) -> BlockNumber {
        match self {
            Self::Genesis { .. } => 0,
            Self::Block { height, .. } => *height,
        }
    }
}

/// Error of the block sourcing pipeline.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Rpc(#[from] rpc::Error),
    #[error("cannot decode a chainHead_v1_follow event")]
    FollowEvent(#[source] serde_json::Error),
    #[error("cannot decode hash {0}")]
    Hash(String),
    #[error("node has no header for block {0}")]
    MissingHeader(BlockHash),
    #[error("the node's header for block {0} is not hex")]
    HeaderHex(BlockHash, #[source] const_hex::FromHexError),
    #[error("cannot decode the header of block {0}")]
    Header(
        BlockHash,
        #[source] Box<dyn std::error::Error + Send + Sync>,
    ),
    #[error("block {0} has no protocol version header")]
    MissingProtocolVersion(BlockHash),
    #[error("unsupported protocol version in block {0}")]
    ProtocolVersion(BlockHash, #[source] ProtocolVersionError),
    #[error("node has no body for block {0}")]
    MissingBody(BlockHash),
    #[error("node has no block {0}")]
    MissingBlock(BlockHash),
    #[error("node has no StateKey for block {0}")]
    MissingStateKey(BlockHash),
    #[error("runtime call {function} at block {hash} failed: {error}")]
    RuntimeCall {
        function: &'static str,
        hash: BlockHash,
        error: String,
    },
    #[error("storage query at block {hash} failed: {error}")]
    Storage { hash: BlockHash, error: String },
    #[error("cannot decode the {what} of block {hash}")]
    Decode {
        what: &'static str,
        hash: BlockHash,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("no genesis ledger state in the chain spec's properties")]
    MissingGenesisLedgerState,
    #[error("the node's header for block {hash} hashes to {header_hash}")]
    HeaderMismatch {
        hash: BlockHash,
        header_hash: BlockHash,
    },
    #[error("block {hash} is at height {header_height}, not {height}")]
    HeightMismatch {
        hash: BlockHash,
        height: BlockNumber,
        header_height: BlockNumber,
    },
    #[error(
        "no metadata of runtime {spec_version} for block {hash}; the parent's and the block's \
         state declare {found:?}"
    )]
    MetadataVersion {
        hash: BlockHash,
        spec_version: u32,
        found: Vec<Option<u32>>,
    },
    #[error("block number {0} is beyond the runtime's BlockNumber")]
    BlockNumber(u64),
    #[error(
        "the node reports {hashes:?} at height {height}, expected a single finalized block hash \
         (none: not an archive node, or a gap left by a warp sync)"
    )]
    Unresolved {
        hashes: Vec<BlockHash>,
        height: BlockNumber,
    },
    #[error(
        "rpc_batch_size is 1, but must be at least 2: a height is resolved in one batch with the \
         finalized height"
    )]
    BatchSize,
    #[error("the node's finality lags at {finalized}, below height {height}")]
    FinalityLagged {
        height: BlockNumber,
        finalized: BlockNumber,
    },
    #[error("blocks from height {0} do not link to the finalized chain")]
    Unlinked(BlockNumber),
    #[error(
        "the stored block {stored} at height {} is not on the finalized chain: the finalized block \
         at {height} has parent {parent}",
        .height - 1
    )]
    NotOnFinalizedChain {
        height: BlockNumber,
        stored: BlockHash,
        parent: BlockHash,
    },
    #[error("a finalized event lists {count} hashes up to height {height}")]
    FinalizedHashes { height: BlockNumber, count: usize },
    #[error("following finalized blocks ended")]
    FinalizedEnded,
}

impl Error {
    /// Whether a retry cannot succeed: the chain's data, which a block hash fixes, cannot be read
    /// by this indexer, the stored block is not on the finalized chain, the batch size is too small
    /// to resolve a height, or nothing can be sourced any more.
    fn is_permanent(&self) -> bool {
        use Error::*;
        matches!(
            self,
            Header(..)
                | MissingProtocolVersion(_)
                | ProtocolVersion(..)
                | Decode { .. }
                | MissingStateKey(_)
                | MissingGenesisLedgerState
                | MetadataVersion { .. }
                | BlockNumber(_)
                | BatchSize
                | NotOnFinalizedChain { .. }
                | FinalizedEnded
        )
    }
}

/// Settings of the block sourcing pipeline.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// The most heights per sourced chunk, except the chunk ending at the finalized tip, which
    /// holds every height within the finality margin of it. An emitted chunk can carry one block
    /// more: the last block of the chunk before, held back until this chunk confirms it.
    pub chunk_size: NonZeroUsize,
    /// The most chunks in progress, and the most sourced chunks waiting to be received: with one
    /// being emitted, at most `2 * chunks_ahead + 1` sourced chunks are held, and one block held
    /// back.
    pub chunks_ahead: NonZeroUsize,
    /// The most calls per JSON-RPC batch, at least 2.
    pub rpc_batch_size: NonZeroUsize,
    /// The most JSON-RPC batches in flight. The memory their replies hold at once is bounded by
    /// this times the transport's largest message.
    pub rpc_batches_in_flight: NonZeroUsize,
    /// How long the finalized-block subscription may stay silent before it is renewed.
    pub recovery_timeout: Duration,
    pub reconnect_policy: ReconnectPolicy,
}

impl From<&subxt_node::Config> for Config {
    fn from(config: &subxt_node::Config) -> Self {
        Self {
            chunk_size: config.source_chunk_size,
            chunks_ahead: config.source_chunks_ahead,
            rpc_batch_size: config.rpc_batch_size,
            rpc_batches_in_flight: config.rpc_batches_in_flight,
            recovery_timeout: config.subscription_recovery_timeout,
            reconnect_policy: ReconnectPolicy {
                max_delay: config.reconnect_max_delay,
                max_attempts: config.reconnect_max_attempts,
            },
        }
    }
}

/// The block sourcing pipeline over a [Transport].
pub struct Source<T> {
    rpc: NodeRpc<T>,
    config: Config,
    metadata: Arc<MetadataCache>,
}

impl Source<WsTransport> {
    /// Connect to the node at the given URL, retrying until it is reachable, and check that it
    /// serves every required RPC method.
    pub async fn connect(url: &str, config: Config) -> Result<Self, Error> {
        let user_agent = HeaderValue::from_static(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ));
        let headers = HeaderMap::from_iter([(USER_AGENT, user_agent)]);
        let connect = || WsTransport::new(url, headers.clone());
        let transport = match connect().await {
            Ok(transport) => transport,
            Err(error) => {
                warn!(error:%; "cannot connect to node, retrying");
                config.reconnect_policy.retry(connect).await
            }
        };

        let source = Self::new(transport, config);
        source.rpc.check_methods().await?;

        Ok(source)
    }
}

impl<T: Transport> Source<T> {
    pub fn new(transport: T, config: Config) -> Self {
        let rpc = NodeRpc::new(
            transport,
            config.rpc_batch_size,
            config.rpc_batches_in_flight,
            config.reconnect_policy,
        );

        Self {
            rpc,
            config,
            metadata: Default::default(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn rpc(&self) -> &NodeRpc<T> {
        &self.rpc
    }

    /// The request and byte counts of every RPC call made.
    pub fn counters(&self) -> &Counters {
        self.rpc.counters()
    }

    /// Run the pipeline from the block after `start`, or from genesis, up to and including the block
    /// at height `end`, or without end. Returns the verified chunks in height order, and the latest
    /// finalized block.
    ///
    /// A block is emitted once the next block links to it, or as the finalized block. The block at
    /// `end` is the exception: emitted when the run ends, unconfirmed unless its chunk ends at the
    /// finalized block.
    ///
    /// An error that a retry cannot fix, e.g. an unsupported runtime, is the stream's last item; any
    /// other is retried, resuming after the last block yielded. A panic in the pipeline's tasks is
    /// raised again where the stream is polled. Dropping the stream stops every task of the
    /// pipeline.
    pub fn run(
        &self,
        start: Option<BlockRef>,
        end: Option<BlockNumber>,
    ) -> (Chunks, watch::Receiver<Option<BlockRef<BlockNumber>>>) {
        let (finalized_tx, finalized_rx) = watch::channel(None);
        let follow = AbortOnDrop(task::spawn({
            let rpc = self.rpc.clone();
            let recovery_timeout = self.config.recovery_timeout;
            async move { follow_finalized(&rpc, recovery_timeout, &finalized_tx).await }
        }));

        let (chunk_tx, mut chunk_rx) = mpsc::channel(self.config.chunks_ahead.get());
        let producer = Producer {
            rpc: self.rpc.clone(),
            metadata: self.metadata.clone(),
            config: self.config,
            finalized: finalized_rx.clone(),
            chunks: chunk_tx,
            start,
            end,
        };
        // Aborted when the stream is dropped, polled or not.
        let mut producer = AbortOnDrop(task::spawn(async move {
            let _follow = follow;
            producer.produce().await
        }));

        let chunks = stream! {
            while let Some(chunk) = chunk_rx.recv().await {
                gauge!(metric::BUFFERED_CHUNK_COUNT).set(chunk_rx.len() as f64);
                yield chunk;
            }

            // The producer has ended: raise its panic, if any, rather than end like a finished run.
            if let Err(error) = (&mut producer).await
                && error.is_panic()
            {
                panic::resume_unwind(error.into_panic());
            }
        };

        (chunks.boxed(), finalized_rx)
    }
}

/// Aborts the task when dropped; as a future, the task's output.
struct AbortOnDrop<O>(JoinHandle<O>);

impl<O> Future for AbortOnDrop<O> {
    type Output = Result<O, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx)
    }
}

impl<O> Drop for AbortOnDrop<O> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The task sourcing, verifying and emitting chunks.
struct Producer<T> {
    rpc: NodeRpc<T>,
    metadata: Arc<MetadataCache>,
    config: Config,
    finalized: watch::Receiver<Option<BlockRef<BlockNumber>>>,
    chunks: mpsc::Sender<Result<Chunk, Error>>,
    start: Option<BlockRef>,
    end: Option<BlockNumber>,
}

/// The producer's progress: the last block emitted, and the verified block Verify holds back until
/// it is confirmed.
#[derive(Default)]
struct Progress {
    emitted: Option<BlockRef<BlockNumber>>,
    held: Option<Block>,
}

impl Progress {
    /// The hash the next chunk's first block must have as its parent.
    fn last_hash(&self) -> Option<BlockHash> {
        self.held
            .as_ref()
            .map(Block::hash)
            .or(self.emitted.map(|emitted| emitted.hash))
    }
}

/// Sourcing failures in a row at the same height.
#[derive(Debug, Default)]
struct Failures {
    height: Option<BlockNumber>,
    count: usize,
}

impl Failures {
    /// Record a failure at `height`: the number in a row there, from 1.
    fn record(&mut self, height: BlockNumber) -> usize {
        if self.height != Some(height) {
            *self = Self {
                height: Some(height),
                count: 0,
            };
        }
        self.count += 1;
        self.count
    }
}

impl<T: Transport> Producer<T> {
    /// Produce chunks until the end or a permanent error, which ends the chunks. Any other sourcing
    /// error is retried with the reconnect policy's backoff, resuming after the last block emitted.
    async fn produce(mut self) {
        let start = self.start.map(|start| {
            BlockRef::<BlockNumber>::try_from(start).map_err(|_| Error::BlockNumber(start.height))
        });
        let emitted = match start.transpose() {
            Ok(emitted) => emitted,
            Err(error) => {
                let _ = self.chunks.send(Err(error)).await;
                return;
            }
        };
        let mut progress = Progress {
            emitted,
            held: None,
        };

        let mut failures = Failures::default();
        loop {
            match self.produce_until_error(&mut progress).await {
                Ok(()) => return,
                Err(error) if error.is_permanent() => {
                    let height = next_height(progress.emitted);
                    counter!(metric::SOURCE_ERROR_COUNT).increment(1);
                    error!(error:%, height; "block sourcing failed for good");
                    let _ = self.chunks.send(Err(error)).await;
                    return;
                }
                Err(error) => {
                    // Failures in a row at the same height back off further, and every
                    // reconnect_max_attempts of them is an error.
                    let height = next_height(progress.emitted);
                    let in_a_row = failures.record(height);
                    counter!(metric::SOURCE_ERROR_COUNT).increment(1);
                    let policy = self.config.reconnect_policy;
                    if policy.escalates(in_a_row) {
                        error!(
                            error:%,
                            height,
                            failures = in_a_row;
                            "block sourcing keeps failing at the same height, retrying"
                        );
                    } else {
                        warn!(error:%, height; "block sourcing failed, retrying");
                    }

                    // Resume after the last block emitted.
                    progress.held = None;
                    sleep(policy.delay(in_a_row - 1)).await;
                }
            }
        }
    }

    async fn produce_until_error(&mut self, progress: &mut Progress) -> Result<(), Error> {
        let genesis_hash = self.genesis_hash().await?;
        let start = progress.emitted;
        let mut next = next_height(start);
        let mut in_progress = FuturesOrdered::new();
        let mut behind = false;

        loop {
            if self.end.is_some_and(|end| next > end) && in_progress.is_empty() {
                let held = progress.held.take().into_iter().collect();
                self.emit(progress, held).await;
                return Ok(());
            }

            // Plan as many chunks as allowed and possible.
            while in_progress.len() < self.config.chunks_ahead.get()
                && self.end.is_none_or(|end| next <= end)
                && let Some(planned) = self.plan(next, start)
            {
                next = planned.heights.end() + 1;
                gauge!(metric::PLANNED_HEIGHT).set((next - 1) as f64);
                // A task of its own, so that it completes while the producer waits to emit.
                in_progress.push_back(AbortOnDrop(task::spawn(self.source_planned(planned))));
            }

            // Waiting with the node's finality more than one height below the next: a node that is
            // lagging, or one of a different chain from the one indexed so far. Warned once until
            // it catches up.
            let finalized = self.finalized.borrow().map(|finalized| finalized.height);
            let now_behind = in_progress.is_empty()
                && finalized.is_some_and(|finalized| finalized.saturating_add(1) < next);
            if !mem::replace(&mut behind, now_behind) && now_behind {
                warn!(
                    finalized:?, next;
                    "the node's finalized height is below the next height to source, waiting; \
                     is the node lagging, or on a different chain from the one indexed so far?"
                );
            }

            select! {
                Some(sourced) = in_progress.next() => {
                    let (planned, chunk) = match sourced {
                        Ok(sourced) => sourced?,
                        Err(error) if error.is_panic() => panic::resume_unwind(error.into_panic()),
                        // Cancelled: the runtime is shutting down.
                        Err(_) => return Ok(()),
                    };
                    // The run's end can lie below the finalized block its last chunk is sourced
                    // up to. The blocks above the end only link those below to the finalized
                    // block, and are not emitted.
                    let confirmed = verify(progress, &planned, chunk, genesis_hash)?
                        .into_iter()
                        .take_while(|block| self.end.is_none_or(|end| block.height() <= end))
                        .collect();
                    self.emit(progress, confirmed).await;
                }
                changed = self.finalized.changed(), if in_progress.is_empty() => {
                    if changed.is_err() {
                        return Err(Error::FinalizedEnded);
                    }
                }
            }
        }
    }

    /// The genesis hash, for verifying block 0, if the run starts there.
    async fn genesis_hash(&self) -> Result<Option<BlockHash>, Error> {
        if self.start.is_some() {
            return Ok(None);
        }

        let batch = Batch::default().genesis_hash();
        let hash = self
            .rpc
            .batch(batch)
            .await?
            .pop()
            .expect("one result per call")
            .map_err(|source| rpc::Error::Call {
                method: method::ARCHIVE_GENESIS_HASH,
                source,
            })?;
        let hash = serde_json::from_value::<String>(hash).map_err(|source| rpc::Error::Decode {
            method: method::ARCHIVE_GENESIS_HASH,
            source,
        })?;

        block_hash_of(hash).map(Some)
    }
}

/// The header of block `hash` from an `archive_v1_header` result, checked to be the block's.
fn header_bytes(header: CallResult, hash: BlockHash) -> Result<ByteVec, Error> {
    let header = header.map_err(|source| rpc::Error::Call {
        method: method::ARCHIVE_HEADER,
        source,
    })?;
    let header = header.as_str().ok_or(Error::MissingHeader(hash))?;
    let header = const_hex::decode(header).map_err(|error| Error::HeaderHex(hash, error))?;

    // A block's hash is the Blake2b-256 of its header.
    let header_hash = ByteArray(BlakeTwo256.hash(&header).0);
    if header_hash != hash {
        return Err(Error::HeaderMismatch { hash, header_hash });
    }

    Ok(header.into())
}

fn decode_header(header: &[u8], hash: BlockHash) -> Result<SubstrateHeader<H256>, Error> {
    SubstrateHeader::<H256>::decode(&mut &*header)
        .map_err(|error| Error::Header(hash, error.into()))
}

/// The header of the given block.
async fn header<T: Transport>(
    rpc: &NodeRpc<T>,
    hash: BlockHash,
) -> Result<SubstrateHeader<H256>, Error> {
    let batch = Batch::default().header(hash);
    let header = rpc.batch(batch).await?.pop().expect("one result per call");
    let header = header_bytes(header, hash)?;

    decode_header(&header, hash)
}

/// The height of the block after `block`, or of genesis if none.
fn next_height(block: Option<BlockRef<BlockNumber>>) -> BlockNumber {
    block.map_or(0, |block| block.height + 1)
}

/// A header's block number as the runtime's [BlockNumber].
fn block_number(number: u64) -> Result<BlockNumber, Error> {
    BlockNumber::try_from(number).map_err(|_| Error::BlockNumber(number))
}

fn block_hash_of(hash: String) -> Result<BlockHash, Error> {
    const_hex::decode_to_array(&hash)
        .map(ByteArray)
        .map_err(|_| Error::Hash(hash))
}

/// The SCALE-encoded result of an `archive_v1_call`.
fn call_value(
    result: CallResult,
    function: &'static str,
    hash: BlockHash,
) -> Result<ByteVec, Error> {
    #[derive(Deserialize)]
    struct CallOutcome {
        success: bool,
        value: Option<String>,
        error: Option<String>,
    }

    let outcome = result.map_err(|source| rpc::Error::Call {
        method: method::ARCHIVE_CALL,
        source,
    })?;
    let outcome = serde_json::from_value::<Option<CallOutcome>>(outcome).map_err(|source| {
        rpc::Error::Decode {
            method: method::ARCHIVE_CALL,
            source,
        }
    })?;

    match outcome {
        Some(CallOutcome {
            success: true,
            value: Some(value),
            ..
        }) => const_hex::decode(value)
            .map(ByteVec::from)
            .map_err(|error| Error::Decode {
                what: "runtime call result",
                hash,
                source: error.into(),
            }),
        Some(CallOutcome { error, .. }) => Err(Error::RuntimeCall {
            function,
            hash,
            error: error.unwrap_or_default(),
        }),
        None => Err(Error::MissingBlock(hash)),
    }
}
