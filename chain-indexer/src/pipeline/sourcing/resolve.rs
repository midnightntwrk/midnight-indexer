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

//! The Resolve stage: the hash of the block at each height.

use crate::{
    infra::subxt_node::rpc::{self, Batch, NodeRpc, Transport, method},
    pipeline::{
        metric::{self, Timer},
        sourcing::{Error, block_hash_of},
    },
};
use futures::future::try_join_all;
use indexer_common::domain::{BlockHash, BlockNumber};
use std::ops::RangeInclusive;

/// The Resolve stage: the hash of the finalized block at each height. A height at which the node
/// reports no block, or several, fails, as does a height the node has not finalized.
pub async fn resolve<T: Transport>(
    rpc: &NodeRpc<T>,
    heights: RangeInclusive<BlockNumber>,
) -> Result<Vec<BlockHash>, Error> {
    let _timer = Timer::start(metric::RESOLVE_DURATION);
    // Each request carries the node's finalized height besides its heights.
    let per_request = (rpc.batch_size().get() - 1).max(1);
    let (start, end) = heights.into_inner();
    let requests = (start..=end)
        .step_by(per_request)
        .map(|from| from..=end.min(from + per_request as BlockNumber - 1))
        .map(|heights| resolve_finalized_hashes(rpc, heights));
    let hashes = try_join_all(requests).await?;

    Ok(hashes.into_iter().flatten().collect())
}

/// The hashes at the given heights, asked with the node's finalized height so that the answers are
/// checked against the finality of the node that gave them. Both go in one request, except at a
/// batch size of 1.
async fn resolve_finalized_hashes<T: Transport>(
    rpc: &NodeRpc<T>,
    heights: RangeInclusive<BlockNumber>,
) -> Result<Vec<BlockHash>, Error> {
    use Error::{FinalityLagged, Unresolved};
    let height = *heights.end();
    let batch = heights
        .clone()
        .fold(Batch::default().finalized_height(), Batch::hash_by_height);
    let mut results = rpc.batch(batch).await?.into_iter();

    let finalized = results.next().expect("one result per call");
    let finalized = finalized.map_err(|source| rpc::Error::Call {
        method: method::ARCHIVE_FINALIZED_HEIGHT,
        source,
    })?;
    let finalized =
        serde_json::from_value::<BlockNumber>(finalized).map_err(|source| rpc::Error::Decode {
            method: method::ARCHIVE_FINALIZED_HEIGHT,
            source,
        })?;
    if finalized < height {
        return Err(FinalityLagged { height, finalized });
    }

    results
        .zip(heights)
        .map(|(hashes, height)| {
            let hashes = hashes.map_err(|source| rpc::Error::Call {
                method: method::ARCHIVE_HASH_BY_HEIGHT,
                source,
            })?;
            let hashes = serde_json::from_value::<Vec<String>>(hashes)
                .map_err(|source| rpc::Error::Decode {
                    method: method::ARCHIVE_HASH_BY_HEIGHT,
                    source,
                })?
                .into_iter()
                .map(block_hash_of)
                .collect::<Result<Vec<_>, _>>()?;

            // Per the archive_v1_hashByHeight spec, a finalized height has exactly one block.
            match *hashes {
                [hash] => Ok(hash),
                _ => Err(Unresolved { hashes, height }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{
        infra::subxt_node::rpc::method,
        pipeline::sourcing::{
            Error::*,
            resolve,
            tests::chain::{Chain, hashes, node_rpc},
        },
    };
    use parking_lot::Mutex;
    use std::{sync::Arc, time::Duration};

    #[tokio::test(start_paused = true)]
    async fn one_block_per_height_resolves() {
        let (_, node) = Chain::default().node();
        let rpc = node_rpc(Arc::new(node), 64, 4);

        let resolved = resolve(&rpc, 999_998..=999_999)
            .await
            .expect("hashes resolve");

        assert_eq!(resolved, hashes(999_998..=999_999));
    }

    #[tokio::test(start_paused = true)]
    async fn height_without_one_block_is_unresolved() {
        // The node reports no block at 1_000_000 and two at 1_000_001.
        let (_, node) = Chain::default().node();
        let rpc = node_rpc(Arc::new(node), 64, 4);

        for (unresolved, count) in [(1_000_000, 0), (1_000_001, 2)] {
            let error = resolve(&rpc, unresolved..=unresolved)
                .await
                .expect_err("a height without one block fails");

            assert!(
                matches!(&error, Unresolved { hashes, height }
                    if hashes.len() == count && *height == unresolved),
                "{error:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn each_request_leads_with_the_finalized_height() {
        // At a batch size of 4, eleven heights go in four requests of up to three.
        let requests = Arc::new(Mutex::new(vec![]));
        let (_, node) = Chain::default().node();
        let node = node.with_delay_for({
            let requests = requests.clone();
            move |calls| {
                requests
                    .lock()
                    .push(calls.iter().map(|call| call.method).collect::<Vec<_>>());
                Duration::ZERO
            }
        });
        let rpc = node_rpc(Arc::new(node), 4, 4);

        let resolved = resolve(&rpc, 100..=110).await.expect("hashes resolve");

        assert_eq!(resolved, hashes(100..=110));
        let requests = requests.lock();
        let mut sizes = requests.iter().map(Vec::len).collect::<Vec<_>>();
        sizes.sort();
        assert_eq!(sizes, vec![3, 4, 4, 4]);
        assert!(
            requests
                .iter()
                .all(|calls| calls[0] == method::ARCHIVE_FINALIZED_HEIGHT),
            "{requests:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn height_beyond_the_nodes_finality_fails() {
        // The node has finalized up to 105 only.
        let (_, node) = Chain {
            finalized: Some(105),
            ..Default::default()
        }
        .node();
        let rpc = node_rpc(Arc::new(node), 64, 4);

        assert_eq!(
            resolve(&rpc, 100..=105)
                .await
                .expect("finalized heights resolve"),
            hashes(100..=105)
        );
        let error = resolve(&rpc, 100..=106)
            .await
            .expect_err("a height beyond the node's finality fails");
        assert!(
            matches!(
                error,
                FinalityLagged {
                    height: 106,
                    finalized: 105
                }
            ),
            "{error:?}"
        );
    }
}
