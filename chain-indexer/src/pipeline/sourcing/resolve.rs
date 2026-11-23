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
use indexer_common::domain::{BlockHash, BlockNumber};
use std::ops::RangeInclusive;

/// The Resolve stage: the hash of the finalized block at each height. A height at which the node
/// reports no block, or several, fails.
pub async fn resolve<T: Transport>(
    rpc: &NodeRpc<T>,
    heights: RangeInclusive<BlockNumber>,
) -> Result<Vec<BlockHash>, Error> {
    use Error::*;
    let _timer = Timer::start(metric::RESOLVE_DURATION);
    let start = *heights.start();
    let batch = heights.fold(Batch::default(), Batch::hash_by_height);

    rpc.batch(batch)
        .await?
        .into_iter()
        .zip(start..)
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
    use crate::pipeline::sourcing::{
        Error::*,
        resolve,
        tests::chain::{Chain, hashes, node_rpc},
    };
    use std::sync::Arc;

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
}
