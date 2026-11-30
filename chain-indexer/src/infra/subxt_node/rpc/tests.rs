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

use crate::infra::subxt_node::rpc::{
    Batch, Call, CallResult, Count, Error, MAX_SUBSCRIPTIONS, NodeRpc, REQUIRED_METHODS,
    ReconnectPolicy, Subscription, Transport, TransportError, json_size, method, testing::FakeNode,
};
use futures::{StreamExt, TryStreamExt, stream};
use indexer_common::domain::{BlockNumber, ByteArray};
use serde_json::{Value, json};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    task,
    time::{sleep, timeout},
};

const POLICY: ReconnectPolicy = ReconnectPolicy {
    max_delay: Duration::from_millis(10),
    max_attempts: 3,
};

#[tokio::test(start_paused = true)]
async fn packing() {
    let node = Arc::new(FakeNode::new(echo));
    let rpc = node_rpc(node.clone(), 4, 2);

    let results = rpc.batch(heights(10)).await.expect("batch succeeds");

    assert_eq!(node.batch_sizes(), vec![4, 4, 2]);
    let heights = results
        .into_iter()
        .map(|result| result.expect("call succeeds")["params"][0].clone())
        .collect::<Vec<_>>();
    assert_eq!(heights, (0..10).map(Value::from).collect::<Vec<_>>());
}

#[tokio::test(start_paused = true)]
async fn batches_in_flight_are_bounded() {
    let node = Arc::new(FakeNode::new(echo).with_delay(Duration::from_millis(20)));
    let rpc = node_rpc(node.clone(), 2, 3);

    rpc.batch(heights(20)).await.expect("batch succeeds");

    assert_eq!(node.batch_sizes().len(), 10);
    assert_eq!(node.max_in_flight(), 3);
}

#[tokio::test(start_paused = true)]
async fn rejected_batch() {
    let node = Arc::new(FakeNode::new(echo).with_max_batch_size(3));
    let rpc = node_rpc(node, 4, 1);

    let error = rpc.batch(heights(4)).await.expect_err("batch is rejected");

    assert!(matches!(error, Error::BatchRejected { batch_size: 4, .. }));
    assert!(error.to_string().contains("rpc_batch_size"));
}

#[tokio::test(start_paused = true)]
async fn short_reply() {
    // A transport answering every batch with one result too few.
    struct ShortReplies;
    impl Transport for ShortReplies {
        async fn batch(&self, calls: &[Call]) -> Result<Vec<CallResult>, TransportError> {
            Ok(calls[1..].iter().map(echo).collect())
        }
        async fn subscribe(
            &self,
            _method: &'static str,
            _params: Vec<Value>,
            _unsubscribe: &'static str,
        ) -> Result<Subscription, TransportError> {
            unreachable!("no subscriptions")
        }
        async fn reconnect(&self) -> Result<(), TransportError> {
            Ok(())
        }
    }
    let rpc = NodeRpc::new(
        ShortReplies,
        NonZeroUsize::new(4).unwrap(),
        NonZeroUsize::MIN,
        POLICY,
    );

    let error = rpc.batch(heights(3)).await.expect_err("the reply is short");

    assert!(
        matches!(
            error,
            Error::ResultCount {
                calls: 3,
                results: 2
            }
        ),
        "{error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn payload_accounting() {
    let node = Arc::new(FakeNode::new(|call| match call.method {
        method::ARCHIVE_HASH_BY_HEIGHT => Ok(json!(["0x0101"])),
        method::ARCHIVE_HEADER => Ok(json!("0x020202")),
        _ => Ok(Value::Null),
    }));
    let rpc = node_rpc(node, 2, 1);

    let batch =
        heights(3)
            .header(ByteArray([1; 32]))
            .call(ByteArray([1; 32]), "Test_function", &[]);
    rpc.batch(batch).await.expect("batch succeeds");

    let counts = rpc.counters().counts();
    assert_eq!(
        counts[method::ARCHIVE_HASH_BY_HEIGHT],
        Count {
            requests: 3,
            request_bytes: 3,
            response_bytes: 3 * json_size(&json!(["0x0101"])) as u64,
        }
    );
    assert_eq!(
        counts[method::ARCHIVE_HEADER],
        Count {
            requests: 1,
            request_bytes: json_size(&json!(format!("0x{}", "01".repeat(32)))) as u64,
            response_bytes: json_size(&json!("0x020202")) as u64,
        }
    );
    assert_eq!(counts["archive_v1_call Test_function"].requests, 1);
    assert!(!counts.contains_key(method::ARCHIVE_CALL));
    let batches = rpc.counters().batches();
    assert_eq!(batches.batches, 3);
    assert_eq!(
        batches.largest_response_bytes,
        2 * json_size(&json!(["0x0101"])) as u64
    );
}

#[tokio::test(start_paused = true)]
async fn subscription_accounting() {
    let notifications = vec![json!({ "event": "initialized" }), json!("0x0102")];
    let node = Arc::new(FakeNode::new(echo).with_subscriptions(vec![notifications.clone()]));
    let rpc = node_rpc(node, 4, 1);

    let received = rpc
        .subscribe(
            method::CHAIN_HEAD_FOLLOW,
            vec![json!(false)],
            method::CHAIN_HEAD_UNFOLLOW,
        )
        .await
        .expect("subscription succeeds")
        .notifications
        .take(notifications.len())
        .try_collect::<Vec<_>>()
        .await
        .expect("notifications are received");

    assert_eq!(received, notifications);
    assert_eq!(
        rpc.counters().counts()[method::CHAIN_HEAD_FOLLOW],
        Count {
            requests: 1,
            request_bytes: json_size(&json!(false)) as u64,
            response_bytes: notifications.iter().map(json_size).sum::<usize>() as u64,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn subscriptions_are_bounded() {
    let node = Arc::new(FakeNode::new(echo).with_subscribe(|_, _| Some(vec![])));
    let rpc = node_rpc(node, 4, 1);
    let subscribe = || {
        rpc.subscribe(
            method::ARCHIVE_STORAGE,
            vec![],
            method::ARCHIVE_STOP_STORAGE,
        )
    };

    let mut open = stream::iter(0..MAX_SUBSCRIPTIONS)
        .then(|_| subscribe())
        .try_collect::<Vec<_>>()
        .await
        .expect("subscriptions succeed");
    assert!(
        timeout(Duration::from_millis(50), subscribe())
            .await
            .is_err()
    );

    open.pop();
    timeout(Duration::from_millis(50), subscribe())
        .await
        .expect("subscription is not blocked")
        .expect("subscription succeeds");
}

#[test]
fn json_sizes() {
    let value = json!({ "a": [1, "bc", null, true], "d": { "e": false } });
    assert_eq!(json_size(&value), value.to_string().len());
}

#[tokio::test(start_paused = true)]
async fn reconnect() {
    let node = Arc::new(FakeNode::new(echo).with_disconnects(1));
    let rpc = node_rpc(node.clone(), 4, 1);

    rpc.batch(heights(2))
        .await
        .expect("batch succeeds after reconnecting");

    assert_eq!(node.reconnects(), 1);
}

#[tokio::test(start_paused = true)]
async fn reconnect_until_reachable() {
    // The node stays unreachable well past the policy's three attempts.
    let node = Arc::new(
        FakeNode::new(echo)
            .with_disconnects(1)
            .with_failing_reconnects(10),
    );
    let rpc = node_rpc(node.clone(), 4, 1);

    rpc.batch(heights(2))
        .await
        .expect("batch succeeds once the node is reachable");

    assert_eq!(node.reconnects(), 11);
}

#[tokio::test(start_paused = true)]
async fn single_reconnect() {
    // Eight batches in flight at once lose the connection: one reconnect replaces it for all.
    let node = Arc::new(FakeNode::new(echo).with_connection_lost());
    let rpc = node_rpc(node.clone(), 4, 8);

    rpc.batch(heights(32))
        .await
        .expect("every batch succeeds after one reconnect");

    assert_eq!(node.reconnects(), 1);
}

#[tokio::test(start_paused = true)]
async fn subscription_reconnects() {
    // A subscription and a batch lose the connection together: one reconnect serves both.
    let node = Arc::new(FakeNode::new(echo).with_connection_lost());
    let rpc = node_rpc(node.clone(), 4, 1);

    let (subscription, batch) = tokio::join!(
        rpc.subscribe(
            method::CHAIN_HEAD_FOLLOW,
            vec![json!(false)],
            method::CHAIN_HEAD_UNFOLLOW,
        ),
        rpc.batch(heights(2)),
    );

    subscription.expect("subscription succeeds after reconnecting");
    batch.expect("batch succeeds after reconnecting");
    assert_eq!(node.reconnects(), 1);
}

#[tokio::test(start_paused = true)]
async fn timeout_retried() {
    let node = Arc::new(FakeNode::new(echo).with_timeouts(2));
    let rpc = node_rpc(node.clone(), 4, 1);

    rpc.batch(heights(2))
        .await
        .expect("batch succeeds after two timeouts");

    // A timeout may be a half-open connection: each replaces it.
    assert_eq!(node.reconnects(), 2);
}

#[tokio::test(start_paused = true)]
async fn smaller_answers_keep_a_larger_requests_timeouts() {
    // Batches of three calls always time out, while single calls are answered.
    let node = Arc::new(FakeNode::new(echo).with_timeout_for(|calls| calls.len() == 3));
    let rpc = node_rpc(node, 4, 2);
    let batch = task::spawn({
        let rpc = rpc.clone();
        async move { rpc.batch(heights(3)).await }
    });

    for _ in 0..5 {
        sleep(Duration::from_secs(1)).await;
        rpc.batch(heights(1))
            .await
            .expect("a single call is answered");
    }

    let timeouts = rpc.timeouts.lock().get(&3).copied().unwrap_or_default();
    assert!(
        timeouts > POLICY.max_attempts,
        "{timeouts} timeouts in a row"
    );
    batch.abort();
}

#[test]
fn backoff() {
    // From 10 ms, doubling, up to the maximum delay, however many attempts.
    let policy = ReconnectPolicy {
        max_delay: Duration::from_secs(1),
        max_attempts: 3,
    };

    assert_eq!(policy.delay(0), Duration::from_millis(10));
    assert_eq!(policy.delay(3), Duration::from_millis(80));
    assert_eq!(policy.delay(7), Duration::from_secs(1));
    assert_eq!(policy.delay(usize::MAX), Duration::from_secs(1));
}

#[test]
fn escalation() {
    // Every max_attempts failures in a row, or every failure without a maximum.
    let policy = |max_attempts| ReconnectPolicy {
        max_delay: Duration::from_secs(1),
        max_attempts,
    };

    let escalated = (1..=7)
        .filter(|&n| policy(3).escalates(n))
        .collect::<Vec<_>>();
    assert_eq!(escalated, [3, 6]);
    assert!((1..=3).all(|n| policy(0).escalates(n)));
}

#[tokio::test(start_paused = true)]
async fn retry() {
    // Up after ten failed tries, past the policy's three.
    let attempts = AtomicUsize::new(0);
    let value = POLICY
        .retry(|| async {
            match attempts.fetch_add(1, Ordering::SeqCst) {
                0..10 => Err(TransportError::Disconnected("node is down".into())),
                _ => Ok(7),
            }
        })
        .await;

    assert_eq!(value, 7);
    assert_eq!(attempts.load(Ordering::SeqCst), 11);
}

#[tokio::test(start_paused = true)]
async fn check_methods() {
    let node = Arc::new(FakeNode::new(|call| match call.method {
        method::RPC_METHODS => Ok(json!({
            "methods": REQUIRED_METHODS
                .iter()
                .filter(|method| !method.starts_with("archive_v1_"))
                .collect::<Vec<_>>()
        })),
        _ => Ok(Value::Null),
    }));
    let rpc = node_rpc(node, 4, 1);

    let error = rpc
        .check_methods()
        .await
        .expect_err("archive methods are missing");

    let Error::MissingMethods { missing } = &error else {
        panic!("unexpected error {error:?}");
    };
    assert_eq!(missing.len(), 7);
    assert!(
        missing
            .iter()
            .all(|method| method.starts_with("archive_v1_"))
    );
    assert!(error.to_string().contains("--state-pruning archive"));
}

/// Echo the call, so results can be matched to calls.
fn echo(call: &Call) -> CallResult {
    Ok(json!({ "method": call.method, "params": call.params }))
}

fn heights(n: BlockNumber) -> Batch {
    (0..n).fold(Batch::default(), Batch::hash_by_height)
}

fn node_rpc(node: Arc<FakeNode>, batch_size: usize, in_flight: usize) -> NodeRpc<Arc<FakeNode>> {
    NodeRpc::new(
        node,
        NonZeroUsize::new(batch_size).unwrap(),
        NonZeroUsize::new(in_flight).unwrap(),
        POLICY,
    )
}
