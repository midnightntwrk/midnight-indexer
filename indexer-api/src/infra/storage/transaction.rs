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
    domain::{
        Last, RegularTransaction, SystemTransaction, Transaction, TransactionFrom,
        TransactionPosition, bridge::BridgeClaim, storage::transaction::TransactionStorage,
    },
    infra::storage::Storage,
};
use async_stream::try_stream;
use fastrace::trace;
use futures::{Stream, StreamExt, TryStreamExt};
use indexer_common::{
    domain::{
        SerializedTransactionIdentifier, TransactionHash, TransactionVariant, UnshieldedAddress,
        ZswapIndex, id::Transaction as TransactionId,
    },
    infra::sqlx::U128BeBytes,
    stream::flatten_chunks,
};
use indoc::indoc;
use sqlx::{FromRow, QueryBuilder, Row, Sqlite, types::Uuid};
use std::{collections::HashMap, num::NonZeroU32};

type Db = sqlx::Sqlite;

/// Build a `BridgeClaim` from a `bridge_claims` row selecting `recipient` and `amount`.
fn make_bridge_claim(row: &<Db as sqlx::Database>::Row) -> Result<BridgeClaim, sqlx::Error> {
    let recipient = row.try_get::<Vec<u8>, _>("recipient")?;
    let amount = row.try_get::<U128BeBytes, _>("amount")?;
    Ok(BridgeClaim {
        recipient: UnshieldedAddress::try_from(recipient)
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
        amount: amount.into(),
    })
}

impl Storage {
    /// Attach bridge-claim payloads to any regular transactions that are CardanoBridge claims, by
    /// looking them up in `bridge_claims` in a single batched query. Non-claim transactions are
    /// left untouched. Used by the `Vec`-returning read paths.
    async fn attach_bridge_claims<'a>(
        &self,
        transactions: impl IntoIterator<Item = &'a mut Transaction>,
    ) -> Result<(), sqlx::Error> {
        let regulars = transactions
            .into_iter()
            .filter_map(|transaction| match transaction {
                Transaction::Regular(regular) => Some(regular),
                _ => None,
            })
            .collect::<Vec<_>>();
        if regulars.is_empty() {
            return Ok(());
        }

        let mut builder = QueryBuilder::<Db>::new(
            "SELECT transaction_id, recipient, amount FROM bridge_claims WHERE transaction_id IN (",
        );
        let mut separated = builder.separated(", ");
        for regular in regulars.iter() {
            separated.push_bind(regular.id);
        }
        builder.push(")");

        let claims = builder
            .build()
            .fetch_all(&*self.pool)
            .await?
            .iter()
            .map(|row| {
                let transaction_id = row.try_get::<TransactionId, _>("transaction_id")?;
                Ok((transaction_id, make_bridge_claim(row)?))
            })
            .collect::<Result<HashMap<_, _>, sqlx::Error>>()?;

        for regular in regulars {
            let id = regular.id;
            regular.bridge_claim = claims.get(&id).cloned().map(Box::new);
        }

        Ok(())
    }
}

impl TransactionStorage for Storage {
    #[trace(properties = { "ids": "{ids:?}" })]
    async fn get_transactions_by_ids(
        &self,
        ids: &[TransactionId],
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(vec![]);
        }

        let mut transactions = {
            let mut qb = QueryBuilder::<Sqlite>::new("WITH ids(id) AS (VALUES (");
            let mut sep = qb.separated("), (");
            for id in ids {
                sep.push_bind(*id);
            }
            qb.push(indoc! {"
                ))
                SELECT
                    transactions.id AS id,
                    transactions.variant,
                    transactions.hash,
                    transactions.protocol_version,
                    transactions.raw,
                    blocks.hash AS block_hash,
                    transactions.transaction_index,
                    regular_transactions.transaction_result,
                    regular_transactions.zswap_merkle_tree_root,
                    regular_transactions.zswap_start_index,
                    regular_transactions.zswap_end_index,
                    regular_transactions.dust_commitment_start_index,
                    regular_transactions.dust_commitment_end_index,
                    regular_transactions.dust_generation_start_index,
                    regular_transactions.dust_generation_end_index,
                    regular_transactions.paid_fees,
                    regular_transactions.estimated_fees
                FROM transactions
                INNER JOIN blocks ON blocks.id = transactions.block_id
                INNER JOIN regular_transactions ON regular_transactions.id = transactions.id
                WHERE transactions.id IN (SELECT id FROM ids)
                UNION ALL
                SELECT
                    transactions.id AS id,
                    transactions.variant,
                    transactions.hash,
                    transactions.protocol_version,
                    transactions.raw,
                    blocks.hash AS block_hash,
                    transactions.transaction_index,
                    NULL AS transaction_result,
                    NULL AS zswap_merkle_tree_root,
                    NULL AS zswap_start_index,
                    NULL AS zswap_end_index,
                    NULL AS dust_commitment_start_index,
                    NULL AS dust_commitment_end_index,
                    NULL AS dust_generation_start_index,
                    NULL AS dust_generation_end_index,
                    NULL AS paid_fees,
                    NULL AS estimated_fees
                FROM transactions
                INNER JOIN blocks ON blocks.id = transactions.block_id
                WHERE transactions.variant = 'System'
                AND transactions.id IN (SELECT id FROM ids)
            "});

            qb.build()
                .fetch(&*self.pool)
                .map_ok(make_transaction)
                .map(|result| result.flatten())
                .try_collect::<Vec<_>>()
                .await?
        };

        for transaction in transactions.iter_mut() {
            if let Transaction::Regular(transaction) = transaction {
                transaction.identifiers =
                    get_identifiers_for_transaction(transaction.id, &self.pool).await?;
            }
        }

        self.attach_bridge_claims(transactions.iter_mut()).await?;

        Ok(transactions)
    }

    async fn get_transactions_by_block_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<(u64, Transaction)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut transactions = self.fetch_transactions_by_block_ids(ids).await?;
        self.attach_bridge_claims(transactions.iter_mut().map(|(_, transaction)| transaction))
            .await?;
        Ok(transactions)
    }

    #[trace(properties = { "hash": "{hash}" })]
    async fn get_transactions_by_hash(
        &self,
        hash: TransactionHash,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                transactions.id as id,
                transactions.variant,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                regular_transactions.transaction_result,
                regular_transactions.zswap_merkle_tree_root,
                regular_transactions.zswap_start_index,
                regular_transactions.zswap_end_index,
                regular_transactions.dust_commitment_start_index,
                regular_transactions.dust_commitment_end_index,
                regular_transactions.dust_generation_start_index,
                regular_transactions.dust_generation_end_index,
                regular_transactions.paid_fees,
                regular_transactions.estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            INNER JOIN regular_transactions ON regular_transactions.id = transactions.id
            WHERE transactions.hash = $1

            UNION ALL

            SELECT
                transactions.id as id,
                transactions.variant,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                NULL AS transaction_result,
                NULL AS zswap_merkle_tree_root,
                NULL AS zswap_start_index,
                NULL AS zswap_end_index,
                NULL AS dust_commitment_start_index,
                NULL AS dust_commitment_end_index,
                NULL AS dust_generation_start_index,
                NULL AS dust_generation_end_index,
                NULL AS paid_fees,
                NULL AS estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE transactions.hash = $1
            AND transactions.variant = 'System'

            ORDER BY id
        "};

        let mut transactions = sqlx::query(query)
            .bind(hash.as_ref())
            .fetch(&*self.pool)
            .map_ok(make_transaction)
            .map(|result| result.flatten())
            .try_collect::<Vec<_>>()
            .await?;

        for transaction in transactions.iter_mut() {
            if let Transaction::Regular(transaction) = transaction {
                transaction.identifiers =
                    get_identifiers_for_transaction(transaction.id, &self.pool).await?;
            }
        }

        self.attach_bridge_claims(transactions.iter_mut()).await?;

        Ok(transactions)
    }

    #[trace(properties = { "identifier": "{identifier}" })]
    async fn get_transactions_by_identifier(
        &self,
        identifier: &SerializedTransactionIdentifier,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                transactions.id,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                regular_transactions.transaction_result,
                regular_transactions.zswap_merkle_tree_root,
                regular_transactions.zswap_start_index,
                regular_transactions.zswap_end_index,
                regular_transactions.dust_commitment_start_index,
                regular_transactions.dust_commitment_end_index,
                regular_transactions.dust_generation_start_index,
                regular_transactions.dust_generation_end_index,
                regular_transactions.paid_fees,
                regular_transactions.estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            INNER JOIN regular_transactions ON regular_transactions.id = transactions.id
            WHERE transactions.id IN (
                SELECT transaction_id
                FROM transaction_identifiers
                WHERE identifier = $1
            )
            ORDER BY transactions.id
        "};

        let mut transactions = sqlx::query_as::<_, RegularTransaction>(query)
            .bind(identifier)
            .fetch(&*self.pool)
            .map_ok(Transaction::Regular)
            .try_collect::<Vec<_>>()
            .await?;

        for transaction in transactions.iter_mut() {
            if let Transaction::Regular(transaction) = transaction {
                transaction.identifiers =
                    get_identifiers_for_transaction(transaction.id, &self.pool).await?;
            }
        }

        self.attach_bridge_claims(transactions.iter_mut()).await?;

        Ok(transactions)
    }

    fn get_relevant_transactions(
        &self,
        wallet_id: Uuid,
        index: ZswapIndex,
        mut from_transaction_id: TransactionId,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<RegularTransaction, sqlx::Error>> + Send {
        // Page by transaction ID, not by zswap index: the zswap indices of a transaction without
        // commitments do not advance.
        let chunks = try_stream! {
            loop {
                let transactions = self
                    .get_relevant_transactions(wallet_id, index, from_transaction_id, batch_size)
                    .await?;

                match transactions.last() {
                    Some(transaction) => from_transaction_id = transaction.id.after(),
                    None => break,
                }

                yield transactions;
            }
        };

        flatten_chunks(chunks)
    }

    fn get_transactions_by_unshielded_address(
        &self,
        address: UnshieldedAddress,
        from: TransactionFrom,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<Transaction, sqlx::Error>> + Send {
        let chunks = try_stream! {
            let mut from = from;
            loop {
                let transactions = self
                    .get_transactions_by_unshielded_address(address, from, batch_size)
                    .await?;

                match transactions.last() {
                    Some(transaction) => from = TransactionFrom::Id(transaction.id().after()),
                    None => break,
                };

                yield transactions;
            }
        };

        flatten_chunks(chunks)
    }

    #[trace(properties = { "address": "{address}" })]
    async fn get_last_transaction_for_unshielded_address(
        &self,
        address: UnshieldedAddress,
    ) -> Result<Option<Last<TransactionPosition>>, sqlx::Error> {
        // Highest transaction identifier across both link columns for the owner. Each inner MAX is a
        // top-1 reverse probe of unshielded_utxos(owner, <link>); aggregate MAX ignores NULLs
        // (unspent rows, absent owner), so no IS NOT NULL guards are needed.
        let query = indoc! {"
            SELECT
                -- A block's key is its height.
                block_id AS block_height,
                transaction_index,
                id AS max_id
            FROM transactions
            WHERE id = (
                SELECT MAX(tx_id) FROM (
                    SELECT MAX(creating_transaction_id) AS tx_id
                    FROM unshielded_utxos
                    WHERE owner = $1

                    UNION ALL

                    SELECT MAX(spending_transaction_id)
                    FROM unshielded_utxos
                    WHERE owner = $1
                ) AS t
            )
        "};

        sqlx::query(query)
            .bind(address.as_ref())
            .fetch_optional(&*self.pool)
            .await?
            .map(|row| {
                Ok(Last {
                    position: TransactionPosition::from_row(&row)?,
                    max_id: row.try_get::<i64, _>("max_id")? as u64,
                })
            })
            .transpose()
    }

    #[allow(clippy::type_complexity)]
    #[trace(properties = { "wallet_id": "{wallet_id}" })]
    async fn get_highest_zswap_end_indices(
        &self,
        wallet_id: Uuid,
    ) -> Result<(Option<ZswapIndex>, Option<ZswapIndex>, Option<ZswapIndex>), sqlx::Error> {
        let query = indoc! {"
            SELECT (
                SELECT MAX(zswap_end_index)
                FROM regular_transactions
            ),
            (
                SELECT zswap_end_index
                FROM regular_transactions
                WHERE id < (
                    SELECT coalesce(last_indexed_transaction_id + 1, wanted_start_transaction_id)
                    FROM wallets
                    WHERE id = $1
                    AND session_id IS NOT NULL
                )
                ORDER BY id DESC
                LIMIT 1
            ),
            (
                SELECT zswap_end_index
                FROM regular_transactions
                INNER JOIN relevant_transactions ON regular_transactions.id = relevant_transactions.transaction_id
                INNER JOIN wallets ON wallets.id = relevant_transactions.wallet_id
                WHERE wallets.id = $1
                AND wallets.session_id IS NOT NULL
                -- End indices never decrease with the transaction identifier, so the highest
                -- identifier has the highest end index, and the unique index serves the order.
                ORDER BY relevant_transactions.transaction_id DESC
                LIMIT 1
            )
        "};

        let (
            highest_zswap_end_index,
            highest_checked_zswap_end_index,
            highest_relevant_zswap_end_index,
        ) = sqlx::query_as(query)
            .bind(wallet_id)
            .fetch_one(&*self.pool)
            .await?;

        Ok((
            highest_zswap_end_index,
            highest_checked_zswap_end_index,
            highest_relevant_zswap_end_index,
        ))
    }
}

impl Storage {
    #[trace(properties = {
        "wallet_id": "{wallet_id}",
        "index": "{index}",
        "from_transaction_id": "{from_transaction_id}",
        "batch_size": "{batch_size}"
    })]
    async fn get_relevant_transactions(
        &self,
        wallet_id: Uuid,
        index: ZswapIndex,
        from_transaction_id: TransactionId,
        batch_size: NonZeroU32,
    ) -> Result<Vec<RegularTransaction>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                transactions.id,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                regular_transactions.transaction_result,
                regular_transactions.zswap_merkle_tree_root,
                regular_transactions.zswap_start_index,
                regular_transactions.zswap_end_index,
                regular_transactions.dust_commitment_start_index,
                regular_transactions.dust_commitment_end_index,
                regular_transactions.dust_generation_start_index,
                regular_transactions.dust_generation_end_index,
                regular_transactions.paid_fees,
                regular_transactions.estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            INNER JOIN regular_transactions ON regular_transactions.id = transactions.id
            INNER JOIN relevant_transactions ON transactions.id = relevant_transactions.transaction_id
            INNER JOIN wallets ON wallets.id = relevant_transactions.wallet_id
            WHERE wallets.id = $1
            AND wallets.session_id IS NOT NULL
            AND regular_transactions.zswap_start_index >= $2
            AND transactions.id >= $3
            ORDER BY transactions.id
            LIMIT $4
        "};

        let mut transactions = sqlx::query_as::<_, RegularTransaction>(query)
            .bind(wallet_id)
            .bind(index)
            .bind(from_transaction_id)
            .bind(batch_size.get() as i64)
            .fetch(&*self.pool)
            .try_collect::<Vec<_>>()
            .await?;

        for transaction in transactions.iter_mut() {
            transaction.identifiers =
                get_identifiers_for_transaction(transaction.id, &self.pool).await?;
        }

        Ok(transactions)
    }

    #[trace(properties = {
        "address": "{address}",
        "from": "{from:?}",
        "batch_size": "{batch_size}"
    })]
    async fn get_transactions_by_unshielded_address(
        &self,
        address: UnshieldedAddress,
        from: TransactionFrom,
        batch_size: NonZeroU32,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        // Collect matching tx ids in a deduplicated UNION subquery (replacing
        // the old SELECT DISTINCT), then probe transactions by primary key.
        // LEFT JOIN regular_transactions: the chain-indexer writes exactly one
        // such row per Regular tx (atomically), so NULLs occur exactly for System.
        let mut query = QueryBuilder::<Sqlite>::new("");
        if let TransactionFrom::Position(position) = from {
            query.push("WITH ");
            push_transaction_start(&mut query, position);
        }
        query.push(indoc! {"
            SELECT
                transactions.id,
                transactions.variant,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                regular_transactions.transaction_result,
                regular_transactions.zswap_merkle_tree_root,
                regular_transactions.zswap_start_index,
                regular_transactions.zswap_end_index,
                regular_transactions.dust_commitment_start_index,
                regular_transactions.dust_commitment_end_index,
                regular_transactions.dust_generation_start_index,
                regular_transactions.dust_generation_end_index,
                regular_transactions.paid_fees,
                regular_transactions.estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            LEFT JOIN regular_transactions ON regular_transactions.id = transactions.id
            WHERE transactions.id IN (
                SELECT creating_transaction_id
                FROM unshielded_utxos
                WHERE owner =
        "});
        query
            .push_bind(address.as_ref())
            .push(" AND creating_transaction_id >= ");
        push_from_id(&mut query, from);
        query.push(indoc! {"

                UNION

                SELECT spending_transaction_id
                FROM unshielded_utxos
                WHERE spending_transaction_id IS NOT NULL
                AND owner =
        "});
        query
            .push_bind(address.as_ref())
            .push(" AND spending_transaction_id >= ");
        push_from_id(&mut query, from);
        query
            .push(") ORDER BY transactions.id LIMIT ")
            .push_bind(batch_size.get() as i64);

        let mut transactions = query
            .build()
            .fetch(&*self.pool)
            .map_ok(make_transaction)
            .map(|result| result.flatten())
            .try_collect::<Vec<_>>()
            .await?;

        for transaction in transactions.iter_mut() {
            if let Transaction::Regular(transaction) = transaction {
                transaction.identifiers =
                    get_identifiers_for_transaction(transaction.id, &self.pool).await?;
            }
        }

        self.attach_bridge_claims(transactions.iter_mut()).await?;

        Ok(transactions)
    }

    async fn fetch_transactions_by_block_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<(u64, Transaction)>, sqlx::Error> {
        use sqlx::{QueryBuilder, Sqlite};

        // Ordered by the transaction's index in its block, which is the order of the identifiers:
        // the unique index on `(block_id, transaction_index)` serves it without a sort.
        let mut qb = QueryBuilder::<Sqlite>::new("WITH block_ids(id) AS (VALUES (");
        let mut sep = qb.separated("), (");
        for id in ids {
            sep.push_bind(*id as i64);
        }
        qb.push(indoc! {"
            ))
            SELECT
                transactions.block_id AS block_id,
                transactions.id AS id,
                transactions.transaction_index AS transaction_index,
                transactions.variant,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                regular_transactions.transaction_result,
                regular_transactions.zswap_merkle_tree_root,
                regular_transactions.zswap_start_index,
                regular_transactions.zswap_end_index,
                regular_transactions.dust_commitment_start_index,
                regular_transactions.dust_commitment_end_index,
                regular_transactions.dust_generation_start_index,
                regular_transactions.dust_generation_end_index,
                regular_transactions.paid_fees,
                regular_transactions.estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            INNER JOIN regular_transactions ON regular_transactions.id = transactions.id
            WHERE transactions.block_id IN (SELECT id FROM block_ids)
            UNION ALL
            SELECT
                transactions.block_id,
                transactions.id,
                transactions.transaction_index,
                transactions.variant,
                transactions.hash,
                transactions.protocol_version,
                transactions.raw,
                blocks.hash AS block_hash,
                transactions.transaction_index,
                NULL AS transaction_result,
                NULL AS zswap_merkle_tree_root,
                NULL AS zswap_start_index,
                NULL AS zswap_end_index,
                NULL AS dust_commitment_start_index,
                NULL AS dust_commitment_end_index,
                NULL AS dust_generation_start_index,
                NULL AS dust_generation_end_index,
                NULL AS paid_fees,
                NULL AS estimated_fees
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE transactions.block_id IN (SELECT id FROM block_ids)
            AND transactions.variant = 'System'
            ORDER BY block_id, transaction_index
        "});

        let mut transactions = qb
            .build()
            .fetch(&*self.pool)
            .map_ok(make_transaction_with_block_id)
            .map(|result| result.flatten())
            .try_collect::<Vec<_>>()
            .await?;

        for (_, transaction) in transactions.iter_mut() {
            if let Transaction::Regular(transaction) = transaction {
                transaction.identifiers =
                    get_identifiers_for_transaction(transaction.id, &self.pool).await?;
            }
        }

        Ok(transactions)
    }
}

/// Push the first identifier a stream of transactions takes: the given identifier, or the identifier
/// in the common table expression `start`.
fn push_from_id(query: &mut QueryBuilder<'_, Sqlite>, from: TransactionFrom) {
    match from {
        TransactionFrom::Id(id) => query.push_bind(id),
        TransactionFrom::Position(_) => query.push("(SELECT id FROM start)"),
    };
}

/// Push the common table expression `start`: the identifier of the first transaction at or after the
/// given position, or `NULL` if there is none yet. That is the position's transaction if there is
/// one; else the next transaction in its block; else the first of a later block. Identifiers rise in
/// chain order, so the transactions at or after the position are those with this identifier or a
/// higher one. Each lookup seeks the unique position index.
pub(super) fn push_transaction_start(
    query: &mut QueryBuilder<'_, Sqlite>,
    position: TransactionPosition,
) {
    let (height, transaction_index) = position.components();
    query
        .push(indoc! {"
            start AS (
                SELECT COALESCE(
                    (
                        SELECT id
                        FROM transactions
                        WHERE block_id =
        "})
        .push_bind(height as i64)
        .push(" AND transaction_index >= ")
        .push_bind(transaction_index as i64)
        .push(indoc! {"
                        ORDER BY transaction_index
                        LIMIT 1
                    ),
                    (
                        SELECT id
                        FROM transactions
                        WHERE block_id >
        "})
        .push_bind(height as i64)
        .push(indoc! {"
                        ORDER BY block_id, transaction_index
                        LIMIT 1
                    )
                ) AS id
            )
        "});
}

fn make_transaction(row: sqlx::sqlite::SqliteRow) -> Result<Transaction, sqlx::Error> {
    let variant = row.try_get::<TransactionVariant, _>("variant")?;
    let transaction = match variant {
        TransactionVariant::Regular => Transaction::Regular(RegularTransaction::from_row(&row)?),
        TransactionVariant::System => Transaction::System(SystemTransaction::from_row(&row)?),
    };
    Ok(transaction)
}

fn make_transaction_with_block_id(
    row: sqlx::sqlite::SqliteRow,
) -> Result<(u64, Transaction), sqlx::Error> {
    let block_id = row.try_get::<i64, _>("block_id")? as u64;
    let transaction = make_transaction(row)?;
    Ok((block_id, transaction))
}

async fn get_identifiers_for_transaction(
    transaction_id: TransactionId,
    pool: &indexer_common::infra::pool::sqlite::SqlitePool,
) -> Result<Vec<SerializedTransactionIdentifier>, sqlx::Error> {
    use futures::TryStreamExt;

    let query = indoc! {"
        SELECT identifier
        FROM transaction_identifiers
        WHERE transaction_id = $1
        ORDER BY id
    "};

    sqlx::query_as::<_, (SerializedTransactionIdentifier,)>(query)
        .bind(transaction_id)
        .fetch(&**pool)
        .map_ok(|(identifier,)| identifier)
        .try_collect()
        .await
}

#[cfg(test)]
mod tests {
    use crate::{domain::storage::transaction::TransactionStorage, infra::storage::Storage};
    use indexer_common::{
        domain::id::Transaction as TransactionId,
        infra::{
            migrations,
            pool::sqlite::{self, SqlitePool},
        },
    };
    use indoc::indoc;

    /// The transactions of several blocks come in chain order, regular and system ones
    /// interleaved, whichever blocks are asked for first.
    #[tokio::test]
    async fn transactions_by_block_ids_come_in_chain_order() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");

        // Blocks 1 and 2 with transactions 0 to 2 and 3 to 4; transactions 1 and 3 are
        // system transactions, so the regular and system ones alternate.
        sqlx::raw_sql(indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES
                (1, X'0000000000000000000000000000000000000000000000000000000000000001', 1, 2001000, X'0000000000000000000000000000000000000000000000000000000000000000', 0, X'00', X'00', X'00', 3, 0, 0, 0),
                (2, X'0000000000000000000000000000000000000000000000000000000000000002', 2, 2001000, X'0000000000000000000000000000000000000000000000000000000000000001', 0, X'00', X'00', X'00', 5, 0, 0, 0);
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES
                (0, 1, 0, 'Regular', X'0000000000000000000000000000000000000000000000000000000000000010', 2001000, X'00'),
                (1, 1, 1, 'System', X'0000000000000000000000000000000000000000000000000000000000000011', 2001000, X'00'),
                (2, 1, 2, 'Regular', X'0000000000000000000000000000000000000000000000000000000000000012', 2001000, X'00'),
                (3, 2, 0, 'System', X'0000000000000000000000000000000000000000000000000000000000000013', 2001000, X'00'),
                (4, 2, 1, 'Regular', X'0000000000000000000000000000000000000000000000000000000000000014', 2001000, X'00');
            INSERT INTO regular_transactions (
                id, transaction_result, zswap_merkle_tree_root,
                zswap_start_index, zswap_end_index,
                dust_commitment_start_index, dust_commitment_end_index,
                dust_generation_start_index, dust_generation_end_index
            )
            VALUES
                (0, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0),
                (2, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0),
                (4, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0);
        "})
        .execute(&*pool)
        .await
        .expect("seed blocks and transactions");

        let transactions = Storage::new(pool)
            .get_transactions_by_block_ids(&[2, 1])
            .await
            .expect("get transactions by block ids");
        let ids = transactions
            .iter()
            .map(|(block_id, transaction)| (*block_id, transaction.id()))
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [(1, 0), (1, 1), (1, 2), (2, 3), (2, 4)]
                .map(|(block_id, id)| (block_id, TransactionId::nth(id)))
        );
    }
}
