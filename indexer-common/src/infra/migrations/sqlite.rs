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

use crate::infra::pool::sqlite::SqlitePool;
use indoc::indoc;
use sqlx::migrate::{MigrateError, Migrator};
use thiserror::Error;

/// Version of `011_contract_state_keys.sql`, which drops the contract-state blob columns.
const CONTRACT_STATE_KEYS_VERSION: i64 = 11;
/// The indexer DB's migrations.
static MIGRATOR: Migrator = sqlx::migrate!("migrations/sqlite");

/// Run the database migrations for SQLite.
pub async fn run(pool: &SqlitePool) -> Result<(), Error> {
    refuse_changed_migrations(pool, &MIGRATOR).await?;
    refuse_unconvertible_contract_states(pool).await?;
    MIGRATOR.run(&**pool).await?;
    Ok(())
}

/// Run the database migrations for SQLite for the ledger DB.
///
/// Deliberately unguarded: the ledger DB is a separate schema of arena nodes and roots with no
/// contract actions in it.
pub async fn run_for_ledger_db(pool: &SqlitePool) -> Result<(), Error> {
    sqlx::migrate!("migrations/sqlite-ledger-db")
        .run(&**pool)
        .await?;
    Ok(())
}

/// Refuse a database to which a migration was applied that has changed since.
///
/// A change to an applied migration is how a reindex is required: the schema it creates differs
/// from the one in the database, and the rows were written under other rules. sqlx would refuse
/// too, but only with a bare version mismatch, so this runs first and says what to do. Any byte
/// change counts, a comment included, so an applied migration is edited only to force a reindex.
async fn refuse_changed_migrations(pool: &SqlitePool, migrator: &Migrator) -> Result<(), Error> {
    // No migrations table means nothing was applied.
    let migrations_exist = sqlx::query_scalar::<_, i64>(indoc! {"
        SELECT 1
        FROM sqlite_master
        WHERE type = 'table' AND name = '_sqlx_migrations'
        LIMIT 1
    "})
    .fetch_optional(&**pool)
    .await?
    .is_some();
    if !migrations_exist {
        return Ok(());
    }

    let applied = sqlx::query_as::<_, (i64, Vec<u8>)>(indoc! {"
        SELECT version, checksum
        FROM _sqlx_migrations
        ORDER BY version
    "})
    .fetch_all(&**pool)
    .await?;

    let changed = applied
        .into_iter()
        .filter(|(version, checksum)| {
            migrator
                .iter()
                .find(|migration| migration.version == *version)
                .is_some_and(|migration| migration.checksum.as_ref() != checksum.as_slice())
        })
        .map(|(version, _)| version)
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        return Err(Error::ChangedMigrations(changed));
    }

    Ok(())
}

/// Refuse to apply `011_contract_state_keys.sql` to a database that still stores contract states
/// as blobs.
///
/// That migration drops `state` and `zswap_state` without converting them - the arena nodes their
/// keys would point at were garbage collected, and no SQL can replay the chain to recreate them -
/// so applying it destroys data irrecoverably and leaves a database no version can read: the new
/// code refuses it for want of keys, the old code queries columns that no longer exist. Refusing
/// before the migration keeps the database readable by the version that wrote it, so an operator
/// who upgraded by mistake can still roll back.
///
/// The check necessarily runs *before* the migration, so it cannot ask about `state_key` - the
/// migration is what adds that column. It asks the equivalent question of the pre-migration
/// schema instead: are there contract actions whose blobs this migration would drop?
///
/// Every database with this migration still to apply has `001_initial.sql` applied in an earlier
/// form, so [refuse_changed_migrations] refuses it first; this check only still applies to a
/// database without a migrations table.
async fn refuse_unconvertible_contract_states(pool: &SqlitePool) -> Result<(), Error> {
    // No table means a fresh database, which has nothing to lose.
    let contract_actions_exists = sqlx::query_scalar::<_, i64>(indoc! {"
        SELECT 1
        FROM sqlite_master
        WHERE type = 'table' AND name = 'contract_actions'
        LIMIT 1
    "})
    .fetch_optional(&**pool)
    .await?
    .is_some();
    if !contract_actions_exists {
        return Ok(());
    }

    // Already applied: the blobs are gone either way, and chain-indexer's own startup check is
    // what reports the rows left without keys. An absent migrations table counts as not applied,
    // so an unrecognizable database errs towards refusing rather than dropping.
    let applied = sqlx::query_scalar::<_, i64>(indoc! {"
        SELECT 1
        FROM sqlite_master
        WHERE type = 'table' AND name = '_sqlx_migrations'
        LIMIT 1
    "})
    .fetch_optional(&**pool)
    .await?
    .is_some()
        && sqlx::query_scalar::<_, i64>(indoc! {"
            SELECT 1
            FROM _sqlx_migrations
            WHERE version = ?
            LIMIT 1
        "})
        .bind(CONTRACT_STATE_KEYS_VERSION)
        .fetch_optional(&**pool)
        .await?
        .is_some();
    if applied {
        return Ok(());
    }

    let has_contract_actions =
        sqlx::query_scalar::<_, i64>("SELECT 1 FROM contract_actions LIMIT 1")
            .fetch_optional(&**pool)
            .await?
            .is_some();
    if has_contract_actions {
        return Err(Error::UnconvertibleContractStates);
    }

    Ok(())
}

/// Error possibly returned by [run].
#[derive(Debug, Error)]
pub enum Error {
    #[error("cannot run migrations for sqlite")]
    Migrate(#[from] MigrateError),
    #[error("cannot inspect the database before running migrations for sqlite")]
    Inspect(#[from] sqlx::Error),
    #[error(
        "refusing to migrate: this database stores contract states as blobs, which \
         011_contract_state_keys.sql drops without converting them; the blobs cannot be \
         recreated. Sync a new indexer from genesis and cut over, or - for a single instance - \
         wipe both the indexer database and the ledger DB and reindex from genesis. See \
         docs/reindexing.md"
    )]
    UnconvertibleContractStates,
    #[error(
        "refusing to start: this database was created by an indexer version whose schema has \
         since changed (migrations {0:?}), so it must be rebuilt. Wipe both the indexer database \
         and the ledger DB and reindex from genesis, or sync a new indexer and cut over"
    )]
    ChangedMigrations(Vec<i64>),
}

#[cfg(test)]
mod tests {
    use crate::infra::{
        migrations::sqlite::{Error, MIGRATOR, refuse_unconvertible_contract_states, run},
        pool::{self, sqlite::SqlitePool},
    };
    use anyhow::Context;
    use sqlx::migrate::MigrateError;
    use std::error::Error as StdError;

    /// A fresh database has no contract actions to lose, so migrating is allowed and creates the
    /// key columns.
    #[tokio::test]
    async fn test_fresh_database_migrates() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        run(&pool).await.context("run migrations")?;

        let columns = sqlx::query_scalar::<_, String>(
            "SELECT name FROM pragma_table_info('contract_actions')",
        )
        .fetch_all(&*pool)
        .await?;
        assert!(columns.contains(&"state_key".to_string()));
        assert!(!columns.contains(&"state".to_string()));

        Ok(())
    }

    /// The fork translations table and its index exist after migrating.
    #[tokio::test]
    async fn test_contract_action_translations_table_exists() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        run(&pool).await.context("run migrations")?;

        let columns = sqlx::query_scalar::<_, String>(
            "SELECT name FROM pragma_table_info('contract_action_translations')",
        )
        .fetch_all(&*pool)
        .await?;
        assert_eq!(columns, ["contract_action_id", "block_id", "state_key"]);

        let indexes = sqlx::query_scalar::<_, String>(
            "SELECT name FROM pragma_index_list('contract_action_translations')",
        )
        .fetch_all(&*pool)
        .await?;
        assert!(
            indexes
                .iter()
                .any(|name| name == "contract_action_translations_block_id_idx"),
            "{indexes:?}"
        );

        Ok(())
    }

    /// A database whose contract actions still carry blobs must be refused, and refused *without*
    /// the migration having dropped anything - that is the whole point of checking first.
    #[tokio::test]
    async fn test_blob_era_database_is_refused() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        // A pre-key `contract_actions` carrying one row, as a version that stored blobs left it.
        sqlx::query("CREATE TABLE contract_actions (id INTEGER PRIMARY KEY, state BLOB)")
            .execute(&*pool)
            .await?;
        sqlx::query("INSERT INTO contract_actions (id, state) VALUES (1, x'0102')")
            .execute(&*pool)
            .await?;

        let error = run(&pool).await.expect_err("migration is refused");
        assert!(matches!(error, Error::UnconvertibleContractStates));

        // The blob column, and the blob, survive the refusal.
        let state = sqlx::query_scalar::<_, Vec<u8>>("SELECT state FROM contract_actions")
            .fetch_one(&*pool)
            .await?;
        assert_eq!(state, vec![0x01, 0x02]);

        Ok(())
    }

    /// An empty pre-key `contract_actions` has no blobs to lose, so it is not refused.
    #[tokio::test]
    async fn test_empty_contract_actions_is_allowed() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        sqlx::query("CREATE TABLE contract_actions (id INTEGER PRIMARY KEY, state BLOB)")
            .execute(&*pool)
            .await?;

        let result = refuse_unconvertible_contract_states(&pool).await;
        assert!(result.is_ok());

        Ok(())
    }

    /// Once the migration has been applied, the check steps aside: the blobs are already gone and
    /// chain-indexer's own startup check is what reports rows left without keys.
    #[tokio::test]
    async fn test_already_migrated_is_allowed() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        run(&pool).await.context("run migrations")?;

        // Short-circuits on the applied migration without inspecting rows at all, which is what
        // lets an already-migrated database keep starting up.
        let result = refuse_unconvertible_contract_states(&pool).await;
        assert!(result.is_ok());

        // Idempotent: running again on an already-migrated database is still fine.
        run(&pool).await.context("re-run migrations")?;

        Ok(())
    }

    /// A database migrated by the release before chain-derived identifiers, as its migrations
    /// table records it, is refused with the reindex instruction, naming exactly the migrations
    /// edited in place since.
    #[tokio::test]
    async fn test_database_before_chain_derived_identifiers_is_refused()
    -> Result<(), Box<dyn StdError>> {
        // The SHA-384 checksums of `001_initial.sql`, `002_dust_generations_qdo_fields.sql`,
        // `007_bridge_events.sql`, `008_contract_events.sql` and `010_dust_generation_epoch.sql` as
        // that release shipped them. The refusal reads only the migrations table, so a database
        // migrated today with those checksums recorded stands for one that release migrated.
        const BASE_CHECKSUMS: [(i64, &str); 5] = [
            (
                1,
                concat!(
                    "7dedf22a5aa36028f68f016d995dc515ab1cfc48019570187cf78549ffe2eb2d",
                    "76533b7e39d88724ed1b57a9bfaf90dc"
                ),
            ),
            (
                2,
                concat!(
                    "85fef9677a1cc4e4780e97dbada8be33c4fb8a916d558e839e210dc4cc159744",
                    "86c1101c829272955ddd7eb5644d7190"
                ),
            ),
            (
                7,
                concat!(
                    "f56d2d3916c3a0bc9fc1a133a9979248d8ae9c5e99b35f4739e3d4d56503a9bb",
                    "07be7be117ee0c43ef720f54d9009c1e"
                ),
            ),
            (
                8,
                concat!(
                    "0d89b9792f21a38ba111299adcf32dbad9a6852110443a293242293f12cc9ae0",
                    "84d5f2e87be9cc1c06ef43bdc452aecb"
                ),
            ),
            (
                10,
                concat!(
                    "9ad8dd400605d0f85f39cba69edd4e28d99e913ea2d8b88950efcea982f9e037",
                    "43975db7833bdbb5fe19916cfc0d289d"
                ),
            ),
        ];

        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;
        run(&pool).await.context("run migrations")?;
        for (version, checksum) in BASE_CHECKSUMS {
            let updated = sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
                .bind(const_hex::decode(checksum)?)
                .bind(version)
                .execute(&*pool)
                .await?
                .rows_affected();
            assert_eq!(updated, 1, "{version}");
        }

        let error = run(&pool).await.expect_err("migration is refused");
        assert!(
            matches!(&error, Error::ChangedMigrations(versions) if versions == &[1, 2, 7, 8, 10]),
            "{error:?}"
        );
        assert!(error.to_string().contains("reindex"), "{error}");

        Ok(())
    }

    /// A database migrated by a version whose migrations have changed since is refused with the
    /// reindex instruction, before any migration runs, rather than with sqlx's version mismatch.
    #[tokio::test]
    async fn test_changed_migration_is_refused() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        run(&pool).await.context("run migrations")?;
        let first = MIGRATOR.iter().next().expect("a migration").version;
        sqlx::query("UPDATE _sqlx_migrations SET checksum = x'00' WHERE version = ?")
            .bind(first)
            .execute(&*pool)
            .await?;
        let newest = MIGRATOR.iter().last().expect("a migration").version;
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = ?")
            .bind(newest)
            .execute(&*pool)
            .await?;

        let error = run(&pool).await.expect_err("migration is refused");
        assert!(
            matches!(&error, Error::ChangedMigrations(versions) if versions == &[first]),
            "{error:?}"
        );
        assert!(error.to_string().contains("reindex"), "{error}");

        // Refused before migrating: the newest migration was not re-applied.
        let newest_applied =
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM _sqlx_migrations WHERE version = ?")
                .bind(newest)
                .fetch_one(&*pool)
                .await?;
        assert_eq!(newest_applied, 0);

        Ok(())
    }

    /// A database migrated by a newer indexer, with a migration this version does not know, is not
    /// a reindex case: it is left to sqlx, which refuses it with the missing version.
    #[tokio::test]
    async fn test_database_of_a_newer_version_is_refused() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let pool = new_pool(&temp_dir).await?;

        run(&pool).await.context("run migrations")?;
        sqlx::query(indoc::indoc! {"
            INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
            VALUES (9999, 'newer', TRUE, x'00', 0)
        "})
        .execute(&*pool)
        .await?;

        let error = run(&pool).await.expect_err("migration is refused");
        assert!(
            matches!(&error, Error::Migrate(MigrateError::VersionMissing(9999))),
            "{error:?}"
        );

        Ok(())
    }

    async fn new_pool(temp_dir: &tempfile::TempDir) -> anyhow::Result<SqlitePool> {
        let cnn_url = temp_dir.path().join("indexer.sqlite").display().to_string();
        SqlitePool::new(pool::sqlite::Config::with_url(cnn_url))
            .await
            .context("create pool")
    }
}
