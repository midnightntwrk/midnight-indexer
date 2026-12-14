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

//! Identifiers count from zero, so the first item of every kind has identifier `0`, which no stream
//! may take for "none" and skip. Each test opens a stream from where its subscription starts when
//! given no cursor, and expects that first item.

use crate::{
    domain::storage::{
        bridge::{BridgeEventFilter, BridgeStorage},
        dust_generations::DustGenerationsStorage,
        ledger_events::LedgerEventStorage,
        transaction::TransactionStorage,
    },
    domain::{BlockEventFrom, LedgerEventFrom, TransactionFrom},
    infra::storage::Storage,
};
use futures::TryStreamExt;
use indexer_common::{
    domain::{
        ByteArray, LedgerEventAttributes, LedgerEventGrouping, ProtocolVersion,
        dust::DustGenerationInfo,
        id::{
            BlockEvent as BridgeEventId, LedgerEvent as LedgerEventId, Transaction as TransactionId,
        },
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    },
};
use indoc::indoc;
use std::num::NonZeroU32;

const NIGHT_UTXO_HASH: [u8; 32] = [8; 32];
const OWNER: [u8; 32] = [7; 32];
const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_1(2_001_000);

fn batch_size() -> NonZeroU32 {
    NonZeroU32::new(10).unwrap()
}

/// A genesis block with the first transaction, the first ledger event (a DUST generation dtime
/// update with its generation), an unshielded UTXO the transaction creates, and the first bridge
/// event: every one of them with identifier `0`.
async fn storage() -> (impl Sized, Storage) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let url = dir.path().join("indexer.sqlite").display().to_string();
    let pool = SqlitePool::new(sqlite::Config::with_url(url))
        .await
        .expect("create pool");
    migrations::sqlite::run(&pool)
        .await
        .expect("run migrations");

    let dtime_update = LedgerEventAttributes::DustGenerationDtimeUpdate {
        generation_info: DustGenerationInfo {
            night_utxo_hash: ByteArray(NIGHT_UTXO_HASH),
            value: 1,
            owner: OWNER.to_vec().into(),
            nonce: ByteArray([9; 32]),
            ctime: 0,
            dtime: 1,
        },
        generation_index: 0,
        tree_insertion_path: vec![0].into(),
    };
    let protocol_version = PROTOCOL_VERSION.into_i64();
    let dust_epoch = PROTOCOL_VERSION.ledger_version().dust_epoch();

    sqlx::query(indoc! {"
        INSERT INTO blocks (
            id, hash, height, protocol_version, parent_hash, timestamp,
            zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
            transaction_total, contract_action_total, block_event_total, ledger_event_total
        )
        VALUES (0, zeroblob(32), 0, $1, zeroblob(32), 0, X'00', X'00', X'00', 1, 0, 1, 1)
    "})
    .bind(protocol_version)
    .execute(&*pool)
    .await
    .expect("insert block");

    sqlx::query(indoc! {"
        INSERT INTO transactions (
            id, block_id, transaction_index, variant, hash, protocol_version, raw
        )
        VALUES (0, 0, 0, 'Regular', zeroblob(32), $1, X'00')
    "})
    .bind(protocol_version)
    .execute(&*pool)
    .await
    .expect("insert transaction");

    sqlx::query(indoc! {"
        INSERT INTO regular_transactions (
            id, transaction_result, zswap_merkle_tree_root,
            zswap_start_index, zswap_end_index,
            dust_commitment_start_index, dust_commitment_end_index,
            dust_generation_start_index, dust_generation_end_index
        )
        VALUES (0, '\"Success\"', X'00', 0, 0, 0, 0, 0, 1)
    "})
    .execute(&*pool)
    .await
    .expect("insert regular transaction");

    sqlx::query(indoc! {"
        INSERT INTO unshielded_utxos (
            creating_transaction_id, owner, token_type, value, intent_hash, output_index,
            initial_nonce, registered_for_dust_generation
        )
        VALUES (0, $1, zeroblob(32), zeroblob(16), zeroblob(32), 0, zeroblob(32), 0)
    "})
    .bind(OWNER.as_slice())
    .execute(&*pool)
    .await
    .expect("insert unshielded UTXO");

    sqlx::query(indoc! {"
        INSERT INTO ledger_events (
            id, transaction_id, event_index, variant, grouping, raw, attributes
        )
        VALUES (0, 0, 0, 'DustGenerationDtimeUpdate', 'Dust', X'00', $1)
    "})
    .bind(serde_json::to_string(&dtime_update).expect("serialize attributes"))
    .execute(&*pool)
    .await
    .expect("insert ledger event");

    sqlx::query(indoc! {"
        INSERT INTO dust_generation_info (
            night_utxo_hash, value, owner, nonce, ctime, merkle_index, dtime, transaction_id,
            generation_index, dust_epoch
        )
        VALUES ($1, zeroblob(16), $2, zeroblob(32), 0, 0, 1, 0, 0, $3)
    "})
    .bind(NIGHT_UTXO_HASH.as_slice())
    .bind(OWNER.as_slice())
    .bind(dust_epoch)
    .execute(&*pool)
    .await
    .expect("insert DUST generation");

    sqlx::query(indoc! {"
        INSERT INTO protocol_bridge_events (
            id, block_id, event_index, variant, mc_tx_hash, amount, midnight_tx_hash
        )
        VALUES (0, 0, 0, 'ReserveTransfer', zeroblob(32), zeroblob(8), zeroblob(32))
    "})
    .execute(&*pool)
    .await
    .expect("insert bridge event");

    (dir, Storage::new(pool))
}

#[tokio::test]
async fn first_transaction_is_streamed_by_unshielded_address() {
    let (_dir, storage) = storage().await;

    let transactions = storage
        .get_transactions_by_unshielded_address(
            ByteArray(OWNER),
            TransactionFrom::Id(TransactionId::default()),
            batch_size(),
        )
        .try_collect::<Vec<_>>()
        .await
        .expect("get transactions");

    assert_eq!(
        transactions.iter().map(|t| t.id()).collect::<Vec<_>>(),
        [TransactionId::nth(0)]
    );
}

#[tokio::test]
async fn first_ledger_event_is_streamed() {
    let (_dir, storage) = storage().await;

    let ledger_events = storage
        .get_ledger_events(
            LedgerEventGrouping::Dust,
            LedgerEventFrom::Id(LedgerEventId::default()),
            batch_size(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get ledger events");

    assert_eq!(
        ledger_events.iter().map(|(e, _)| e.id).collect::<Vec<_>>(),
        [LedgerEventId::nth(0)]
    );
}

#[tokio::test]
async fn first_ledger_event_is_a_dust_generation_dtime_update() {
    let (_dir, storage) = storage().await;

    let updates = storage
        .get_dust_generation_dtime_updates(
            &OWNER,
            None,
            0,
            LedgerEventId::default(),
            batch_size(),
            PROTOCOL_VERSION.ledger_version(),
        )
        .await
        .try_collect::<Vec<_>>()
        .await
        .expect("get dtime updates");

    assert_eq!(
        updates
            .iter()
            .map(|u| u.ledger_event_id)
            .collect::<Vec<_>>(),
        [LedgerEventId::nth(0)]
    );
}

#[tokio::test]
async fn first_bridge_event_is_streamed() {
    let (_dir, storage) = storage().await;

    let filter = BridgeEventFilter {
        from: Some(BlockEventFrom::Id(BridgeEventId::default())),
        ..Default::default()
    };
    let events = storage
        .get_bridge_events(&filter, 0, 10)
        .await
        .expect("get bridge events");

    assert_eq!(
        events.iter().map(|e| e.id).collect::<Vec<_>>(),
        [BridgeEventId::nth(0)]
    );
}
