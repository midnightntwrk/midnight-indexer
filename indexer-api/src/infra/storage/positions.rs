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
        LedgerEventPoint, LedgerEventStart, Transaction,
        storage::{
            bridge::{BridgeEventFilter, BridgeStorage},
            contract_event::{ContractEventFilter, ContractEventStorage},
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
        LedgerEventAttributes, LedgerEventGrouping, ProtocolVersion,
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

/// Block 3 with transactions 10 and 11 at indices 0 and 1; transaction 11 with zswap events at
/// indices 0 and 2 and a DUST event at index 1 between them, a zswap and a DUST nullifier; and a
/// bridge event at Substrate event index 5. No block 4. Block 5 with transaction 12 at index 0,
/// with a zswap event at index 1 and contract events of contracts A and B at indices 2 and 3.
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
            (21, 11, 1, 'ParamChange', 'Dust', X'00', '\"ParamChange\"'),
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

    let protocol_version = PROTOCOL_VERSION.into_i64();
    sqlx::raw_sql(&format!(
        indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES (5, X'05', 5, {0}, zeroblob(32), 0, X'00', X'00', X'00', 13, 0, 6, 27);

            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES (12, 5, 0, 'Regular', zeroblob(32), {0}, X'00');

            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes
            )
            VALUES (23, 12, 1, 'ZswapOutput', 'Zswap', X'00', '\"ZswapOutput\"');
        "},
        protocol_version
    ))
    .execute(&**pool)
    .await
    .expect("seed block 5");

    for (id, index, address) in [(24, 2, CONTRACT_A), (25, 3, CONTRACT_B)] {
        let attributes = LedgerEventAttributes::ContractMisc {
            version: 1,
            entry_point: vec![1].into(),
            name: vec![2].into(),
            payload: vec![3].into(),
        };
        sqlx::query(indoc! {"
            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes,
                contract_address
            )
            VALUES ($1, 12, $2, 'Misc', 'Contract', X'00', $3, $4)
        "})
        .bind(id)
        .bind(index)
        .bind(serde_json::to_string(&attributes).expect("serialize attributes"))
        .bind(address.as_slice())
        .execute(&**pool)
        .await
        .expect("seed contract event");
    }
}

const CONTRACT_A: [u8; 32] = [0xa; 32];
const CONTRACT_B: [u8; 32] = [0xb; 32];

fn point(height: u32, transaction_index: u32, event_index: u32) -> LedgerEventStart {
    LedgerEventStart::Point(LedgerEventPoint {
        height,
        transaction_index,
        event_index,
    })
}

async fn ledger_event_ids(
    storage: &Storage,
    grouping: LedgerEventGrouping,
    start: LedgerEventStart,
) -> Vec<u64> {
    storage
        .get_ledger_events(grouping, start, NonZeroU32::MIN)
        .await
        .map_ok(|event| u64::from(event.id))
        .try_collect()
        .await
        .expect("get ledger events")
}

/// A stream from a point starts at the first event of its grouping at or after the point: the
/// point's own event, or the next one if there is none or it is of another grouping. An event index
/// past the end of a transaction, or a transaction without events, moves on to event 0 of the next
/// transaction; a missing block to the next block; and a point past the tip gives nothing yet.
#[tokio::test]
async fn ledger_events_start_at_or_after_a_point() {
    let (_dir, storage) = storage().await;
    let zswap = |start| ledger_event_ids(&storage, LedgerEventGrouping::Zswap, start);

    assert_eq!(
        zswap(point(3, 1, 0)).await,
        [20, 22, 23],
        "the point's event"
    );
    assert_eq!(
        zswap(point(3, 1, 1)).await,
        [22, 23],
        "another grouping's event"
    );
    assert_eq!(
        zswap(point(3, 1, 3)).await,
        [23],
        "past the transaction's last event"
    );
    assert_eq!(
        zswap(point(3, 0, 5)).await,
        [20, 22, 23],
        "a transaction without events"
    );
    assert_eq!(
        zswap(point(3, 0, 0)).await,
        [20, 22, 23],
        "the start of a block"
    );
    assert_eq!(
        zswap(point(4, 0, 0)).await,
        [23],
        "a block without transactions"
    );
    assert_eq!(zswap(point(6, 0, 0)).await, [] as [u64; 0], "past the tip");
    assert_eq!(
        zswap(LedgerEventStart::Id(LedgerEventId::nth(0))).await,
        [20, 22, 23],
        "from the start"
    );

    let dust = |start| ledger_event_ids(&storage, LedgerEventGrouping::Dust, start);
    assert_eq!(dust(point(3, 1, 1)).await, [21]);
    assert_eq!(dust(point(3, 1, 2)).await, [] as [u64; 0]);
}

/// Every event carries the position of the last event of its grouping, also nested under a
/// transaction.
#[tokio::test]
async fn ledger_events_carry_the_tip_of_their_grouping() {
    let (_dir, storage) = storage().await;

    let streamed = storage
        .get_ledger_events(LedgerEventGrouping::Zswap, point(3, 1, 0), batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get ledger events");
    let nested = storage
        .get_ledger_events_by_transaction_id(LedgerEventGrouping::Zswap, TransactionId::nth(11))
        .await
        .expect("get ledger events by transaction");

    let tip = LedgerEventPoint {
        height: 5,
        transaction_index: 0,
        event_index: 1,
    };
    for event in streamed.iter().chain(&nested) {
        assert_eq!(event.last(), tip);
        assert_eq!(event.max_id, LedgerEventId::nth(23));
    }
    assert_eq!(nested.len(), 2);
}

/// Contract events start at a point too, and carry the last event matching the filter: contract
/// A's, not B's, which comes after it.
#[tokio::test]
async fn contract_events_start_at_a_point_and_carry_the_tip_of_their_filter() {
    let (_dir, storage) = storage().await;
    let filter = ContractEventFilter {
        contract_address: CONTRACT_A.to_vec().into(),
        variants: vec![],
        field_prefixes: vec![],
        from_block: None,
        to_block: None,
        transaction_hash: None,
    };

    let rows = storage
        .get_contract_events_from(&filter, point(4, 0, 0), batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get contract events");
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [LedgerEventId::nth(24)]
    );
    assert_eq!(
        rows[0].last(),
        LedgerEventPoint {
            height: 5,
            transaction_index: 0,
            event_index: 2,
        }
    );
    assert_eq!(
        rows[0].max_id,
        LedgerEventId::nth(25),
        "the deprecated maxId is of all contract events"
    );

    let page = storage
        .get_contract_events(&filter, 10, 0)
        .await
        .expect("get contract events");
    assert_eq!(
        page.iter().map(|row| row.last()).collect::<Vec<_>>(),
        [rows[0].last()]
    );

    let past = storage
        .get_contract_events_from(&filter, point(5, 0, 3), batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get contract events");
    assert!(past.is_empty(), "contract B's event does not match");
}

#[tokio::test]
async fn ledger_events_carry_their_position() {
    let (_dir, storage) = storage().await;

    let events = storage
        .get_ledger_events(
            LedgerEventGrouping::Zswap,
            LedgerEventStart::Id(LedgerEventId::nth(0)),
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
        [(3, 1, 0), (3, 1, 2), (5, 0, 1)]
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
