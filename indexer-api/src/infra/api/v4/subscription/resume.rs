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

//! Resuming each cursor subscription from a cursor naming a stored item, through the schema as a
//! client does: each resumes at the item its cursor names, an id or, for `bridgeEvents`, a
//! position. Three items of each kind are stored, each cursor names the second, and one item per
//! batch makes each stream cross batches. Once live, a stream continues after the last item it
//! sent, so new blocks do not send it again.

use crate::{
    domain::storage::NoopStorage,
    infra::{
        api::{
            Metrics, SubscriptionConfig,
            progress_cache::{ProgressCache, ProgressCacheConfig},
            quota::{PerConnectionCounter, QuotaConfig, SubscriptionQuotas},
            v4::{
                AddressType, dataloader::TransactionByIdLoader, encode_address, mutation::Mutation,
                query::Query, schema_builder, subscription::Subscription,
            },
        },
        storage::Storage,
    },
};
use async_graphql::{Request, Schema, dataloader::DataLoader};
use futures::StreamExt;
use indexer_common::{
    domain::{
        BlockIndexed, ByteArray, ByteVec, LedgerEventAttributes, Message, NetworkId,
        NoopSubscriber, ProtocolVersion, Publisher, Subscriber, UnshieldedUtxoIndexed,
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
        pub_sub::in_mem::InMemPubSub,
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
async fn bridge_events_resume_at_the_position() {
    // The second event: block 0, event 1.
    let ids = stream(
        r#"subscription { bridgeEvents(from: "100000000000001") { id } }"#,
        "/bridgeEvents/id",
    );
    assert_eq!(ids.await, [2, 3]);
}

#[tokio::test]
async fn zswap_ledger_events_continue_after_the_last_event_once_live() {
    let ids = stream_live(
        "subscription { zswapLedgerEvents(id: 2) { id } }",
        "/zswapLedgerEvents/id",
        block_indexed(),
    );
    assert_eq!(ids.await, [2, 3]);
}

#[tokio::test]
async fn dust_ledger_events_continue_after_the_last_event_once_live() {
    let ids = stream_live(
        "subscription { dustLedgerEvents(id: 5) { id } }",
        "/dustLedgerEvents/id",
        block_indexed(),
    );
    assert_eq!(ids.await, [5, 6]);
}

#[tokio::test]
async fn contract_events_continue_after_the_last_event_once_live() {
    let contract_address = const_hex::encode(CONTRACT_ADDRESS);
    let subscription = format!(
        r#"subscription {{
            contractEvents(filter: {{ contractAddress: "{contract_address}" }}, id: 8) {{ id }}
        }}"#
    );
    let ids = stream_live(&subscription, "/contractEvents/id", block_indexed());
    assert_eq!(ids.await, [8, 9]);
}

#[tokio::test]
async fn unshielded_transactions_continue_after_the_last_transaction_once_live() {
    let owner = encode_address(OWNER, AddressType::Unshielded, &network_id());
    let subscription = format!(
        r#"subscription {{
            unshieldedTransactions(address: "{owner}", transactionId: 2) {{
                ... on UnshieldedTransaction {{ transaction {{ id }} }}
            }}
        }}"#
    );
    let message = UnshieldedUtxoIndexed {
        address: ByteArray(OWNER),
    };
    let ids = stream_live(
        &subscription,
        "/unshieldedTransactions/transaction/id",
        message,
    );
    assert_eq!(ids.await, [2, 3]);
}

/// The ids of the items the given subscription streams over [storage], each at `pointer` in its
/// response; responses without one, such as progress updates, are skipped.
async fn stream(subscription: &str, pointer: &str) -> Vec<u64> {
    let (_dir, storage) = storage().await;
    let ids = schema(storage, NoopSubscriber)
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

/// The ids of the items the given subscription streams over [storage] as [stream] does, then
/// while the given message, which makes it read storage again, is published twice; the stream
/// stays open, so it is read until it is idle.
async fn stream_live(subscription: &str, pointer: &str, message: impl Message + Sync) -> Vec<u64> {
    let (_dir, storage) = storage().await;
    let pub_sub = InMemPubSub::default();
    let schema = schema(storage, pub_sub.subscriber());
    let mut ids = schema
        .execute_stream(Request::new(subscription).data(PerConnectionCounter::default()))
        .map(|response| {
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            response.data.into_json().expect("JSON response")
        })
        .filter_map(|data| async move { data.pointer(pointer).and_then(Value::as_u64) })
        .boxed();
    let next = async |ids: &mut (dyn futures::Stream<Item = u64> + Unpin + Send)| {
        timeout(Duration::from_millis(500), ids.next())
            .await
            .ok()
            .flatten()
    };

    // The stored items, two of each kind from the cursor on.
    let mut streamed = vec![];
    while streamed.len() < 2 {
        streamed.push(next(&mut ids).await.expect("a stored item"));
    }
    let publisher = pub_sub.publisher();
    for _ in 0..2 {
        publisher.publish(&message).await.expect("publish message");
    }
    while let Some(id) = next(&mut ids).await {
        streamed.push(id);
    }
    streamed
}

fn block_indexed() -> BlockIndexed {
    BlockIndexed {
        height: 1,
        max_transaction_id: None,
        caught_up: true,
        protocol_version: PROTOCOL_VERSION.into(),
    }
}

/// The schema over the given storage and subscriber, streaming one item per batch.
fn schema<B: Subscriber>(
    storage: Storage,
    subscriber: B,
) -> Schema<Query<Storage>, Mutation<NoopStorage>, Subscription<Storage, NoopStorage, B>> {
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
    schema_builder::<Storage, NoopStorage, B>()
        .data(DataLoader::new(
            TransactionByIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(storage)
        .data(subscriber)
        .data(Metrics::default())
        .data(network_id())
        .data(subscription_config)
        .data(SubscriptionQuotas::new(quota_config))
        .data(ProgressCache::new(progress_cache_config))
        .finish()
}

fn network_id() -> NetworkId {
    NetworkId::try_from("undeployed").expect("network ID is valid")
}

/// A genesis block with three transactions, each creating an unshielded UTXO of [OWNER], three
/// zswap, three DUST and three contract ledger events and three bridge events: identifiers 0 to 2
/// of transactions and bridge events, 0 to 8 of ledger events, so ids 1 to 3 and 1 to 9.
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

    for id in 0..3_i64 {
        sqlx::query(indoc! {"
            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, 0, $1, 'Regular', $2, $3, X'00')
        "})
        .bind(id)
        .bind(vec![id as u8; 32])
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
        .bind(id)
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
        .bind(id)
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
        .bind(id)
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
    for (id, (variant, grouping, attributes, contract_address)) in ledger_events.enumerate() {
        sqlx::query(indoc! {"
            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes,
                contract_address
            )
            VALUES ($1, 0, $1, $2, $3, X'00', $4, $5)
        "})
        .bind(id as i64)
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
