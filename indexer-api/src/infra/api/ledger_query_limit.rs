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

//! Process-global concurrency limit for ledger-DB-backed GraphQL resolvers.
//!
//! Resolvers that materialize ledger state drive storage-core's synchronous `DB`
//! (`indexer-common/src/infra/ledger_db/v1_1.rs`) via `block_in_place`. That call does *not*
//! consume the worker: tokio hands the worker's core to a freshly spawned blocking-pool thread
//! (`spawn_blocking(move || run(worker))`, `multi_thread/worker.rs`) and the calling thread then
//! sits in `Handle::current().block_on` for the duration of the ledger walk. Live cores therefore
//! stay at `worker_threads` no matter how many walks are in flight; what grows is the **blocking
//! pool**, roughly one thread per concurrent walk.
//!
//! The pool is capped at `max_blocking_threads + worker_threads`
//! (`runtime/builder.rs`, `build_threaded_runtime`). At the cap the next core handoff is queued with
//! no thread to run it (`runtime/blocking/pool.rs`), so cores go dark one by one until the runtime
//! stops making progress and even `/live` stops answering. Nothing else in either binary is a
//! meaningful user of the blocking pool, so ledger walks are the only realistic way to reach the
//! cap — and unauthenticated queries such as `dustGenerationMerkleTreeUpdate` reach the walk with no
//! credentials, passing every existing limit (`max_complexity`, `limit_depth`, the WebSocket-only
//! subscription quota). Issue #595, "amber-heron".
//!
//! Memory bites before the cap does: blocking threads inherit `thread_stack_size` (24 MiB in both
//! `config.yaml`s), and ledger deserialization is deliberately deep-recursive, so hundreds of
//! concurrent walks commit stacks in the gigabytes.
//!
//! [`LedgerQueryLimiter`] bounds concurrent walks with a shared [`Semaphore`], and with them the
//! blocking threads and stacks they occupy (see [`default_permits`]). Every ledger-DB-touching
//! resolver acquires one permit *for the duration of its ledger work and no longer*: one-shot
//! queries hold it across their single walk, and subscriptions acquire per emitted item rather
//! than once per stream, so a long-lived subscription never pins a permit while idle.
//!
//! More permits do not make walks run in parallel. They all go through the one read-only ledger
//! arena, whose storage-core backend takes a lock around each ledger DB call, so its walks issue
//! one DB call at a time whatever the permits and connections: permits above one only overlap
//! the work between DB calls. Walking in parallel needs a storage per walk, which storage-core
//! does not offer yet (its default storage is one per DB type, with no scoped override).

use metrics::{Counter, Gauge, counter, gauge};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Cap for the Tokio blocking pool, applied explicitly rather than left at tokio's default of 512:
/// at the configured 24 MiB stack size that default is ~12 GiB of thread stacks, and the pool's
/// only real user is the `block_in_place` core handoff of a ledger walk.
pub const DEFAULT_MAX_BLOCKING_THREADS: NonZeroUsize = NonZeroUsize::new(64).unwrap();

/// Fraction of the ledger DB's connection pool that *all* arena work may occupy by default. It
/// gets half; the rest stays available to every other resolver sharing that pool, so an arena
/// storm degrades into latency for arena work rather than connection starvation for the whole API
/// — readiness probes included.
///
/// The budget is shared, not per-limiter: [`ContractStateCache`](super::contract_state_cache)
/// bounds its own arena loads with a second semaphore, and the connection pool and the blocking
/// pool see the sum. [`default_permits`] therefore subtracts that cache's allowance rather than
/// claiming the whole half for ledger queries.
const ARENA_POOL_SHARE: usize = 2;

/// Blocking threads left outside the ledger-query budget when the connection pool would otherwise
/// justify more permits than the pool cap allows, so a small `max_blocking_threads` still leaves
/// room for the core handoffs of unrelated blocking work.
const BLOCKING_POOL_RESERVE: usize = 1;

/// Default number of concurrent ledger queries: the arena's share of the ledger DB's connection
/// pool, less what [`ContractStateCache`](super::contract_state_cache) may already be loading,
/// capped below `max_blocking_threads` and clamped to at least one.
///
/// The read-only ledger pool is the basis, as the default caps how many walks are resident at
/// once, each holding a blocking thread; the walks themselves serialize on the read-only arena's
/// lock (see the [module](self) doc), so the default stays small: 16 connections give the arena
/// 8, of which the cache holds up to 6, leaving 2 here.
///
/// `contract_state_loads` is that cache's own bound. Both limiters draw on one arena and one
/// blocking pool, so the default budgets against it.
pub fn default_permits(
    ledger_db_max_connections: NonZeroUsize,
    contract_state_loads: usize,
    max_blocking_threads: NonZeroUsize,
) -> NonZeroUsize {
    let arena_budget = ledger_db_max_connections.get() / ARENA_POOL_SHARE;
    let by_connections = arena_budget.saturating_sub(contract_state_loads);
    let by_blocking_pool = max_blocking_threads
        .get()
        .saturating_sub(BLOCKING_POOL_RESERVE);

    NonZeroUsize::new(by_connections.min(by_blocking_pool)).unwrap_or(NonZeroUsize::MIN)
}

/// Reject a configured bound that cannot bound anything: at or above the blocking-pool cap, ledger
/// queries can still drive the pool to exhaustion and wedge the runtime.
pub fn validate_permits(
    permits: NonZeroUsize,
    max_blocking_threads: NonZeroUsize,
) -> Result<(), InvalidLedgerQueryConcurrency> {
    if permits >= max_blocking_threads {
        Err(InvalidLedgerQueryConcurrency {
            permits,
            max_blocking_threads,
        })
    } else {
        Ok(())
    }
}

/// `ledger_query_concurrency` is large enough to defeat its own purpose.
#[derive(Debug, thiserror::Error)]
#[error(
    "ledger_query_concurrency ({permits}) must stay below max_blocking_threads \
     ({max_blocking_threads}); at or above it, ledger queries can exhaust the blocking pool and \
     wedge the runtime"
)]
pub struct InvalidLedgerQueryConcurrency {
    permits: NonZeroUsize,
    max_blocking_threads: NonZeroUsize,
}

/// Process-global limit on concurrent ledger-DB-backed resolvers. Cheaply cloneable; every clone
/// shares one semaphore and one set of metrics.
#[derive(Debug, Clone)]
pub struct LedgerQueryLimiter {
    semaphore: Arc<Semaphore>,
    metrics: Arc<LedgerQueryMetrics>,
}

impl LedgerQueryLimiter {
    /// Create a limiter allowing `permits` concurrent ledger queries.
    pub fn new(permits: NonZeroUsize) -> Self {
        let metrics = LedgerQueryMetrics::default();
        metrics.permits.set(permits.get() as f64);

        Self {
            semaphore: Arc::new(Semaphore::new(permits.get())),
            metrics: Arc::new(metrics),
        }
    }

    /// Acquire one permit, waiting (without occupying a worker) if all are in use. Hold the
    /// returned [`LedgerQueryPermit`] only for the ledger-DB work itself and drop it immediately
    /// after; in a subscription, acquire once per emitted item, never once per stream.
    pub async fn acquire(&self) -> LedgerQueryPermit {
        // Count the wait through a guard rather than a bare increment/decrement pair: this future
        // is dropped whenever the client disconnects, which under exactly the load this bounds is
        // the common case, and a dropped future must not leave the gauge incremented forever.
        let waiting = WaitingGuard::new(&self.metrics);

        // The semaphore is never closed, so `acquire_owned` cannot fail.
        let permit = Arc::clone(&self.semaphore)
            .acquire_owned()
            .await
            .expect("ledger query semaphore is never closed");
        drop(waiting);

        self.metrics.in_flight.increment(1.0);
        self.metrics.acquired_total.increment(1);

        LedgerQueryPermit {
            _permit: permit,
            in_flight: self.metrics.in_flight.clone(),
        }
    }

    #[cfg(test)]
    fn available_permits(&self) -> usize {
        self.semaphore.available_permits()
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.metrics.waiting_count.load(Ordering::Relaxed)
    }
}

/// RAII guard for one in-flight ledger query. On drop it releases the semaphore permit and
/// decrements the in-flight gauge.
#[derive(Debug)]
pub struct LedgerQueryPermit {
    _permit: OwnedSemaphorePermit,
    in_flight: Gauge,
}

impl Drop for LedgerQueryPermit {
    fn drop(&mut self) {
        self.in_flight.decrement(1.0);
    }
}

/// Counts one caller queued for a permit for as long as it lives, including when the awaiting
/// future is dropped rather than completed.
struct WaitingGuard {
    metrics: Arc<LedgerQueryMetrics>,
}

impl WaitingGuard {
    fn new(metrics: &Arc<LedgerQueryMetrics>) -> Self {
        let metrics = Arc::clone(metrics);
        metrics.set_waiting(metrics.waiting_count.fetch_add(1, Ordering::Relaxed) + 1);

        Self { metrics }
    }
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let waiting = self.metrics.waiting_count.fetch_sub(1, Ordering::Relaxed) - 1;
        self.metrics.set_waiting(waiting);
    }
}

#[derive(Debug)]
struct LedgerQueryMetrics {
    /// Configured permit count (the concurrency bound).
    permits: Gauge,
    /// Ledger queries currently holding a permit.
    in_flight: Gauge,
    /// Callers currently waiting for a permit.
    waiting: Gauge,
    /// Total permits handed out since start.
    acquired_total: Counter,
    /// Source of truth behind `waiting`: the gauge is set from it so a dropped waiter cannot leave
    /// the two out of step.
    waiting_count: AtomicUsize,
}

impl LedgerQueryMetrics {
    fn set_waiting(&self, waiting: usize) {
        self.waiting.set(waiting as f64);
    }
}

impl Default for LedgerQueryMetrics {
    fn default() -> Self {
        Self {
            permits: gauge!("indexer_ledger_query_permits"),
            in_flight: gauge!("indexer_ledger_query_in_flight"),
            waiting: gauge!("indexer_ledger_query_waiting"),
            acquired_total: counter!("indexer_ledger_query_acquired_total"),
            waiting_count: AtomicUsize::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A ledger DB pool wide enough that the arena share, not the one-permit floor, decides.
    const WIDE_POOL_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(25).unwrap();

    /// `contract_state_cache.max_concurrent_loads` in `config.yaml`.
    const CONTRACT_STATE_LOADS: usize = 6;

    #[test]
    fn permits_default_to_the_arena_share_less_the_contract_state_cache() {
        // 25 connections give the arena 12; the contract state cache already holds 6 of them.
        assert_eq!(
            default_permits(
                WIDE_POOL_CONNECTIONS,
                CONTRACT_STATE_LOADS,
                DEFAULT_MAX_BLOCKING_THREADS
            )
            .get(),
            6
        );
    }

    #[test]
    fn permits_and_contract_state_loads_together_leave_the_pool_headroom() {
        // The regression this guards: the two arena limiters are independent, so the connection
        // pool sees their sum. Sized apart they were 12 + 6 of 25, leaving the rest of the API
        // seven connections.
        let permits = default_permits(
            WIDE_POOL_CONNECTIONS,
            CONTRACT_STATE_LOADS,
            DEFAULT_MAX_BLOCKING_THREADS,
        );

        let arena_total = permits.get() + CONTRACT_STATE_LOADS;
        assert!(
            arena_total <= WIDE_POOL_CONNECTIONS.get() / ARENA_POOL_SHARE,
            "arena work claimed {arena_total} of {WIDE_POOL_CONNECTIONS} connections, over its share"
        );
    }

    /// API walks go through the read-only ledger storage, whose default pool must admit more than
    /// one walk at a time beside the contract state cache's loads.
    #[test]
    fn permits_on_the_default_read_only_pool_admit_two_walks() {
        let read_max_connections =
            indexer_common::infra::ledger_db::Config::default().read_max_connections;
        let permits = default_permits(
            NonZeroUsize::new(read_max_connections as usize).unwrap(),
            CONTRACT_STATE_LOADS,
            DEFAULT_MAX_BLOCKING_THREADS,
        );

        assert!(permits.get() >= 2, "{permits} permits");
    }

    #[test]
    fn permits_never_zero_on_a_single_connection_pool() {
        // SQLite pinned to one connection, which already serializes walks. The
        // subtraction must floor at one rather than deadlocking the resolvers at zero.
        assert_eq!(
            default_permits(
                NonZeroUsize::MIN,
                CONTRACT_STATE_LOADS,
                DEFAULT_MAX_BLOCKING_THREADS
            )
            .get(),
            1
        );
    }

    #[test]
    fn permits_stay_below_a_small_blocking_pool() {
        // A hand-lowered `max_blocking_threads` must not leave the default failing its own
        // validation: the connection pool would justify 12 permits, the pool cap allows 3.
        let max_blocking_threads = NonZeroUsize::new(4).unwrap();
        let permits = default_permits(WIDE_POOL_CONNECTIONS, 0, max_blocking_threads);

        assert_eq!(permits.get(), 3);
        assert!(validate_permits(permits, max_blocking_threads).is_ok());
    }

    #[test]
    fn permits_are_independent_of_the_core_count() {
        // The regression this guards: sizing off `worker_threads` gave a two-core pod exactly one
        // concurrent ledger query, serializing every wallet sync.
        let permits = default_permits(
            WIDE_POOL_CONNECTIONS,
            CONTRACT_STATE_LOADS,
            DEFAULT_MAX_BLOCKING_THREADS,
        );
        assert!(
            permits.get() > 1,
            "the default bound must not serialize ledger queries"
        );
    }

    #[test]
    fn a_bound_at_or_above_the_pool_cap_is_rejected() {
        let pool = NonZeroUsize::new(64).unwrap();
        assert!(validate_permits(NonZeroUsize::new(63).unwrap(), pool).is_ok());
        assert!(validate_permits(NonZeroUsize::new(64).unwrap(), pool).is_err());
        assert!(validate_permits(NonZeroUsize::new(4096).unwrap(), pool).is_err());
    }

    #[tokio::test]
    async fn acquire_bounds_concurrency_and_releases_on_drop() {
        let limiter = LedgerQueryLimiter::new(NonZeroUsize::new(2).unwrap());
        assert_eq!(limiter.available_permits(), 2);

        let p1 = limiter.acquire().await;
        let p2 = limiter.acquire().await;
        assert_eq!(limiter.available_permits(), 0);

        // A third acquire cannot complete while both permits are held.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), limiter.acquire())
                .await
                .is_err(),
            "third acquire must block while the two permits are in flight"
        );

        // Dropping a permit frees a slot and unblocks a waiter.
        drop(p1);
        assert_eq!(limiter.available_permits(), 1);
        let _p3 = limiter.acquire().await;
        assert_eq!(limiter.available_permits(), 0);

        drop(p2);
        assert_eq!(limiter.available_permits(), 1);
    }

    #[tokio::test]
    async fn waiting_is_released_when_the_awaiting_future_is_dropped() {
        let limiter = LedgerQueryLimiter::new(NonZeroUsize::MIN);
        let _held = limiter.acquire().await;
        assert_eq!(limiter.waiting(), 0);

        // A client that disconnects while queued drops the resolver future mid-await. The wait
        // count must not drift up: this is the leak the drop guard exists for.
        for _ in 0..10 {
            assert!(
                tokio::time::timeout(Duration::from_millis(10), limiter.acquire())
                    .await
                    .is_err()
            );
        }

        assert_eq!(limiter.waiting(), 0, "dropped waiters must not leak");
    }
}
