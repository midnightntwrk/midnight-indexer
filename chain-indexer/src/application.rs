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

mod metrics;
mod startup;

use crate::{
    application::{
        metrics::{BlockStats, Metrics},
        startup::{Build, EnsureContractStateKeys, Network, PinContractStates},
    },
    domain::{
        Block, BlockRef, DParameter, LedgerState, SystemParametersChange, TermsAndConditions,
        Transaction,
        id::{self, Next},
        node, should_bump_first_regular_tblock,
        storage::Storage,
    },
};
use anyhow::{Context, bail};
use fastrace::{Span, future::FutureExt, prelude::SpanContext, trace};
use futures::{Stream, TryStreamExt, future};
use indexer_common::{
    domain::{
        BlockIndexed, BlockNumber, BridgeEventIndexed, LedgerVersion, NetworkId, ProtocolVersion,
        Publisher, SerializedLedgerStateKey, UnshieldedUtxoIndexed, ledger::Leases,
    },
    infra::ledger_db,
    startup::{CancellationToken, sequential, task},
    telemetry::component as task,
};
use log::{debug, info, warn};
use parking_lot::RwLock;
use serde::Deserialize;
use std::{
    collections::{HashSet, VecDeque},
    error::Error as StdError,
    mem,
    num::{NonZeroU32, NonZeroUsize},
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{select, signal::unix::Signal, sync::watch};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub network_id: NetworkId,
    pub caught_up_max_distance: u32,
    pub caught_up_leeway: u32,

    /// Time budget for one storage-core gc-v1 mark-and-sweep pass, per block of the interval in
    /// effect: the pass gets `gc_bound` times `gc_interval` at the tip, or times
    /// `gc_catch_up_interval` while catching up. Set to "0s" to disable garbage collection — but
    /// note that is not safe during a long reindex, since retention-window unpersists keep
    /// producing garbage that then never gets reclaimed. The ledger state accrued in memory is
    /// cleared before each pass, so without gc it keeps growing.
    #[serde(with = "humantime_serde")]
    pub gc_bound: Duration,

    /// Run gc every N blocks, with N times the budget, rather than every block. The duty cycle is
    /// the same either way, but far fewer `GcState::run` entries means far fewer partial marks: gc
    /// refuses to sweep until a mark completes, the budget is only checked between batches, and
    /// `GcState` is memory-only, so a restart discards a partial mark entirely. `1` restores
    /// per-block passes.
    pub gc_interval: NonZeroU32,

    /// `gc_interval` while not caught up. A completed pass marks the whole live set and scans the
    /// whole ledger DB, so its cost grows with the arena rather than with the garbage since the
    /// last pass: fewer, longer passes sync much faster and still keep the arena bounded. The
    /// longer pauses only matter at the tip, where `gc_interval` applies. Meant to be at least
    /// `gc_interval`; a smaller value runs gc more often while catching up, not less. A pass holds
    /// the ledger arena's lock throughout, so in standalone, indexer-api's ledger reads wait for
    /// up to a whole pass while catching up.
    #[serde(default = "gc_catch_up_interval_default")]
    pub gc_catch_up_interval: NonZeroU32,

    /// Sample the arena size metrics every N blocks, or never if `0`. Each sample counts the rows in
    /// `ledger_db_nodes`, which is a full scan proportional to the size of the arena, so this is
    /// deliberately opt-in and deliberately not tied to the gc interval.
    pub arena_metrics_interval: u32,

    /// How many recent blocks' ledger state keys stay persisted as gc roots before the oldest
    /// is unpersisted. Must comfortably exceed indexer-api's block-hash snapshot reads, e.g.
    /// the dust generations subscription's max_snapshot_age, or those reads hit culled state.
    pub ledger_state_retention: NonZeroUsize,

    /// Threads decoding sourced blocks. Defaults to one less than the available cores, leaving one
    /// for the tasks driving node I/O and indexing.
    #[serde(default = "default_decode_cpu_threads")]
    pub decode_cpu_threads: NonZeroUsize,
}

fn gc_catch_up_interval_default() -> NonZeroU32 {
    NonZeroU32::new(500).expect("500 is not zero")
}

/// Refuse a database indexed for another network, or one holding blocks but no network. Run before
/// any component starts, so that none indexes into or serves such a database.
pub async fn check_network(storage: &impl Storage, network_id: NetworkId) -> anyhow::Result<()> {
    let highest_block_height = storage
        .get_highest_block()
        .await
        .context("get highest block")?
        .map(|(block_ref, _, _)| block_ref.height);
    Network {
        network_id,
        highest_block_height,
    }
    .check(storage)
    .await
    .map_err(anyhow::Error::from_boxed)
    .context("check network")
}

/// Run the chain-indexer: index the blocks after the stored one into `storage`, keeping the ledger
/// state in the ledger DB, gc'ing it and publishing what was indexed via `publisher`, until SIGTERM
/// is received or a task fails. `blocks` gives the blocks after a block, or from genesis, in height
/// order, and the latest finalized block on the node.
///
/// `metrics` tells whether metrics are published: if not, they are neither recorded nor computed.
pub async fn run<S, E>(
    config: Config,
    metrics: bool,
    blocks: impl FnOnce(Option<BlockRef>) -> (S, watch::Receiver<Option<BlockRef>>),
    mut storage: impl Storage,
    publisher: impl Publisher,
    leases: Leases,
    mut sigterm: Signal,
) -> anyhow::Result<()>
where
    S: Stream<Item = Result<node::Block, E>> + Send + 'static,
    E: StdError + Send + Sync + 'static,
{
    let Config {
        network_id,
        caught_up_max_distance,
        caught_up_leeway,
        gc_bound,
        gc_interval,
        gc_catch_up_interval,
        arena_metrics_interval,
        ledger_state_retention,
        decode_cpu_threads: _,
    } = config;

    // Get info from highest block.
    let highest_block_ref = storage
        .get_highest_block()
        .await
        .context("get highest block")?
        .map(|(block_ref, protocol_version, _)| (block_ref, protocol_version));
    // The protocol version of the highest stored block: the next block starts a run of a protocol
    // version if its own differs.
    let (highest_block_ref, initial_parent_protocol_version) = highest_block_ref.unzip();

    let highest_block_height = highest_block_ref.map(|info| info.height);
    info!(highest_block_height:?; "starting indexing");

    // Seed the parent-block timestamp from the highest stored block so the first block processed
    // after a restart bumps its first regular transaction's well-formed `tblock` off the true
    // parent block time. Without this, `parent_block_timestamp` would be seeded from the resumed
    // block's own timestamp, over-bumping `tblock` and risking a spurious `IntentTtlExpired`
    // rejection of a transaction the node accepted. `0` (empty DB) keeps the genesis behavior.
    let initial_parent_block_timestamp = storage
        .get_highest_block_timestamp()
        .await
        .context("get highest block timestamp")?
        .unwrap_or(0);

    // The identifiers the next block starts from.
    let initial = storage
        .get_next_ids()
        .await
        .context("get next identifiers")?;

    // From here on, SIGTERM cancels the startup tasks, then ends the indexing below.
    let cancel = CancellationToken::new();
    task::spawn({
        let cancel = cancel.clone();
        async move {
            sigterm.recv().await;
            warn!("SIGTERM received");
            cancel.cancel();
        }
    });

    // Startup tasks, before the ledger DB is touched. The build first, so the journal entries after
    // it were written by it.
    let plan = sequential([
        task(Build::current(highest_block_height)),
        // Refuse another network and then journal on first start.
        task(Network {
            network_id: network_id.clone(),
            highest_block_height,
        }),
        // Refuse to resume a database written before contract states were referenced by
        // ledger-arena key. Those rows carried the state as a blob in columns that no longer exist,
        // and the blobs cannot be recreated: their arena nodes were garbage collected and nothing
        // can replay the chain for them. Failing here turns "you must reindex" into an actionable
        // message instead of contract states silently reading back empty.
        task(EnsureContractStateKeys),
    ]);
    startup::run(&storage, &storage, &plan, &cancel)
        .await
        .map_err(anyhow::Error::from_boxed)
        .context("run startup tasks")?;
    if cancel.is_cancelled() {
        warn!("cancelled during startup");
        return Ok(());
    }

    // Read the stored system parameters once; from here on they are kept in step in memory.
    let mut stored_system_parameters = SystemParameters::load(&storage).await?;

    // Initialize metrics, only if published.
    let metrics = if metrics {
        let transaction_count = storage
            .get_transaction_count()
            .await
            .context("get transaction count")?;
        let contract_action_count = storage
            .get_contract_action_count()
            .await
            .context("get contract action count")?;
        Some(Metrics::new(
            highest_block_height,
            transaction_count,
            contract_action_count,
        ))
    } else {
        None
    };

    // Load/initialize ledger state. Seed the retention window with the newest blocks' keys
    // (oldest first, each with the ledger version it was persisted under) so a restart keeps
    // balancing the previous run's persists instead of stranding them as permanent gc roots;
    // per block, persist() is then balanced by an unpersist() once the key leaves the window,
    // letting gc-v1 reclaim orphan nodes while recent snapshots stay loadable for indexer-api's
    // block-hash reads (e.g. the dust generations subscription). Keys whose roots are no
    // longer persisted are skipped: after a retention increase, older keys have already been
    // unpersisted, and unpersisting them again would corrupt the root counts.
    let newest_ledger_state_keys = storage
        .get_newest_ledger_state_keys(ledger_state_retention)
        .await
        .context("get newest ledger state keys")?
        .into_iter()
        .map(|(protocol_version, key)| (key, protocol_version.ledger_version()))
        .collect::<Vec<_>>();
    let newest_count = newest_ledger_state_keys.len();

    // Must precede the seeding below, and is idempotent, hence unconditional; see
    // `LedgerState::repair_root_counts`.
    let (repair, rooted) = LedgerState::repair_root_counts(newest_ledger_state_keys)
        .context("repair ledger state root counts")?;
    if repair.raised_roots > 0 || repair.culled_roots > 0 {
        warn!(repair:?; "repaired under-counted ledger state gc roots");
    } else {
        info!(repair:?; "ledger state gc root counts are consistent");
    }

    let mut persisted_ledger_state_keys = VecDeque::from(rooted);
    info!(
        seeded = persisted_ledger_state_keys.len(),
        skipped_unrooted = newest_count - persisted_ledger_state_keys.len();
        "seeded ledger state retention window"
    );

    let mut ledger_state = match persisted_ledger_state_keys.back() {
        Some((ledger_state_key, ledger_version)) => {
            LedgerState::load(ledger_state_key, *ledger_version).context("load ledger state")?
        }

        None if highest_block_ref.is_some() => bail!(
            "no persisted ledger state root found within the retention window; the ledger DB \
             cannot be resumed"
        ),

        None => LedgerState::new(network_id.clone(), LedgerVersion::OLDEST)
            .context("create ledger state")?,
    };

    // Startup tasks, once the ledger state is known to load, as they may read the ledger DB.
    // A cancelled task journals what it did, and the next start resumes it.
    let plan = sequential([task(PinContractStates)]);
    startup::run(&storage, &storage, &plan, &cancel)
        .await
        .map_err(anyhow::Error::from_boxed)
        .context("run startup tasks")?;
    if cancel.is_cancelled() {
        warn!("cancelled during startup");
        return Ok(());
    }

    let (blocks, mut finalized) = blocks(highest_block_ref);
    let highest_block_on_node = Arc::new(RwLock::new(None));

    // Spawn task to set info for highest block on node.
    let mut highest_block_on_node_task = task::spawn({
        let highest_block_on_node = highest_block_on_node.clone();

        async move {
            while finalized.changed().await.is_ok() {
                let tip = *finalized.borrow_and_update();
                if let Some(tip) = tip {
                    info!(hash:% = tip.hash, height = tip.height; "highest finalized block on node");
                    *highest_block_on_node.write() = Some(tip);
                }
            }

            // The producer has ended, or will end with `FinalizedEnded`, and the index task fails
            // with the block stream's error or panic: a clean return here could win the select
            // below and exit successfully.
            warn!("finalized blocks are no longer followed");
            future::pending::<()>().await
        }
    });

    // Spawn task to index blocks.
    let mut index_blocks_task = task::spawn({
        async move {
            let mut blocks = pin!(blocks);
            let mut caught_up = false;
            let mut parent_block_timestamp = initial_parent_block_timestamp;
            let mut parent_protocol_version = initial_parent_protocol_version;
            let mut next = initial;
            let mut blocks_since_gc = 0;
            let mut blocks_since_arena_metrics = 0;

            loop {
                let (next_ledger_state, new_ledger_state_key) = get_and_index_block(
                    caught_up_max_distance,
                    caught_up_leeway,
                    &mut blocks,
                    ledger_state,
                    &network_id,
                    &highest_block_on_node,
                    &mut caught_up,
                    &mut parent_block_timestamp,
                    &mut parent_protocol_version,
                    &mut next,
                    &mut storage,
                    &mut stored_system_parameters,
                    &publisher,
                    metrics.as_ref(),
                )
                .in_span(Span::root("get-and-index-block", SpanContext::random()))
                .await?;

                ledger_state = next_ledger_state;
                let ledger_state_key = new_ledger_state_key.clone();

                // Keep the newest ledger_state_retention keys persisted and unpersist the
                // oldest beyond the window, each with the version it was persisted under
                // (they differ at a protocol upgrade boundary). This makes aged-out states'
                // arena nodes eligible for gc while recent snapshots stay loadable for
                // indexer-api's block-hash reads.
                persisted_ledger_state_keys
                    .push_back((new_ledger_state_key, ledger_state.ledger_version()));
                while persisted_ledger_state_keys.len() > ledger_state_retention.get() {
                    if let Some((key, version)) = persisted_ledger_state_keys.pop_front() {
                        LedgerState::unpersist(&key, version)
                            .context("unpersist ledger state beyond retention window")?;
                    }
                }

                blocks_since_gc += 1;
                blocks_since_arena_metrics += 1;

                // Run a time-bounded mark-and-sweep pass every gc_interval blocks, with the budget
                // for all of them; skip when disabled.
                let gc_interval = if caught_up {
                    gc_interval
                } else {
                    gc_catch_up_interval
                };
                if let Some(budget) = gc_budget(gc_bound, gc_interval, blocks_since_gc) {
                    // Clear the ledger state accrued since the last pass, which also shrinks the
                    // gc roots. Like the pass, it walks many nodes, so it runs via `block_in_place`.
                    ledger_state =
                        tokio::task::block_in_place(|| ledger_state.reload(&ledger_state_key))
                            .context("reload ledger state")?;

                    // A pass is synchronous. Its ledger DB calls already hand off this runtime
                    // worker via `block_in_place`, but the CPU-bound marking between them does
                    // not, so run the whole pass via `block_in_place` to keep other tasks on this
                    // worker, e.g. indexer-api's in standalone, from stalling behind it.
                    let started = Instant::now();
                    // Marks from the ledger states readers lease too, see `Leases`.
                    let nodes_culled =
                        tokio::task::block_in_place(|| LedgerState::gc(budget, leases.leased()));
                    let elapsed = started.elapsed();
                    blocks_since_gc = 0;

                    if let Some(metrics) = &metrics {
                        metrics.record_gc(elapsed, nodes_culled);
                    }
                    if nodes_culled > 0 {
                        debug!(nodes_culled, elapsed:?; "gc pass culled orphan arena nodes");
                    }

                    // Root rows grow with *distinct* contract states rather than with actions,
                    // because per-action roots are content-addressed and refcounted. They are also
                    // never unpersisted, so this only ever goes up and is the number to watch. It
                    // costs a ledger DB query, so it is only counted when metrics are published.
                    let started = Instant::now();
                    if let Some(metrics) = &metrics
                        && let Some(root_count) = ledger_db::root_count()
                    {
                        let elapsed = started.elapsed();
                        metrics.record_root_count(root_count);
                        debug!(root_count, elapsed:?; "counted gc roots");
                    }
                }

                // Sample the arena size, which is a full scan, so only on its own opt-in interval and
                // when metrics are published.
                if arena_metrics_interval > 0
                    && blocks_since_arena_metrics >= arena_metrics_interval
                {
                    blocks_since_arena_metrics = 0;
                    if let Some(metrics) = &metrics
                        && let Some(node_count) = ledger_db::node_count()
                    {
                        metrics.record_arena_node_count(node_count);
                        debug!(node_count; "sampled ledger DB node count");
                    }
                }
            }
        }
    });

    select! {
        result = &mut highest_block_on_node_task => {
            let result = result.context("highest_block_on_node_task panicked");
            index_blocks_task.abort();
            result
        },

        result = &mut index_blocks_task => {
            let result = result
                .context("index_blocks_task panicked")
                .and_then(|r: anyhow::Result<()>| r.context("index_blocks_task failed"));
            highest_block_on_node_task.abort();
            result
        },

        _ = cancel.cancelled() => {
            highest_block_on_node_task.abort();
            index_blocks_task.abort();
            Ok(())
        }
    }
}

/// The budget for a gc pass if one is due after `blocks_since_gc` blocks, `None` if not or if gc is
/// disabled. The budget covers `gc_interval` blocks rather than `blocks_since_gc`: the two only
/// differ right after catching up, when `blocks_since_gc` can be close to `gc_catch_up_interval`,
/// and that first pass at the tip must not get the long catch-up budget.
///
/// - `gc_bound`: Time budget per block of `gc_interval`; zero disables gc.
/// - `gc_interval`: Blocks between passes currently in effect, for the tip or for catching up.
/// - `blocks_since_gc`: Blocks indexed since the last pass.
fn gc_budget(
    gc_bound: Duration,
    gc_interval: NonZeroU32,
    blocks_since_gc: u32,
) -> Option<Duration> {
    (!gc_bound.is_zero() && blocks_since_gc >= gc_interval.get())
        .then(|| gc_bound.saturating_mul(gc_interval.get()))
}

/// One less than the available cores, at least one.
pub fn default_decode_cpu_threads() -> NonZeroUsize {
    std::thread::available_parallelism()
        .ok()
        .and_then(|threads| NonZeroUsize::new(threads.get() - 1))
        .unwrap_or(NonZeroUsize::MIN)
}

#[allow(clippy::too_many_arguments)]
#[trace]
async fn get_and_index_block<E>(
    caught_up_max_distance: u32,
    caught_up_leeway: u32,
    blocks: &mut (impl Stream<Item = Result<node::Block, E>> + Unpin),
    ledger_state: LedgerState,
    network_id: &NetworkId,
    highest_block_on_node: &Arc<RwLock<Option<BlockRef>>>,
    caught_up: &mut bool,
    parent_block_timestamp: &mut u64,
    parent_protocol_version: &mut Option<ProtocolVersion>,
    next: &mut Next,
    storage: &mut impl Storage,
    stored_system_parameters: &mut SystemParameters,
    publisher: &impl Publisher,
    metrics: Option<&Metrics>,
) -> anyhow::Result<(LedgerState, SerializedLedgerStateKey)>
where
    E: StdError + Send + Sync + 'static,
{
    let index_wait_started = Instant::now();
    let block = get_next_block(blocks).await?;
    if let Some(metrics) = metrics {
        metrics.record_index_wait(index_wait_started.elapsed());
    }

    let result = index_block(
        caught_up_max_distance,
        caught_up_leeway,
        block,
        ledger_state,
        network_id,
        highest_block_on_node,
        caught_up,
        parent_block_timestamp,
        parent_protocol_version,
        next,
        storage,
        stored_system_parameters,
        publisher,
        metrics,
    )
    .await?;

    Ok(result)
}

#[trace]
async fn get_next_block<E>(
    blocks: &mut (impl Stream<Item = Result<node::Block, E>> + Unpin),
) -> anyhow::Result<node::Block>
where
    E: StdError + Send + Sync + 'static,
{
    blocks
        .try_next()
        .await
        .context("get next block from node")
        .and_then(|o| o.context("no more block from node"))
}

#[allow(clippy::too_many_arguments)]
#[trace]
async fn index_block(
    caught_up_max_distance: u32,
    caught_up_leeway: u32,
    mut block: node::Block,
    mut ledger_state: LedgerState,
    network_id: &NetworkId,
    highest_block_on_node: &Arc<RwLock<Option<BlockRef>>>,
    caught_up: &mut bool,
    parent_block_timestamp: &mut u64,
    parent_protocol_version: &mut Option<ProtocolVersion>,
    next: &mut Next,
    storage: &mut impl Storage,
    stored_system_parameters: &mut SystemParameters,
    publisher: &impl Publisher,
    metrics: Option<&Metrics>,
) -> anyhow::Result<(LedgerState, SerializedLedgerStateKey)> {
    let index_block_started = Instant::now();

    // `block.into()` drops the state key, so move it out rather than copy it.
    let node_state_key = mem::take(&mut block.state_key);

    // System parameters ride on the node block; capture them before the conversion consumes it.
    let d_parameter = block.d_parameter.take();
    let terms_and_conditions = block.terms_and_conditions.take();

    // The genesis ledger state rides on block 0; take it before the conversion consumes the block.
    let genesis_ledger_state = block.genesis_ledger_state.take();

    let index_convert_started = Instant::now();
    let (mut block, transactions) = block.into();
    if let Some(metrics) = metrics {
        metrics.record_index_convert(index_convert_started.elapsed());
    }

    let index_ledger_update_started = Instant::now();
    let ledger_version = block.protocol_version.ledger_version();
    // Whether this block translates the ledger state, taken before the state is replaced.
    let translated = block.height != 0 && ledger_state.ledger_version() != ledger_version;
    ledger_state = if block.height == 0 {
        // The genesis block establishes the chain's ledger version. The inherited
        // bootstrap state was created at OLDEST and is replaced by the genesis state below, so
        // seed a fresh state at the block's version rather than translating across versions
        // (which is not supported, e.g. V8 to V9).
        LedgerState::new(network_id.clone(), ledger_version).context("create ledger state")?
    } else if ledger_state.ledger_version() == ledger_version {
        // Same ledger version (the common case): `translate` is a no-op, so keep it on the
        // async path and avoid the cost of parking a runtime worker every block.
        ledger_state
            .translate(ledger_version)
            .context("translate ledger state")?
    } else {
        // Cross-version hard-fork boundary (fires once, at `apply + 1`): the v8 -> v9
        // translation walks the entire ledger arena and is synchronous and CPU-bound, so run it
        // via `block_in_place` so it does not stall other tasks on this runtime worker.
        tokio::task::block_in_place(|| ledger_state.translate(ledger_version))
            .context("translate ledger state")?
    };

    if *parent_block_timestamp == 0 {
        *parent_block_timestamp = block.timestamp;
    };

    let apply_transactions = |ledger_state: &mut LedgerState| {
        ledger_state
            .apply_transactions(
                transactions,
                BlockRef {
                    hash: block.hash,
                    height: block.height,
                },
                block.parent_hash,
                block.timestamp,
                *parent_block_timestamp,
                should_bump_first_regular_tblock(block.height, block.protocol_version),
            )
            .with_context(|| {
                format!(
                    "apply transactions of block {} at height {} to ledger state",
                    block.hash, block.height
                )
            })
    };

    // Apply transactions to ledger state with special handling for genesis block.
    let (mut transactions, ledger_parameters) = if block.height == 0 {
        // At genesis compare the state keys of genesis and block from node to detect whether
        // genesis already includes transactions (post-block-0) or not (pre-block-0).
        let genesis_ledger_state =
            genesis_ledger_state.context("genesis ledger state missing on block 0")?;
        let genesis_ledger_state = LedgerState::from_genesis(
            genesis_ledger_state,
            block.protocol_version.ledger_version(),
        )
        .context("create ledger state from genesis")?;
        let genesis_state_key = genesis_ledger_state
            .state_key()
            .context("compute genesis state key")?;

        if node_state_key == genesis_state_key {
            info!("post-block-0: applying transactions to fresh state, then use genesis state");

            let transactions_ledger_parameters = apply_transactions(&mut ledger_state)?;
            ledger_state = genesis_ledger_state;

            transactions_ledger_parameters
        } else {
            info!("pre-block-0: applying transactions to genesis state");

            ledger_state = genesis_ledger_state;
            apply_transactions(&mut ledger_state)?
        }
    } else {
        // All other blocks, i.e. height > 0.
        apply_transactions(&mut ledger_state)?
    };
    debug!(transactions:?; "transactions applied to ledger state");

    *parent_block_timestamp = block.timestamp;
    block.ledger_parameters = ledger_parameters.serialize()?;
    block.zswap_merkle_tree_root = ledger_state
        .zswap_merkle_tree_root()
        .serialize()
        .context("serialize zswap merkle tree root")?;
    block.zswap_end_index = ledger_state.zswap_first_free();
    // These two are NOT monotonic across the ledger 8 -> 9 boundary: the fork
    // wipes dust state, so both `first_free` counters reset to zero and the
    // node's cNIGHT replay refills them (a measured 85 -> 52 on the dev chain).
    // Post-fork indices therefore name different leaves than the same indices
    // did pre-fork.
    //
    // Nothing here can be treated as a cursor across the boundary. That is why
    // `dust_generation_info` rows carry a `dust_epoch` and every dust query
    // scopes to the live one; a consumer that caches an index of its own still
    // has to discard it at the fork. The per-block root check below cannot help
    // - these counters are the indexer's own projection, not ledger state.
    block.dust_commitment_end_index = ledger_state.dust_commitments_first_free();
    block.dust_generation_end_index = ledger_state.dust_generations_first_free();
    block.dust_commitment_merkle_tree_root = ledger_state
        .dust_commitment_merkle_tree_root()
        .context("get dust commitment merkle tree root")?;
    block.dust_generation_merkle_tree_root = ledger_state
        .dust_generation_merkle_tree_root()
        .context("get dust generation merkle tree root")?;

    // Validate the ledger state against the node's `StateKey`, which commits to the whole
    // end-of-block ledger state and stays readable after the node prunes historical ledger states.
    let state_key = ledger_state.state_key().context("compute state key")?;
    if state_key != node_state_key {
        // The "ledger state root mismatch" wording predates the `StateKey` comparison and is kept
        // on purpose: QA scripts and tests (e.g. qa/scripts/test-hardfork-8to9.sh, the qa sync
        // suite, indexer-tests/tests/hardfork_e2e.rs) match on this phrase.
        bail!(
            "ledger state root mismatch for block {} at height {}: node={}, indexer={}",
            block.hash,
            block.height,
            node_state_key,
            state_key,
        );
    }
    if let Some(metrics) = metrics {
        metrics.record_index_ledger_update(index_ledger_update_started.elapsed());
    }

    // Capture the ledger-arena key and balances of each contract action's contract state. This
    // happens once per block, deliberately after the root validations above and after the genesis
    // branch (which replaces `ledger_state`), and before the `persist()` below whose
    // `flush_all_changes_to_db` gets the newly rooted nodes into SQL ahead of `save_block`. There
    // is no per-action flush to add: that call flushes the whole write cache.
    //
    // Ordering arena-flush before SQL-commit means a crash between them can never leave a key in
    // SQL without its node; the benign inverse — a rooted node with no row referencing it — is
    // possible and permanent. Reindexing a block yields the *same* content-addressed key and a
    // second `persist()`, taking the root count from 1 to 2. That is semantically free because
    // these roots are never unpersisted, so the write path needs no dedup logic. Note this is the
    // exact inverse of the ledger-state retention invariant above, where a double persist *would*
    // corrupt the root count balance.
    let index_contract_states_started = Instant::now();
    let uncaptured = ledger_state
        .capture_contract_state_keys(&mut transactions)
        .context("capture contract state keys")?;
    if let Some(metrics) = metrics {
        metrics.record_uncaptured_contract_states(uncaptured);
    }
    let transactions = transactions;

    // At a hard fork, capture the translated state key of every contract without an action in this
    // block, immediately after the contract state keys above.
    let contract_state_translations = if translated {
        let latest_actions = storage
            .get_latest_contract_actions()
            .await
            .context("get latest contract actions")?;
        let contracts_in_block = transactions
            .iter()
            .filter_map(|transaction| match transaction {
                Transaction::Regular(transaction) => Some(&transaction.contract_actions),
                _ => None,
            })
            .flatten()
            .map(|action| action.address.clone())
            .collect::<HashSet<_>>();
        let contract_state_translations = ledger_state
            .contract_state_translations(latest_actions, &contracts_in_block)
            .context("record contract state translations at fork block")?;
        info!(
            count = contract_state_translations.len(),
            height = block.height;
            "recorded contract state translations at fork block"
        );
        contract_state_translations
    } else {
        vec![]
    };
    if let Some(metrics) = metrics {
        metrics.record_index_contract_states(index_contract_states_started.elapsed());
    }

    // Determine whether caught up, also allowing to fall back a little in that state. Use
    // saturating subtraction to handle the case where streams are temporarily out of order. The two
    // subscriptions (highest_blocks and finalized_blocks) are independent with no ordering
    // guarantee, so node_block_height < block.height may happen under certain rare conditions. This
    // will produce 0 when node_block_height < block.height, treating it as caught up. Using
    // BlockNumber::MAX when node_block_height initially is None obviously results in "not caught
    // up" and hence prevents from prematurely signaling readiness.
    let node_block_height = highest_block_on_node
        .read()
        .map(|BlockRef { height, .. }| height)
        .unwrap_or(BlockNumber::MAX);
    let distance = node_block_height.saturating_sub(block.height);
    let max_distance = if *caught_up {
        caught_up_max_distance + caught_up_leeway
    } else {
        caught_up_max_distance
    };
    let old_caught_up = *caught_up;
    *caught_up = distance <= max_distance;
    if old_caught_up != *caught_up {
        info!(caught_up:%; "caught-up status changed")
    }

    // Persist ledger state, then pin the contract states it flushed.
    let index_ledger_persist_started = Instant::now();
    let (new_ledger_state, ledger_state_key) =
        ledger_state.persist().context("persist ledger state")?;
    ledger_state = new_ledger_state;
    let pinned = tokio::task::block_in_place(LedgerState::pin_roots);
    if pinned.nodes > 0 || pinned.roots_pinned_on_write > 0 || pinned.roots_walked > 0 {
        debug!(
            block_height = block.height,
            pinned = pinned.nodes,
            roots_pinned_on_write = pinned.roots_pinned_on_write,
            roots_walked = pinned.roots_walked;
            "pinned contract states"
        );
    }
    if !pinned.failed_roots.is_empty() {
        warn!(
            block_height = block.height,
            failed_roots:? = pinned.failed_roots;
            "contract state roots reaching nodes missing from the ledger DB left unpinned"
        );
    }
    if let Some(metrics) = metrics {
        metrics.record_index_ledger_persist(index_ledger_persist_started.elapsed());
    }

    // Determine system parameters change if any.
    let system_parameters_change = determine_system_parameters_change(
        &block,
        d_parameter,
        terms_and_conditions,
        stored_system_parameters,
    );

    // Save the block with its related data and system parameters atomically.
    let index_storage_started = Instant::now();
    // The ledger state key is also returned below, for the next block.
    let (block, transactions) = id::assign(*next, block, transactions, ledger_state_key.clone());
    // What is needed once the block and its transactions are moved into storage.
    let next_identifiers = block.next;
    let (height, hash, parent_hash, protocol_version) = (
        block.height,
        block.hash,
        block.parent_hash,
        block.protocol_version,
    );
    let max_transaction_id = id::last_regular(&transactions);
    let addresses = transactions
        .iter()
        .flat_map(|transaction| match &transaction.transaction {
            Transaction::Regular(transaction) => transaction
                .created_unshielded_utxos
                .iter()
                .chain(transaction.spent_unshielded_utxos.iter()),
            Transaction::System(transaction) => {
                transaction.created_unshielded_utxos.iter().chain(&[])
            }
        })
        .map(|utxo| utxo.owner)
        .collect::<HashSet<_>>();
    let bridge_events = block
        .bridge_events()
        .map(|(id, event)| (id, event.clone()))
        .collect::<Vec<_>>();
    let stats = metrics.map(|_| {
        BlockStats::new(
            transactions
                .iter()
                .map(|transaction| &transaction.transaction),
        )
    });
    storage
        .save_block(
            block,
            transactions,
            *parent_protocol_version != Some(protocol_version),
            system_parameters_change.as_ref(),
            &contract_state_translations,
        )
        .await
        .context("save block")?;
    *next = next_identifiers;
    *parent_protocol_version = Some(protocol_version);
    if let Some(metrics) = metrics {
        metrics.record_index_storage(index_storage_started.elapsed());
    }

    // Keep the stored system parameters in step with the change just saved.
    if let Some(change) = system_parameters_change {
        stored_system_parameters.apply(change);
    }

    // Publish BlockIndexed.
    let index_publish_started = Instant::now();
    publisher
        .publish(&BlockIndexed {
            height,
            max_transaction_id,
            caught_up: *caught_up,
            protocol_version: protocol_version.into(),
        })
        .await
        .context("publish BlockIndexed event")?;

    // Publish UnshieldedUtxoIndexed events for affected addresses.
    for address in addresses {
        publisher
            .publish(&UnshieldedUtxoIndexed { address })
            .await
            .context("publish UnshieldedUtxoIndexed event")?;
    }

    // Publish BridgeEventIndexed for each c2m-bridge event.
    for (id, event) in bridge_events {
        publisher
            .publish(&BridgeEventIndexed {
                id,
                block_height: height,
                event,
            })
            .await
            .context("publish BridgeEventIndexed event")?;
    }
    if let Some(metrics) = metrics {
        metrics.record_index_publish(index_publish_started.elapsed());
    }

    // Update metrics.
    if let (Some(metrics), Some(stats)) = (metrics, stats) {
        metrics.update(height, &stats, node_block_height, *caught_up);
    }

    info!(
        hash:% = hash,
        height,
        parent_hash:% = parent_hash,
        protocol_version:? = protocol_version,
        distance,
        caught_up = *caught_up;
        "block indexed"
    );

    if let Some(metrics) = metrics {
        metrics.record_index_block(index_block_started.elapsed());
    }

    Ok((ledger_state, ledger_state_key))
}

/// The latest stored system parameters, read once at startup and then kept in step with the
/// changes saved. The chain indexer is their only writer.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
struct SystemParameters {
    d_parameter: Option<DParameter>,
    terms_and_conditions: Option<TermsAndConditions>,
}

impl SystemParameters {
    /// Read the latest stored system parameters.
    async fn load(storage: &impl Storage) -> anyhow::Result<Self> {
        let (d_parameter, terms_and_conditions) = tokio::try_join!(
            async {
                storage
                    .get_latest_d_parameter()
                    .await
                    .context("get latest D-parameter")
            },
            async {
                storage
                    .get_latest_terms_and_conditions()
                    .await
                    .context("get latest terms and conditions")
            },
        )?;

        Ok(Self {
            d_parameter,
            terms_and_conditions,
        })
    }

    /// Record a change once it is saved.
    fn apply(&mut self, change: SystemParametersChange) {
        if let Some(d_parameter) = change.d_parameter {
            self.d_parameter = Some(d_parameter);
        }
        if let Some(terms_and_conditions) = change.terms_and_conditions {
            self.terms_and_conditions = Some(terms_and_conditions);
        }
    }
}

/// Determine whether the system parameters carried on the block differ from the stored ones.
#[trace]
fn determine_system_parameters_change(
    block: &Block,
    d_parameter: Option<DParameter>,
    terms_and_conditions: Option<TermsAndConditions>,
    stored: &SystemParameters,
) -> Option<SystemParametersChange> {
    let SystemParameters {
        d_parameter: stored_d_param,
        terms_and_conditions: stored_tc,
    } = stored;

    // Determine what has changed.
    let d_param_changed = d_parameter.as_ref().is_some_and(|current_d| {
        stored_d_param.as_ref().is_none_or(|stored_d| {
            current_d.num_permissioned_candidates != stored_d.num_permissioned_candidates
                || current_d.num_registered_candidates != stored_d.num_registered_candidates
        })
    });

    let tc_changed = match (&terms_and_conditions, &stored_tc) {
        (Some(current_tc), Some(stored_tc)) => {
            current_tc.hash != stored_tc.hash || current_tc.url != stored_tc.url
        }
        (Some(_), None) => true,  // New T&C where none existed.
        (None, Some(_)) => false, // T&C removed - don't record this as a change.
        (None, None) => false,
    };

    if d_param_changed || tc_changed {
        let change = SystemParametersChange {
            block_height: block.height,
            block_hash: block.hash,
            timestamp: block.timestamp,
            d_parameter: if d_param_changed { d_parameter } else { None },
            terms_and_conditions: if tc_changed {
                terms_and_conditions
            } else {
                None
            },
        };

        debug!(
            block_height = block.height,
            d_param_changed,
            tc_changed;
            "system parameters changed"
        );

        Some(change)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        application::{
            Config, SystemParameters, determine_system_parameters_change, gc_budget,
            gc_catch_up_interval_default, get_next_block, index_block, run,
        },
        domain::{
            Block, BlockRef, ContractStateTranslation, DParameter, LatestContractAction,
            LedgerState, SystemParametersChange, TermsAndConditions,
            id::{self, Next},
            node,
            storage::Storage,
        },
    };
    use futures::stream;
    use indexer_common::{
        domain::{
            BlockHash, BlockNumber, ByteArray, ByteVec, LedgerVersion, Message, NetworkId,
            ProtocolVersion, Publisher, SerializedContractStateKey, SerializedLedgerStateKey,
            SerializedZswapStateKey, id::ContractAction as ContractActionId, ledger::Leases,
        },
        error::BoxError,
        infra::pool::sqlite::SqlitePool,
        startup::{Entry, Journal, Value},
        testing::init_ledger_db,
    };
    use parking_lot::RwLock;
    use std::{
        convert::Infallible,
        fs,
        num::{NonZeroU32, NonZeroUsize},
        path::Path,
        sync::{
            Arc, LazyLock,
            atomic::{AtomicUsize, Ordering},
        },
        task::Poll,
        time::{Duration, SystemTime},
    };
    use thiserror::Error;
    use tokio::{
        signal::unix::{SignalKind, signal},
        sync::watch,
    };
    use {crate::infra::storage::testing::storage, indoc::indoc};

    #[test]
    fn system_parameters_follow_saved_changes() {
        let d_parameter = |n| DParameter {
            num_permissioned_candidates: n,
            num_registered_candidates: n,
        };
        let terms_and_conditions = TermsAndConditions {
            hash: Default::default(),
            url: "https://example.com/terms".to_string(),
        };
        let change = |d_parameter, terms_and_conditions| SystemParametersChange {
            block_height: 1,
            block_hash: Default::default(),
            timestamp: 0,
            d_parameter,
            terms_and_conditions,
        };
        let mut stored = SystemParameters {
            d_parameter: None,
            terms_and_conditions: None,
        };

        stored.apply(change(
            Some(d_parameter(1)),
            Some(terms_and_conditions.clone()),
        ));
        assert_eq!(stored.d_parameter, Some(d_parameter(1)));
        assert_eq!(
            stored.terms_and_conditions,
            Some(terms_and_conditions.clone())
        );

        // A change carries only what changed; the rest stays as stored.
        stored.apply(change(Some(d_parameter(2)), None));
        assert_eq!(stored.d_parameter, Some(d_parameter(2)));
        assert_eq!(stored.terms_and_conditions, Some(terms_and_conditions));
    }

    // A change is recorded once: it is compared with the stored parameters, which follow each
    // change saved, and only what changed is recorded.
    #[test]
    fn system_parameters_change_is_recorded_once() {
        let (block, _) = <(Block, Vec<_>)>::from(BLOCK_1.to_owned());
        let d_parameter = |n| DParameter {
            num_permissioned_candidates: n,
            num_registered_candidates: n,
        };
        let terms_and_conditions = |url: &str| TermsAndConditions {
            hash: Default::default(),
            url: url.to_owned(),
        };
        let mut stored = SystemParameters {
            d_parameter: None,
            terms_and_conditions: None,
        };

        // What each block records, given what it carries, saving and applying any change.
        let mut record = |d_parameter, terms_and_conditions| {
            let change = determine_system_parameters_change(
                &block,
                d_parameter,
                terms_and_conditions,
                &stored,
            );
            let recorded = change.as_ref().map(|change| {
                (
                    change.d_parameter.clone(),
                    change.terms_and_conditions.clone(),
                )
            });
            if let Some(change) = change {
                stored.apply(change);
            }
            recorded
        };

        let (d1, d2) = (d_parameter(1), d_parameter(2));
        let (tc1, tc2) = (terms_and_conditions("a"), terms_and_conditions("b"));
        assert_eq!(
            record(Some(d1.clone()), Some(tc1.clone())),
            Some((Some(d1.clone()), Some(tc1.clone()))),
            "first values"
        );
        assert_eq!(record(Some(d1), Some(tc1.clone())), None, "unchanged");
        assert_eq!(
            record(Some(d2.clone()), Some(tc1)),
            Some((Some(d2.clone()), None)),
            "only the D-parameter changed"
        );
        assert_eq!(record(Some(d2), None), None, "T&C removed");
        assert_eq!(record(None, None), None, "nothing carried");
        assert_eq!(
            record(None, Some(tc2.clone())),
            Some((None, Some(tc2))),
            "only the T&C changed"
        );
    }

    // After a restart the latest saved system parameters are read back from the database, so the
    // node's unchanged parameters record nothing and only what the node changed is recorded.
    #[tokio::test]
    async fn system_parameters_are_loaded_after_a_restart() -> anyhow::Result<()> {
        let (_dir, _pool, mut storage) = storage().await;

        let d_parameter = |n| DParameter {
            num_permissioned_candidates: n,
            num_registered_candidates: n,
        };
        let terms_and_conditions = TermsAndConditions {
            hash: Default::default(),
            url: "https://example.com/terms".to_owned(),
        };

        // Block 0 saves both parameters, block 1 a new D-parameter only.
        let blocks = [
            (
                &*BLOCK_0,
                Some(d_parameter(1)),
                Some(terms_and_conditions.clone()),
            ),
            (&*BLOCK_1, Some(d_parameter(2)), None),
        ];
        for (block, d_parameter, terms_and_conditions) in blocks {
            let (block, _) = <(Block, Vec<_>)>::from(block.to_owned());
            let change = SystemParametersChange {
                block_height: block.height,
                block_hash: block.hash,
                timestamp: block.timestamp,
                d_parameter,
                terms_and_conditions,
            };
            let (block, transactions) =
                id::assign(Next::default(), block, vec![], Default::default());
            storage
                .save_block(block, transactions, true, Some(&change), &[])
                .await?;
        }

        // Restart: the stored system parameters are the latest of each.
        let stored = SystemParameters::load(&storage).await?;
        assert_eq!(stored.d_parameter, Some(d_parameter(2)));
        assert_eq!(
            stored.terms_and_conditions,
            Some(terms_and_conditions.clone())
        );

        let (block, _) = <(Block, Vec<_>)>::from(BLOCK_1.to_owned());
        let change = determine_system_parameters_change(
            &block,
            Some(d_parameter(2)),
            Some(terms_and_conditions.clone()),
            &stored,
        );
        assert!(change.is_none(), "the node's unchanged parameters");

        let change = determine_system_parameters_change(
            &block,
            Some(d_parameter(3)),
            Some(terms_and_conditions),
            &stored,
        )
        .expect("the node changed the D-parameter");
        assert_eq!(change.d_parameter, Some(d_parameter(3)));
        assert_eq!(change.terms_and_conditions, None);

        Ok(())
    }

    // No two consecutive stored D-parameters are equal, across a restart too: a block records the
    // node's D-parameter only when it differs from the latest stored.
    #[tokio::test]
    async fn no_two_consecutive_d_parameters_are_equal() -> anyhow::Result<()> {
        let (_dir, pool, mut storage) = storage().await;

        let d_parameter = |n| DParameter {
            num_permissioned_candidates: n,
            num_registered_candidates: n,
        };
        // The node's D-parameter at each block; `None` marks a restart.
        let reported = [
            Some(1),
            Some(1),
            None,
            Some(1),
            Some(2),
            None,
            Some(2),
            Some(2),
            Some(1),
        ];

        let mut stored = SystemParameters::load(&storage).await?;
        let mut height = 0;
        for reported in reported {
            let Some(reported) = reported else {
                stored = SystemParameters::load(&storage).await?;
                continue;
            };

            let (block, _) = <(Block, Vec<_>)>::from(BLOCK_1.to_owned());
            let block = Block {
                hash: ByteArray([height as u8 + 1; 32]),
                height,
                ..block
            };
            let change = determine_system_parameters_change(
                &block,
                Some(d_parameter(reported)),
                None,
                &stored,
            );
            let (block, transactions) =
                id::assign(Next::default(), block, vec![], Default::default());
            storage
                .save_block(block, transactions, true, change.as_ref(), &[])
                .await?;
            if let Some(change) = change {
                stored.apply(change);
            }
            height += 1;
        }

        let saved = sqlx::query_as::<_, (i64, i32)>(indoc! {"
            SELECT block_height, num_permissioned_candidates
            FROM system_parameters_d
            ORDER BY block_height
        "})
        .fetch_all(&*pool)
        .await?;
        assert_eq!(saved, [(0, 1), (3, 2), (6, 1)]);

        Ok(())
    }

    #[test]
    fn test_gc_budget() {
        let bound = Duration::from_millis(200);
        let interval = NonZeroU32::new(25).unwrap();

        assert_eq!(gc_budget(bound, interval, 24), None);
        assert_eq!(gc_budget(bound, interval, 25), Some(Duration::from_secs(5)));

        // Right after catching up, blocks_since_gc can be far beyond the tip interval: the pass is
        // due, but its budget must still cover only the tip interval.
        assert_eq!(
            gc_budget(bound, interval, 499),
            Some(Duration::from_secs(5))
        );

        // While catching up, a pass covers the whole catch-up interval: with the default config
        // (gc_bound 200ms, gc_catch_up_interval 500) that is a budget of up to 100s.
        let catch_up_interval = gc_catch_up_interval_default();
        assert_eq!(gc_budget(bound, catch_up_interval, 499), None);
        assert_eq!(
            gc_budget(bound, catch_up_interval, 500),
            Some(Duration::from_secs(100))
        );

        assert_eq!(gc_budget(Duration::ZERO, interval, 25), None);
        assert_eq!(
            gc_budget(Duration::MAX, NonZeroU32::MAX, u32::MAX),
            Some(Duration::MAX)
        );
    }

    /// An error from the block stream is returned as an error, so indexing stops at the failing
    /// block rather than taking the next one in its place.
    #[tokio::test]
    async fn test_block_stream_error_propagates() -> Result<(), BoxError> {
        let mut blocks = stream::iter([
            Ok(BLOCK_0.to_owned()),
            Err(BlockError),
            Ok(BLOCK_2.to_owned()),
        ]);

        let first = get_next_block(&mut blocks).await?;
        assert_eq!(first.height, 0);
        assert!(get_next_block(&mut blocks).await.is_err());

        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_indexes_the_blocks_of_the_stream() -> Result<(), BoxError> {
        // The stream yields the genesis block, then ends: run indexes and publishes the block,
        // then fails for want of the next one.
        let _ledger_db = init_ledger_db().await?;
        let genesis = ByteVec::from(fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../indexer-common/tests/v8_genesis_undeployed_0_22_0.raw"),
        )?);
        let block_0 = node::Block {
            state_key: LedgerState::from_genesis(&genesis, LedgerVersion::V8)?.state_key()?,
            genesis_ledger_state: Some(genesis),
            ..BLOCK_0.to_owned()
        };
        let config = Config {
            network_id: NetworkId::try_from("undeployed".to_string())?,
            caught_up_max_distance: 10,
            caught_up_leeway: 5,
            gc_bound: Duration::ZERO,
            gc_interval: NonZeroU32::MIN,
            gc_catch_up_interval: NonZeroU32::MIN,
            arena_metrics_interval: 0,
            ledger_state_retention: NonZeroUsize::MIN,
            decode_cpu_threads: NonZeroUsize::MIN,
        };
        let blocks = |start: Option<BlockRef>| {
            assert!(start.is_none(), "an empty storage starts at genesis");
            let blocks = stream::iter([Ok::<_, BlockError>(block_0)]);
            let (_, finalized) = watch::channel(None);
            (blocks, finalized)
        };
        let published = CountingPublisher::default();
        let sigterm = signal(SignalKind::user_defined1())?;

        let error = run(
            config,
            false,
            blocks,
            MockStorage::default(),
            published.clone(),
            Leases::new(SqlitePool::new(Default::default()).await?),
            sigterm,
        )
        .await
        .expect_err("the stream ends");
        assert!(
            format!("{error:#}").contains("no more block from node"),
            "{error:#}"
        );
        assert_eq!(
            published.0.load(Ordering::SeqCst),
            1,
            "block 0 is published"
        );

        Ok(())
    }

    /// Each run of a protocol version is recorded once, at its first block, also across a restart:
    /// the first block after a restart starts a run only if its version differs from that of the
    /// highest stored block.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_records_each_protocol_version_run_across_a_restart() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let (_dir, pool, storage) = storage().await;
        let genesis = ByteVec::from(fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../indexer-common/tests/v8_genesis_undeployed_0_22_0.raw"),
        )?);
        // Both of ledger version 8, so no block translates the ledger state.
        let v1 = *PROTOCOL_VERSION;
        let v2 = ProtocolVersion::try_from(1_000_000_u32)?;
        let hash = |height: BlockNumber| ByteArray([height as u8 + 1; 32]);
        // The state key after each empty block, as the node reports it.
        let mut ledger_state = LedgerState::from_genesis(&genesis, LedgerVersion::V8)?;
        let mut state_keys = vec![ledger_state.state_key()?];
        for height in 1..=3 {
            ledger_state.apply_transactions(
                vec![],
                BlockRef {
                    hash: hash(height),
                    height,
                },
                hash(height - 1),
                0,
                0,
                false,
            )?;
            state_keys.push(ledger_state.state_key()?);
        }
        let block = |height: BlockNumber, protocol_version| node::Block {
            hash: hash(height),
            height,
            protocol_version,
            parent_hash: if height == 0 {
                ZERO_HASH
            } else {
                hash(height - 1)
            },
            state_key: state_keys[height as usize].clone(),
            ..BLOCK_0.to_owned()
        };
        let block_0 = node::Block {
            genesis_ledger_state: Some(genesis.clone()),
            ..block(0, v1)
        };

        // Blocks 0 and 1 of v1; after a restart, block 2 of v1 and block 3 of v2.
        let runs = [
            (None, vec![block_0, block(1, v1)]),
            (Some(1), vec![block(2, v1), block(3, v2)]),
        ];
        let config = Config {
            network_id: NetworkId::try_from("undeployed".to_string())?,
            caught_up_max_distance: 10,
            caught_up_leeway: 5,
            gc_bound: Duration::ZERO,
            gc_interval: NonZeroU32::MIN,
            gc_catch_up_interval: NonZeroU32::MIN,
            arena_metrics_interval: 0,
            ledger_state_retention: NonZeroUsize::MIN,
            decode_cpu_threads: NonZeroUsize::MIN,
        };
        for (start_height, blocks) in runs {
            let blocks = move |start: Option<BlockRef>| {
                assert_eq!(start.map(|start| start.height), start_height);
                let blocks = stream::iter(blocks.into_iter().map(Ok::<_, BlockError>));
                let (_, finalized) = watch::channel(None);
                (blocks, finalized)
            };
            let error = run(
                config.clone(),
                false,
                blocks,
                storage.clone(),
                CountingPublisher::default(),
                Leases::new(pool.clone()),
                signal(SignalKind::user_defined1())?,
            )
            .await
            .expect_err("the stream ends");
            assert!(
                format!("{error:#}").contains("no more block from node"),
                "{error:#}"
            );
        }

        let runs = sqlx::query_as::<_, (i64, i64)>(
            "SELECT block_height, protocol_version FROM protocol_versions ORDER BY block_height",
        )
        .fetch_all(&*pool)
        .await?;
        assert_eq!(runs, [(0, v1.into_i64()), (3, v2.into_i64())]);

        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_fails_when_the_block_stream_panics() -> Result<(), BoxError> {
        // As when sourcing panics: the stream panics and the finalized watch closes, and the
        // closed watch must not end `run` successfully ahead of the panic.
        let _ledger_db = init_ledger_db().await?;
        let config = Config {
            network_id: NetworkId::try_from("undeployed".to_string())?,
            caught_up_max_distance: 10,
            caught_up_leeway: 5,
            gc_bound: Duration::ZERO,
            gc_interval: NonZeroU32::MIN,
            gc_catch_up_interval: NonZeroU32::MIN,
            arena_metrics_interval: 0,
            ledger_state_retention: NonZeroUsize::MIN,
            decode_cpu_threads: NonZeroUsize::MIN,
        };
        let blocks = |_| {
            let blocks = stream::poll_fn(|_| -> Poll<Option<Result<node::Block, BlockError>>> {
                panic!("sourcing panicked")
            });
            let (_, finalized) = watch::channel(None);
            (blocks, finalized)
        };
        let sigterm = signal(SignalKind::user_defined1())?;

        let error = run(
            config,
            false,
            blocks,
            MockStorage::default(),
            NoopPublisher,
            Leases::new(SqlitePool::new(Default::default()).await?),
            sigterm,
        )
        .await
        .expect_err("the panic fails run");
        assert!(
            format!("{error:#}").contains("index_blocks_task panicked"),
            "{error:#}"
        );

        Ok(())
    }

    /// The `StateKey` guard in `index_block`. At genesis a node key equal to the key of the genesis
    /// state takes the post-block-0 path and the block is saved. A node key the indexer does not
    /// reproduce, at genesis (taking the pre-block-0 path) or at a later block, halts indexing with
    /// the "ledger state root mismatch" error before anything is saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_index_block_validates_state_key() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;

        let network_id = NetworkId::try_from("undeployed".to_string())?;
        let genesis = ByteVec::from(fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../indexer-common/tests/v8_genesis_undeployed_0_22_0.raw"),
        )?);
        let genesis_state_key =
            LedgerState::from_genesis(&genesis, LedgerVersion::V8)?.state_key()?;
        let wrong_state_key = ByteVec::from(vec![0; genesis_state_key.as_ref().len()]);
        let mut storage = MockStorage::default();

        let index = async |block: node::Block, ledger_state, storage: &mut MockStorage| {
            index_block(
                0,
                0,
                block,
                ledger_state,
                &network_id,
                &Arc::new(RwLock::new(None)),
                &mut false,
                &mut 0,
                &mut None,
                &mut Next::default(),
                storage,
                &mut SystemParameters {
                    d_parameter: None,
                    terms_and_conditions: None,
                },
                &NoopPublisher,
                None,
            )
            .await
        };
        let fresh_ledger_state = || LedgerState::new(network_id.clone(), LedgerVersion::OLDEST);
        let assert_mismatch = |result: anyhow::Result<_>| {
            let Err(error) = result else {
                panic!("state key mismatch fails indexing");
            };
            assert!(
                format!("{error:#}").contains("ledger state root mismatch"),
                "unexpected error: {error:#}"
            );
        };

        // Genesis, node key unknown to the indexer: pre-block-0 path, then the guard bails.
        let block_0 = node::Block {
            state_key: wrong_state_key.clone(),
            genesis_ledger_state: Some(genesis.clone()),
            ..BLOCK_0.to_owned()
        };
        assert_mismatch(index(block_0, fresh_ledger_state()?, &mut storage).await);
        assert_eq!(storage.saved_blocks, 0);

        // Genesis, node key equal to the genesis state's: post-block-0 path, the guard passes.
        let block_0 = node::Block {
            state_key: genesis_state_key.clone(),
            genesis_ledger_state: Some(genesis.clone()),
            ..BLOCK_0.to_owned()
        };
        let (ledger_state, _) = index(block_0, fresh_ledger_state()?, &mut storage).await?;
        assert_eq!(storage.saved_blocks, 1);
        assert_eq!(ledger_state.state_key()?, genesis_state_key);

        // A later block whose node key the indexer does not reproduce: the guard bails.
        let block_1 = node::Block {
            state_key: wrong_state_key,
            ..BLOCK_1.to_owned()
        };
        assert_mismatch(index(block_1, ledger_state, &mut storage).await);
        assert_eq!(storage.saved_blocks, 1);

        // Genesis, node key equal to the genesis state plus block 0: pre-block-0 path, the guard
        // passes. A non-zero timestamp makes applying block 0 change the key, so the node key
        // cannot also match the genesis state and select the post-block-0 path.
        let block_0 = node::Block {
            timestamp: 1_000,
            genesis_ledger_state: Some(genesis.clone()),
            ..BLOCK_0.to_owned()
        };
        let mut expected_ledger_state = LedgerState::from_genesis(&genesis, LedgerVersion::V8)?;
        expected_ledger_state.apply_transactions(
            [],
            BlockRef {
                hash: block_0.hash,
                height: block_0.height,
            },
            block_0.parent_hash,
            block_0.timestamp,
            block_0.timestamp,
            false,
        )?;
        let expected_state_key = expected_ledger_state.state_key()?;
        assert_ne!(expected_state_key, genesis_state_key);
        let block_0 = node::Block {
            state_key: expected_state_key.clone(),
            ..block_0
        };
        let (ledger_state, _) = index(block_0, fresh_ledger_state()?, &mut storage).await?;
        assert_eq!(storage.saved_blocks, 2);
        assert_eq!(ledger_state.state_key()?, expected_state_key);

        Ok(())
    }

    /// A system parameters change is applied to the stored system parameters only once its block is
    /// saved: a failed save leaves them as they were, so the retried block records the change.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_index_block_applies_system_parameters_once_saved() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;

        let network_id = NetworkId::try_from("undeployed".to_string())?;
        let d_parameter = DParameter {
            num_permissioned_candidates: 1,
            num_registered_candidates: 1,
        };
        let genesis = ByteVec::from(fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../indexer-common/tests/v8_genesis_undeployed_0_22_0.raw"),
        )?);
        let block_0 = node::Block {
            state_key: LedgerState::from_genesis(&genesis, LedgerVersion::V8)?.state_key()?,
            d_parameter: Some(d_parameter.clone()),
            genesis_ledger_state: Some(genesis),
            ..BLOCK_0.to_owned()
        };
        let mut stored_system_parameters = SystemParameters {
            d_parameter: None,
            terms_and_conditions: None,
        };

        let index = async |storage: &mut MockStorage,
                           stored_system_parameters: &mut SystemParameters| {
            index_block(
                0,
                0,
                block_0.clone(),
                LedgerState::new(network_id.clone(), LedgerVersion::OLDEST)?,
                &network_id,
                &Arc::new(RwLock::new(None)),
                &mut false,
                &mut 0,
                &mut None,
                &mut Next::default(),
                storage,
                stored_system_parameters,
                &NoopPublisher,
                None,
            )
            .await
        };

        let mut storage = MockStorage {
            fail_saves: true,
            ..Default::default()
        };
        let result = index(&mut storage, &mut stored_system_parameters).await;
        assert!(result.is_err(), "the save fails");
        assert_eq!(stored_system_parameters.d_parameter, None, "not applied");

        let mut storage = MockStorage::default();
        index(&mut storage, &mut stored_system_parameters).await?;
        let saved_d_parameters = storage
            .saved_system_parameters_changes
            .into_iter()
            .map(|change| change.d_parameter)
            .collect::<Vec<_>>();
        assert_eq!(
            saved_d_parameters,
            [Some(d_parameter.clone())],
            "saved with the retried block"
        );
        assert_eq!(stored_system_parameters.d_parameter, Some(d_parameter));

        Ok(())
    }

    /// An empty storage counting saved blocks and keeping their system parameters changes, failing
    /// every save if told to.
    #[derive(Clone, Default)]
    struct MockStorage {
        saved_blocks: usize,
        saved_system_parameters_changes: Vec<SystemParametersChange>,
        fail_saves: bool,
    }

    impl Storage for MockStorage {
        async fn save_block(
            &mut self,
            _block: id::Block,
            _transactions: Vec<id::Transaction>,
            _new_protocol_version: bool,
            system_parameters_change: Option<&SystemParametersChange>,
            _contract_state_translations: &[(ContractActionId, ContractStateTranslation)],
        ) -> Result<(), sqlx::Error> {
            if self.fail_saves {
                return Err(sqlx::Error::PoolClosed);
            }
            self.saved_blocks += 1;
            self.saved_system_parameters_changes
                .extend(system_parameters_change.cloned());
            Ok(())
        }

        async fn get_next_ids(&self) -> Result<Next, sqlx::Error> {
            Ok(Next::default())
        }

        async fn get_latest_contract_actions(
            &self,
        ) -> Result<Vec<(ContractActionId, LatestContractAction)>, sqlx::Error> {
            Ok(vec![])
        }

        async fn get_highest_block(
            &self,
        ) -> Result<Option<(BlockRef, ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error>
        {
            Ok(None)
        }

        async fn get_highest_block_timestamp(&self) -> Result<Option<u64>, sqlx::Error> {
            Ok(None)
        }

        async fn get_newest_ledger_state_keys(
            &self,
            _limit: NonZeroUsize,
        ) -> Result<Vec<(ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error> {
            Ok(vec![])
        }

        async fn get_transaction_count(&self) -> Result<u64, sqlx::Error> {
            Ok(0)
        }

        async fn get_contract_action_count(&self) -> Result<(u64, u64, u64), sqlx::Error> {
            Ok((0, 0, 0))
        }

        async fn contract_actions_without_state_keys_exist(&self) -> Result<bool, sqlx::Error> {
            Ok(false)
        }

        async fn get_latest_d_parameter(&self) -> Result<Option<DParameter>, sqlx::Error> {
            Ok(None)
        }

        async fn get_latest_terms_and_conditions(
            &self,
        ) -> Result<Option<TermsAndConditions>, sqlx::Error> {
            Ok(None)
        }

        async fn get_contract_state_keys(
            &self,
        ) -> Result<
            (
                Vec<SerializedContractStateKey>,
                Vec<SerializedZswapStateKey>,
            ),
            sqlx::Error,
        > {
            Ok((vec![], vec![]))
        }
    }

    impl Journal for MockStorage {
        async fn latest(&self, _id: &str) -> Result<Option<Entry<Value>>, BoxError> {
            Ok(None)
        }

        async fn append(
            &self,
            _id: &str,
            _version: u32,
            _state: Value,
            _started_at: SystemTime,
            _ended_at: SystemTime,
        ) -> Result<(), BoxError> {
            Ok(())
        }
    }

    #[derive(Clone)]
    struct NoopPublisher;

    impl Publisher for NoopPublisher {
        type Error = Infallible;

        async fn publish<T: Message + Send + Sync>(&self, _message: &T) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    /// A publisher counting the messages it publishes.
    #[derive(Clone, Default)]
    struct CountingPublisher(Arc<AtomicUsize>);

    impl Publisher for CountingPublisher {
        type Error = Infallible;

        async fn publish<T: Message + Send + Sync>(&self, _message: &T) -> Result<(), Self::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    static BLOCK_0: LazyLock<node::Block> = LazyLock::new(|| node::Block {
        hash: BLOCK_0_HASH,
        height: 0,
        protocol_version: *PROTOCOL_VERSION,
        parent_hash: ZERO_HASH,
        author: Default::default(),
        timestamp: Default::default(),
        state_key: Default::default(),
        event_count: 0,
        transactions: Default::default(),
        dust_registration_events: Default::default(),
        bridge_events: Default::default(),
        d_parameter: None,
        terms_and_conditions: None,
        genesis_ledger_state: None,
    });

    static BLOCK_1: LazyLock<node::Block> = LazyLock::new(|| node::Block {
        hash: BLOCK_1_HASH,
        height: 1,
        protocol_version: *PROTOCOL_VERSION,
        parent_hash: BLOCK_0_HASH,
        author: Default::default(),
        timestamp: Default::default(),
        state_key: Default::default(),
        event_count: 0,
        transactions: Default::default(),
        dust_registration_events: Default::default(),
        bridge_events: Default::default(),
        d_parameter: None,
        terms_and_conditions: None,
        genesis_ledger_state: None,
    });

    static BLOCK_2: LazyLock<node::Block> = LazyLock::new(|| node::Block {
        hash: BLOCK_2_HASH,
        height: 2,
        protocol_version: *PROTOCOL_VERSION,
        parent_hash: BLOCK_1_HASH,
        author: Default::default(),
        timestamp: Default::default(),
        state_key: Default::default(),
        event_count: 0,
        transactions: Default::default(),
        dust_registration_events: Default::default(),
        bridge_events: Default::default(),
        d_parameter: None,
        terms_and_conditions: None,
        genesis_ledger_state: None,
    });

    const ZERO_HASH: BlockHash = ByteArray([0; 32]);

    const BLOCK_0_HASH: BlockHash = ByteArray([1; 32]);
    const BLOCK_1_HASH: BlockHash = ByteArray([2; 32]);
    const BLOCK_2_HASH: BlockHash = ByteArray([3; 32]);

    #[allow(clippy::zero_prefixed_literal)]
    static PROTOCOL_VERSION: LazyLock<ProtocolVersion> =
        LazyLock::new(|| 0_022_000_u32.try_into().unwrap());

    #[derive(Debug, Error)]
    #[error("cannot source block")]
    struct BlockError;
}
