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

//! The live tail of each subscription started `from` a position, through the schema as a client
//! sees it: after the stored items, each notification streams the items indexed since, each once,
//! also when a notification brings nothing new.
//!
//! A stream reads what is stored when it is polled, so a block indexed while it is still reading
//! would be read in the same round, and a fault in how the next round starts would never show.
//! So before each block is indexed, the stream is driven until it waits on its notifications,
//! which [ParkingSubscriber] signals; an item coming meanwhile is a repeat, and fails the test.
//! Each item is checked to be the next one expected, so a skipped item shows as the wrong one. No
//! check relies on the stream staying silent for a while. The one exception to parking is
//! deliberate: a nullifier test stores blocks while the stream reads, to check they are left to
//! the next round.

use crate::{
    domain::storage::NoopStorage,
    infra::{
        api::{
            Metrics, SubscriptionConfig,
            progress_cache::{ProgressCache, ProgressCacheConfig},
            quota::{PerConnectionCounter, QuotaConfig, SubscriptionQuotas},
            v4::{
                AddressType,
                dataloader::{BlockByHashLoader, TransactionByIdLoader},
                encode_address, schema_builder,
            },
        },
        storage::{Storage, nullifier_reads},
    },
};
use async_graphql::{Request, Response, dataloader::DataLoader};
use futures::{Stream, StreamExt, stream};
use indexer_common::{
    domain::{
        BlockIndexed, BlockNumber, BridgeEventIndexed, ByteArray, ByteVec, LedgerEventAttributes,
        Message, NetworkId, ProtocolVersion, Publisher, Subscriber, UnshieldedUtxoIndexed,
        bridge::BridgeEvent,
        id::{BlockEvent as BridgeEventId, Transaction as TransactionId},
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
        pub_sub::in_mem::{
            InMemPubSub,
            subscriber::{InMemSubscriber, SubscriberError},
        },
    },
};
use indoc::indoc;
use serde_json::{Value, json};
use std::{num::NonZeroUsize, pin::pin, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{sync::watch, time::timeout};

const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_1(2_001_000);
const OWNER: [u8; 32] = [7; 32];
const CONTRACT_ADDRESS: [u8; 32] = [6; 32];
/// The prefix of the nullifiers the tests match.
const MATCHING: &[u8] = &[0xab];
/// The prefix of nullifiers the tests do not match.
const OTHER: &[u8] = &[0xee];
/// The start of block 0.
const FROM_GENESIS: &str = "10000000";
/// How long an expected item or wait may take.
const WITHIN: Duration = Duration::from_secs(10);

/// The notification a subscription's live tail waits on.
#[derive(Clone, Copy)]
enum Notification {
    BlockIndexed,
    UnshieldedUtxoIndexed,
}

#[tokio::test]
async fn zswap_ledger_events_live_tail() {
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{ zswapLedgerEvents(from: "{FROM_GENESIS}") {{ blockHeight }} }}"#
        ),
        "/zswapLedgerEvents/blockHeight",
        Notification::BlockIndexed,
    )
    .await;
}

#[tokio::test]
async fn dust_ledger_events_live_tail() {
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{ dustLedgerEvents(from: "{FROM_GENESIS}") {{ blockHeight }} }}"#
        ),
        "/dustLedgerEvents/blockHeight",
        Notification::BlockIndexed,
    )
    .await;
}

#[tokio::test]
async fn contract_events_live_tail() {
    let contract_address = const_hex::encode(CONTRACT_ADDRESS);
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{
                contractEvents(
                    filter: {{ contractAddress: "{contract_address}" }}, from: "{FROM_GENESIS}"
                ) {{ blockHeight }}
            }}"#
        ),
        "/contractEvents/blockHeight",
        Notification::BlockIndexed,
    )
    .await;
}

#[tokio::test]
async fn unshielded_transactions_live_tail() {
    let owner = encode_address(OWNER, AddressType::Unshielded, &network_id());
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{
                unshieldedTransactions(address: "{owner}", from: "{FROM_GENESIS}") {{
                    ... on UnshieldedTransaction {{ transaction {{ block {{ height }} }} }}
                }}
            }}"#
        ),
        "/unshieldedTransactions/transaction/block/height",
        Notification::UnshieldedUtxoIndexed,
    )
    .await;
}

#[tokio::test]
async fn shielded_nullifier_transactions_live_tail() {
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{
                shieldedNullifierTransactions(nullifierPrefixes: ["ab"], from: "{FROM_GENESIS}") {{
                    blockHeight
                }}
            }}"#
        ),
        "/shieldedNullifierTransactions/blockHeight",
        Notification::BlockIndexed,
    )
    .await;
}

#[tokio::test]
async fn dust_nullifier_transactions_live_tail() {
    live_tail_streams_each_item_once(
        &format!(
            r#"subscription {{
                dustNullifierTransactions(
                    nullifierLeBytesPrefixes: ["ab"], from: "{FROM_GENESIS}"
                ) {{ blockHeight }}
            }}"#
        ),
        "/dustNullifierTransactions/blockHeight",
        Notification::BlockIndexed,
    )
    .await;
}

/// Stream `subscription` from block 0, with one block stored, then index blocks 1 to 3, notifying
/// block 1 twice, and check that each block's item, at `pointer` in its response, comes once and in
/// order; responses without one, such as progress updates, are skipped.
async fn live_tail_streams_each_item_once(
    subscription: &str,
    pointer: &str,
    notification: Notification,
) {
    let fixture = Fixture::new().await;
    index_block(&fixture.pool, 0, MATCHING).await;

    let mut heights = pin!(fixture.items(subscription, pointer));
    assert_eq!(
        next_item(&mut heights).await,
        Some(0),
        "{subscription}: the stored item"
    );
    for height in 1..=3 {
        fixture.until_parked(&mut heights, subscription).await;
        if height == 2 {
            // A notification that brings nothing new repeats nothing.
            fixture.notify(notification, 1).await;
            fixture.until_parked(&mut heights, subscription).await;
        }
        index_block(&fixture.pool, height as i64, MATCHING).await;
        fixture.notify(notification, height).await;
        assert_eq!(
            next_item(&mut heights).await,
            Some(height),
            "{subscription}: the item indexed"
        );
    }
    fixture.until_parked(&mut heights, subscription).await;
}

/// A block stored while a nullifier stream is reading is left to the next round, across the
/// reads it merges: here a walk for `ab`, which has ended when blocks 3 and 4 are stored, and a
/// lookup for `ee05`, still paging. Were the lookup to stream block 4's match in that round, the
/// stream would resume after it and never stream block 3's.
#[tokio::test]
async fn nullifier_live_tails_leave_a_block_stored_mid_round_to_the_next() {
    const LOOKED_UP: &[u8] = &[0xee, 0x05];
    for (subscription, pointer) in [
        (
            "shieldedNullifierTransactions(nullifierPrefixes",
            "/shieldedNullifierTransactions/blockHeight",
        ),
        (
            "dustNullifierTransactions(nullifierLeBytesPrefixes",
            "/dustNullifierTransactions/blockHeight",
        ),
    ] {
        // The three nullifiers stored are read as a walk and a lookup, or the test checks nothing.
        assert_eq!(
            nullifier_reads(vec![MATCHING.to_vec(), LOOKED_UP.to_vec()], 3, 3).len(),
            2
        );
        let fixture = Fixture::new().await;
        for (height, prefix) in [(0, MATCHING), (1, LOOKED_UP), (2, LOOKED_UP)] {
            index_block(&fixture.pool, height, prefix).await;
        }

        let subscription = format!(
            r#"subscription {{
                {subscription}: ["ab", "ee05"], from: "{FROM_GENESIS}") {{ blockHeight }}
            }}"#
        );
        let mut heights = pin!(fixture.items(&subscription, pointer));
        // With batches of one, the walk ends once block 0's match is streamed and its next page
        // is read, before block 1's match is streamed.
        assert_eq!(next_item(&mut heights).await, Some(0), "{subscription}");
        assert_eq!(next_item(&mut heights).await, Some(1), "{subscription}");

        index_block(&fixture.pool, 3, MATCHING).await;
        index_block(&fixture.pool, 4, LOOKED_UP).await;
        fixture.notify(Notification::BlockIndexed, 3).await;
        fixture.notify(Notification::BlockIndexed, 4).await;
        for height in 2..=4 {
            assert_eq!(
                next_item(&mut heights).await,
                Some(height),
                "{subscription}"
            );
        }
        fixture.until_parked(&mut heights, &subscription).await;
    }
}

/// The nullifier subscriptions' live tails stream each match once, over blocks with and without
/// matches, and a stream to `toBlock` ends once that block's matches are streamed.
#[tokio::test]
async fn nullifier_live_tails_skip_blocks_without_matches_and_end_at_to_block() {
    for (subscription, pointer) in [
        (
            r#"shieldedNullifierTransactions(nullifierPrefixes: ["ab"]"#,
            "/shieldedNullifierTransactions/blockHeight",
        ),
        (
            r#"dustNullifierTransactions(nullifierLeBytesPrefixes: ["ab"]"#,
            "/dustNullifierTransactions/blockHeight",
        ),
    ] {
        let fixture = Fixture::new().await;
        index_block(&fixture.pool, 0, MATCHING).await;
        index_block(&fixture.pool, 1, OTHER).await;

        let subscription = format!(
            r#"subscription {{
                {subscription}, from: "{FROM_GENESIS}", toBlock: 4) {{ blockHeight }}
            }}"#
        );
        let mut heights = pin!(fixture.items(&subscription, pointer));
        assert_eq!(next_item(&mut heights).await, Some(0), "{subscription}");

        fixture.until_parked(&mut heights, &subscription).await;
        index_block(&fixture.pool, 2, MATCHING).await;
        fixture.notify(Notification::BlockIndexed, 2).await;
        assert_eq!(next_item(&mut heights).await, Some(2), "{subscription}");

        // A block without a match streams nothing.
        fixture.until_parked(&mut heights, &subscription).await;
        index_block(&fixture.pool, 3, OTHER).await;
        fixture.notify(Notification::BlockIndexed, 3).await;
        fixture.until_parked(&mut heights, &subscription).await;

        index_block(&fixture.pool, 4, MATCHING).await;
        fixture.notify(Notification::BlockIndexed, 4).await;
        assert_eq!(next_item(&mut heights).await, Some(4), "{subscription}");
        assert_eq!(
            next_item(&mut heights).await,
            None,
            "{subscription}: ends at toBlock"
        );
    }
}

/// One message can follow more bridge events than a batch holds: the live tail drains until none
/// is left, from the position the stream started at.
#[tokio::test]
async fn bridge_events_live_tail_drains_beyond_a_batch() {
    let fixture = Fixture::new().await;
    sqlx::query(indoc! {"
        INSERT INTO blocks (
            id, hash, height, protocol_version, parent_hash, timestamp,
            zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
            transaction_total, contract_action_total, block_event_total, ledger_event_total
        )
        VALUES (1, zeroblob(32), 1, 2001000, zeroblob(32), 0, X'00', X'00', X'00', 0, 0, 200, 0)
    "})
    .execute(&*fixture.pool)
    .await
    .expect("insert block");

    let subscription = r#"subscription {
        bridgeEvents(from: "10000001") { ... on BridgeReserveTransfer { eventIndex } }
    }"#;
    let mut event_indices = pin!(fixture.items(subscription, "/bridgeEvents/eventIndex"));

    // The backfill finds nothing, and the stream waits on the live tail before the events are
    // indexed, so it is the live tail that reads them.
    fixture.until_parked(&mut event_indices, subscription).await;
    sqlx::query(indoc! {"
        WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 149)
        INSERT INTO protocol_bridge_events (
            id, block_id, event_index, variant, mc_tx_hash, amount, midnight_tx_hash
        )
        SELECT i, 1, i, 'ReserveTransfer', zeroblob(32), zeroblob(8), zeroblob(32) FROM n
    "})
    .execute(&*fixture.pool)
    .await
    .expect("insert bridge events");
    fixture
        .pub_sub
        .publisher()
        .publish(&BridgeEventIndexed {
            id: BridgeEventId::nth(149),
            block_height: 1,
            event_index: 149,
            event: BridgeEvent::ReserveTransfer {
                mc_tx_hash: [0; 32].into(),
                amount: 0,
                midnight_tx_hash: [0; 32].into(),
            },
        })
        .await
        .expect("publish BridgeEventIndexed");

    let mut streamed = vec![];
    for _ in 0..150 {
        streamed.push(next_item(&mut event_indices).await.expect("bridge event"));
    }
    assert_eq!(streamed, (0..150).collect::<Vec<_>>());
    fixture.until_parked(&mut event_indices, subscription).await;
}

/// A database with the schema, the pub-sub its notifications go through, and how often a
/// subscription has waited on one.
struct Fixture {
    _dir: TempDir,
    pool: SqlitePool,
    pub_sub: InMemPubSub,
    parked: watch::Receiver<u64>,
    subscriber: ParkingSubscriber,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");
        let pub_sub = InMemPubSub::default();
        let (parked_sender, parked) = watch::channel(0);
        let subscriber = ParkingSubscriber {
            inner: pub_sub.subscriber(),
            parked: Arc::new(parked_sender),
        };
        Self {
            _dir: dir,
            pool,
            pub_sub,
            parked,
            subscriber,
        }
    }

    /// Stream `subscription` with batches of one, so that each read pages, and map its responses
    /// to the number at `pointer`, skipping those without one, such as progress updates.
    fn items(&self, subscription: &str, pointer: &str) -> impl Stream<Item = u64> + use<> {
        let storage = Storage::new(self.pool.clone());
        let schema = schema_builder::<Storage, NoopStorage, ParkingSubscriber>()
            .data(DataLoader::new(
                TransactionByIdLoader::new(storage.clone()),
                tokio::spawn,
            ))
            .data(DataLoader::new(
                BlockByHashLoader::new(storage.clone()),
                tokio::spawn,
            ))
            .data(storage)
            .data(self.subscriber.clone())
            .data(Metrics::default())
            .data(network_id())
            .data(subscription_config())
            .data(SubscriptionQuotas::new(QuotaConfig {
                max_concurrent_per_connection: NonZeroUsize::new(10).expect("10 is non-zero"),
                max_session_subscriptions_per_minute: 10.try_into().expect("10 is non-zero"),
            }))
            .data(ProgressCache::new(
                serde_json::from_value::<ProgressCacheConfig>(json!({
                    "max_capacity": 10,
                    "time_to_live": "1h"
                }))
                .expect("progress cache config"),
            ))
            .finish();
        let pointer = pointer.to_owned();
        schema
            .execute_stream(Request::new(subscription).data(PerConnectionCounter::default()))
            .map(|response: Response| {
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                response.data.into_json().expect("JSON response")
            })
            .filter_map(move |data| {
                let item = data.pointer(&pointer).and_then(Value::as_u64);
                async move { item }
            })
    }

    async fn notify(&self, notification: Notification, height: u64) {
        let publisher = self.pub_sub.publisher();
        let published = match notification {
            Notification::BlockIndexed => {
                publisher
                    .publish(&BlockIndexed {
                        height: height as BlockNumber,
                        max_transaction_id: Some(TransactionId::nth(height + 1)),
                        caught_up: true,
                        protocol_version: 2_001_000,
                    })
                    .await
            }
            Notification::UnshieldedUtxoIndexed => {
                publisher
                    .publish(&UnshieldedUtxoIndexed {
                        address: ByteArray(OWNER),
                    })
                    .await
            }
        };
        published.expect("publish notification");
    }

    /// Drive `items` until its subscription waits on a notification, failing on any item that
    /// comes meanwhile: each one expected came already.
    async fn until_parked(&self, items: &mut (impl Stream<Item = u64> + Unpin), what: &str) {
        let parked_before = *self.parked.borrow();
        let mut parked = self.parked.clone();
        let parked = parked.wait_for(|&parked| parked > parked_before);
        tokio::select! {
            item = items.next() => panic!("{what}: unexpected item {item:?}"),
            waited = timeout(WITHIN, parked) => {
                waited.expect("waits on a notification in time").expect("parked counter");
            }
        }
    }
}

/// The next item of `items`, or `None` if it ends.
async fn next_item(items: &mut (impl Stream<Item = u64> + Unpin)) -> Option<u64> {
    timeout(WITHIN, items.next())
        .await
        .expect("next item in time")
}

/// An [InMemSubscriber] counting each time a subscription waits on a notification: its stream is
/// polled while none is queued.
#[derive(Clone)]
struct ParkingSubscriber {
    inner: InMemSubscriber,
    parked: Arc<watch::Sender<u64>>,
}

impl Subscriber for ParkingSubscriber {
    type Error = SubscriberError;

    async fn subscribe<T>(&self) -> impl Stream<Item = Result<T, Self::Error>> + Send
    where
        T: Message,
    {
        let mut messages = Box::pin(self.inner.subscribe::<T>().await);
        let parked = self.parked.clone();
        stream::poll_fn(move |cx| {
            let poll = messages.as_mut().poll_next(cx);
            if poll.is_pending() {
                parked.send_modify(|parked| *parked += 1);
            }
            poll
        })
    }
}

fn subscription_config() -> SubscriptionConfig {
    serde_json::from_value(json!({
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
    .expect("subscription config")
}

fn network_id() -> NetworkId {
    NetworkId::try_from("undeployed").expect("network ID is valid")
}

/// Block `height`, keyed by its height, with one transaction of the same key creating an
/// unshielded UTXO of [OWNER], emitting a zswap, a DUST and a contract ledger event, and spending
/// a shielded and a DUST nullifier of `prefix` followed by the height's low byte.
async fn index_block(pool: &SqlitePool, height: i64, prefix: &[u8]) {
    let protocol_version = PROTOCOL_VERSION.into_i64();

    sqlx::query(indoc! {"
        INSERT INTO blocks (
            id, hash, height, protocol_version, parent_hash, timestamp,
            zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
            transaction_total, contract_action_total, block_event_total, ledger_event_total
        )
        VALUES (
            $1, randomblob(32), $1, $2, zeroblob(32), 0, X'00', X'00', X'00',
            $1 + 1, 0, 0, 3 * ($1 + 1)
        )
    "})
    .bind(height)
    .bind(protocol_version)
    .execute(&**pool)
    .await
    .expect("insert block");

    sqlx::query(indoc! {"
        INSERT INTO transactions (
            id, block_id, transaction_index, variant, hash, protocol_version, raw
        )
        VALUES ($1, $1, 0, 'Regular', randomblob(32), $2, X'00')
    "})
    .bind(height)
    .bind(protocol_version)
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
    .bind(height)
    .execute(&**pool)
    .await
    .expect("insert regular transaction");

    sqlx::query(indoc! {"
        INSERT INTO unshielded_utxos (
            creating_transaction_id, owner, token_type, value, intent_hash, output_index,
            initial_nonce, registered_for_dust_generation
        )
        VALUES ($1, $2, zeroblob(32), zeroblob(16), randomblob(32), 0, zeroblob(32), 0)
    "})
    .bind(height)
    .bind(OWNER.as_slice())
    .execute(&**pool)
    .await
    .expect("insert unshielded UTXO");

    let nullifier = [prefix, &[height as u8]].concat();
    sqlx::query(indoc! {"
        INSERT INTO zswap_nullifiers (nullifier, transaction_id, block_id)
        VALUES ($1, $2, $2)
    "})
    .bind(nullifier.as_slice())
    .bind(height)
    .execute(&**pool)
    .await
    .expect("insert shielded nullifier");

    sqlx::query(indoc! {"
        INSERT INTO dust_nullifiers (nullifier, commitment, transaction_id, block_id)
        VALUES ($1, X'00', $2, $2)
    "})
    .bind(nullifier.as_slice())
    .bind(height)
    .execute(&**pool)
    .await
    .expect("insert DUST nullifier");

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
    ];
    for (event_index, (variant, grouping, attributes, contract_address)) in
        ledger_events.into_iter().enumerate()
    {
        sqlx::query(indoc! {"
            INSERT INTO ledger_events (
                id, transaction_id, event_index, variant, grouping, raw, attributes,
                contract_address
            )
            VALUES (3 * $1 + $2, $1, $2, $3, $4, X'00', $5, $6)
        "})
        .bind(height)
        .bind(event_index as i64)
        .bind(variant)
        .bind(grouping)
        .bind(serde_json::to_string(attributes).expect("serialize attributes"))
        .bind(contract_address.map(Vec::from))
        .execute(&**pool)
        .await
        .expect("insert ledger event");
    }
}
