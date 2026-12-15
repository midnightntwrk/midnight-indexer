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
    domain::{self, Transaction},
    infra::storage,
};
use chacha20poly1305::ChaCha20Poly1305;
use derive_more::Debug;
use fastrace::trace;
use futures::TryStreamExt;
use indexer_common::{
    domain::{ByteVec, DecryptViewingKeyError, ViewingKey, id::Transaction as TransactionId},
    infra::pool::sqlite::SqlitePool,
};
use indoc::indoc;
use sqlx::{
    QueryBuilder, Row,
    prelude::FromRow,
    types::{Uuid, time::OffsetDateTime},
};
use std::{num::NonZeroUsize, time::Duration};

/// Storage implementation on SQLite.
#[derive(Debug, Clone)]
pub struct Storage {
    #[debug(skip)]
    cipher: ChaCha20Poly1305,
    write: SqlitePool,
    read: SqlitePool,
}

impl Storage {
    pub fn new(cipher: ChaCha20Poly1305, write: SqlitePool, read: SqlitePool) -> Self {
        Self {
            cipher,
            write,
            read,
        }
    }
}

impl domain::storage::Storage for Storage {
    #[trace]
    async fn next_regular_transaction_id(&self) -> Result<TransactionId, sqlx::Error> {
        let query = indoc! {"
            SELECT coalesce(max(id) + 1, 0)
            FROM transactions
            WHERE variant = 'Regular'
        "};

        sqlx::query_scalar(query).fetch_one(&*self.read).await
    }

    #[trace(properties = { "from": "{from}", "limit": "{limit}" })]
    async fn get_transactions(
        &self,
        from: TransactionId,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                protocol_version,
                raw
            FROM transactions
            WHERE id >= $1
            AND variant = 'Regular'
            ORDER BY id
            LIMIT $2
        "};

        sqlx::query_as(query)
            .bind(from)
            .bind(limit.get() as i32)
            .fetch_all(&*self.read)
            .await
    }

    #[trace(properties = { "from": "{from}", "to": "{to}", "limit": "{limit}" })]
    async fn get_transactions_in_range(
        &self,
        from: TransactionId,
        to: TransactionId,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                protocol_version,
                raw
            FROM transactions
            WHERE id >= $1
            AND id < $2
            AND variant = 'Regular'
            ORDER BY id DESC
            LIMIT $3
        "};

        sqlx::query_as(query)
            .bind(from)
            .bind(to)
            .bind(limit.get() as i32)
            .fetch_all(&*self.read)
            .await
    }

    #[trace]
    async fn save_relevant_transactions(
        &self,
        viewing_key: &ViewingKey,
        transactions: &[Transaction],
        from: TransactionId,
        last_indexed: TransactionId,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.write.begin().await?;

        let id = Uuid::now_v7();
        let viewing_key_hash = viewing_key.hash();
        let viewing_key = viewing_key
            .encrypt(id, &self.cipher)
            .map_err(|error| sqlx::Error::Encode(error.into()))?;

        let query = indoc! {"
            INSERT INTO wallets (
                id,
                viewing_key_hash,
                viewing_key,
                wanted_start_transaction_id,
                first_indexed_transaction_id,
                last_indexed_transaction_id,
                last_active
            )
            VALUES ($1, $2, $3, NULL, $4, $5, $6)
            ON CONFLICT (viewing_key_hash)
            DO UPDATE SET
                first_indexed_transaction_id = coalesce(wallets.first_indexed_transaction_id, $4),
                last_indexed_transaction_id = $5
            RETURNING id
        "};

        let wallet_id = sqlx::query(query)
            .bind(id)
            .bind(viewing_key_hash.as_ref())
            .bind(viewing_key)
            .bind(from)
            .bind(last_indexed)
            .bind(OffsetDateTime::now_utc())
            .fetch_one(&mut *tx)
            .await?
            .try_get::<Uuid, _>("id")?;

        if !transactions.is_empty() {
            let query = indoc! {"
                INSERT INTO relevant_transactions (
                    wallet_id,
                    transaction_id
                )
            "};

            QueryBuilder::new(query)
                .push_values(transactions, |mut q, transaction| {
                    q.push_bind(wallet_id).push_bind(transaction.id);
                })
                .build()
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;

        Ok(())
    }

    #[trace]
    async fn save_backward_relevant_transactions(
        &self,
        wallet_id: Uuid,
        transactions: &[Transaction],
        first_indexed: TransactionId,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.write.begin().await?;

        let query = indoc! {"
            UPDATE wallets
            SET first_indexed_transaction_id = $1
            WHERE id = $2
        "};

        sqlx::query(query)
            .bind(first_indexed)
            .bind(wallet_id)
            .execute(&mut *tx)
            .await?;

        if !transactions.is_empty() {
            let query = indoc! {"
                INSERT INTO relevant_transactions (
                    wallet_id,
                    transaction_id
                )
            "};

            QueryBuilder::new(query)
                .push_values(transactions, |mut q, transaction| {
                    q.push_bind(wallet_id).push_bind(transaction.id);
                })
                .build()
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;

        Ok(())
    }

    #[trace]
    async fn active_wallet_ids(&self, ttl: Duration) -> Result<Vec<Uuid>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                last_active
            FROM wallets
            WHERE session_id IS NOT NULL
        "};

        // Polled every `active_wallets_query_delay`: only the cleanup below writes, so the scan
        // does not take one of the writer pool's connections.
        let wallets = sqlx::query_as::<_, (Uuid, OffsetDateTime)>(query)
            .fetch(&*self.read)
            .try_collect::<Vec<_>>()
            .await?;

        let min_last_active = OffsetDateTime::now_utc() - ttl;

        let outdated_ids = wallets
            .iter()
            .filter_map(|&(id, last_active)| (last_active < min_last_active).then_some(id))
            .collect::<Vec<_>>();

        {
            for id in outdated_ids {
                let query = indoc! {"
                    UPDATE wallets
                    SET session_id = NULL
                    WHERE id = $1
                    AND last_active < $2
                "};

                // Housekeeping: if the shared writer is starved past busy_timeout, skip this
                // wallet instead of failing the poll (which would take down the whole
                // process); the next poll retries.
                let result = sqlx::query(query)
                    .bind(id)
                    .bind(min_last_active)
                    .execute(&*self.write)
                    .await;
                match result {
                    Err(error) if indexer_common::infra::pool::sqlite::is_busy_error(&error) => {
                        log::warn!("skipping wallet session cleanup, sqlite writer is busy");
                    }
                    other => {
                        other?;
                    }
                }
            }
        }

        // Return active wallet IDs.
        let ids = wallets
            .into_iter()
            .filter_map(|(id, last_active)| (last_active >= min_last_active).then_some(id))
            .collect::<Vec<_>>();
        Ok(ids)
    }

    #[trace(properties = { "id": "{id}" })]
    async fn get_wallet_by_id(&self, id: Uuid) -> Result<domain::Wallet, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                viewing_key,
                wanted_start_transaction_id,
                first_indexed_transaction_id,
                last_indexed_transaction_id
            FROM wallets
            WHERE id = $1
        "};

        let wallet = sqlx::query_as::<_, storage::Wallet>(query)
            .bind(id)
            .fetch_one(&*self.read)
            .await?;

        domain::Wallet::try_from((wallet, &self.cipher))
            .map_err(|error| sqlx::Error::Decode(error.into()))
    }
}

/// Persistent wallet data.
#[derive(Debug, Clone, FromRow)]
pub struct Wallet {
    pub id: Uuid,

    pub viewing_key: ByteVec,

    pub wanted_start_transaction_id: Option<TransactionId>,

    pub first_indexed_transaction_id: Option<TransactionId>,

    pub last_indexed_transaction_id: Option<TransactionId>,
}

impl TryFrom<(Wallet, &ChaCha20Poly1305)> for domain::Wallet {
    type Error = DecryptViewingKeyError;

    fn try_from((wallet, cipher): (Wallet, &ChaCha20Poly1305)) -> Result<Self, Self::Error> {
        let Wallet {
            id,
            viewing_key,
            wanted_start_transaction_id,
            first_indexed_transaction_id,
            last_indexed_transaction_id,
        } = wallet;

        let viewing_key = ViewingKey::decrypt(&viewing_key, id, cipher)?;

        Ok(domain::Wallet {
            viewing_key,
            wanted_start: wanted_start_transaction_id,
            first_indexed: first_indexed_transaction_id,
            last_indexed: last_indexed_transaction_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        application::index_wallet,
        domain::{Transaction, storage::Storage as _},
        infra::storage::Storage,
    };
    use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit};
    use indexer_common::{
        domain::{ViewingKey, id::Transaction as TransactionId},
        infra::{
            migrations,
            pool::sqlite::{Access, Config, SqlitePool, is_busy_error},
            pub_sub::in_mem::InMemPubSub,
        },
    };
    use indoc::indoc;
    use sqlx::types::{Uuid, time::OffsetDateTime};
    use std::{
        error::Error as StdError,
        num::NonZeroUsize,
        sync::{Arc, atomic::AtomicU64},
        time::Duration,
    };
    use tempfile::TempDir;

    // Seed a single block so that transactions can satisfy their FK.
    async fn seed_block(pool: &SqlitePool) -> Result<i64, sqlx::Error> {
        let query = indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, author,
                timestamp, zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES (1, X'00', 1, 1000000, X'00', NULL, 0, X'00', X'00', X'00', 0, 0, 0, 0)
        "};
        sqlx::query(query).execute(&**pool).await?;
        Ok(1)
    }

    /// Seed the transaction with the given identifier.
    async fn seed_transaction(
        pool: &SqlitePool,
        id: i64,
        block_id: i64,
        variant: &str,
    ) -> Result<(), sqlx::Error> {
        let query = indoc! {"
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, $2, $1, $3, X'00', 1000000, X'00')
        "};
        sqlx::query(query)
            .bind(id)
            .bind(block_id)
            .bind(variant)
            .execute(&**pool)
            .await?;
        Ok(())
    }

    async fn seed_wallet(
        pool: &SqlitePool,
        id: Uuid,
        first_indexed: i64,
        wanted_start: i64,
    ) -> Result<(), sqlx::Error> {
        let query = indoc! {"
            INSERT INTO wallets (
                id, viewing_key_hash, viewing_key,
                wanted_start_transaction_id,
                first_indexed_transaction_id,
                last_indexed_transaction_id,
                last_active, session_id
            )
            VALUES ($1, X'00', X'00', $2, $3, $3, $4, NULL)
        "};
        sqlx::query(query)
            .bind(id)
            .bind(wanted_start)
            .bind(first_indexed)
            .bind(OffsetDateTime::now_utc())
            .execute(&**pool)
            .await?;
        Ok(())
    }

    /// The identifiers of the given transactions, in order.
    fn ids(transactions: &[Transaction]) -> Vec<u64> {
        transactions.iter().map(|t| u64::from(t.id)).collect()
    }

    /// A storage over a file shared by a writer pool and a `query_only` read pool; two pools on
    /// `sqlite::memory:` would be two databases. Returns the writer for seeding, and the
    /// directory, which must outlive the test.
    async fn new_storage() -> Result<(Storage, SqlitePool, TempDir), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir()?;
        let cnn_url = temp_dir.path().join("indexer.sqlite").display().to_string();
        let config = Config::with_url(cnn_url);
        let write = SqlitePool::new(config.clone()).await?;
        migrations::sqlite::run(&write).await?;
        let read = SqlitePool::new(Config {
            access: Access::QueryOnly,
            ..config
        })
        .await?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&[0u8; 32]));
        Ok((Storage::new(cipher, write.clone(), read), write, temp_dir))
    }

    // Seed a wallet whose viewing key decrypts with the storage's cipher.
    async fn seed_encrypted_wallet(
        pool: &SqlitePool,
        cipher: &ChaCha20Poly1305,
        id: Uuid,
        first_indexed: i64,
        wanted_start: i64,
    ) -> Result<(), Box<dyn StdError>> {
        let viewing_key = ViewingKey::from([1u8; 32]);
        let query = indoc! {"
            INSERT INTO wallets (
                id, viewing_key_hash, viewing_key,
                wanted_start_transaction_id,
                first_indexed_transaction_id,
                last_indexed_transaction_id,
                last_active, session_id
            )
            VALUES ($1, $2, $3, $4, $5, $5, $6, NULL)
        "};
        sqlx::query(query)
            .bind(id)
            .bind(viewing_key.hash().as_ref())
            .bind(viewing_key.encrypt(id, cipher)?)
            .bind(wanted_start)
            .bind(first_indexed)
            .bind(OffsetDateTime::now_utc())
            .execute(&**pool)
            .await?;
        Ok(())
    }

    /// The first transaction, with identifier `0`, is the first a fresh wallet scans.
    #[tokio::test]
    async fn first_transaction_is_scanned_first() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let block_id = seed_block(&pool).await?;
        seed_transaction(&pool, 0, block_id, "Regular").await?;
        seed_transaction(&pool, 1, block_id, "Regular").await?;

        let transactions = storage
            .get_transactions(TransactionId::nth(0), NonZeroUsize::new(10).unwrap())
            .await?;
        assert_eq!(ids(&transactions), vec![0, 1]);

        Ok(())
    }

    /// Half-open `[from, to)` range, DESC order, filters `variant = 'Regular'`, honours limit.
    #[tokio::test]
    async fn get_transactions_in_range_semantics() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let block_id = seed_block(&pool).await?;

        // Transactions 1..=10: even ids are Regular, odd ids are System (interleaved).
        for id in 1..=10 {
            let variant = if id % 2 == 0 { "Regular" } else { "System" };
            seed_transaction(&pool, id, block_id, variant).await?;
        }

        let limit = NonZeroUsize::new(100).unwrap();

        let range = async |from, to, limit| {
            storage
                .get_transactions_in_range(TransactionId::nth(from), TransactionId::nth(to), limit)
                .await
                .map(|transactions| ids(&transactions))
        };

        // Range [3, 9) — Regular ids in that range: {4, 6, 8}, DESC.
        assert_eq!(
            range(3, 9, limit).await?,
            vec![8, 6, 4],
            "half-open range + Regular filter + DESC"
        );

        // `from` is inclusive.
        let result = range(4, 9, limit).await?;
        assert_eq!(result.first(), Some(&8));
        assert!(result.contains(&4), "`from` must be inclusive");

        // `to` is exclusive.
        let result = range(3, 8, limit).await?;
        assert!(!result.contains(&8), "`to` must be exclusive");

        // Empty range collapses to empty result.
        assert!(range(5, 5, limit).await?.is_empty());

        // Limit is respected — request 2 from [0, 11): Regular = {2,4,6,8,10}, DESC top 2 = [10,
        // 8].
        let two = NonZeroUsize::new(2).unwrap();
        assert_eq!(range(0, 11, two).await?, vec![10, 8]);

        Ok(())
    }

    /// With an empty `transactions` slice the cursor still advances and no relevant rows are
    /// inserted.
    #[tokio::test]
    async fn save_backward_empty_batch_advances_cursor_only() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let wallet_id = Uuid::now_v7();
        seed_wallet(&pool, wallet_id, 1000, 0).await?;

        storage
            .save_backward_relevant_transactions(wallet_id, &[], TransactionId::nth(0))
            .await?;

        let (first_indexed,): (i64,) =
            sqlx::query_as("SELECT first_indexed_transaction_id FROM wallets WHERE id = $1")
                .bind(wallet_id)
                .fetch_one(&*pool)
                .await?;
        assert_eq!(first_indexed, 0, "cursor collapses to wanted_start");

        let (relevant_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM relevant_transactions WHERE wallet_id = $1")
                .bind(wallet_id)
                .fetch_one(&*pool)
                .await?;
        assert_eq!(
            relevant_count, 0,
            "no relevant rows inserted for empty batch"
        );

        Ok(())
    }

    /// With a non-empty batch the cursor advances and relevant rows are inserted atomically.
    #[tokio::test]
    async fn save_backward_with_batch_inserts_relevant_rows() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let block_id = seed_block(&pool).await?;
        for id in [50i64, 75, 90] {
            seed_transaction(&pool, id, block_id, "Regular").await?;
        }

        let wallet_id = Uuid::now_v7();
        seed_wallet(&pool, wallet_id, 1000, 0).await?;

        // Simulate a DESC batch covering [50, 100): minimum id = 50, new cursor = 50.
        let batch = storage
            .get_transactions_in_range(
                TransactionId::nth(50),
                TransactionId::nth(100),
                NonZeroUsize::new(10).unwrap(),
            )
            .await?;
        assert_eq!(ids(&batch), vec![90, 75, 50]);

        let new_cursor = batch.last().map(|t| t.id).unwrap();
        storage
            .save_backward_relevant_transactions(wallet_id, &batch, new_cursor)
            .await?;

        let (first_indexed,): (i64,) =
            sqlx::query_as("SELECT first_indexed_transaction_id FROM wallets WHERE id = $1")
                .bind(wallet_id)
                .fetch_one(&*pool)
                .await?;
        assert_eq!(first_indexed, 50);

        let mut ids = sqlx::query_as::<_, (i64,)>(
            "SELECT transaction_id FROM relevant_transactions WHERE wallet_id = $1",
        )
        .bind(wallet_id)
        .fetch_all(&*pool)
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect::<Vec<_>>();
        ids.sort();
        assert_eq!(ids, vec![50, 75, 90]);

        Ok(())
    }

    /// The next regular transaction follows the last regular one, whatever system transactions
    /// come after it, and is the first one on an empty chain.
    #[tokio::test]
    async fn next_regular_transaction_follows_the_last_one() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        assert_eq!(
            storage.next_regular_transaction_id().await?,
            TransactionId::nth(0)
        );

        let block_id = seed_block(&pool).await?;
        for (id, variant) in [(0, "Regular"), (1, "System"), (2, "Regular"), (3, "System")] {
            seed_transaction(&pool, id, block_id, variant).await?;
        }
        assert_eq!(
            storage.next_regular_transaction_id().await?,
            TransactionId::nth(3)
        );

        Ok(())
    }

    /// The first forward save of a connected wallet, which has scanned nothing, sets the first
    /// indexed transaction to where the scan started; later ones only move the last.
    #[tokio::test]
    async fn forward_saves_keep_the_first_indexed_transaction() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&[0u8; 32]));
        let wallet_id = Uuid::now_v7();
        seed_encrypted_wallet(&pool, &cipher, wallet_id, 0, 0).await?;
        sqlx::query(indoc! {"
            UPDATE wallets
            SET wanted_start_transaction_id = 2,
                first_indexed_transaction_id = NULL,
                last_indexed_transaction_id = NULL
            WHERE id = $1
        "})
        .bind(wallet_id)
        .execute(&*pool)
        .await?;
        let viewing_key = ViewingKey::from([1u8; 32]);

        let cursors = async || {
            sqlx::query_as::<_, (Option<i64>, Option<i64>)>(indoc! {"
                SELECT first_indexed_transaction_id, last_indexed_transaction_id
                FROM wallets
                WHERE id = $1
            "})
            .bind(wallet_id)
            .fetch_one(&*pool)
            .await
        };

        storage
            .save_relevant_transactions(
                &viewing_key,
                &[],
                TransactionId::nth(2),
                TransactionId::nth(4),
            )
            .await?;
        assert_eq!(cursors().await?, (Some(2), Some(4)));

        storage
            .save_relevant_transactions(
                &viewing_key,
                &[],
                TransactionId::nth(5),
                TransactionId::nth(7),
            )
            .await?;
        assert_eq!(cursors().await?, (Some(2), Some(7)));

        Ok(())
    }

    /// A wallet that has scanned the last regular transaction is not scanned again: its scan
    /// continues after that transaction. The seeded transaction does not decode, so scanning it
    /// would fail.
    #[tokio::test]
    async fn index_wallet_skips_a_caught_up_wallet() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&[0u8; 32]));
        let block_id = seed_block(&pool).await?;
        seed_transaction(&pool, 0, block_id, "Regular").await?;
        let wallet_id = Uuid::now_v7();
        seed_encrypted_wallet(&pool, &cipher, wallet_id, 0, 0).await?;

        let next_transaction = storage.next_regular_transaction_id().await?;
        let mut publisher = InMemPubSub::default().publisher();
        index_wallet(
            wallet_id,
            NonZeroUsize::new(10).unwrap(),
            Arc::new(AtomicU64::new(next_transaction.into())),
            &mut publisher,
            &storage,
        )
        .await?;

        Ok(())
    }

    /// A save whose `begin` is starved past the pool's retries is an error like any other:
    /// `index_wallet` returns the busy error and nothing is written.
    #[tokio::test]
    async fn index_wallet_fails_when_save_is_starved() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir()?;
        let cnn_url = temp_dir.path().join("indexer.sqlite").display().to_string();
        let config = Config {
            busy_timeout: Duration::from_millis(50),
            ..Config::with_url(cnn_url)
        };
        let pool = SqlitePool::new(config.clone()).await?;
        migrations::sqlite::run(&pool).await?;
        let read = SqlitePool::new(Config {
            access: Access::QueryOnly,
            ..config.clone()
        })
        .await?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&[0u8; 32]));
        let storage = Storage::new(cipher.clone(), pool.clone(), read);

        // A wallet with a backward gap and no transactions in it: an unblocked round would
        // collapse first_indexed_transaction_id to wanted_start_transaction_id.
        let wallet_id = Uuid::now_v7();
        let viewing_key = ViewingKey::from([1u8; 32]);
        let query = indoc! {"
            INSERT INTO wallets (
                id, viewing_key_hash, viewing_key,
                wanted_start_transaction_id,
                first_indexed_transaction_id,
                last_indexed_transaction_id,
                last_active, session_id
            )
            VALUES ($1, $2, $3, 0, 1000, 1000, $4, NULL)
        "};
        sqlx::query(query)
            .bind(wallet_id)
            .bind(viewing_key.hash().as_ref())
            .bind(viewing_key.encrypt(wallet_id, &cipher)?)
            .bind(OffsetDateTime::now_utc())
            .execute(&*pool)
            .await?;

        // Hold the writer lock from a second pool over the same file.
        let other = SqlitePool::new(config).await?;
        let blocker = other.begin().await?;

        let next_transaction = storage.next_regular_transaction_id().await?;
        let mut publisher = InMemPubSub::default().publisher();
        let error = index_wallet(
            wallet_id,
            NonZeroUsize::new(10).unwrap(),
            Arc::new(AtomicU64::new(next_transaction.into())),
            &mut publisher,
            &storage,
        )
        .await
        .expect_err("starved save is an error");
        assert!(
            error
                .chain()
                .find_map(|e| e.downcast_ref::<sqlx::Error>())
                .is_some_and(is_busy_error),
            "unexpected error: {error:#}"
        );

        blocker.rollback().await?;

        let (first_indexed, last_indexed): (i64, i64) = sqlx::query_as(
            "SELECT first_indexed_transaction_id, last_indexed_transaction_id FROM wallets WHERE id = $1",
        )
        .bind(wallet_id)
        .fetch_one(&*pool)
        .await?;
        assert_eq!((first_indexed, last_indexed), (1000, 1000));

        let (relevant_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM relevant_transactions WHERE wallet_id = $1")
                .bind(wallet_id)
                .fetch_one(&*pool)
                .await?;
        assert_eq!(relevant_count, 0);

        Ok(())
    }

    /// What the storage saves through the write pool, its reads through the read pool see.
    #[tokio::test]
    async fn reads_see_writes_across_pools() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let block_id = seed_block(&pool).await?;
        for id in [50i64, 75, 90] {
            seed_transaction(&pool, id, block_id, "Regular").await?;
        }
        let wallet_id = Uuid::now_v7();
        seed_encrypted_wallet(&pool, &storage.cipher, wallet_id, 1000, 0).await?;

        let batch = storage
            .get_transactions_in_range(
                TransactionId::nth(50),
                TransactionId::nth(100),
                NonZeroUsize::new(10).unwrap(),
            )
            .await?;
        assert_eq!(ids(&batch), vec![90, 75, 50]);

        let first_indexed = TransactionId::nth(50);
        storage
            .save_backward_relevant_transactions(wallet_id, &batch, first_indexed)
            .await?;

        let wallet = storage.get_wallet_by_id(wallet_id).await?;
        assert_eq!(wallet.first_indexed, Some(first_indexed));

        Ok(())
    }

    /// The storage's read pool cannot write.
    #[tokio::test]
    async fn read_pool_rejects_writes() -> Result<(), Box<dyn StdError>> {
        let (storage, pool, _temp_dir) = new_storage().await?;
        let wallet_id = Uuid::now_v7();
        seed_wallet(&pool, wallet_id, 1000, 0).await?;

        let error = sqlx::query("UPDATE wallets SET session_id = NULL WHERE id = $1")
            .bind(wallet_id)
            .execute(&*storage.read)
            .await
            .expect_err("write through the read pool");
        let code = match &error {
            sqlx::Error::Database(db) => db.code().and_then(|code| code.parse::<i32>().ok()),
            _ => None,
        };
        // SQLITE_READONLY is 8; extended codes carry it in the low byte.
        assert_eq!(code.map(|code| code & 0xff), Some(8), "{error}");

        Ok(())
    }
}
