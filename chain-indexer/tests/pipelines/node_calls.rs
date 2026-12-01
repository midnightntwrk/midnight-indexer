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

//! The node's rate for each kind of call the source pipeline makes, one kind at a time, each on its
//! own range of heights so no kind is served from another's cache. Run against `NODE_URL` with
//! `SOURCE_FROM` (default 2,000,000), `SOURCE_COUNT` heights per kind (default 5,000) and
//! `PROBE_SUBSCRIPTIONS` storage queries open at once (default 256), and batches of
//! `RPC_BATCH_SIZE` calls (default 64, at least 2), `RPC_BATCHES_IN_FLIGHT` at once (default 16).
//! `PROBE_KINDS` limits the run to kinds whose name contains one of its comma-separated parts.

use chain_indexer::{
    infra::subxt_node::rpc::{Batch, NodeRpc, ReconnectPolicy, Transport, hex, method},
    pipeline::sourcing::{
        self, Source, resolve,
        storage::{
            AURA_AUTHORITIES, BABE_AUTHORITIES, D_PARAMETER, STATE_KEY, SYSTEM_EVENTS, StorageItem,
            TERMS_AND_CONDITIONS,
        },
    },
};
use futures::{StreamExt, TryStreamExt, stream};
use indexer_common::domain::{BlockHash, BlockNumber};
use serde_json::{Value, json};
use std::{
    env,
    num::NonZeroUsize,
    time::{Duration, Instant},
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a node at NODE_URL"]
async fn node_calls() {
    let url = env::var("NODE_URL").expect("NODE_URL is set");
    let setting = |name, default| {
        env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let from: BlockNumber = setting("SOURCE_FROM", 2_000_000);
    let count = setting("SOURCE_COUNT", 5_000);
    let subscriptions = setting("PROBE_SUBSCRIPTIONS", 256) as usize;
    let batch_size = setting("RPC_BATCH_SIZE", 64) as usize;
    let batches_in_flight = setting("RPC_BATCHES_IN_FLIGHT", 16) as usize;
    let config = sourcing::Config {
        chunk_size: NonZeroUsize::new(64).unwrap(),
        chunks_ahead: NonZeroUsize::new(8).unwrap(),
        rpc_batch_size: NonZeroUsize::new(batch_size)
            .filter(|_| batch_size >= 2)
            .expect("RPC_BATCH_SIZE is at least 2"),
        rpc_batches_in_flight: NonZeroUsize::new(batches_in_flight)
            .expect("RPC_BATCHES_IN_FLIGHT is at least 1"),
        recovery_timeout: Duration::from_secs(30),
        reconnect_policy: ReconnectPolicy {
            max_delay: Duration::from_secs(1),
            max_attempts: 10,
        },
    };
    let source = Source::connect(&url, config)
        .await
        .expect("node serves the required methods");
    let rpc = source.rpc();

    let item = |item: StorageItem, query_type| json!({ "key": hex(item.key), "type": query_type });
    let kinds = [
        Kind::Batch("archive_v1_header", Batch::header),
        Kind::Batch("archive_v1_body", Batch::body),
        Kind::Storage(
            "storage System.Events value",
            vec![item(SYSTEM_EVENTS, "value")],
        ),
        Kind::Storage(
            "storage Midnight.StateKey value",
            vec![item(STATE_KEY, "value")],
        ),
        Kind::Storage(
            "storage Aura.Authorities value",
            vec![item(AURA_AUTHORITIES, "value")],
        ),
        Kind::Storage(
            "storage Aura.Authorities hash",
            vec![item(AURA_AUTHORITIES, "hash")],
        ),
        Kind::Storage(
            "storage Babe.Authorities value",
            vec![item(BABE_AUTHORITIES, "value")],
        ),
        Kind::Storage(
            "storage Babe.Authorities hash",
            vec![item(BABE_AUTHORITIES, "hash")],
        ),
        Kind::Storage(
            "storage SystemParameters.DParameterStorage value",
            vec![item(D_PARAMETER, "value")],
        ),
        Kind::Storage(
            "storage SystemParameters.TermsAndConditionsStorage hash",
            vec![item(TERMS_AND_CONDITIONS, "hash")],
        ),
    ];

    let filter = env::var("PROBE_KINDS").unwrap_or_default();
    let kinds = kinds
        .into_iter()
        .filter(|kind| {
            filter.is_empty() || filter.split(',').any(|part| kind.name().contains(part))
        })
        .collect::<Vec<_>>();
    assert!(count > 0, "SOURCE_COUNT is at least 1");
    assert!(!kinds.is_empty(), "PROBE_KINDS matches a kind");

    println!("| kind | heights | calls/s |\n|---|---|---:|");
    let started = Instant::now();
    let hashes = resolve(rpc, from..=from + count * kinds.len() as BlockNumber - 1)
        .await
        .expect("one block per height");
    println!(
        "| archive_v1_hashByHeight | {from}.. | {:.0} |",
        hashes.len() as f64 / started.elapsed().as_secs_f64()
    );

    for (i, (kind, hashes)) in kinds.iter().zip(hashes.chunks(count as usize)).enumerate() {
        let started = Instant::now();
        match kind {
            Kind::Batch(_, add) => {
                stream::iter(hashes.chunks(batch_size))
                    .map(|hashes| {
                        let batch = hashes.iter().copied().fold(Batch::default(), add);
                        rpc.batch(batch)
                    })
                    .buffer_unordered(batches_in_flight)
                    .try_for_each(|_| async { Ok(()) })
                    .await
                    .expect("calls succeed");
            }
            Kind::Storage(_, items) => {
                stream::iter(hashes.iter().copied())
                    .map(|hash| query(rpc, hash, items.clone()))
                    .buffer_unordered(subscriptions)
                    .collect::<Vec<_>>()
                    .await;
            }
        }
        let start = from + i as BlockNumber * count;
        println!(
            "| {} | {start}..{} | {:.0} |",
            kind.name(),
            start + count,
            hashes.len() as f64 / started.elapsed().as_secs_f64()
        );
    }
}

enum Kind {
    Batch(&'static str, fn(Batch, BlockHash) -> Batch),
    Storage(&'static str, Vec<Value>),
}

impl Kind {
    fn name(&self) -> &'static str {
        match self {
            Self::Batch(name, _) | Self::Storage(name, _) => name,
        }
    }
}

/// One storage query, drained until `storageDone`.
async fn query(rpc: &NodeRpc<impl Transport>, hash: BlockHash, items: Vec<Value>) {
    let mut notifications = rpc
        .subscribe(
            method::ARCHIVE_STORAGE,
            vec![hex(hash.0), items.into(), Value::Null],
            method::ARCHIVE_STOP_STORAGE,
        )
        .await
        .expect("storage subscription")
        .notifications;
    while let Some(notification) = notifications.next().await {
        if notification.expect("storage event")["event"] == "storageDone" {
            break;
        }
    }
}
