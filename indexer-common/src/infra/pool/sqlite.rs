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

use derive_more::Into;
use log::debug;
use serde::Deserialize;
use sqlx::{
    Sqlite, Transaction,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{ops::Deref, time::Duration};
use thiserror::Error;

/// New type for `sqlx::SqlitePool`, allowing for some custom extensions as well as security.
///
/// To use as `&sqlx::SqlitePool` in `Query::execute`, use its `Deref` implementation: `&*pool` or
/// `pool.deref()`. If an owned `sqlx::SqlitePool` is needed, use `Into::into`.
#[derive(Debug, Clone, Into)]
pub struct SqlitePool(sqlx::SqlitePool);

impl SqlitePool {
    /// Try to create a new [SqlitePool] with the given config.
    pub async fn new(config: Config) -> Result<Self, Error> {
        let max_connections = config.max_connections;
        let connect_options =
            SqliteConnectOptions::try_from(config).map_err(Error::ConvertConfig)?;
        let inner = SqlitePoolOptions::new()
            .max_connections(max_connections)
            .connect_with(connect_options)
            .await?;
        let pool = SqlitePool(inner);
        debug!(pool:?; "created pool");

        Ok(pool)
    }

    /// Begin a transaction with `BEGIN IMMEDIATE` semantics, claiming the
    /// writer lock up front.
    ///
    /// SQLite's default `BEGIN DEFERRED` transaction stays a reader until its
    /// first write statement. When multiple connections run in WAL mode, a
    /// deferred reader that later tries to upgrade to a writer (while another
    /// connection has committed in between) gets `SQLITE_BUSY_SNAPSHOT` (517),
    /// which is not retryable via `busy_timeout`. Every caller in this
    /// codebase that starts a transaction does so to write, so taking the
    /// write lock immediately is both correct and avoids the race. Shadowing
    /// `sqlx::Pool::begin` via inherent method makes the existing
    /// `self.pool.begin()` call sites pick up the new behavior transparently.
    ///
    /// `busy_timeout` bounds a single lock wait, but SQLite's busy handler is unfair polling,
    /// not a queue: under back-to-back writers (chain-indexer catching up) a waiter can lose
    /// every retry window and starve past the timeout. A begin failure is fatal to the whole
    /// process (components propagate it and main exits), so retry a few times before giving up.
    pub async fn begin(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        const ATTEMPTS: u32 = 4;

        let mut attempt = 1;
        loop {
            match self.0.begin_with("BEGIN IMMEDIATE").await {
                Err(error) if is_busy_error(&error) && attempt < ATTEMPTS => {
                    log::warn!(attempt; "sqlite writer starved past busy_timeout, retrying begin");
                    attempt += 1;
                }

                other => return other,
            }
        }
    }
}

/// Whether the error is SQLite's `SQLITE_BUSY` family ("database is locked"), i.e. lock
/// contention that outlasted `busy_timeout` - transient by nature and safe to retry or skip
/// for housekeeping writes.
pub fn is_busy_error(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.message().contains("database is locked"))
}

impl Deref for SqlitePool {
    type Target = sqlx::SqlitePool;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Error possibly returned by [SqlitePool::new].
#[derive(Debug, Error)]
pub enum Error {
    #[error("cannot convert config into sqlite connect options")]
    ConvertConfig(#[source] sqlx::Error),

    #[error("cannot create sqlite connection pool")]
    CreatePool(#[from] sqlx::Error),
}

/// Configuration for [SqlitePool].
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub cnn_url: String,

    #[serde(default = "default_max_connections")]
    pub max_connections: u32,

    /// `synchronous=FULL` instead of `NORMAL`: every commit fsyncs the WAL. Not exposed to
    /// operators - set in code for DBs whose commits must hit disk in order relative to
    /// other files (the ledger DB; see `infra::ledger_db::init`).
    #[serde(skip)]
    pub synchronous_full: bool,

    /// How long SQLite waits on a lock before returning `SQLITE_BUSY`. Not exposed to
    /// operators; tests shorten it to exercise the busy paths quickly.
    #[serde(skip, default = "default_busy_timeout")]
    pub busy_timeout: Duration,

    /// What the pool may do with the database file. Not exposed to operators: set in code for
    /// the pools that only read.
    #[serde(skip)]
    pub access: Access,
}

/// How a [SqlitePool] may use its database file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Access {
    /// Reads and writes; the file is created if missing.
    #[default]
    ReadWrite,
    /// Every connection runs `PRAGMA query_only = ON`, so any write fails with
    /// `SQLITE_READONLY`; for a pool beside the writers' on the same file.
    QueryOnly,
    /// The file is opened read-only and never created; for a file another pool writes.
    ReadOnlyFile,
}

impl Config {
    /// Build a [Config] for the given connection URL using defaults for the
    /// remaining fields.
    pub fn with_url(cnn_url: impl Into<String>) -> Self {
        Self {
            cnn_url: cnn_url.into(),
            ..Default::default()
        }
    }
}

fn default_max_connections() -> u32 {
    8
}

fn default_busy_timeout() -> Duration {
    Duration::from_secs(30)
}

impl TryFrom<Config> for SqliteConnectOptions {
    type Error = sqlx::Error;

    fn try_from(config: Config) -> Result<Self, Self::Error> {
        // A pool that only reads exists to see what another pool writes, which it cannot do on
        // a database only that other pool can see.
        if config.access != Access::ReadWrite && is_private_in_memory(&config.cnn_url) {
            return Err(sqlx::Error::Configuration(
                "a read-only pool cannot use `:memory:`, a database private to each pool; use a \
                 file"
                    .into(),
            ));
        }

        // WAL lets readers run concurrent with a single writer; without it the
        // default `DELETE` journal mode serializes all access on a single file.
        // `busy_timeout` lets SQLite itself retry on lock contention instead of
        // immediately returning `SQLITE_BUSY`. It needs to cover the worst-case
        // writer hold time: on mainnet, chain-indexer's per-block write
        // transaction (many inserts across several tables) can exceed a few
        // seconds, so a short timeout causes concurrent writes (e.g. an API
        // `disconnect_wallet` UPDATE) to spuriously fail.
        //
        // `synchronous=NORMAL` fsyncs the WAL only at checkpoints: a power loss can drop the
        // last commits (never corrupt), all of which the indexer recomputes from the node -
        // except wallet sessions, which clients re-establish by reconnecting. DBs that cannot
        // accept tail loss opt into FULL via `synchronous_full`.
        let synchronous = if config.synchronous_full {
            SqliteSynchronous::Full
        } else {
            SqliteSynchronous::Normal
        };
        let options = config
            .cnn_url
            .parse::<SqliteConnectOptions>()?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(synchronous)
            .busy_timeout(config.busy_timeout);
        let options = match config.access {
            Access::ReadWrite => options,
            Access::QueryOnly => options.pragma("query_only", "ON"),
            Access::ReadOnlyFile => options.read_only(true).create_if_missing(false),
        };
        Ok(options)
    }
}

/// Whether `cnn_url` names the anonymous in-memory database: sqlx gives every pool that parses
/// it a fresh, empty database of its own.
fn is_private_in_memory(cnn_url: &str) -> bool {
    let database = cnn_url
        .trim_start_matches("sqlite://")
        .trim_start_matches("sqlite:");
    database.split('?').next() == Some(":memory:")
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cnn_url: "sqlite::memory:".to_string(),
            max_connections: default_max_connections(),
            synchronous_full: false,
            busy_timeout: default_busy_timeout(),
            access: Access::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::infra::pool::sqlite::{Access, Config, Error, SqlitePool};
    use futures::TryStreamExt;
    use std::{ops::Deref, path::Path, time::Duration};
    use tokio::{fs, time::timeout};

    #[tokio::test]
    async fn test_sqlite_pool_file_creation() {
        let db_path = "test_indexer.sqlite";

        if Path::new(db_path).exists() {
            fs::remove_file(db_path)
                .await
                .expect("Failed to remove existing test database file");
        }
        assert!(!Path::new(db_path).exists());

        let pool = SqlitePool::new(Config::with_url(format!("sqlite://{db_path}"))).await;

        assert!(pool.is_ok());
        assert!(Path::new(db_path).exists());
        fs::remove_file(db_path)
            .await
            .expect("Failed to remove test database file");
    }

    #[tokio::test]
    async fn test_pool() {
        let pool = SqlitePool::new(Config::default()).await;
        assert!(pool.is_ok());
        let pool = pool.unwrap();

        let result = sqlx::query("CREATE TABLE test (id integer PRIMARY KEY)")
            .execute(pool.deref())
            .await;
        assert!(result.is_ok());
    }

    /// Regression test for the PM-15038 failure shape: many concurrent write transactions on
    /// one file-backed DB, each also reading inside its transaction like wallet-indexer's
    /// read-modify-write. With DEFERRED transactions this dies with `database is locked`
    /// (SQLITE_BUSY, 5) or `SQLITE_BUSY_SNAPSHOT` (517, not retried by busy_timeout);
    /// `BEGIN IMMEDIATE` + WAL + busy_timeout must let every writer through.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_write_transactions_never_hit_busy_errors() {
        const WRITERS: usize = 8;
        const WRITES_PER_WRITER: usize = 25;

        let temp_dir = tempfile::tempdir().expect("create tempdir");
        let db_path = temp_dir
            .path()
            .join("contention.sqlite")
            .display()
            .to_string();
        let pool = SqlitePool::new(Config::with_url(format!("sqlite://{db_path}")))
            .await
            .expect("create pool");

        sqlx::query("CREATE TABLE wallet_txs (id INTEGER PRIMARY KEY, wallet INTEGER, n INTEGER)")
            .execute(pool.deref())
            .await
            .expect("create table");

        let writers = (0..WRITERS)
            .map(|wallet| {
                let pool = pool.clone();
                tokio::spawn(async move {
                    for n in 0..WRITES_PER_WRITER {
                        let mut tx = pool.begin().await?;
                        // Read BEFORE writing: with a DEFERRED transaction this pins a WAL
                        // snapshot as a reader, and the later INSERT's lock upgrade fails
                        // with SQLITE_BUSY_SNAPSHOT once any other writer commits in
                        // between. This read-then-write order is what makes the test able
                        // to fail at all.
                        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM wallet_txs")
                            .fetch_one(&mut *tx)
                            .await?;
                        sqlx::query("INSERT INTO wallet_txs (wallet, n) VALUES ($1, $2)")
                            .bind(wallet as i64)
                            .bind(n as i64)
                            .execute(&mut *tx)
                            .await?;
                        tx.commit().await?;
                    }
                    Ok::<_, sqlx::Error>(())
                })
            })
            .collect::<Vec<_>>();

        for writer in writers {
            writer
                .await
                .expect("writer task panicked")
                .expect("writer hit an sqlite error");
        }

        let rows = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM wallet_txs")
            .fetch_one(pool.deref())
            .await
            .expect("count rows");
        assert_eq!(rows as usize, WRITERS * WRITES_PER_WRITER);
    }

    /// A write through a `QueryOnly` pool fails with `SQLITE_READONLY`.
    #[tokio::test]
    async fn query_only_pool_rejects_writes() -> Result<(), sqlx::Error> {
        assert_read_pool_rejects_writes(Access::QueryOnly).await
    }

    /// A write through a `ReadOnlyFile` pool fails with `SQLITE_READONLY`.
    #[tokio::test]
    async fn readonly_file_pool_rejects_writes() -> Result<(), sqlx::Error> {
        assert_read_pool_rejects_writes(Access::ReadOnlyFile).await
    }

    /// With every connection of a `QueryOnly` pool in the middle of a `SELECT` that reads the
    /// file, a writer on its own pool still begins at once: the readers hold WAL read snapshots,
    /// which writers do not wait for, and they do not take the writers' connections.
    #[tokio::test(flavor = "multi_thread")]
    async fn writer_begin_not_blocked_by_query_only_readers() -> Result<(), sqlx::Error> {
        let temp_dir = tempfile::tempdir().expect("create tempdir");
        let cnn_url = temp_dir.path().join("read.sqlite").display().to_string();
        let writer = SqlitePool::new(Config::with_url(cnn_url.clone()))
            .await
            .expect("create writer pool");
        sqlx::query("CREATE TABLE t (id INTEGER PRIMARY KEY)")
            .execute(writer.deref())
            .await?;
        let reader = SqlitePool::new(Config {
            access: Access::QueryOnly,
            max_connections: 2,
            ..Config::with_url(cnn_url)
        })
        .await
        .expect("create reader pool");

        // An unbounded statement whose every row reads `t`, held after its first row: the
        // connection stays inside the SELECT, with its read snapshot open.
        let query = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) \
                     SELECT x + (SELECT count(*) FROM t) FROM c";
        let mut first = sqlx::query_scalar::<_, i64>(query).fetch(reader.deref());
        let mut second = sqlx::query_scalar::<_, i64>(query).fetch(reader.deref());
        first.try_next().await?;
        second.try_next().await?;

        let write_tx = timeout(Duration::from_millis(100), writer.begin())
            .await
            .expect("writer begin must not wait for the readers")?;
        write_tx.rollback().await?;

        drop(first);
        drop(second);
        Ok(())
    }

    /// A read-only pool on `:memory:` would read an empty database of its own, so it is refused.
    #[tokio::test]
    async fn read_pools_refuse_private_in_memory() {
        for access in [Access::QueryOnly, Access::ReadOnlyFile] {
            for cnn_url in [
                "sqlite::memory:",
                "sqlite://:memory:",
                ":memory:?cache=shared",
            ] {
                let config = Config {
                    access,
                    ..Config::with_url(cnn_url)
                };
                assert!(
                    matches!(
                        SqlitePool::new(config).await,
                        Err(Error::ConvertConfig(sqlx::Error::Configuration(_)))
                    ),
                    "{access:?} pool on {cnn_url}"
                );
            }
        }

        assert!(SqlitePool::new(Config::default()).await.is_ok());
    }

    async fn assert_read_pool_rejects_writes(access: Access) -> Result<(), sqlx::Error> {
        let temp_dir = tempfile::tempdir().expect("create tempdir");
        let cnn_url = temp_dir.path().join("read.sqlite").display().to_string();
        let writer = SqlitePool::new(Config::with_url(cnn_url.clone()))
            .await
            .expect("create writer pool");
        sqlx::query("CREATE TABLE t (id INTEGER PRIMARY KEY)")
            .execute(writer.deref())
            .await?;
        let reader = SqlitePool::new(Config {
            access,
            ..Config::with_url(cnn_url)
        })
        .await
        .expect("create reader pool");

        let error = sqlx::query("INSERT INTO t (id) VALUES (1)")
            .execute(reader.deref())
            .await
            .expect_err("write through a read pool");
        let code = match &error {
            sqlx::Error::Database(db) => db.code().and_then(|code| code.parse::<i32>().ok()),
            _ => None,
        };
        // SQLITE_READONLY is 8; extended codes carry it in the low byte.
        assert_eq!(code.map(|code| code & 0xff), Some(8), "{error}");

        let count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM t")
            .fetch_one(reader.deref())
            .await?;
        assert_eq!(count, 0);

        Ok(())
    }
}
