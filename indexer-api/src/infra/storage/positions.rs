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
        BlockEventFrom, BlockEventPosition, Last, LedgerEventFrom, LedgerEventPosition,
        NullifierFrom, Transaction, TransactionFrom, TransactionPosition,
        storage::{
            bridge::{BridgeEventFilter, BridgeStorage},
            contract_event::{ContractEventFilter, ContractEventStorage},
            dust_generations::DustGenerationsStorage,
            ledger_events::LedgerEventStorage,
            shielded_nullifiers::ShieldedNullifiersStorage,
            transaction::TransactionStorage,
        },
    },
    infra::storage::{NullifierRead, NullifierSource, Storage, merged_reads, nullifier_page_query},
};
use futures::{StreamExt, TryStreamExt};
use indexer_common::{
    domain::{
        ByteArray, LedgerEventAttributes, LedgerEventGrouping, ProtocolVersion, UnshieldedAddress,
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
            VALUES (
                5, X'0505050505050505050505050505050505050505050505050505050505050505', 5, {0},
                zeroblob(32), 0, X'00', X'00', X'00', 13, 0, 6, 27
            );

            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES (12, 5, 0, 'Regular', zeroblob(32), {0}, X'00');

            INSERT INTO regular_transactions (
                id, transaction_result, zswap_merkle_tree_root,
                zswap_start_index, zswap_end_index,
                dust_commitment_start_index, dust_commitment_end_index,
                dust_generation_start_index, dust_generation_end_index
            )
            VALUES (12, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0);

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

    // Unshielded UTXOs of the all-zero owner: created in transactions 10 and 12, one spent in 11.
    // Zswap and DUST nullifiers with prefix `ee`, inserted out of chain order: in transactions 12,
    // 10 and 11, and a second one in 11.
    sqlx::raw_sql(indoc! {"
        INSERT INTO unshielded_utxos (
            creating_transaction_id, spending_transaction_id, owner, token_type, value,
            intent_hash, output_index, initial_nonce, registered_for_dust_generation
        )
        VALUES
            (10, 11, zeroblob(32), zeroblob(32), zeroblob(16), X'01', 0, zeroblob(32), 0),
            (12, NULL, zeroblob(32), zeroblob(32), zeroblob(16), X'02', 0, zeroblob(32), 0);

        INSERT INTO zswap_nullifiers (id, nullifier, transaction_id, block_id)
        VALUES
            (101, X'EE01', 12, 5),
            (102, X'EE02', 10, 3),
            (103, X'EE03', 11, 3),
            (104, X'EE04', 11, 3);

        INSERT INTO dust_nullifiers (id, nullifier, commitment, transaction_id, block_id)
        VALUES
            (101, X'EE01', X'C1', 12, 5),
            (102, X'EE02', X'C2', 10, 3),
            (103, X'EE03', X'C3', 11, 3),
            (104, X'EE04', X'C4', 11, 3);
    "})
    .execute(&**pool)
    .await
    .expect("seed unshielded UTXOs and nullifiers");
}

/// The owner of the fixture's unshielded UTXOs.
const OWNER: UnshieldedAddress = ByteArray([0; 32]);
const CONTRACT_A: [u8; 32] = [0xa; 32];
const CONTRACT_B: [u8; 32] = [0xb; 32];

fn event(height: u32, transaction_index: u32, event_index: u32) -> LedgerEventPosition {
    LedgerEventPosition::Event {
        height,
        transaction_index,
        event_index,
    }
}

fn from_event(height: u32, transaction_index: u32, event_index: u32) -> LedgerEventFrom {
    LedgerEventFrom::Position(event(height, transaction_index, event_index))
}

fn from_block(height: u32) -> LedgerEventFrom {
    LedgerEventFrom::Position(LedgerEventPosition::Block { height })
}

async fn ledger_event_ids(
    storage: &Storage,
    grouping: LedgerEventGrouping,
    from: LedgerEventFrom,
) -> Vec<u64> {
    storage
        .get_ledger_events(grouping, from, NonZeroU32::MIN)
        .await
        .map_ok(|(event, _)| u64::from(event.id))
        .try_collect()
        .await
        .expect("get ledger events")
}

/// A stream from a position starts at the first event of its grouping at or after the position:
/// the position's own event, or the next one if there is none or it is of another grouping. An
/// event index past the end of a transaction, or a transaction without events, moves on to event 0
/// of the next transaction; a missing block to the next block; and a position past the tip gives
/// nothing yet.
#[tokio::test]
async fn ledger_events_start_at_or_after_a_position() {
    let (_dir, storage) = storage().await;
    let zswap = |from| ledger_event_ids(&storage, LedgerEventGrouping::Zswap, from);

    assert_eq!(
        zswap(from_event(3, 1, 0)).await,
        [20, 22, 23],
        "the position's event"
    );
    assert_eq!(
        zswap(from_event(3, 1, 1)).await,
        [22, 23],
        "another grouping's event"
    );
    assert_eq!(
        zswap(from_event(3, 1, 3)).await,
        [23],
        "past the transaction's last event"
    );
    assert_eq!(
        zswap(from_event(3, 0, 5)).await,
        [20, 22, 23],
        "a transaction without events"
    );
    assert_eq!(
        zswap(from_block(3)).await,
        [20, 22, 23],
        "the start of a block"
    );
    assert_eq!(
        zswap(from_block(4)).await,
        [23],
        "a block without transactions"
    );
    assert_eq!(zswap(from_block(6)).await, [] as [u64; 0], "past the tip");
    assert_eq!(
        zswap(LedgerEventFrom::Id(LedgerEventId::nth(0))).await,
        [20, 22, 23],
        "from the start"
    );

    let dust = |from| ledger_event_ids(&storage, LedgerEventGrouping::Dust, from);
    assert_eq!(dust(from_event(3, 1, 1)).await, [21]);
    assert_eq!(dust(from_event(3, 1, 2)).await, [] as [u64; 0]);
}

/// The last event of the grouping comes once with each page, also for the events nested under a
/// transaction, and its identifier is the deprecated `maxId`.
#[tokio::test]
async fn ledger_events_come_with_the_last_of_their_grouping() {
    let (_dir, storage) = storage().await;
    let last = Last {
        position: event(5, 0, 1),
        max_id: 23,
    };

    let streamed = storage
        .get_ledger_events(
            LedgerEventGrouping::Zswap,
            from_event(3, 1, 0),
            batch_size(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get ledger events");
    assert_eq!(streamed.len(), 3);
    assert!(
        streamed
            .iter()
            .all(|(_, streamed_last)| *streamed_last == last)
    );

    let (nested, nested_last) = storage
        .get_ledger_events_by_transaction_id(LedgerEventGrouping::Zswap, TransactionId::nth(11))
        .await
        .expect("get ledger events by transaction");
    assert_eq!(
        nested.iter().map(|e| u64::from(e.id)).collect::<Vec<_>>(),
        [20, 22]
    );
    assert_eq!(nested_last, Some(last));
}

/// Contract events start at a position too, and come with the last event matching the filter:
/// contract A's, not B's, which comes after it. The deprecated `maxId` is still of all contract
/// events.
#[tokio::test]
async fn contract_events_come_with_the_last_matching_their_filter() {
    let (_dir, storage) = storage().await;
    let filter = ContractEventFilter {
        contract_address: CONTRACT_A.to_vec().into(),
        variants: vec![],
        field_prefixes: vec![],
        from_block: None,
        to_block: None,
        transaction_hash: None,
    };
    let last = Last {
        position: event(5, 0, 2),
        max_id: 25,
    };

    let rows = storage
        .get_contract_events_from(&filter, from_block(4), batch_size())
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get contract events");
    assert_eq!(
        rows.iter().map(|(row, _)| row.id).collect::<Vec<_>>(),
        [LedgerEventId::nth(24)]
    );
    assert_eq!(rows[0].1, last);

    let (page, page_last) = storage
        .get_contract_events(&filter, 10, 0)
        .await
        .expect("get contract events");
    assert_eq!(
        page.iter().map(|row| row.id).collect::<Vec<_>>(),
        [LedgerEventId::nth(24)]
    );
    assert_eq!(page_last, Some(last));
    let (page, page_last) = storage
        .get_contract_events(&filter, 10, 1)
        .await
        .expect("get contract events");
    assert!(page.is_empty());
    assert_eq!(
        page_last, None,
        "an empty page comes without the last event"
    );

    let past = storage
        .get_contract_events_from(&filter, from_event(5, 0, 3), batch_size())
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
            LedgerEventFrom::Id(LedgerEventId::nth(0)),
            batch_size(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get ledger events");

    assert_eq!(
        events.iter().map(|(e, _)| e.position).collect::<Vec<_>>(),
        [event(3, 1, 0), event(3, 1, 2), event(5, 0, 1)]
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

// Over the deprecated block-based paths too, while they exist.
#[allow(deprecated)]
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

fn transaction(height: u32, transaction_index: u32) -> TransactionPosition {
    TransactionPosition::Transaction {
        height,
        transaction_index,
    }
}

async fn unshielded_transaction_ids(storage: &Storage, from: TransactionFrom) -> Vec<u64> {
    storage
        .get_transactions_by_unshielded_address(OWNER, from, NonZeroU32::MIN)
        .map_ok(|transaction| u64::from(transaction.id()))
        .try_collect()
        .await
        .expect("get unshielded transactions")
}

/// An unshielded stream from a position starts at the first of the owner's transactions at or after
/// it, and its progress names the owner's last transaction.
#[tokio::test]
async fn unshielded_transactions_start_at_or_after_a_position() {
    let (_dir, storage) = storage().await;
    let from = |position| TransactionFrom::Position(position);

    assert_eq!(
        unshielded_transaction_ids(&storage, from(transaction(3, 1))).await,
        [11, 12],
        "the position's transaction"
    );
    assert_eq!(
        unshielded_transaction_ids(&storage, from(TransactionPosition::Block { height: 4 })).await,
        [12],
        "a block without transactions"
    );
    assert_eq!(
        unshielded_transaction_ids(&storage, from(TransactionPosition::Block { height: 6 })).await,
        [] as [u64; 0],
        "past the tip"
    );
    assert_eq!(
        unshielded_transaction_ids(&storage, TransactionFrom::Id(TransactionId::nth(0))).await,
        [10, 11, 12],
        "from the start"
    );

    let last = storage
        .get_last_transaction_for_unshielded_address(OWNER)
        .await
        .expect("get last transaction");
    assert_eq!(
        last,
        Some(Last {
            position: transaction(5, 0),
            max_id: 12,
        })
    );
}

async fn nullifier_matches(storage: &Storage, from: NullifierFrom) -> Vec<(u64, u64)> {
    storage
        .get_shielded_nullifier_transactions_from(&[vec![0xee]], from, u64::MAX, NonZeroU32::MIN)
        .await
        .map_ok(|entry| (u64::from(entry.transaction_id), entry.nullifier_id))
        .try_collect()
        .await
        .expect("get nullifier matches")
}

/// Nullifier matches stream in chain order, by transaction and then nullifier, whatever order they
/// were stored in; from a position, and resuming right after a match without repeating or skipping
/// any.
#[tokio::test]
async fn nullifier_matches_stream_in_chain_order_from_a_position() {
    let (_dir, storage) = storage().await;
    let matches = |from| nullifier_matches(&storage, from);

    let all = matches(NullifierFrom::Position(TransactionPosition::Block {
        height: 0,
    }))
    .await;
    assert_eq!(all, [(10, 102), (11, 103), (11, 104), (12, 101)]);
    assert_eq!(
        matches(NullifierFrom::Position(transaction(3, 1))).await,
        [(11, 103), (11, 104), (12, 101)]
    );
    assert_eq!(
        matches(NullifierFrom::After {
            transaction_id: TransactionId::nth(11),
            nullifier_id: 103,
        })
        .await,
        [(11, 104), (12, 101)],
        "within a transaction"
    );
    assert_eq!(
        matches(NullifierFrom::After {
            transaction_id: TransactionId::nth(12),
            nullifier_id: 101,
        })
        .await,
        [] as [(u64, u64); 0],
        "after the last match"
    );

    let bounded = storage
        .get_shielded_nullifier_transactions_from(
            &[vec![0xee]],
            NullifierFrom::Position(TransactionPosition::Block { height: 0 }),
            3,
            batch_size(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get nullifier matches");
    assert_eq!(bounded.len(), 3, "up to block 3");
}

fn zswap_source() -> NullifierSource {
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
    }
}

type ZswapRow = (i64, Vec<u8>, TransactionId, Vec<u8>, i64, Vec<u8>, i64);

fn read(prefixes: &[&[u8]], walk: bool) -> NullifierRead {
    NullifierRead {
        prefixes: prefixes.iter().map(|prefix| prefix.to_vec()).collect(),
        walk,
    }
}

/// However the matches of prefixes of mixed lengths are read, walked together, split into a walk
/// and lookups, or each looked up, they stream merged into chain order, and the same as the
/// storage streams them, whatever the batch size and start.
#[tokio::test]
async fn nullifier_reads_merge_into_chain_order() {
    let (_dir, storage) = storage().await;
    let prefixes = [
        vec![0xee, 0x04],
        vec![0xab],
        vec![0xee, 0x01],
        vec![0xee, 0x03],
    ];
    let from_start = NullifierFrom::Position(TransactionPosition::Block { height: 0 });
    let after_ab = NullifierFrom::After {
        transaction_id: TransactionId::nth(11),
        nullifier_id: 1,
    };
    let plans = || {
        [
            vec![read(
                &[&[0xee, 0x04], &[0xab], &[0xee, 0x01], &[0xee, 0x03]],
                true,
            )],
            vec![
                read(&[&[0xab]], true),
                read(&[&[0xee, 0x04]], false),
                read(&[&[0xee, 0x01]], false),
                read(&[&[0xee, 0x03]], false),
            ],
            vec![
                read(&[&[0xee, 0x04]], false),
                read(&[&[0xab]], false),
                read(&[&[0xee, 0x01]], false),
                read(&[&[0xee, 0x03]], false),
            ],
        ]
    };

    for (from, expected) in [
        (from_start, &[(11, 1), (11, 103), (11, 104), (12, 101)][..]),
        (after_ab, &[(11, 103), (11, 104), (12, 101)][..]),
    ] {
        for batch_size in [NonZeroU32::MIN, batch_size()] {
            let streamed = storage
                .get_shielded_nullifier_transactions_from(&prefixes, from, u64::MAX, batch_size)
                .await
                .map_ok(|entry| {
                    (
                        u64::from(entry.transaction_id) as i64,
                        entry.nullifier_id as i64,
                    )
                })
                .try_collect::<Vec<_>>()
                .await
                .expect("get nullifier matches");
            assert_eq!(streamed, expected, "streamed from {from:?} by {batch_size}");

            for reads in plans() {
                let description = format!("{reads:?} from {from:?} by {batch_size}");
                let merged = merged_reads::<ZswapRow>(
                    storage.pool.clone(),
                    zswap_source(),
                    reads,
                    from,
                    u64::MAX,
                    batch_size,
                    |&(nullifier_id, _, transaction_id, ..)| (transaction_id, nullifier_id),
                )
                .map_ok(|(nullifier_id, _, transaction_id, ..)| {
                    (u64::from(transaction_id) as i64, nullifier_id)
                })
                .try_collect::<Vec<_>>()
                .await
                .expect("merge nullifier reads");
                assert_eq!(merged, expected, "{description}");
            }
        }
    }
}

/// The reads of a nullifier stream all end at the block that was latest when it started: a block
/// stored meanwhile is left to the next stream, even for a read that pages into it, so a read that
/// ended before it cannot miss a match in it that another read streams past.
async fn check_reads_end_at_the_same_block(dust: bool) {
    let (_dir, storage) = storage().await;
    // Nullifier rows for the table under test: the DUST table also takes a commitment.
    let insert = |rows: &[(u64, &str, u64, u64)]| {
        let (table, columns) = if dust {
            (
                "dust_nullifiers",
                "id, nullifier, commitment, transaction_id, block_id",
            )
        } else {
            (
                "zswap_nullifiers",
                "id, nullifier, transaction_id, block_id",
            )
        };
        let values = rows
            .iter()
            .map(|(id, nullifier, transaction_id, block_id)| {
                let commitment = if dust { ", X'00'" } else { "" };
                format!("({id}, X'{nullifier}'{commitment}, {transaction_id}, {block_id})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("INSERT INTO {table} ({columns}) VALUES {values};")
    };
    sqlx::raw_sql(&insert(&[
        (105, "EE0501", 10, 3),
        (106, "EE0502", 11, 3),
        (107, "EE0503", 12, 5),
    ]))
    .execute(&*storage.pool)
    .await
    .expect("seed nullifiers with prefix ee05");

    // A walk for the fixture's one-byte nullifier, `ab` or `cd`, ending with its one match on the
    // first page, and a lookup for `ee05`, with a second page to read.
    let (walked, walked_next) = if dust { (0xcd, "CD02") } else { (0xab, "AB02") };
    let prefixes = [vec![walked], vec![0xee, 0x05]];
    let from = NullifierFrom::Position(TransactionPosition::Block { height: 0 });
    let batch_size = NonZeroU32::new(2).unwrap();
    let mut matches = if dust {
        storage
            .get_dust_nullifier_transactions_from(&prefixes, from, u64::MAX, batch_size)
            .await
            .map_ok(|entry| (u64::from(entry.transaction_id), entry.nullifier_id))
            .boxed()
    } else {
        storage
            .get_shielded_nullifier_transactions_from(&prefixes, from, u64::MAX, batch_size)
            .await
            .map_ok(|entry| (u64::from(entry.transaction_id), entry.nullifier_id))
            .boxed()
    };
    let first = matches.try_next().await.expect("get first nullifier match");
    assert_eq!(first, Some((10, 105)));

    let protocol_version = PROTOCOL_VERSION.into_i64();
    sqlx::raw_sql(&format!(
        indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_total, contract_action_total, block_event_total, ledger_event_total
            )
            VALUES (
                6, X'0606060606060606060606060606060606060606060606060606060606060606', 6, {0},
                zeroblob(32), 0, X'00', X'00', X'00', 14, 0, 6, 27
            );

            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES (13, 6, 0, 'Regular', zeroblob(32), {0}, X'00');

            {1}
        "},
        protocol_version,
        insert(&[(108, walked_next, 13, 6), (109, "EE0504", 13, 6)])
    ))
    .execute(&*storage.pool)
    .await
    .expect("seed block 6");

    let rest = matches
        .try_collect::<Vec<_>>()
        .await
        .expect("get nullifier matches");
    assert_eq!(rest, [(11, 1), (11, 106), (12, 107)]);
}

#[tokio::test]
async fn nullifier_reads_end_at_the_same_block() {
    check_reads_end_at_the_same_block(false).await;
}

#[tokio::test]
async fn dust_nullifier_reads_end_at_the_same_block() {
    check_reads_end_at_the_same_block(true).await;
}

/// A walk follows the transaction index, which is in chain order, so it needs no sort; a lookup
/// follows the nullifier index. Without the `+` on the walk's nullifier column SQLite looks one
/// byte prefixes up in the nullifier index, reading all their matches for each page.
#[tokio::test]
async fn nullifier_reads_use_their_index() {
    let (_dir, storage) = storage().await;
    let plan = |read| {
        let pool = storage.pool.clone();
        async move {
            let from = NullifierFrom::After {
                transaction_id: TransactionId::nth(11),
                nullifier_id: 1,
            };
            let sql = format!(
                "EXPLAIN QUERY PLAN {}",
                nullifier_page_query(&zswap_source(), &read, from, 10, batch_size()).sql()
            );
            // The prefix's range, the block bound, the start and the batch size.
            sqlx::query_as::<_, (i64, i64, i64, String)>(&sql)
                .bind(vec![0xab_u8])
                .bind(vec![0xac_u8])
                .bind(10_i64)
                .bind(11_i64)
                .bind(1_i64)
                .bind(10_i64)
                .fetch_all(&*pool)
                .await
                .expect("explain nullifier page query")
                .into_iter()
                .map(|(.., detail)| detail)
                .collect::<Vec<_>>()
                .join(" | ")
        }
    };

    let walk = plan(read(&[&[0xab]], true)).await;
    assert!(
        walk.contains("zswap_nullifiers_transaction_id_idx") && !walk.contains("TEMP B-TREE"),
        "{walk}"
    );
    let lookup = plan(read(&[&[0xab]], false)).await;
    assert!(
        lookup.contains("zswap_nullifiers_nullifier_idx"),
        "{lookup}"
    );
}

/// A DUST nullifier match: its transaction and nullifier keys, nullifier, commitment and the
/// position of its transaction.
type DustMatch = (u64, u64, Vec<u8>, Vec<u8>, u32, u32);

async fn dust_nullifier_matches(storage: &Storage, from: NullifierFrom) -> Vec<DustMatch> {
    storage
        .get_dust_nullifier_transactions_from(&[vec![0xee]], from, u64::MAX, NonZeroU32::MIN)
        .await
        .map_ok(|entry| {
            (
                u64::from(entry.transaction_id),
                entry.nullifier_id,
                entry.nullifier_le_bytes.to_vec(),
                entry.commitment_le_bytes.to_vec(),
                entry.block_height,
                entry.transaction_index,
            )
        })
        .try_collect()
        .await
        .expect("get DUST nullifier matches")
}

/// DUST nullifier matches stream like zswap ones, each with its own row's columns.
#[tokio::test]
async fn dust_nullifier_matches_stream_in_chain_order_from_a_position() {
    let (_dir, storage) = storage().await;
    let matches = |from| dust_nullifier_matches(&storage, from);
    let dust_match = |transaction_id, nullifier_id: u8, height, transaction_index| {
        (
            transaction_id,
            nullifier_id as u64,
            vec![0xee, nullifier_id - 100],
            vec![0xc0 + (nullifier_id - 100)],
            height,
            transaction_index,
        )
    };

    assert_eq!(
        matches(NullifierFrom::Position(TransactionPosition::Block {
            height: 0
        }))
        .await,
        [
            dust_match(10, 102, 3, 0),
            dust_match(11, 103, 3, 1),
            dust_match(11, 104, 3, 1),
            dust_match(12, 101, 5, 0),
        ]
    );
    assert_eq!(
        matches(NullifierFrom::Position(transaction(3, 1))).await,
        [
            dust_match(11, 103, 3, 1),
            dust_match(11, 104, 3, 1),
            dust_match(12, 101, 5, 0),
        ]
    );
    assert_eq!(
        matches(NullifierFrom::After {
            transaction_id: TransactionId::nth(11),
            nullifier_id: 103,
        })
        .await,
        [dust_match(11, 104, 3, 1), dust_match(12, 101, 5, 0)],
        "within a transaction"
    );
    assert_eq!(
        matches(NullifierFrom::After {
            transaction_id: TransactionId::nth(12),
            nullifier_id: 101,
        })
        .await,
        [] as [DustMatch; 0],
        "after the last match"
    );
}

async fn bridge_event_ids(storage: &Storage, from: BlockEventPosition) -> Vec<u64> {
    let filter = BridgeEventFilter {
        from: Some(BlockEventFrom::Position(from)),
        ..Default::default()
    };
    storage
        .get_bridge_events(&filter, 0, 10)
        .await
        .expect("get bridge events")
        .iter()
        .map(|event| u64::from(event.id))
        .collect()
}

/// A bridge event stream from a position starts at the first bridge event at or after it.
#[tokio::test]
async fn bridge_events_start_at_or_after_a_position() {
    let (_dir, storage) = storage().await;
    let event = |height, event_index| BlockEventPosition::Event {
        height,
        event_index,
    };

    assert_eq!(
        bridge_event_ids(&storage, event(3, 5)).await,
        [5],
        "the position's event"
    );
    assert_eq!(
        bridge_event_ids(&storage, event(3, 2)).await,
        [5],
        "an earlier event"
    );
    assert_eq!(
        bridge_event_ids(&storage, event(3, 6)).await,
        [] as [u64; 0],
        "after it"
    );
    assert_eq!(
        bridge_event_ids(&storage, BlockEventPosition::Block { height: 3 }).await,
        [5],
        "the start of its block"
    );
    assert_eq!(
        bridge_event_ids(&storage, BlockEventPosition::Block { height: 0 }).await,
        [5],
        "an earlier block"
    );
}

/// A wallet connected with a position is searched from the first transaction at or after it,
/// inclusive, or from the next transaction indexed if there is none yet, and a reconnect only moves
/// that start earlier. Its scan cursors start empty. The deprecated start index, a zswap index, is
/// covered by the wallet storage's tests.
#[tokio::test]
async fn wallets_connect_from_a_position() {
    use crate::{
        domain::{WalletFrom, storage::wallet::WalletStorage as _},
        infra::storage::WalletStorage,
    };
    use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit};
    use indexer_common::domain::ViewingKey;

    let (_dir, storage) = storage().await;
    let pool = storage.pool.clone();
    let wallets = WalletStorage::new(
        ChaCha20Poly1305::new(Key::from_slice(&[0; 32])),
        pool.clone(),
        pool.clone(),
    );
    let cursors = |seed: u8| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<i64>, Option<i64>, Option<i64>)>(indoc! {"
                SELECT
                    wanted_start_transaction_id,
                    first_indexed_transaction_id,
                    last_indexed_transaction_id
                FROM wallets
                WHERE viewing_key_hash = $1
            "})
            .bind(ViewingKey::from([seed; 32]).hash().as_ref().to_vec())
            .fetch_one(&*pool)
            .await
            .expect("read cursors")
        }
    };
    let connect = |seed: u8, from| {
        let wallets = wallets.clone();
        async move {
            wallets
                .connect_wallet(&ViewingKey::from([seed; 32]), from)
                .await
                .expect("connect wallet");
        }
    };

    // Transaction (3, 1) has identifier 11.
    connect(1, Some(WalletFrom::Position(transaction(3, 1)))).await;
    assert_eq!(cursors(1).await, (Some(11), None, None));

    // Reconnecting from an earlier position lowers the wanted start, to identifier 10.
    connect(
        1,
        Some(WalletFrom::Position(TransactionPosition::Block {
            height: 3,
        })),
    )
    .await;
    assert_eq!(cursors(1).await, (Some(10), None, None));

    // Past the tip: from the next transaction indexed, identifier 13.
    connect(
        2,
        Some(WalletFrom::Position(TransactionPosition::Block {
            height: 9,
        })),
    )
    .await;
    assert_eq!(cursors(2).await, (Some(13), None, None));

    // Without a start: from the first transaction.
    connect(3, None).await;
    assert_eq!(cursors(3).await, (None, None, None));
}
