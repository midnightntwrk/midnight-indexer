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

//! Resuming each id-cursor subscription from a cursor naming a stored item, through the schema as
//! a client does: `bridgeEvents` resumes after the item its `from` names, the others at the item
//! their cursor names. Three items of each kind are stored, each cursor names the second, and one
//! item per batch makes each stream cross batches.

use crate::{
    domain::storage::NoopStorage,
    infra::{
        api::{
            Metrics, SubscriptionConfig,
            progress_cache::{ProgressCache, ProgressCacheConfig},
            quota::{PerConnectionCounter, QuotaConfig, SubscriptionQuotas},
            v4::{AddressType, dataloader::TransactionByIdLoader, encode_address, schema_builder},
        },
        storage::Storage,
    },
};
use async_graphql::{Request, dataloader::DataLoader};
use futures::StreamExt;
use indexer_common::{
    domain::{ByteVec, LedgerEventAttributes, NetworkId, NoopSubscriber, ProtocolVersion},
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    },
};
use indoc::indoc;
use serde_json::{Value, json};
use std::{num::NonZeroUsize, time::Duration};
use tokio::time::timeout;

const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_1(2_001_000);
const OWNER: [u8; 32] = [7; 32];
const CONTRACT_ADDRESS: [u8; 32] = [6; 32];

#[tokio::test]
async fn zswap_ledger_events_resume_at_the_cursor() {
    let ids = stream(
        "subscription { zswapLedgerEvents(id: 2) { id } }",
        "/zswapLedgerEvents/id",
    );
    assert_eq!(ids.await, [2, 3]);
}

#[tokio::test]
async fn dust_ledger_events_resume_at_the_cursor() {
    let ids = stream(
        "subscription { dustLedgerEvents(id: 5) { id } }",
        "/dustLedgerEvents/id",
    );
    assert_eq!(ids.await, [5, 6]);
}

#[tokio::test]
async fn contract_events_resume_at_the_cursor() {
    let contract_address = const_hex::encode(CONTRACT_ADDRESS);
    let subscription = format!(
        r#"subscription {{
            contractEvents(filter: {{ contractAddress: "{contract_address}" }}, id: 8) {{ id }}
        }}"#
    );
    let ids = stream(&subscription, "/contractEvents/id");
    assert_eq!(ids.await, [8, 9]);
}

#[tokio::test]
async fn unshielded_transactions_resume_at_the_cursor() {
    let owner = encode_address(OWNER, AddressType::Unshielded, &network_id());
    let subscription = format!(
        r#"subscription {{
            unshieldedTransactions(address: "{owner}", transactionId: 2) {{
                ... on UnshieldedTransaction {{ transaction {{ id }} }}
            }}
        }}"#
    );
    let ids = stream(&subscription, "/unshieldedTransactions/transaction/id");
    assert_eq!(ids.await, [2, 3]);
}

#[tokio::test]
async fn bridge_events_resume_after_the_cursor() {
    let ids = stream(
        "subscription { bridgeEvents(from: 2) { id } }",
        "/bridgeEvents/id",
    );
    assert_eq!(ids.await, [3]);
}

/// The ids of the items the given subscription streams over [storage], each at `pointer` in its
/// response; responses without one, such as progress updates, are skipped.
async fn stream(subscription: &str, pointer: &str) -> Vec<u64> {
    let (_dir, storage) = storage().await;
    let subscription_config = serde_json::from_value::<SubscriptionConfig>(json!({
        "blocks": { "batch_size": 1 },
        "contract_actions": { "batch_size": 1 },
        "contract_events": { "batch_size": 1 },
        "dust_generations": { "batch_size": 1 },
        "dust_ledger_events": { "batch_size": 1 },
        "dust_nullifier_transactions": { "batch_size": 1 },
        "shielded_nullifier_transactions": { "batch_size": 1 },
        "shielded_transactions": {
            "batch_size": 1,
            "progress_update_interval": "1h",
            "keep_wallet_alive_interval": "1h"
        },
        "unshielded_transactions": { "batch_size": 1, "progress_update_interval": "1h" },
        "zswap_ledger_events": { "batch_size": 1 },
        "progress_cache": { "max_capacity": 10, "time_to_live": "1h" }
    }))
    .expect("subscription config");
    let progress_cache_config = serde_json::from_value::<ProgressCacheConfig>(json!({
        "max_capacity": 10,
        "time_to_live": "1h"
    }))
    .expect("progress cache config");
    let quota_config = QuotaConfig {
        max_concurrent_per_connection: NonZeroUsize::new(10).expect("10 is non-zero"),
        max_session_subscriptions_per_minute: 10.try_into().expect("10 is non-zero"),
    };
    let schema = schema_builder::<Storage, NoopStorage, NoopSubscriber>()
        .data(DataLoader::new(
            TransactionByIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(storage)
        .data(NoopSubscriber)
        .data(Metrics::default())
        .data(network_id())
        .data(subscription_config)
        .data(SubscriptionQuotas::new(quota_config))
        .data(ProgressCache::new(progress_cache_config))
        .finish();

    let ids = schema
        .execute_stream(Request::new(subscription).data(PerConnectionCounter::default()))
        .map(|response| {
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            response.data.into_json().expect("JSON response")
        })
        .filter_map(|data| async move { data.pointer(pointer).and_then(Value::as_u64) })
        .collect::<Vec<_>>();
    // With no block indexed, a stream ends after the stored items.
    timeout(Duration::from_secs(5), ids)
        .await
        .expect("the stream ends after the stored items")
}

fn network_id() -> NetworkId {
    NetworkId::try_from("undeployed").expect("network ID is valid")
}

/// A genesis block with three transactions, each creating an unshielded UTXO of [OWNER], three
/// zswap, three DUST and three contract ledger events and three bridge events: keys 0 to 2 of
/// transactions and bridge events, 0 to 8 of ledger events, so ids 1 to 3 and 1 to 9.
async fn storage() -> (impl Sized, Storage) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let url = dir.path().join("indexer.sqlite").display().to_string();
    let pool = SqlitePool::new(sqlite::Config::with_url(url))
        .await
        .expect("create pool");
    migrations::sqlite::run(&pool)
        .await
        .expect("run migrations");
    let protocol_version = PROTOCOL_VERSION.into_i64();

    sqlx::query(indoc! {"
        INSERT INTO blocks (
            id, hash, height, protocol_version, parent_hash, timestamp,
            zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
            transaction_total, contract_action_total, block_event_total, ledger_event_total
        )
        VALUES (0, zeroblob(32), 0, $1, zeroblob(32), 0, X'00', X'00', X'00', 3, 0, 3, 9)
    "})
    .bind(protocol_version)
    .execute(&*pool)
    .await
    .expect("insert block");

    for key in 0..3_i64 {
        sqlx::query(indoc! {"
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, 0, $1, 'Regular', $2, $3, X'00')
        "})
        .bind(key)
        .bind(vec![key as u8; 32])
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
            VALUES ($1, '\"Success\"', X'00', 0, 0, 0, 0, 0, 0)
        "})
        .bind(key)
        .execute(&*pool)
        .await
        .expect("insert regular transaction");

        sqlx::query(indoc! {"
            INSERT INTO unshielded_utxos (
                creating_transaction_id, owner, token_type, value, intent_hash, output_index,
                initial_nonce, registered_for_dust_generation
            )
            VALUES ($1, $2, zeroblob(32), zeroblob(16), zeroblob(32), $1, zeroblob(32), 0)
        "})
        .bind(key)
        .bind(OWNER.as_slice())
        .execute(&*pool)
        .await
        .expect("insert unshielded UTXO");

        sqlx::query(indoc! {"
            INSERT INTO protocol_bridge_events (
                id, block_id, event_index, variant, mc_tx_hash, amount, midnight_tx_hash
            )
            VALUES ($1, 0, $1, 'ReserveTransfer', zeroblob(32), zeroblob(8), zeroblob(32))
        "})
        .bind(key)
        .execute(&*pool)
        .await
        .expect("insert bridge event");
    }

    let zswap = LedgerEventAttributes::ZswapOutput;
    let dust = LedgerEventAttributes::DustSpendProcessed {
        nullifier: ByteVec::from(vec![1; 32]),
        commitment: ByteVec::from(vec![2; 32]),
    };
    let contract = LedgerEventAttributes::ContractPaused {
        version: 1,
        entry_point: ByteVec::from(b"pause".to_vec()),
    };
    let ledger_events = [
        ("ZswapOutput", "Zswap", &zswap, None),
        ("DustSpendProcessed", "Dust", &dust, None),
        ("Paused", "Contract", &contract, Some(CONTRACT_ADDRESS)),
    ]
    .into_iter()
    .flat_map(|event| [event; 3]);
    for (key, (variant, grouping, attributes, contract_address)) in ledger_events.enumerate() {
        sqlx::query(indoc! {"
            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes,
                contract_address
            )
            VALUES ($1, 0, $1, $2, $3, X'00', $4, $5)
        "})
        .bind(key as i64)
        .bind(variant)
        .bind(grouping)
        .bind(serde_json::to_string(attributes).expect("serialize attributes"))
        .bind(contract_address.map(Vec::from))
        .execute(&*pool)
        .await
        .expect("insert ledger event");
    }

    (dir, Storage::new(pool))
}
