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

//! Items carry their position in the chain: the block height, the transaction's index in the
//! block and the event's index, read from the columns that store them.

use crate::{
    domain::{
        Transaction,
        storage::{
            bridge::{BridgeEventFilter, BridgeStorage},
            dust_generations::DustGenerationsStorage,
            ledger_events::LedgerEventStorage,
            shielded_nullifiers::ShieldedNullifiersStorage,
            transaction::TransactionStorage,
        },
    },
    infra::storage::Storage,
};
use futures::TryStreamExt;
use indexer_common::{
    domain::{
        LedgerEventGrouping, ProtocolVersion,
        id::{LedgerEvent as LedgerEventId, Transaction as TransactionId},
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    },
};
use indoc::indoc;
use std::num::NonZeroU32;

const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_1(2_001_000);

fn batch_size() -> NonZeroU32 {
    NonZeroU32::new(10).unwrap()
}

/// Block 3 with transactions 10 and 11 at indices 0 and 1; transaction 11 with ledger events at
/// indices 0 and 2, a zswap and a DUST nullifier; and a bridge event at Substrate event index 5.
async fn storage() -> (impl Sized, Storage) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let url = dir.path().join("indexer.sqlite").display().to_string();
    let pool = SqlitePool::new(sqlite::Config::with_url(url))
        .await
        .expect("create pool");
    migrations::sqlite::run(&pool)
        .await
        .expect("run migrations");
    seed(&pool).await;
    (dir, Storage::new(pool))
}

async fn seed(pool: &SqlitePool) {
    sqlx::query(indoc! {"
        INSERT INTO blocks (
            id, hash, height, protocol_version, parent_hash, timestamp,
            zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
            transaction_total, contract_action_total, block_event_total, ledger_event_total
        )
        VALUES (3, zeroblob(32), 3, $1, zeroblob(32), 0, X'00', X'00', X'00', 12, 0, 6, 23)
    "})
    .bind(PROTOCOL_VERSION.into_i64())
    .execute(&**pool)
    .await
    .expect("insert block");

    for (id, index) in [(10, 0), (11, 1)] {
        sqlx::query(indoc! {"
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, 3, $2, 'Regular', zeroblob(32), $3, X'00')
        "})
        .bind(id)
        .bind(index)
        .bind(PROTOCOL_VERSION.into_i64())
        .execute(&**pool)
        .await
        .expect("insert transaction");

        sqlx::query(indoc! {"
            INSERT INTO regular_transactions (
                id, transaction_result, zswap_merkle_tree_root,
                zswap_start_index, zswap_end_index,
                dust_commitment_start_index, dust_commitment_end_index,
                dust_generation_start_index, dust_generation_end_index
            )
            VALUES ($1, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0)
        "})
        .bind(id)
        .execute(&**pool)
        .await
        .expect("insert regular transaction");
    }

    sqlx::raw_sql(indoc! {"
        INSERT INTO ledger_events (
            id, transaction_id, event_index, variant, grouping, raw, attributes
        )
        VALUES
            (20, 11, 0, 'ZswapOutput', 'Zswap', X'00', '\"ZswapOutput\"'),
            (22, 11, 2, 'ZswapOutput', 'Zswap', X'00', '\"ZswapOutput\"');

        INSERT INTO zswap_nullifiers (nullifier, transaction_id, block_id)
        VALUES (X'AB', 11, 3);

        INSERT INTO dust_nullifiers (nullifier, commitment, transaction_id, block_id)
        VALUES (X'CD', X'00', 11, 3);

        INSERT INTO protocol_bridge_events (
            id, block_id, event_index, variant, mc_tx_hash, amount, midnight_tx_hash
        )
        VALUES (5, 3, 5, 'ReserveTransfer', zeroblob(32), zeroblob(8), zeroblob(32));
    "})
    .execute(&**pool)
    .await
    .expect("seed items");
}

#[tokio::test]
async fn ledger_events_carry_their_position() {
    let (_dir, storage) = storage().await;

    let events = storage
        .get_ledger_events(
            LedgerEventGrouping::Zswap,
            LedgerEventId::nth(0),
            batch_size(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get ledger events");

    assert_eq!(
        events
            .iter()
            .map(|e| (e.block_height, e.transaction_index, e.event_index))
            .collect::<Vec<_>>(),
        [(3, 1, 0), (3, 1, 2)]
    );
}

#[tokio::test]
async fn transactions_carry_their_index() {
    let (_dir, storage) = storage().await;

    let transactions = storage
        .get_transactions_by_ids(&[TransactionId::nth(10), TransactionId::nth(11)])
        .await
        .expect("get transactions");

    let indices = transactions
        .iter()
        .map(|transaction| match transaction {
            Transaction::Regular(t) => t.transaction_index,
            Transaction::System(t) => t.transaction_index,
        })
        .collect::<Vec<_>>();
    assert_eq!(indices, [0, 1]);
}

#[tokio::test]
async fn bridge_events_carry_their_index() {
    let (_dir, storage) = storage().await;

    let events = storage
        .get_bridge_events(&BridgeEventFilter::default(), 0, 10)
        .await
        .expect("get bridge events");

    assert_eq!(
        events
            .iter()
            .map(|e| (e.block_height, e.event_index))
            .collect::<Vec<_>>(),
        [(3, 5)]
    );
}

#[tokio::test]
async fn nullifier_transactions_carry_their_index() {
    let (_dir, storage) = storage().await;

    let shielded = storage
        .get_shielded_nullifier_transactions(&[vec![0xab]], 0, 10, batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get shielded nullifier transactions");
    assert_eq!(
        shielded
            .iter()
            .map(|t| (t.block_height, t.transaction_index))
            .collect::<Vec<_>>(),
        [(3, 1)]
    );

    let dust = storage
        .get_dust_nullifier_transactions(&[vec![0xcd]], 0, 10, batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get dust nullifier transactions");
    assert_eq!(
        dust.iter()
            .map(|t| (t.block_height, t.transaction_index))
            .collect::<Vec<_>>(),
        [(3, 1)]
    );
}
