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

use crate::{
    domain::BlockRef,
    infra::subxt_node::rpc::{self, Call, CallResult, ReconnectPolicy, method, testing::FakeNode},
    pipeline::sourcing::{
        Block, Chunk, Config, Error, Failures, Source, call_value,
        tests::chain::{Chain, bytes_of, config, follow, fork, hash, height_of, hex, start},
    },
};
use futures::{StreamExt, TryStreamExt};
use indexer_common::domain::{BlockNumber, ByteArray, ProtocolVersionError};
use parity_scale_codec::Encode;
use serde_json::{Value, json};
use std::{
    mem,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use subxt::{
    config::{
        Hasher,
        substrate::{BlakeTwo256, Digest, DigestItem, SubstrateHeader},
    },
    utils::H256,
};
use tokio::time::{Instant, sleep, timeout};

pub(crate) mod chain;

#[tokio::test(start_paused = true)]
async fn genesis_catch_up() {
    // Finalized at 10 when following starts; the tip keeps moving to 20 while catching up.
    let (_, node) = Chain::default().node();
    let node = Arc::new(
        node.with_notification_interval(Duration::from_millis(5))
            .with_subscriptions(vec![follow(10, 20)]),
    );
    let source = Source::new(node.clone(), config(4, 2));

    let blocks = run_to_end(&source, None, 20).await;

    assert!(matches!(blocks[0], Block::Genesis { .. }));
    assert_canonical(&blocks, 0..=20);
    let follows = node
        .subscribed()
        .into_iter()
        .filter(|method| *method == method::CHAIN_HEAD_FOLLOW)
        .count();
    assert_eq!(follows, 1, "no resubscription while the tip moves");
}

#[tokio::test(start_paused = true)]
async fn ordering() {
    // Chunks of lower heights answer slower, so later chunks complete first.
    let (_, node) = Chain::default().node();
    let node = node
        .with_subscriptions(vec![follow(1_000, 1_000)])
        .with_delay_for(|calls| {
            let first_height = calls
                .iter()
                .find(|call| call.method == method::ARCHIVE_HEADER)
                .map(|call| height_of(&bytes_of(&call.params[0])))
                .unwrap_or(0);
            Duration::from_millis(u64::from(160 - first_height.min(160)))
        });
    let source = Source::new(Arc::new(node), config(10, 4));

    let blocks = run_to_end(&source, start(99), 150).await;

    assert_canonical(&blocks, 100..=150);
}

#[tokio::test(start_paused = true)]
async fn wrong_block_at_a_chunks_end_is_not_emitted() {
    // The node answers height 105, the last of a chunk, with a fork block whose header still links
    // to 104. The block stays held until the next chunk exposes it, so it is never emitted: the
    // pipeline retries from 104 without yielding the error.
    let (_, node) = Chain {
        forks: vec![105],
        ..Default::default()
    }
    .node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(2, 1));

    assert_eq!(
        emitted_heights(&source, start(99)).await,
        (100..=104).collect::<Vec<_>>()
    );
}

#[tokio::test(start_paused = true)]
async fn chunks_ahead_complete_while_the_producer_waits() {
    // Nothing consumes the chunks: two fill the channel and the producer waits to emit the third.
    // The chunk sourced ahead, up to 139, completes regardless.
    let (chain, node) = Chain::default().node();
    let node = node
        .with_subscriptions(vec![follow(1_000, 1_000)])
        .with_delay(Duration::from_millis(10));
    let source = Source::new(Arc::new(node), config(10, 2));
    let (_chunks, _finalized) = source.run(start(99), None);

    sleep(Duration::from_secs(10)).await;

    let highest_header = chain
        .calls
        .lock()
        .iter()
        .filter(|call| call.method == method::ARCHIVE_HEADER)
        .map(|call| height_of(&bytes_of(&call.params[0])))
        .filter(|height| *height < 1_000)
        .max();
    assert_eq!(highest_header, Some(139));
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "node fails at 105")]
async fn panic_while_sourcing_is_raised_in_the_stream() {
    // Rather than end the stream as if the run had finished.
    let (chain, _) = Chain::default().node();
    let node = FakeNode::new({
        let chain = chain.clone();
        move |call| {
            if call.method == method::ARCHIVE_HEADER && height_of(&bytes_of(&call.params[0])) == 105
            {
                panic!("node fails at 105");
            }
            chain.respond(call)
        }
    })
    .with_subscribe({
        let chain = chain.clone();
        move |method, params| (method == method::ARCHIVE_STORAGE).then(|| chain.storage(params))
    })
    .with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    run_to_end(&source, start(99), 130).await;
}

#[tokio::test(start_paused = true)]
async fn resumed_run_takes_the_indexed_block_as_parent() {
    // Block 99 is indexed as finalized. A node's lookup by height answers with a fork block at 99,
    // which the run must not use: block 100's parent state comes from the indexed block 99.
    let (chain, node) = Chain {
        forks: vec![99],
        ..Default::default()
    }
    .node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    let blocks = run_to_end(&source, start(99), 109).await;
    assert_canonical(&blocks, 100..=109);

    // At height 99, only block 100's parent state is read: from block 99, never from the fork.
    let storage_reads = chain.storage_reads.lock();
    assert!(storage_reads.contains(&hash(99)));
    assert!(!storage_reads.contains(&fork(99)));
}

#[tokio::test(start_paused = true)]
async fn wrong_block_at_the_finalized_height_is_not_emitted() {
    // The node answers the finalized height 20 with a fork block, unlike the finalized hash from
    // chainHead_v1_follow. Every height up to it is within the finality margin, so they make one
    // chunk ending there, which never confirms: nothing is emitted.
    let (_, node) = Chain {
        forks: vec![20],
        ..Default::default()
    }
    .node();
    let node = node.with_subscriptions(vec![follow(20, 20)]);
    let source = Source::new(Arc::new(node), config(10, 1));

    assert!(emitted_heights(&source, start(9)).await.is_empty());

    // With the finalized block at 20, the same run emits every height.
    let (_, node) = Chain::default().node();
    let node = node.with_subscriptions(vec![follow(20, 20)]);
    let source = Source::new(Arc::new(node), config(10, 1));

    assert_eq!(
        emitted_heights(&source, start(9)).await,
        (10..=20).collect::<Vec<_>>()
    );
}

#[tokio::test(start_paused = true)]
async fn each_header_is_fetched_once() {
    let (chain, node) = Chain::default().node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    run_to_end(&source, start(99), 130).await;

    // One per block, and one for the follow subscription's tip height.
    assert_eq!(chain.header_calls(), 31 + 1);
}

#[tokio::test(start_paused = true)]
async fn chunk_overlap() {
    let (_, node) = Chain::default().node();
    let node = Arc::new(
        node.with_subscriptions(vec![follow(1_000, 1_000)])
            .with_delay(Duration::from_millis(10)),
    );
    let source = Source::new(node.clone(), config(10, 2));
    let (mut chunks, _finalized) = source.run(start(99), Some(200));

    chunks
        .next()
        .await
        .expect("first chunk")
        .expect("first chunk is sourced");
    let batches = node.batch_sizes().len();

    // While the consumer sleeps on the first chunk, the next chunks are sourced.
    sleep(Duration::from_millis(200)).await;
    assert!(node.batch_sizes().len() > batches);
}

#[tokio::test(start_paused = true)]
async fn unreadable_header_ends_the_stream() {
    // Block 105's header is the block's, its hash the header's, but it cannot be read: it does not
    // decode, has no protocol version, or an unsupported one. It fails the same on every retry, so
    // the error is the last item.
    let header = |logs| {
        SubstrateHeader::<H256> {
            parent_hash: H256(hash(104).0),
            number: 105,
            state_root: H256::zero(),
            extrinsics_root: H256::zero(),
            digest: Digest { logs },
        }
        .encode()
    };
    let unsupported = DigestItem::Consensus(*b"MNSV", 2_002_000u32.encode());
    // Each case's error by variant.
    let any = hash(0);
    let cases = [
        (vec![0], Error::Header(any, "".into())),
        (header(vec![]), Error::MissingProtocolVersion(any)),
        (
            header(vec![unsupported]),
            Error::ProtocolVersion(any, ProtocolVersionError::Unsupported(0)),
        ),
    ];

    for (header, expected) in cases {
        let block = ByteArray(BlakeTwo256.hash(&header).0);
        let (chain, _) = Chain::default().node();
        let node = FakeNode::new({
            let chain = chain.clone();
            move |call| match call.method {
                method::ARCHIVE_HASH_BY_HEIGHT if call.params[0] == 105 => Ok(json!([hex(block)])),
                method::ARCHIVE_HEADER if bytes_of(&call.params[0]) == block.0 => Ok(hex(&header)),
                _ => chain.respond(call),
            }
        })
        .with_subscribe({
            let chain = chain.clone();
            move |method, params| {
                (method == method::ARCHIVE_STORAGE).then(|| {
                    // Block 105's storage, under its hash.
                    let mut params = params.to_vec();
                    if bytes_of(&params[0]) == block.0 {
                        params[0] = hex(hash(105));
                    }
                    chain.storage(&params)
                })
            }
        })
        .with_subscriptions(vec![follow(1_000, 1_000)]);
        let source = Source::new(Arc::new(node), config(2, 1));
        let (chunks, _finalized) = source.run(start(99), None);

        let items = timeout(Duration::from_secs(30), chunks.collect::<Vec<_>>())
            .await
            .expect("the stream ends");

        let (last, chunks) = items.split_last().expect("items");
        assert!(
            last.as_ref()
                .is_err_and(|error| mem::discriminant(error) == mem::discriminant(&expected)),
            "{last:?}"
        );
        let heights = chunks
            .iter()
            .flat_map(|chunk| chunk.as_ref().expect("no other error"))
            .map(Block::height)
            .collect::<Vec<_>>();
        // 103 waits for its child to confirm it, in the failing chunk.
        assert_eq!(heights, (100..=102).collect::<Vec<_>>());
    }
}

#[tokio::test(start_paused = true)]
async fn run_from_a_block_off_the_finalized_chain_ends_the_stream() {
    // The stored block at 99, of a fork, is not the parent of the node's finalized block at 100.
    let (_, node) = Chain::default().node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));
    let stored = BlockRef {
        hash: fork(99),
        height: 99,
    };
    let (chunks, _finalized) = source.run(Some(stored), None);

    let items = timeout(Duration::from_secs(30), chunks.collect::<Vec<_>>())
        .await
        .expect("the stream ends");

    assert!(
        matches!(
            items.as_slice(),
            [Err(Error::NotOnFinalizedChain { height: 100, stored, .. })] if *stored == fork(99)
        ),
        "{items:?}"
    );
}

#[test]
fn permanent_errors() {
    use Error::*;
    // What the chain's data fixes fails again on a retry; what the node may answer differently
    // next time does not.
    let block = hash(1);
    let permanent = [
        Header(block, "undecodable".into()),
        MissingProtocolVersion(block),
        ProtocolVersion(block, ProtocolVersionError::Unsupported(1)),
        Decode {
            what: "events",
            hash: block,
            source: "undecodable".into(),
        },
        MissingStateKey(block),
        MissingGenesisLedgerState,
        MetadataVersion {
            hash: block,
            spec_version: 1,
            found: vec![],
        },
        BlockNumber(u64::MAX),
        BatchSize,
        NotOnFinalizedChain {
            height: 1,
            stored: block,
            parent: block,
        },
        FinalizedEnded,
    ];
    let retried = [
        Rpc(rpc::Error::Decode {
            method: method::ARCHIVE_HEADER,
            source: serde_json::from_str::<Value>("").unwrap_err(),
        }),
        FollowEvent(serde_json::from_str::<Value>("").unwrap_err()),
        Hash("0x".to_owned()),
        MissingHeader(block),
        HeaderHex(block, const_hex::FromHexError::OddLength),
        MissingBody(block),
        MissingBlock(block),
        RuntimeCall {
            function: "Metadata_metadata_versions",
            hash: block,
            error: "unavailable".to_owned(),
        },
        Storage {
            hash: block,
            error: "unavailable".to_owned(),
        },
        HeaderMismatch {
            hash: block,
            header_hash: block,
        },
        HeightMismatch {
            hash: block,
            height: 1,
            header_height: 2,
        },
        Unresolved {
            hashes: vec![],
            height: 1,
        },
        FinalityLagged {
            height: 2,
            finalized: 1,
        },
        Unlinked(1),
        FinalizedHashes {
            height: 1,
            count: 3,
        },
    ];

    for error in permanent {
        assert!(error.is_permanent(), "{error:?} is permanent");
    }
    for error in retried {
        assert!(!error.is_permanent(), "{error:?} is retried");
    }
}

#[tokio::test(start_paused = true)]
async fn test_failing_block_is_not_skipped_and_refetched() {
    // The block at height 105 cannot be built: the pipeline retries it, resuming after the last
    // block it yielded, and neither skips it nor yields the error.
    let (chain, node) = Chain {
        failing: vec![105],
        ..Default::default()
    }
    .node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(2, 1));
    let (chunks, _finalized) = source.run(start(99), None);

    let items = chunks
        .take_until(sleep(Duration::from_secs(30)))
        .collect::<Vec<_>>()
        .await;

    let heights = items
        .into_iter()
        .flat_map(|item| item.expect("no error is yielded"))
        .map(|block| block.height())
        .collect::<Vec<_>>();
    assert_eq!(heights, (100..=103).collect::<Vec<_>>());
    let failing_header = json!(format!("0x{}", const_hex::encode(hash(105).0)));
    let tries = chain
        .calls
        .lock()
        .iter()
        .filter(|call| call.method == method::ARCHIVE_HEADER && call.params[0] == failing_header)
        .count();
    assert!(tries > 2, "{tries} tries");
}

#[tokio::test(start_paused = true)]
async fn dropping_the_stream_unpolled_stops_the_pipeline() {
    // Finality keeps advancing, so a pipeline left running would keep sourcing.
    let (chain, node) = Chain::default().node();
    let node = node
        .with_notification_interval(Duration::from_millis(5))
        .with_subscriptions(vec![follow(1_000, 2_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    let (chunks, _finalized) = source.run(start(99), None);
    drop(chunks);
    sleep(Duration::from_secs(1)).await;

    let calls = chain.calls.lock().len();
    sleep(Duration::from_secs(10)).await;
    assert_eq!(
        chain.calls.lock().len(),
        calls,
        "no call after the stream is dropped"
    );
}

#[tokio::test(start_paused = true)]
async fn unresolved_height_clears_and_the_run_resumes() {
    // The node twice answers height 110 with no block, then with its block.
    let (chain, _) = Chain::default().node();
    let empty = first(2);
    let node = node_answering(chain, move |call| {
        (call.method == method::ARCHIVE_HASH_BY_HEIGHT && call.params[0] == 110 && empty())
            .then(|| Ok(json!([])))
    })
    .with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    let blocks = run_to_end(&source, start(99), 130).await;

    assert_canonical(&blocks, 100..=130);
}

#[tokio::test(start_paused = true)]
async fn failures_in_a_row_back_off() {
    // The node answers height 100 with no block four times, then with its block: the producer
    // waits 10, 20, 40 and 80 ms before the retries, doubling up to the maximum delay.
    let (chain, _) = Chain::default().node();
    let empty = first(4);
    let node = node_answering(chain, move |call| {
        (call.method == method::ARCHIVE_HASH_BY_HEIGHT && call.params[0] == 100 && empty())
            .then(|| Ok(json!([])))
    })
    .with_subscriptions(vec![follow(1_000, 1_000)]);
    let config = Config {
        reconnect_policy: ReconnectPolicy {
            max_delay: Duration::from_secs(1),
            max_attempts: 3,
        },
        ..config(10, 2)
    };
    let source = Source::new(Arc::new(node), config);
    let started = Instant::now();

    let blocks = run_to_end(&source, start(99), 110).await;

    assert_canonical(&blocks, 100..=110);
    assert_eq!(started.elapsed(), Duration::from_millis(150));
}

#[tokio::test(start_paused = true)]
async fn lagging_finality_clears_and_the_run_resumes() {
    // The node's finality lags at 104 for its first three answers, then catches up.
    let (chain, _) = Chain::default().node();
    let lagging = first(3);
    let node = node_answering(chain, move |call| {
        (call.method == method::ARCHIVE_FINALIZED_HEIGHT && lagging()).then(|| Ok(json!(104)))
    })
    .with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    let blocks = run_to_end(&source, start(99), 130).await;

    assert_canonical(&blocks, 100..=130);
}

#[tokio::test(start_paused = true)]
async fn wrong_block_answered_once_is_refetched() {
    // The node answers height 105, the last of a chunk, once with a fork block. The held block is
    // exposed by the next chunk, refetched on the retry, and the run goes on without a gap.
    let (chain, _) = Chain::default().node();
    let wrong = first(1);
    let node = node_answering(chain, move |call| {
        (call.method == method::ARCHIVE_HASH_BY_HEIGHT && call.params[0] == 105 && wrong())
            .then(|| Ok(json!([hex(fork(105))])))
    })
    .with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(2, 1));

    let blocks = run_to_end(&source, start(99), 110).await;

    assert_canonical(&blocks, 100..=110);
}

#[tokio::test(start_paused = true)]
async fn bounded_run_emits_its_last_block() {
    // The run ends at 105, below the finalized tip: its last block is emitted unconfirmed.
    let (_, node) = Chain::default().node();
    let node = node.with_subscriptions(vec![follow(1_000, 1_000)]);
    let source = Source::new(Arc::new(node), config(10, 2));

    let blocks = run_to_end(&source, start(99), 105).await;

    assert_canonical(&blocks, 100..=105);
}

#[tokio::test(start_paused = true)]
async fn bounded_run_within_the_finality_margin_links_to_the_finalized_block() {
    // The run ends at 15, within the finality margin of the finalized block at 20, so its chunk is
    // sourced up to 20. Asked for the block at height 20, the node answers with another block than
    // the finalized one, as a node behind in finality can. The chunk never confirms, and nothing
    // up to 15 is emitted.
    let (_, node) = Chain {
        forks: vec![20],
        ..Default::default()
    }
    .node();
    let node = node.with_subscriptions(vec![follow(20, 20)]);
    let source = Source::new(Arc::new(node), config(10, 1));
    let (chunks, _finalized) = source.run(start(9), Some(15));

    let chunks = chunks
        .take_until(sleep(Duration::from_secs(30)))
        .collect::<Vec<_>>()
        .await;

    assert!(chunks.is_empty(), "{chunks:?}");

    // With the finalized block at 20, the same run emits its heights, and none beyond its end.
    let (_, node) = Chain::default().node();
    let node = node.with_subscriptions(vec![follow(20, 20)]);
    let source = Source::new(Arc::new(node), config(10, 1));

    let blocks = run_to_end(&source, start(9), 15).await;

    assert_canonical(&blocks, 10..=15);
}

#[tokio::test(start_paused = true)]
async fn shutdown() {
    let (_, node) = Chain::default().node();
    let node = Arc::new(node.with_subscriptions(vec![follow(1_000, 1_000)]));
    let source = Source::new(node.clone(), config(10, 2));
    let (mut chunks, _finalized) = source.run(start(99), None);

    chunks
        .next()
        .await
        .expect("first chunk")
        .expect("first chunk is sourced");
    assert!(node.live_subscriptions() > 0);

    drop(chunks);
    sleep(Duration::from_millis(100)).await;

    assert_eq!(node.live_subscriptions(), 0);
}

#[test]
fn call_value_decodes_results() {
    let hash = ByteArray([1; 32]);

    let value = call_value(Ok(json!({ "success": true, "value": "0x0102" })), "F", hash)
        .expect("a successful call has a value");
    assert_eq!(*value, [1, 2]);

    let error = call_value(
        Ok(json!({ "success": false, "error": "trapped" })),
        "F",
        hash,
    )
    .expect_err("a failed call fails");
    assert!(matches!(error, Error::RuntimeCall { ref error, .. } if error == "trapped"));

    let error = call_value(Ok(Value::Null), "F", hash).expect_err("a missing block fails");
    assert!(matches!(error, Error::MissingBlock(missing) if missing == hash));
}

#[test]
fn failures_in_a_row_at_a_height() {
    let mut failures = Failures::default();

    assert_eq!(failures.record(105), 1);
    assert_eq!(failures.record(105), 2);
    assert_eq!(failures.record(105), 3);
    // Progress moved the failing height: counting starts over.
    assert_eq!(failures.record(107), 1);
    assert_eq!(failures.record(107), 2);
}

/// The heights and hashes of the blocks, and whether each block's parent is its predecessor.
fn assert_canonical(blocks: &[Block], expected: std::ops::RangeInclusive<BlockNumber>) {
    assert_eq!(
        blocks.iter().map(Block::height).collect::<Vec<_>>(),
        expected.clone().collect::<Vec<_>>()
    );
    assert_eq!(
        blocks.iter().map(Block::hash).collect::<Vec<_>>(),
        expected.map(hash).collect::<Vec<_>>()
    );
    for block in blocks {
        if let Block::Block { height, parent, .. } = block {
            assert_eq!(*parent, hash(height - 1));
        }
    }
}

/// The heights the pipeline emits within 30 seconds, without end; it yields no error.
async fn emitted_heights(
    source: &Source<Arc<FakeNode>>,
    start: Option<BlockRef>,
) -> Vec<BlockNumber> {
    let (chunks, _finalized) = source.run(start, None);
    chunks
        .take_until(sleep(Duration::from_secs(30)))
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flat_map(|item| item.expect("no error is yielded"))
        .map(|block| block.height())
        .collect()
}

/// True the first `n` times it is called.
fn first(n: usize) -> impl Fn() -> bool + Send + Sync + 'static {
    let left = AtomicUsize::new(n);
    move || {
        left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
            left.checked_sub(1)
        })
        .is_ok()
    }
}

/// A node answering from `chain`, except where `answer` gives a result.
fn node_answering(
    chain: Arc<Chain>,
    answer: impl Fn(&Call) -> Option<CallResult> + Send + Sync + 'static,
) -> FakeNode {
    FakeNode::new({
        let chain = chain.clone();
        move |call| answer(call).unwrap_or_else(|| chain.respond(call))
    })
    .with_subscribe(move |method, params| {
        (method == method::ARCHIVE_STORAGE).then(|| chain.storage(params))
    })
}

/// Run the pipeline to `end` and collect its blocks.
async fn run_to_end(
    source: &Source<Arc<FakeNode>>,
    start: Option<BlockRef>,
    end: BlockNumber,
) -> Chunk {
    let (chunks, _finalized) = source.run(start, Some(end));
    timeout(Duration::from_secs(10), chunks.try_concat())
        .await
        .expect("pipeline finishes in time")
        .expect("pipeline succeeds")
}
