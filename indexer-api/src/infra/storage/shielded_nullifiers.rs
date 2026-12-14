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
        NullifierFrom, shielded_nullifier::ShieldedNullifierTransaction,
        storage::shielded_nullifiers::ShieldedNullifiersStorage,
    },
    infra::storage::{NullifierSource, Storage, lookup_prefixes, nullifier_matches, prefix_range},
};
use async_stream::try_stream;
use futures::{Stream, TryStreamExt};
use indexer_common::domain::{ByteVec, TransactionHash, id::Transaction as TransactionId};
use indoc::indoc;
use std::num::NonZeroU32;

impl ShieldedNullifiersStorage for Storage {
    async fn get_shielded_nullifier_transactions(
        &self,
        nullifier_prefixes: &[Vec<u8>],
        from_block: u64,
        to_block: u64,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<ShieldedNullifierTransaction, sqlx::Error>> + Send {
        let pool = self.pool.clone();
        let nullifier_prefixes = lookup_prefixes(nullifier_prefixes);

        try_stream! {
            for prefix in &nullifier_prefixes {
                let mut cursor = 0i64;

                loop {
                    let mut query = sqlx::QueryBuilder::new(indoc! {"
                        SELECT zn.id, zn.nullifier, t.id, t.hash, b.height, b.hash, t.transaction_index
                        FROM zswap_nullifiers zn
                        JOIN transactions t ON t.id = zn.transaction_id
                        JOIN blocks b ON b.id = zn.block_id
                        WHERE
                    "});
                    prefix_range(&mut query, "zn.nullifier", prefix);
                    query
                        .push(" AND b.height >= ").push_bind(from_block.min(i64::MAX as u64) as i64)
                        .push(" AND b.height <= ").push_bind(to_block.min(i64::MAX as u64) as i64)
                        .push(" AND zn.id > ").push_bind(cursor)
                        .push(" ORDER BY zn.id LIMIT ").push_bind(batch_size.get() as i64);

                    let rows = query
                        .build_query_as::<(
                            i64, ByteVec, TransactionId, TransactionHash, i64, ByteVec, i64,
                        )>()
                        .fetch_all(&*pool)
                        .await?;

                    match rows.last() {
                        Some(last) => cursor = last.0,
                        None => break,
                    }

                    for (nullifier_id, nullifier, transaction_id, transaction_hash, block_height, block_hash, transaction_index) in rows {
                        yield ShieldedNullifierTransaction {
                            nullifier_id: nullifier_id as u64,
                            transaction_id,
                            transaction_index: transaction_index as u32,
                            transaction_hash,
                            block_hash,
                            block_height: block_height as u32,
                            nullifier,
                        };
                    }
                }
            }
        }
    }

    async fn get_shielded_nullifier_transactions_from(
        &self,
        nullifier_prefixes: &[Vec<u8>],
        from: NullifierFrom,
        to_block: u64,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<ShieldedNullifierTransaction, sqlx::Error>> + Send {
        nullifier_matches::<(
            i64,
            ByteVec,
            TransactionId,
            TransactionHash,
            i64,
            ByteVec,
            i64,
        )>(
            self.pool.clone(),
            NullifierSource {
                table: "zswap_nullifiers",
                alias: "zn",
                select: indoc! {"
                    SELECT zn.id, zn.nullifier, t.id, t.hash, b.height, b.hash, t.transaction_index
                    FROM zswap_nullifiers zn
                    JOIN transactions t ON t.id = zn.transaction_id
                    JOIN blocks b ON b.id = zn.block_id
                    WHERE
                "},
            },
            nullifier_prefixes,
            from,
            to_block,
            batch_size,
            |&(nullifier_id, _, transaction_id, ..)| (transaction_id, nullifier_id),
        )
        .map_ok(
            |(
                nullifier_id,
                nullifier,
                transaction_id,
                transaction_hash,
                block_height,
                block_hash,
                transaction_index,
            )| {
                ShieldedNullifierTransaction {
                    nullifier_id: nullifier_id as u64,
                    transaction_id,
                    transaction_index: transaction_index as u32,
                    transaction_hash,
                    block_hash,
                    block_height: block_height as u32,
                    nullifier,
                }
            },
        )
    }
}
