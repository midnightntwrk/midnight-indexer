// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::{
    domain::{
        NullifierFrom,
        dust::{
            DustGenerationDtimeUpdateEntry, DustGenerationEntry, DustGenerations,
            DustNullifierTransaction, DustRegistration,
        },
        storage::dust_generations::DustGenerationsStorage,
    },
    infra::storage::{NullifierSource, Storage, lookup_prefixes, nullifier_matches, prefix_range},
};
use async_stream::try_stream;
use fastrace::trace;
use futures::{Stream, TryStreamExt};
use indexer_common::{
    domain::{
        ByteVec, CardanoRewardAddress, LedgerEventAttributes, LedgerVersion, TimestampMs,
        TimestampSecs, TransactionHash,
        id::{LedgerEvent as LedgerEventId, Transaction as TransactionId},
        ledger,
    },
    infra::sqlx::U128BeBytes,
};
use indoc::indoc;
use sqlx::FromRow;
use std::num::NonZeroU32;

impl DustGenerationsStorage for Storage {
    #[trace]
    async fn get_dust_generations(
        &self,
        cardano_reward_addresses: &[CardanoRewardAddress],
        ledger_version: LedgerVersion,
    ) -> Result<Vec<DustGenerations>, sqlx::Error> {
        let dust_epoch = ledger_version.dust_epoch();
        let dust_params = ledger::dust_parameters(ledger_version)
            .expect("DUST parameters should be available for supported protocol version");
        let generation_decay_rate = dust_params.generation_decay_rate as u128;
        let night_dust_ratio = dust_params.night_dust_ratio as u128;

        let current_time_query = indoc! {"
            SELECT timestamp
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        let now = sqlx::query_as::<_, (i64,)>(current_time_query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(t,)| TimestampMs(t as u64));

        let mut results = Vec::with_capacity(cardano_reward_addresses.len());

        for reward_address in cardano_reward_addresses {
            let registration_query = indoc! {"
                SELECT dust_address, valid, utxo_tx_hash, utxo_output_index
                FROM cnight_registrations
                WHERE cardano_stake_key = $1
                AND removed_at IS NULL
                ORDER BY registered_at DESC
            "};

            let registrations = sqlx::query_as::<_, (ByteVec, bool, Option<Vec<u8>>, Option<i64>)>(
                registration_query,
            )
            .bind(reward_address.as_ref())
            .fetch_all(&*self.pool)
            .await?;

            let mut registration_data = Vec::with_capacity(registrations.len());

            for (dust_address, valid, utxo_tx_hash, utxo_output_index) in registrations {
                // Scoped to the live dust epoch: a hard fork that wipes dust
                // leaves the previous epoch's rows behind with `dtime IS NULL`
                // (nothing retires them -- the wipe is inside the state
                // translation, not a transaction), so summing across epochs
                // reports a holder's NIGHT balance and generation rate as the
                // sum of the wiped entries and the replayed ones.
                let generations_query = indoc! {"
                    SELECT value, ctime
                    FROM dust_generation_info
                    WHERE owner = $1
                    AND dtime IS NULL
                    AND dust_epoch = $2
                "};

                let generations = sqlx::query_as::<_, (U128BeBytes, i64)>(generations_query)
                    .bind(dust_address.as_ref())
                    .bind(dust_epoch)
                    .fetch_all(&*self.pool)
                    .await?;

                let mut night_balance = 0u128;
                let mut generation_rate = 0u128;
                let mut max_capacity = 0u128;
                let mut current_capacity = 0u128;

                for (value, ctime_raw) in &generations {
                    let value = u128::from(*value);
                    let ctime = TimestampSecs(*ctime_raw as u64);

                    night_balance = night_balance.saturating_add(value);
                    generation_rate =
                        generation_rate.saturating_add(value.saturating_mul(generation_decay_rate));
                    let gen_max = value.saturating_mul(night_dust_ratio);
                    max_capacity = max_capacity.saturating_add(gen_max);

                    if let Some(now) = now {
                        let elapsed_seconds = now.elapsed_seconds_since(ctime.to_ms());
                        let gen_capacity = value
                            .saturating_mul(generation_decay_rate)
                            .saturating_mul(elapsed_seconds as u128)
                            .min(gen_max);
                        current_capacity = current_capacity.saturating_add(gen_capacity);
                    }
                }

                registration_data.push(DustRegistration {
                    dust_address,
                    valid,
                    night_balance,
                    generation_rate,
                    max_capacity,
                    current_capacity,
                    utxo_tx_hash,
                    utxo_output_index: utxo_output_index.map(|i| i as u32),
                });
            }

            results.push(DustGenerations {
                cardano_reward_address: reward_address.to_owned(),
                registrations: registration_data,
            });
        }

        Ok(results)
    }

    async fn get_dust_generation_entries(
        &self,
        dust_address: &[u8],
        mut start_index: u64,
        end_index: u64,
        batch_size: NonZeroU32,
        ledger_version: LedgerVersion,
    ) -> impl Stream<Item = Result<DustGenerationEntry, sqlx::Error>> + Send {
        let pool = self.pool.clone();
        let dust_address = dust_address.to_vec();
        let dust_epoch = ledger_version.dust_epoch();

        try_stream! {
            loop {
                // `generation_index >= $2` implicitly filters out legacy rows
                // (inserted before the 002 migration) whose generation_index
                // is NULL. Those rows also lack backing_night / initial_value,
                // so skipping them keeps the stream well-typed without having
                // to plumb Option fields through the domain layer.
                let query = indoc! {"
                    SELECT
                        dust_generation_info.merkle_index AS commitment_mt_index,
                        dust_generation_info.generation_index AS generation_mt_index,
                        dust_generation_info.owner,
                        dust_generation_info.value,
                        dust_generation_info.initial_value,
                        dust_generation_info.backing_night,
                        dust_generation_info.ctime,
                        dust_generation_info.transaction_id,
                        transactions.hash AS transaction_hash
                    FROM dust_generation_info
                    INNER JOIN transactions ON transactions.id = dust_generation_info.transaction_id
                    WHERE dust_generation_info.owner = $1
                    AND dust_generation_info.generation_index >= $2
                    AND dust_generation_info.generation_index <= $3
                    AND dust_generation_info.dust_epoch = $5
                    ORDER BY dust_generation_info.generation_index
                    LIMIT $4
                "};

                let entries = sqlx::query_as::<_, DustGenerationEntry>(query)
                    .bind(&dust_address[..])
                    .bind(start_index as i64)
                    .bind(end_index as i64)
                    .bind(batch_size.get() as i64)
                    .bind(dust_epoch)
                    .fetch_all(&*pool)
                    .await?;

                let Some(last_index) = entries.last().map(|e| e.generation_mt_index) else {
                    break;
                };

                for entry in entries {
                    yield entry;
                }

                if last_index >= end_index {
                    break;
                }
                start_index = last_index + 1;
            }
        }
    }

    async fn get_dust_generation_dtime_updates(
        &self,
        dust_address: &[u8],
        cutoff_block_id: Option<u64>,
        upper_block_id: u64,
        mut from_event_id: LedgerEventId,
        batch_size: NonZeroU32,
        ledger_version: LedgerVersion,
    ) -> impl Stream<Item = Result<DustGenerationDtimeUpdateEntry, sqlx::Error>> + Send {
        let pool = self.pool.clone();
        let dust_address = dust_address.to_vec();
        let dust_epoch = ledger_version.dust_epoch();

        try_stream! {
            loop {
                // Filter by indexed `variant` (TEXT-with-CHECK). Join `dust_generation_info` on the
                // generation the update names by its leaf in the epoch's generation tree, as the
                // ledger does, through the unique index on `(dust_epoch, generation_index)`: under
                // ledger 8 one NIGHT UTXO can back two generations in an epoch, under different
                // owners, so joining on it would also serve one owner's update to the other.
                //
                // A fork that wipes DUST starts the tree over at leaf 0, so the join also requires
                // the generation to be created no later than the update: no update precedes its
                // generation, and every update from an earlier epoch precedes every generation of
                // this one.
                //
                // The full attributes (TEXT) are also returned so the caller can deserialise
                // `LedgerEventAttributes::DustGenerationDtimeUpdate` to recover the
                // tree_insertion_path (and dtime) without further SQL extraction.
                let query = indoc! {"
                    WITH dtime_events AS (
                        SELECT
                            le.id AS ledger_event_id,
                            le.transaction_id,
                            le.attributes,
                            json_extract(le.attributes,
                                '$.DustGenerationDtimeUpdate.generation_index')
                                AS generation_index
                        FROM ledger_events le
                        WHERE le.variant = 'DustGenerationDtimeUpdate'
                        AND le.id >= $3
                    )
                    SELECT
                        e.ledger_event_id,
                        dgi.generation_index AS generation_mt_index,
                        dgi.owner,
                        dgi.night_utxo_hash,
                        e.attributes,
                        e.transaction_id,
                        t.hash AS transaction_hash
                    FROM dtime_events e
                    JOIN transactions t ON t.id = e.transaction_id
                    JOIN dust_generation_info dgi
                      ON dgi.dust_epoch = $6
                      AND dgi.generation_index = e.generation_index
                      AND dgi.transaction_id <= e.transaction_id
                    WHERE ($1 IS NULL OR t.block_id > $1)
                    AND t.block_id <= $5
                    AND dgi.owner = $2
                    ORDER BY e.ledger_event_id
                    LIMIT $4
                "};

                let rows = sqlx::query_as::<_, DtimeUpdateRow>(query)
                    .bind(cutoff_block_id.map(|id| id as i64))
                    .bind(&dust_address[..])
                    .bind(from_event_id)
                    .bind(batch_size.get() as i64)
                    .bind(upper_block_id as i64)
                    .bind(dust_epoch)
                    .fetch_all(&*pool)
                    .await?;

                let Some(last_event_id) = rows.last().map(|row| row.ledger_event_id) else {
                    break;
                };

                for row in rows {
                    let DtimeUpdateRow {
                        ledger_event_id,
                        generation_mt_index,
                        owner,
                        night_utxo_hash,
                        attributes,
                        transaction_id,
                        transaction_hash,
                    } = row;

                    let LedgerEventAttributes::DustGenerationDtimeUpdate {
                        generation_info,
                        tree_insertion_path,
                        ..
                    } = attributes
                    else {
                        // The `WHERE le.variant = 'DustGenerationDtimeUpdate'`
                        // filter above means every row matches this variant.
                        // A mismatch here would be DB corruption; skip rather
                        // than panic.
                        continue;
                    };

                    yield DustGenerationDtimeUpdateEntry {
                        ledger_event_id,
                        generation_mt_index: generation_mt_index as u64,
                        owner,
                        night_utxo_hash,
                        new_dtime: generation_info.dtime,
                        transaction_id,
                        transaction_hash,
                        tree_insertion_path,
                    };
                }

                from_event_id = last_event_id.after();
            }
        }
    }

    async fn get_dust_nullifier_transactions(
        &self,
        nullifier_prefixes: &[Vec<u8>],
        from_block: u64,
        to_block: u64,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<DustNullifierTransaction, sqlx::Error>> + Send {
        let pool = self.pool.clone();
        let nullifier_prefixes = lookup_prefixes(nullifier_prefixes);

        try_stream! {
            for prefix in &nullifier_prefixes {
                let mut cursor = 0i64;

                loop {
                    let mut query = sqlx::QueryBuilder::new(indoc! {"
                        SELECT dn.id, dn.nullifier, dn.commitment, t.id, t.hash, b.height, b.hash, t.transaction_index
                        FROM dust_nullifiers dn
                        JOIN transactions t ON t.id = dn.transaction_id
                        JOIN blocks b ON b.id = dn.block_id
                        WHERE
                    "});
                    prefix_range(&mut query, "dn.nullifier", prefix);
                    query
                        .push(" AND b.height >= ").push_bind(from_block.min(i64::MAX as u64) as i64)
                        .push(" AND b.height <= ").push_bind(to_block.min(i64::MAX as u64) as i64)
                        .push(" AND dn.id > ").push_bind(cursor)
                        .push(" ORDER BY dn.id LIMIT ").push_bind(batch_size.get() as i64);

                    let rows = query
                        .build_query_as::<(
                            i64, ByteVec, ByteVec, TransactionId, TransactionHash, i64, ByteVec,
                            i64,
                        )>()
                        .fetch_all(&*pool)
                        .await?;

                    match rows.last() {
                        Some(last) => cursor = last.0,
                        None => break,
                    }

                    for (nullifier_id, nullifier_le_bytes, commitment_le_bytes, transaction_id, transaction_hash, block_height, block_hash, transaction_index) in rows {
                        yield DustNullifierTransaction {
                            nullifier_id: nullifier_id as u64,
                            nullifier_le_bytes,
                            commitment_le_bytes,
                            transaction_id,
                            transaction_index: transaction_index as u32,
                            transaction_hash,
                            block_height: block_height as u32,
                            block_hash,
                        };
                    }
                }
            }
        }
    }

    async fn get_dust_nullifier_transactions_from(
        &self,
        nullifier_prefixes: &[Vec<u8>],
        from: NullifierFrom,
        to_block: u64,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<DustNullifierTransaction, sqlx::Error>> + Send {
        nullifier_matches::<(
            i64,
            ByteVec,
            ByteVec,
            TransactionId,
            TransactionHash,
            i64,
            ByteVec,
            i64,
        )>(
            self.pool.clone(),
            NullifierSource {
                table: "dust_nullifiers",
                alias: "dn",
                select: indoc! {"
                    SELECT dn.id, dn.nullifier, dn.commitment, t.id, t.hash, b.height, b.hash, t.transaction_index
                    FROM dust_nullifiers dn
                    JOIN transactions t ON t.id = dn.transaction_id
                    JOIN blocks b ON b.id = dn.block_id
                    WHERE
                "},
            },
            nullifier_prefixes,
            from,
            to_block,
            batch_size,
            |&(nullifier_id, _, _, transaction_id, ..)| (transaction_id, nullifier_id),
        )
        .map_ok(
            |(nullifier_id, nullifier_le_bytes, commitment_le_bytes, transaction_id, transaction_hash, block_height, block_hash, transaction_index)| {
                DustNullifierTransaction {
                    nullifier_id: nullifier_id as u64,
                    nullifier_le_bytes,
                    commitment_le_bytes,
                    transaction_id,
                    transaction_index: transaction_index as u32,
                    transaction_hash,
                    block_height: block_height as u32,
                    block_hash,
                }
            },
        )
    }
}

/// Row shape returned by the dtime-updates query. The `attributes` JSONB
/// blob is deserialised into the `LedgerEventAttributes` enum so the caller
/// can extract the tree_insertion_path (and dtime) without further SQL
/// extraction.
#[derive(FromRow)]
struct DtimeUpdateRow {
    #[sqlx(rename = "ledger_event_id")]
    ledger_event_id: LedgerEventId,
    #[sqlx(rename = "generation_mt_index")]
    generation_mt_index: i64,
    owner: ByteVec,
    night_utxo_hash: ByteVec,
    #[sqlx(json)]
    attributes: LedgerEventAttributes,
    transaction_id: TransactionId,
    transaction_hash: TransactionHash,
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::storage::dust_generations::DustGenerationsStorage, infra::storage::Storage,
    };
    use futures::TryStreamExt;
    use indexer_common::{
        domain::{
            ByteArray, LedgerEventAttributes, ProtocolVersion, dust::DustGenerationInfo,
            id::LedgerEvent as LedgerEventId,
        },
        infra::{
            migrations,
            pool::sqlite::{self, SqlitePool},
        },
    };
    use indoc::indoc;
    use std::num::NonZeroU32;
    use tempfile::TempDir;

    const V8: ProtocolVersion = ProtocolVersion::V1_0(1_000_000);
    const V9: ProtocolVersion = ProtocolVersion::V2_1(2_001_000);
    const NIGHT_UTXO_HASH: [u8; 32] = [8; 32];
    const OWNER_A: [u8; 32] = [1; 32];
    const OWNER_B: [u8; 32] = [2; 32];

    /// One NIGHT UTXO backs two generations in the same epoch, under owners A (leaf 0) and B
    /// (leaf 1), and one dtime update ends B's.
    #[tokio::test]
    async fn a_dtime_update_reaches_only_the_owner_of_the_leaf_it_names() {
        let (_dir, pool) = pool().await;
        insert_transaction(&pool, 0, V9).await;
        insert_generation(&pool, 0, OWNER_A, 0, V9).await;
        insert_generation(&pool, 0, OWNER_B, 1, V9).await;
        insert_dtime_update(&pool, 0, 0, OWNER_B, 1).await;
        let storage = Storage::new(pool);

        assert_eq!(updates(&storage, OWNER_A, 0, V9).await, []);
        assert_eq!(updates(&storage, OWNER_B, 0, V9).await, [(0, 1)]);
    }

    /// A fork that wipes DUST starts the generation tree over, so leaf 0 names A's generation
    /// before it and B's after; A's update from before the fork does not reach B.
    #[tokio::test]
    async fn a_dtime_update_from_an_earlier_epoch_does_not_reach_a_generation_of_this_one() {
        let (_dir, pool) = pool().await;
        insert_transaction(&pool, 0, V8).await;
        insert_generation(&pool, 0, OWNER_A, 0, V8).await;
        insert_dtime_update(&pool, 0, 0, OWNER_A, 0).await;
        insert_transaction(&pool, 1, V9).await;
        insert_generation(&pool, 1, OWNER_B, 0, V9).await;
        insert_dtime_update(&pool, 1, 1, OWNER_B, 0).await;
        let storage = Storage::new(pool);

        assert_eq!(updates(&storage, OWNER_A, 0, V8).await, [(0, 0)]);
        assert_eq!(updates(&storage, OWNER_B, 1, V9).await, [(1, 0)]);
    }

    async fn pool() -> (TempDir, SqlitePool) {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");
        (dir, pool)
    }

    /// A block at height `id` with one transaction, also with identifier `id`.
    async fn insert_transaction(pool: &SqlitePool, id: i64, protocol_version: ProtocolVersion) {
        sqlx::query(indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES (
                $1, randomblob(32), $1, $2, zeroblob(32), 0, X'00', X'00', X'00',
                $1 + 1, 0, 0, $1 + 1
            )
        "})
        .bind(id)
        .bind(protocol_version.into_i64())
        .execute(&**pool)
        .await
        .expect("insert block");
        sqlx::query(indoc! {"
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, $1, 0, 'Regular', randomblob(32), $2, X'00')
        "})
        .bind(id)
        .bind(protocol_version.into_i64())
        .execute(&**pool)
        .await
        .expect("insert transaction");
    }

    async fn insert_generation(
        pool: &SqlitePool,
        transaction_id: i64,
        owner: [u8; 32],
        generation_index: i64,
        protocol_version: ProtocolVersion,
    ) {
        sqlx::query(indoc! {"
            INSERT INTO dust_generation_info (
                night_utxo_hash, value, owner, nonce, ctime, merkle_index, transaction_id,
                generation_index, dust_epoch
            )
            VALUES ($1, zeroblob(16), $2, zeroblob(32), 0, $3, $4, $3, $5)
        "})
        .bind(NIGHT_UTXO_HASH.as_slice())
        .bind(owner.as_slice())
        .bind(generation_index)
        .bind(transaction_id)
        .bind(protocol_version.ledger_version().dust_epoch())
        .execute(&**pool)
        .await
        .expect("insert DUST generation");
    }

    async fn insert_dtime_update(
        pool: &SqlitePool,
        id: i64,
        transaction_id: i64,
        owner: [u8; 32],
        generation_index: u64,
    ) {
        let attributes = LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info: DustGenerationInfo {
                night_utxo_hash: ByteArray(NIGHT_UTXO_HASH),
                value: 1,
                owner: owner.to_vec().into(),
                nonce: ByteArray([9; 32]),
                ctime: 0,
                dtime: 1,
            },
            generation_index,
            tree_insertion_path: vec![0].into(),
        };
        sqlx::query(indoc! {"
            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes
            )
            VALUES ($1, $2, 0, 'DustGenerationDtimeUpdate', 'Dust', X'00', $3)
        "})
        .bind(id)
        .bind(transaction_id)
        .bind(serde_json::to_string(&attributes).expect("serialize attributes"))
        .execute(&**pool)
        .await
        .expect("insert ledger event");
    }

    /// The `(ledger event identifier, generation index)` of each dtime update streamed to `owner`
    /// up to block `upper_block_id`, as of `protocol_version`.
    async fn updates(
        storage: &Storage,
        owner: [u8; 32],
        upper_block_id: u64,
        protocol_version: ProtocolVersion,
    ) -> Vec<(u64, u64)> {
        storage
            .get_dust_generation_dtime_updates(
                &owner,
                None,
                upper_block_id,
                LedgerEventId::default(),
                NonZeroU32::new(10).unwrap(),
                protocol_version.ledger_version(),
            )
            .await
            .map_ok(|u| (u.ledger_event_id.into(), u.generation_mt_index))
            .try_collect()
            .await
            .expect("get dtime updates")
    }
}
