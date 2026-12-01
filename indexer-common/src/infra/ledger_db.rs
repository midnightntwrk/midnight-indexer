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

pub mod v1_1;

use serde::Deserialize;

/// Connections held by the ledger DB's pool. storage-core assumes a single writer (see [init]),
/// so this is pinned at one rather than configurable; callers that size concurrent ledger work
/// against it read this rather than assume it.
pub const MAX_CONNECTIONS: u32 = 1;

pub async fn init(config: Config) -> Result<(), Error> {
    use crate::infra::{migrations, pool::sqlite};

    let Config {
        cache_max_nodes,
        cnn_url,
        ..
    } = config;

    // storage-core assumes a single writer: `flush_*` reads root counts and
    // then writes new ones, and that read-then-write must observe its own
    // in-progress state. With max_connections > 1, sqlx can route the read to
    // a different connection whose WAL snapshot predates the writer, breaking
    // the invariant and producing "roots counts can't be negative" panics.
    //
    // Checked 2026-10-11, and again 2026-12-01 after batched ledger DB writes and contract state
    // pinning, with `writer_pool_with_two_connections_workload` (an ignored test in
    // `domain/ledger/ledger_state.rs`): 1,000 blocks of persist / unpersist / repair on a
    // two-connection writer pool did not reproduce. Every `LedgerDb` call commits before it
    // returns and its reads run as autocommit statements, which take a fresh snapshot, so no read
    // sees a stale one. The same workload fails at once with the old `count(1)` root-count read,
    // the likelier cause of those panics. The pin stays: a single writer is storage-core's stated
    // contract, and the reproducer only covers this call pattern.
    //
    // `synchronous_full`: chain-indexer commits the ledger state BEFORE the block row in the
    // main DB and the resume path relies on the on-disk ledger DB being at least as new as
    // the main DB. With NORMAL both files fsync independently at checkpoints, so a power
    // loss could keep block N in the main DB while dropping N's ledger state here - the
    // startup filter would then silently seed from an older state and diverge. FULL keeps
    // the cross-file ordering: a ledger state is durable before its block row can be.
    let pool = sqlite::SqlitePool::new(sqlite::Config {
        cnn_url,
        max_connections: MAX_CONNECTIONS,
        synchronous_full: true,
        ..Default::default()
    })
    .await?;
    migrations::sqlite::run_for_ledger_db(&pool).await?;

    let _ = OBSERVER.set(v1_1::LedgerDb::new(pool.clone()));
    v1_1::pinning::init(v1_1::LedgerDb::new(pool.clone()), cache_max_nodes);

    let db = v1_1::LedgerDb::new(pool);
    let _ = midnight_storage_core_v1::storage::set_default_storage(|| {
        midnight_storage_core_v1::Storage::new(cache_max_nodes, db)
    });

    Ok(())
}

/// Register a second, read-only storage-core `Storage<LedgerDbRo>` on the same ledger DB file,
/// for code that only loads (the API), so its loads use neither the writer's single connection
/// nor its cache. Call it after [init]: the file is opened read-only and is never created or
/// migrated here, so if it does not exist yet this fails rather than creating an empty one.
///
/// Returns the registered read-only ledger DB, e.g. to use it
/// [with leases](v1_1::LedgerDbRo::with_leases).
pub async fn init_read_only(config: Config) -> Result<v1_1::LedgerDbRo, Error> {
    use crate::infra::pool::sqlite;

    let Config {
        cnn_url,
        read_cache_max_nodes,
        read_max_connections,
        ..
    } = config;

    let pool = sqlite::SqlitePool::new(sqlite::Config {
        cnn_url,
        max_connections: read_max_connections,
        access: sqlite::Access::ReadOnlyFile,
        ..Default::default()
    })
    .await?;

    let db = v1_1::LedgerDbRo::new(pool);
    let _ = midnight_storage_core_v1::storage::set_default_storage(|| {
        midnight_storage_core_v1::Storage::new(read_cache_max_nodes, db.clone())
    });

    Ok(db)
}

/// A second handle on the ledger DB, held only for observability: storage-core keeps its own `DB`
/// private behind `StorageBackend`, so there is no way to ask the arena how many rows its database
/// has.
static OBSERVER: std::sync::OnceLock<v1_1::LedgerDb> = std::sync::OnceLock::new();

/// The number of rows in `ledger_db_nodes`, or `None` before [init] has run.
///
/// This is a full count, not an estimate, so it is proportional to the size of the arena and has no
/// business running per block on a large network. Sample it on an interval; see chain-indexer's
/// `arena_metrics_interval`.
pub fn node_count() -> Option<usize> {
    use midnight_storage_core_v1::db::DB;

    OBSERVER.get().map(|db| db.size())
}

/// The number of rows in `ledger_db_roots`, or `None` before [init] has run. Changes not yet
/// flushed are not counted, see [v1_1::LedgerDb::root_count].
pub fn root_count() -> Option<usize> {
    OBSERVER.get().map(|db| db.root_count())
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Maximum number of arena nodes held in the storage-core caches. This is a node *count*, not
    /// a byte size: storage-core's read cache is strictly bounded by it and its write cache is
    /// truncated to it on flush (see `midnight_storage_core_v1::Storage::new`, whose own default
    /// is `DEFAULT_CACHE_SIZE = 10_000`). It also bounds the nodes pinning remembers as pinned.
    /// `0` means unbounded.
    pub cache_max_nodes: usize,

    pub cnn_url: String,

    /// Like `cache_max_nodes`, for the read-only storage of [init_read_only]. `0` means unbounded;
    /// the reader's own `pre_fetch` bounds what a single load pulls in.
    #[serde(default = "default_read_cache_max_nodes")]
    pub read_cache_max_nodes: usize,

    /// Connections of the read-only storage's pool. Unlike the writer's, which is pinned at
    /// [MAX_CONNECTIONS], concurrent loads each take one.
    #[serde(default = "default_read_max_connections")]
    pub read_max_connections: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cache_max_nodes: default_read_cache_max_nodes(),
            cnn_url: "sqlite::memory:".to_string(),
            read_cache_max_nodes: default_read_cache_max_nodes(),
            read_max_connections: default_read_max_connections(),
        }
    }
}

fn default_read_cache_max_nodes() -> usize {
    100_000
}

/// 16 rather than the main pool's 8: the API's ledger walks are budgeted at half this pool less
/// the contract state cache's loads (6 by default), and with 8 that floors at one walk at a time.
fn default_read_max_connections() -> u32 {
    16
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot create DB pool for SQLite")]
    CreatePool(#[from] crate::infra::pool::sqlite::Error),

    #[error("cannot run migrations for SQLite")]
    RunMigrations(#[from] crate::infra::migrations::sqlite::Error),
}

#[cfg(test)]
mod tests {
    use crate::infra::ledger_db::{Config, init_read_only};

    /// The read-only storage never creates the file it opens: on a missing file it fails.
    #[tokio::test]
    async fn init_read_only_refuses_a_missing_file() {
        let temp_dir = tempfile::tempdir().expect("create tempdir");
        let cnn_url = temp_dir.path().join("ledger-db.sqlite");

        let result = init_read_only(Config {
            cnn_url: cnn_url.display().to_string(),
            ..Default::default()
        })
        .await;

        assert!(result.is_err());
        assert!(!cnn_url.exists(), "the file must not have been created");
    }
}
