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

//! The Finalized stage: follow the node's finalized blocks.

use crate::{
    domain::BlockRef,
    infra::subxt_node::rpc::{Batch, NodeRpc, Subscription, Transport, method},
    pipeline::{
        metric,
        sourcing::{Error, block_hash_of, block_number, header},
    },
};
use futures::StreamExt;
use indexer_common::domain::{BlockHash, BlockNumber};
use log::{debug, warn};
use metrics::{counter, gauge};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

/// How long to wait before resubscribing after the Finalized stage first failed; the wait doubles
/// with each further failure in a row, up to the recovery timeout.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// The Finalized stage: follow the node's finalized blocks with `chainHead_v1_follow` and publish
/// the latest to `finalized`, until it has no receivers. Each reported block is unpinned at
/// once, and one header per subscription is fetched for the tip's height. The subscription is
/// renewed on `stop`, when it ends, when silent for `recovery_timeout`, and after any error: at once
/// if it was silent, or published a finalized block and then stopped, ended or yielded an error;
/// after a backoff if a call or an event failed, or it stopped, ended or yielded an error before
/// publishing.
pub(super) async fn follow_finalized<T: Transport>(
    rpc: &NodeRpc<T>,
    recovery_timeout: Duration,
    finalized: &watch::Sender<Option<BlockRef<BlockNumber>>>,
) {
    let mut failures = 0;
    while !finalized.is_closed() {
        match follow_once(rpc, recovery_timeout, finalized).await {
            Ok(true) => failures = 0,
            result => {
                let delay = RESUBSCRIBE_DELAY
                    .saturating_mul(2u32.saturating_pow(failures))
                    .min(recovery_timeout);
                if let Err(error) = result {
                    warn!(error:%, delay:?; "following finalized blocks failed, resubscribing");
                }
                sleep(delay).await;
                failures += 1;
            }
        }
    }
}

/// Follow finalized blocks with one subscription, until it should be renewed or `finalized` has no
/// receivers. Returns whether to renew it at once: it published a finalized block, or it already
/// waited `recovery_timeout`.
async fn follow_once<T: Transport>(
    rpc: &NodeRpc<T>,
    recovery_timeout: Duration,
    finalized: &watch::Sender<Option<BlockRef<BlockNumber>>>,
) -> Result<bool, Error> {
    let Subscription {
        id,
        mut notifications,
    } = rpc
        .subscribe(
            method::CHAIN_HEAD_FOLLOW,
            vec![false.into()],
            method::CHAIN_HEAD_UNFOLLOW,
        )
        .await?;
    counter!(metric::FOLLOW_SUBSCRIPTION_COUNT).increment(1);
    let mut tip = None;

    while !finalized.is_closed() {
        let event = match timeout(recovery_timeout, notifications.next()).await {
            Ok(Some(Ok(event))) => event,
            Ok(Some(Err(error))) => {
                warn!(error:%; "chainHead_v1_follow failed, resubscribing");
                return Ok(tip.is_some());
            }
            Ok(None) => {
                warn!("chainHead_v1_follow ended, resubscribing");
                return Ok(tip.is_some());
            }
            Err(_) => {
                warn!(recovery_timeout:?; "no chainHead_v1_follow event, resubscribing");
                return Ok(true);
            }
        };

        use FollowEvent::*;
        match serde_json::from_value(event).map_err(Error::FollowEvent)? {
            Initialized {
                finalized_block_hashes,
            } => {
                let hashes = block_hashes(finalized_block_hashes)?;
                unpin(rpc, &id, &hashes).await;

                if let Some(&hash) = hashes.last() {
                    // The event carries hashes only. The tip's height comes from its header, and
                    // later events count on from it.
                    let height = block_number(header(rpc, hash).await?.number)?;
                    let finalized_tip = finalized_window(&hashes, height)?;
                    tip = Some(finalized_tip);
                    publish(finalized, finalized_tip);
                }
            }
            NewBlock { block_hash } => unpin(rpc, &id, &[block_hash_of(block_hash)?]).await,
            Finalized {
                finalized_block_hashes,
            } => {
                let hashes = block_hashes(finalized_block_hashes)?;
                if let (Some(BlockRef { height, .. }), false) = (tip, hashes.is_empty()) {
                    let height = BlockNumber::try_from(hashes.len())
                        .ok()
                        .and_then(|count| height.checked_add(count))
                        .ok_or(Error::FinalizedHashes {
                            height,
                            count: hashes.len(),
                        })?;
                    let finalized_tip = finalized_window(&hashes, height)?;
                    tip = Some(finalized_tip);
                    publish(finalized, finalized_tip);
                }
            }
            Stop => {
                warn!("chainHead_v1_follow stopped, resubscribing");
                return Ok(tip.is_some());
            }
            Other => {}
        }
    }

    Ok(tip.is_some())
}

/// The tip of a finalized window: the last of `hashes`, at `height`. Fails if there are more hashes
/// than heights up to `height`.
fn finalized_window(
    hashes: &[BlockHash],
    height: BlockNumber,
) -> Result<BlockRef<BlockNumber>, Error> {
    let hash = *hashes.last().expect("finalized hashes are not empty");
    if hashes.len() as u64 > u64::from(height) + 1 {
        return Err(Error::FinalizedHashes {
            height,
            count: hashes.len(),
        });
    }

    Ok(BlockRef { hash, height })
}

/// A `chainHead_v1_follow` event, with `withRuntime` false.
#[derive(Debug, Deserialize)]
#[serde(
    tag = "event",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum FollowEvent {
    Initialized {
        finalized_block_hashes: Vec<String>,
    },
    NewBlock {
        block_hash: String,
    },
    Finalized {
        finalized_block_hashes: Vec<String>,
    },
    Stop,
    #[serde(other)]
    Other,
}

fn publish(finalized: &watch::Sender<Option<BlockRef<BlockNumber>>>, block: BlockRef<BlockNumber>) {
    debug!(hash:% = block.hash, height = block.height; "block finalized");
    gauge!(metric::FINALIZED_HEIGHT).set(block.height as f64);
    finalized.send_replace(Some(block));
}

/// Unpin the given blocks; a failure only means the node has dropped them already.
async fn unpin<T: Transport>(rpc: &NodeRpc<T>, subscription: &Value, hashes: &[BlockHash]) {
    let batch = Batch::default().unpin(subscription.to_owned(), hashes);

    match rpc.batch(batch).await.map(|mut results| results.pop()) {
        Ok(Some(Ok(_))) => {}
        Ok(Some(Err(error))) => debug!(error:%; "cannot unpin blocks"),
        Ok(None) => {}
        Err(error) => debug!(error:%; "cannot unpin blocks"),
    }
}

fn block_hashes(hashes: Vec<String>) -> Result<Vec<BlockHash>, Error> {
    hashes.into_iter().map(block_hash_of).collect()
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::BlockRef,
        infra::subxt_node::rpc::{Call, NodeRpc, ReconnectPolicy, method, testing::FakeNode},
        pipeline::sourcing::{
            Error,
            finalized::{finalized_window, follow_finalized},
        },
    };
    use indexer_common::domain::{BlockHash, BlockNumber, ByteArray};
    use parity_scale_codec::Encode;
    use parking_lot::Mutex;
    use serde_json::{Value, json};
    use std::{num::NonZeroUsize, sync::Arc, time::Duration};
    use subxt::{
        config::{
            Hasher,
            substrate::{BlakeTwo256, Digest, SubstrateHeader},
        },
        utils::H256,
    };
    use tokio::{
        sync::watch,
        task,
        time::{Instant, sleep},
    };

    #[tokio::test(start_paused = true)]
    async fn signal() {
        let calls = Arc::new(Mutex::new(vec![]));
        let node = node(calls.clone()).with_subscriptions(vec![vec![
            json!({ "event": "initialized", "finalizedBlockHashes": [hex(1), hex(2)] }),
            json!({ "event": "newBlock", "blockHash": hex(3), "parentBlockHash": hex(2) }),
            json!({ "event": "bestBlockChanged", "bestBlockHash": hex(3) }),
            json!({ "event": "newBlock", "blockHash": hex(4), "parentBlockHash": hex(3) }),
            json!({ "event": "finalized", "finalizedBlockHashes": [hex(3), hex(4)], "prunedBlockHashes": [] }),
        ]]);
        let rpc = node_rpc(Arc::new(node));
        let (sender, mut receiver) = watch::channel(None);

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        let finalized = latest(&mut receiver, 4).await;
        task.abort();

        assert_eq!(finalized.hash, hash(4));
        assert_eq!(finalized.height, 4);

        let calls = calls.lock();
        let headers = calls
            .iter()
            .filter(|call| call.method == method::ARCHIVE_HEADER)
            .count();
        assert_eq!(headers, 1);
        let unpinned = calls
            .iter()
            .filter(|call| call.method == method::CHAIN_HEAD_UNPIN)
            .map(|call| call.params[1].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            unpinned,
            vec![json!([hex(1), hex(2)]), json!([hex(3)]), json!([hex(4)])]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn error_resubscribes() {
        // An undecodable hash, then an initialized event with more hashes than heights up to the tip.
        let calls = Arc::new(Mutex::new(vec![]));
        let node = Arc::new(node(calls).with_subscriptions(vec![
            vec![json!({ "event": "initialized", "finalizedBlockHashes": ["0xzz"] })],
            vec![
                json!({ "event": "initialized", "finalizedBlockHashes": [hex(7), hex(8), hex(1)] }),
            ],
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [hex(2)] })],
        ]));
        let rpc = node_rpc(node.clone());
        let (sender, mut receiver) = watch::channel(None);

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        let finalized = latest(&mut receiver, 2).await;
        task.abort();

        assert_eq!(finalized.hash, hash(2));
        assert_eq!(node.subscribes(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn resubscribe_backs_off() {
        // Three failing subscriptions in a row: waits of 1, 2 and 4 s before the next.
        let calls = Arc::new(Mutex::new(vec![]));
        let bad = || vec![json!({ "event": "initialized", "finalizedBlockHashes": ["0xzz"] })];
        let node = node(calls).with_subscriptions(vec![
            bad(),
            bad(),
            bad(),
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [hex(2)] })],
        ]);
        let rpc = node_rpc(Arc::new(node));
        let (sender, mut receiver) = watch::channel(None);
        let started = Instant::now();

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        latest(&mut receiver, 2).await;
        task.abort();

        assert_eq!(started.elapsed(), Duration::from_secs(7));
    }

    #[tokio::test(start_paused = true)]
    async fn tip_header_of_another_block_is_an_error() {
        // The tip's header is block 0's, not the block's: an error, so the next subscription
        // follows after a 1 s backoff, where a published tip would keep the subscription until
        // it is silent for the 5 s recovery timeout.
        let calls = Arc::new(Mutex::new(vec![]));
        let other_block = const_hex::encode_prefixed([9; 32]);
        let node = node(calls).with_subscriptions(vec![
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [other_block] })],
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [hex(2)] })],
        ]);
        let rpc = node_rpc(Arc::new(node));
        let (sender, mut receiver) = watch::channel(None);
        let started = Instant::now();

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        latest(&mut receiver, 2).await;
        task.abort();

        assert_eq!(started.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn skipped_update() {
        let calls = Arc::new(Mutex::new(vec![]));
        let node = node(calls).with_subscriptions(vec![vec![
            json!({ "event": "initialized", "finalizedBlockHashes": [hex(1)] }),
            json!({ "event": "finalized", "finalizedBlockHashes": [hex(2), hex(3)], "prunedBlockHashes": [] }),
            json!({ "event": "finalized", "finalizedBlockHashes": [hex(4)], "prunedBlockHashes": [] }),
        ]]);
        let rpc = node_rpc(Arc::new(node));
        let (sender, mut receiver) = watch::channel(None);

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        let finalized = latest(&mut receiver, 4).await;
        task.abort();

        // The receiver may miss the update to 3: it sees the newest tip.
        assert_eq!(finalized.hash, hash(4));
        assert_eq!(finalized.height, 4);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_resubscribes() {
        let calls = Arc::new(Mutex::new(vec![]));
        let node = Arc::new(node(calls).with_subscriptions(vec![
            vec![
                json!({ "event": "initialized", "finalizedBlockHashes": [hex(1)] }),
                json!({ "event": "stop" }),
            ],
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [hex(2)] })],
        ]));
        let rpc = node_rpc(node.clone());
        let (sender, mut receiver) = watch::channel(None);

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        latest(&mut receiver, 2).await;
        task.abort();

        assert_eq!(node.subscribes(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_before_a_block_backs_off() {
        // Two subscriptions stopped before publishing anything: waits of 1 and 2 s before the next.
        let calls = Arc::new(Mutex::new(vec![]));
        let node = node(calls).with_subscriptions(vec![
            vec![json!({ "event": "stop" })],
            vec![json!({ "event": "stop" })],
            vec![json!({ "event": "initialized", "finalizedBlockHashes": [hex(2)] })],
        ]);
        let rpc = node_rpc(Arc::new(node));
        let (sender, mut receiver) = watch::channel(None);
        let started = Instant::now();

        let task =
            task::spawn(
                async move { follow_finalized(&rpc, Duration::from_secs(5), &sender).await },
            );
        latest(&mut receiver, 2).await;
        task.abort();

        assert_eq!(started.elapsed(), Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog() {
        let calls = Arc::new(Mutex::new(vec![]));
        let new_blocks = (10..20)
            .map(|n| json!({ "event": "newBlock", "blockHash": hex(n), "parentBlockHash": hex(n - 1) }))
            .collect::<Vec<_>>();
        let node = Arc::new(
            node(calls)
                .with_notification_interval(Duration::from_millis(20))
                .with_subscriptions(vec![new_blocks]),
        );
        let rpc = node_rpc(node.clone());
        let (sender, _receiver) = watch::channel(None);

        let task = task::spawn(async move {
            follow_finalized(&rpc, Duration::from_millis(150), &sender).await
        });

        // Ten `newBlock` events 20 ms apart keep the subscription alive past the timeout, even
        // though no block is finalized.
        sleep(Duration::from_millis(300)).await;
        assert_eq!(node.subscribes(), 1);

        // Silence for the timeout renews it exactly once.
        sleep(Duration::from_millis(125)).await;
        assert_eq!(node.subscribes(), 2);

        task.abort();
    }

    #[test]
    fn finalized_window_fits_its_heights() {
        let tip = finalized_window(&[hash(1), hash(2)], 1).expect("two hashes fit heights 0 and 1");
        assert_eq!((tip.hash, tip.height), (hash(2), 1));

        let error =
            finalized_window(&[hash(1), hash(2)], 0).expect_err("two hashes above height 0");
        assert!(matches!(
            error,
            Error::FinalizedHashes {
                height: 0,
                count: 2
            }
        ));
    }

    /// The hash of block `n`: that of its header.
    fn hash(n: u8) -> BlockHash {
        ByteArray(BlakeTwo256.hash(&header(n)).0)
    }

    /// The header of block `n`, at height `n`.
    fn header(n: u8) -> Vec<u8> {
        SubstrateHeader::<H256> {
            parent_hash: H256::zero(),
            number: n.into(),
            state_root: H256::zero(),
            extrinsics_root: H256::zero(),
            digest: Digest::default(),
        }
        .encode()
    }

    fn hex(n: u8) -> String {
        const_hex::encode_prefixed(hash(n))
    }

    async fn latest(
        finalized: &mut watch::Receiver<Option<BlockRef<BlockNumber>>>,
        height: BlockNumber,
    ) -> BlockRef<BlockNumber> {
        let finalized = tokio::time::timeout(
            Duration::from_secs(60),
            finalized.wait_for(|finalized| {
                finalized
                    .as_ref()
                    .is_some_and(|finalized| finalized.height == height)
            }),
        )
        .await
        .expect("finalized in time")
        .expect("sender alive");

        (*finalized).expect("finalized")
    }

    /// A node answering `archive_v1_header` with block `n`'s header for its hash, and block 0's
    /// for any other hash, recording every call.
    fn node(calls: Arc<Mutex<Vec<Call>>>) -> FakeNode {
        FakeNode::new(move |call| {
            calls.lock().push(call.clone());
            match call.method {
                method::ARCHIVE_HEADER => {
                    let n = (0..=u8::MAX)
                        .find(|&n| call.params[0] == hex(n))
                        .unwrap_or(0);
                    Ok(const_hex::encode_prefixed(header(n)).into())
                }
                _ => Ok(Value::Null),
            }
        })
    }

    fn node_rpc(node: Arc<FakeNode>) -> NodeRpc<Arc<FakeNode>> {
        NodeRpc::new(
            node,
            NonZeroUsize::new(64).unwrap(),
            NonZeroUsize::new(4).unwrap(),
            ReconnectPolicy {
                max_delay: Duration::from_millis(10),
                max_attempts: 3,
            },
        )
    }
}
