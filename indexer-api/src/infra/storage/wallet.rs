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

use crate::{
    domain::{self, WalletFrom},
    infra::storage::{WalletStorage, transaction::push_transaction_start},
};
use chacha20poly1305::aead::{OsRng, rand_core::RngCore};
use fastrace::trace;
use futures::TryFutureExt;
use indexer_common::{
    domain::{SessionId, ViewingKey},
    infra::pool::sqlite::is_busy_error,
};
use indoc::indoc;
use sqlx::{
    QueryBuilder, Sqlite,
    types::{Uuid, time::OffsetDateTime},
};
use std::time::Duration;
use tokio::time::sleep;

impl domain::storage::wallet::WalletStorage for WalletStorage {
    #[trace]
    async fn connect_wallet(
        &self,
        viewing_key: &ViewingKey,
        from: Option<WalletFrom>,
    ) -> Result<SessionId, sqlx::Error> {
        let id = Uuid::now_v7();
        let viewing_key_hash = viewing_key.hash();
        let session_id = generate_session_id();
        let viewing_key = viewing_key
            .encrypt(id, &self.cipher)
            .map_err(|error| sqlx::Error::Encode(error.into()))?;

        let mut query = QueryBuilder::<Sqlite>::new("");
        if let Some(WalletFrom::Position(position)) = from {
            query.push("WITH ");
            push_transaction_start(&mut query, position);
        }
        query
            .push(indoc! {"
                INSERT INTO wallets (
                    id,
                    viewing_key_hash,
                    viewing_key,
                    wanted_start_transaction_id,
                    first_indexed_transaction_id,
                    last_indexed_transaction_id,
                    last_active,
                    session_id
                )
                SELECT
            "})
            .push_bind(id)
            .push(", ")
            .push_bind(viewing_key_hash.as_ref().to_vec())
            .push(", ")
            .push_bind(viewing_key)
            .push(", ");
        match from {
            // From the first transaction.
            None => {
                query.push("NULL");
            }
            // Deprecated: the transaction holding the commitment at the zswap start index, the
            // first one ending after it, as the end index is exclusive; if that commitment is not
            // indexed yet, the next transaction indexed. A transaction without commitments in
            // between has no outputs, so it cannot be relevant.
            Some(WalletFrom::StartIndex(start_index)) => {
                query
                    .push(indoc! {"
                        coalesce(
                            (
                                SELECT id
                                FROM regular_transactions
                                WHERE zswap_end_index >
                    "})
                    .push_bind(start_index)
                    .push(indoc! {"
                                ORDER BY zswap_end_index, id
                                LIMIT 1
                            ),
                            (SELECT coalesce(max(id) + 1, 0) FROM transactions)
                        )
                    "});
            }
            // The first transaction at or after the position; if there is none yet, the next
            // transaction indexed.
            Some(WalletFrom::Position(_)) => {
                query.push(indoc! {"
                    coalesce(
                        (SELECT id FROM start),
                        (SELECT coalesce(max(id) + 1, 0) FROM transactions)
                    )
                "});
            }
        }
        query
            .push(", NULL, NULL, ")
            .push_bind(OffsetDateTime::now_utc())
            .push(", ")
            .push_bind(session_id.expose_secret().to_vec())
            // `WHERE true` disambiguates the upsert clause after a select.
            .push(indoc! {"
                WHERE true
                ON CONFLICT (viewing_key_hash)
                DO UPDATE SET
                    last_active = excluded.last_active,
                    session_id = excluded.session_id,
                    -- The lower start; SQLite's two-argument min is NULL, the first transaction,
                    -- if either is.
                    wanted_start_transaction_id = min(
                        wallets.wanted_start_transaction_id,
                        excluded.wanted_start_transaction_id
                    )
            "});

        query.build().execute(&*self.write).await?;

        Ok(session_id)
    }

    #[trace]
    async fn disconnect_wallet(&self, session_id: &SessionId) -> Result<(), sqlx::Error> {
        let query = indoc! {"
            UPDATE wallets
            SET session_id = NULL
            WHERE session_id = $1
        "};

        sqlx::query(query)
            .bind(session_id.expose_secret().as_slice())
            .execute(&*self.write)
            .await?;

        Ok(())
    }

    #[trace]
    async fn resolve_session_id(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let query = indoc! {"
            SELECT id
            FROM wallets
            WHERE session_id = $1
        "};

        sqlx::query_scalar::<_, Uuid>(query)
            .bind(session_id.expose_secret().as_slice())
            .fetch_optional(&*self.read)
            .await
    }

    #[trace(properties = { "wallet_id": "{wallet_id}" })]
    async fn keep_wallet_active(&self, wallet_id: Uuid) -> Result<(), sqlx::Error> {
        const RETRY_DELAY: Duration = Duration::from_secs(60);

        let query = indoc! {"
            UPDATE wallets
            SET last_active = $1
            WHERE id = $2
            AND session_id IS NOT NULL
        "};

        let update = || {
            sqlx::query(query)
                .bind(OffsetDateTime::now_utc())
                .bind(wallet_id)
                .execute(&*self.write)
                .map_ok(|_| ())
        };

        // A writer busy past busy_timeout does not fail the request. But the keep-alive is retried
        // a minute apart until it lands rather than skipped: the next one is a whole
        // keep_wallet_alive_interval away, and skipping two would let the session run into
        // active_wallets_ttl while its subscription is still open.
        let mut result = update().await;
        let mut attempt = 1;
        while matches!(&result, Err(error) if is_busy_error(error)) {
            log::warn!(wallet_id:%, attempt; "sqlite writer is busy, retrying keep_wallet_active");
            sleep(RETRY_DELAY).await;
            result = update().await;
            attempt += 1;
        }

        result
    }
}

fn generate_session_id() -> SessionId {
    SessionId::init_with_mut(|session_id| OsRng.fill_bytes(session_id))
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            WalletFrom,
            storage::{transaction::TransactionStorage, wallet::WalletStorage as _},
        },
        infra::storage::{Storage, WalletStorage},
    };
    use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit};
    use indexer_common::{
        domain::{ViewingKey, ZswapIndex},
        infra::{
            migrations,
            pool::sqlite::{self, SqlitePool},
        },
    };
    use indoc::indoc;
    use sqlx::types::Uuid;
    use tempfile::TempDir;

    /// Storages over a migrated database of one block with four transactions:
    ///
    /// | id | variant | zswap commitments |
    /// |----|---------|-------------------|
    /// | 0  | Regular | 0 and 1           |
    /// | 1  | System  |                   |
    /// | 2  | Regular | none, at 2        |
    /// | 3  | Regular | 2 to 4            |
    async fn storages() -> (WalletStorage, Storage, SqlitePool, TempDir) {
        let (wallet_storage, storage, pool, dir) = empty_storages().await;

        sqlx::raw_sql(indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES (1, X'01', 1, 2001000, X'00', 0, X'00', X'00', X'00', 4, 0, 0, 0);
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES
                (0, 1, 0, 'Regular', X'10', 2001000, X'00'),
                (1, 1, 1, 'System', X'11', 2001000, X'00'),
                (2, 1, 2, 'Regular', X'12', 2001000, X'00'),
                (3, 1, 3, 'Regular', X'13', 2001000, X'00');
            INSERT INTO regular_transactions (
                id, transaction_result, zswap_merkle_tree_root,
                zswap_start_index, zswap_end_index,
                dust_commitment_start_index, dust_commitment_end_index,
                dust_generation_start_index, dust_generation_end_index
            )
            VALUES
                (0, '\"Success\"', X'00', 0, 2, 0, 0, 0, 0),
                (2, '\"Success\"', X'00', 2, 2, 0, 0, 0, 0),
                (3, '\"Success\"', X'00', 2, 5, 0, 0, 0, 0);
        "})
        .execute(&*pool)
        .await
        .expect("seed block and transactions");

        (wallet_storage, storage, pool, dir)
    }

    /// Storages over a migrated database without blocks.
    async fn empty_storages() -> (WalletStorage, Storage, SqlitePool, TempDir) {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");

        let cipher = ChaCha20Poly1305::new(Key::from_slice(&[0u8; 32]));
        let wallet_storage = WalletStorage::new(cipher, pool.clone(), pool.clone());
        (wallet_storage, Storage::new(pool.clone()), pool, dir)
    }

    /// Connect the wallet with the given viewing key and return its identifier.
    async fn connect(storage: &WalletStorage, n: u8, start_index: Option<u64>) -> Uuid {
        let session_id = storage
            .connect_wallet(
                &ViewingKey::from([n; 32]),
                start_index
                    .map(|start_index| WalletFrom::StartIndex(ZswapIndex::from(start_index))),
            )
            .await
            .expect("connect wallet");
        storage
            .resolve_session_id(&session_id)
            .await
            .expect("resolve session ID")
            .expect("wallet is connected")
    }

    async fn wanted_start(pool: &SqlitePool, wallet_id: Uuid) -> Option<i64> {
        sqlx::query_scalar("SELECT wanted_start_transaction_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&**pool)
            .await
            .expect("get wanted start")
    }

    /// A start index resolves to the transaction holding that commitment, or to the next
    /// transaction if it is not indexed yet; without one, the wallet starts at the first.
    #[tokio::test]
    async fn connect_starts_at_the_transaction_holding_the_start_index() {
        let (storage, _, pool, _dir) = storages().await;

        let cases = [
            (None, None),
            (Some(0), Some(0)),
            (Some(1), Some(0)),
            // Transaction 0 ends at 2, exclusive, and transaction 2 holds no commitment.
            (Some(2), Some(3)),
            (Some(4), Some(3)),
            // Not indexed yet: the next transaction.
            (Some(5), Some(4)),
        ];
        for (n, (start_index, expected)) in cases.into_iter().enumerate() {
            let wallet_id = connect(&storage, n as u8, start_index).await;
            assert_eq!(
                wanted_start(&pool, wallet_id).await,
                expected,
                "start index {start_index:?}"
            );
        }
    }

    /// On an empty chain, a start index resolves to the first transaction to come.
    #[tokio::test]
    async fn connect_on_an_empty_chain_starts_at_the_first_transaction() {
        let (storage, _, pool, _dir) = empty_storages().await;

        let wallet_id = connect(&storage, 0, Some(1)).await;
        assert_eq!(wanted_start(&pool, wallet_id).await, Some(0));
    }

    /// Reconnecting only ever moves the start earlier, and no start index is the earliest.
    #[tokio::test]
    async fn reconnect_only_moves_the_start_earlier() {
        let (storage, _, pool, _dir) = storages().await;

        let steps = [
            (Some(4), Some(3)),
            (Some(5), Some(3)),
            (Some(0), Some(0)),
            (None, None),
            (Some(1), None),
        ];
        for (start_index, expected) in steps {
            let wallet_id = connect(&storage, 1, start_index).await;
            assert_eq!(
                wanted_start(&pool, wallet_id).await,
                expected,
                "start index {start_index:?}"
            );
        }
    }

    /// A wallet's progress reads its own scan, not another wallet's: nothing before it has
    /// started, then the last transaction scanned; a wallet starting past the tip is caught up, and
    /// a disconnected one reports none.
    #[tokio::test]
    async fn progress_reads_the_wallets_own_scan() {
        let (wallet_storage, storage, pool, _dir) = storages().await;
        let fresh = connect(&wallet_storage, 1, None).await;
        let scanned = connect(&wallet_storage, 2, Some(0)).await;
        let past_tip = connect(&wallet_storage, 3, Some(5)).await;

        // Wanting transaction 0 and having scanned only it: nothing precedes it, so reading one
        // transaction short, or from the wanted start rather than after the scan, fails.
        sqlx::query(indoc! {"
            UPDATE wallets
            SET first_indexed_transaction_id = 0, last_indexed_transaction_id = 0
            WHERE id = $1
        "})
        .bind(scanned)
        .execute(&*pool)
        .await
        .expect("scan wallet");
        sqlx::query("INSERT INTO relevant_transactions (wallet_id, transaction_id) VALUES ($1, 0)")
            .bind(scanned)
            .execute(&*pool)
            .await
            .expect("save relevant transaction");

        let progress = async |wallet_id| {
            let (highest, checked, relevant) = storage
                .get_highest_zswap_end_indices(wallet_id)
                .await
                .expect("get highest zswap end indices");
            [highest, checked, relevant].map(|index| index.map(u64::from))
        };
        assert_eq!(progress(fresh).await, [Some(5), None, None]);
        assert_eq!(progress(scanned).await, [Some(5), Some(2), Some(2)]);
        assert_eq!(progress(past_tip).await, [Some(5), Some(5), None]);

        // A disconnected wallet reports no progress of its own, checked or relevant.
        sqlx::query("UPDATE wallets SET session_id = NULL WHERE id = $1")
            .bind(scanned)
            .execute(&*pool)
            .await
            .expect("disconnect wallet");
        assert_eq!(progress(scanned).await, [Some(5), None, None]);
    }
}
