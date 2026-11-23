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

//! The Verify stage: check that a chunk links to the blocks before it, else re-source it from
//! parent hashes walked down, and release the blocks that are confirmed.

use crate::{
    domain::BlockRef,
    infra::subxt_node::rpc::Transport,
    pipeline::{
        metric::{self, Timer},
        sourcing::{
            Block, Chunk, Error, Producer, Progress, chunk::Planned, header, next_height,
            source::source,
        },
    },
};
use indexer_common::domain::{BlockHash, BlockNumber};
use log::warn;
use std::ops::RangeInclusive;

impl<T: Transport> Producer<T> {
    /// Verify a sourced chunk against the blocks before it, re-sourcing it if it does not link,
    /// and return the blocks now confirmed; the rest are held back in `progress`.
    pub(super) async fn verify(
        &self,
        progress: &mut Progress,
        planned: Planned,
        chunk: Chunk,
        genesis_hash: Option<BlockHash>,
        start: Option<BlockRef<BlockNumber>>,
    ) -> Result<Chunk, Error> {
        use Error::*;
        let _timer = Timer::start(metric::VERIFY_DURATION);
        let expected_parent = progress.last_hash();
        let linked = links(&chunk, &planned.spec.heights, expected_parent, genesis_hash);
        let anchored = planned
            .anchor
            .is_none_or(|anchor| chunk.last().map(Block::hash) == Some(anchor.hash));

        let chunk = if linked && anchored {
            chunk
        } else {
            // Re-source the held blocks and this chunk from hashes walked down parent links: near
            // the tip from the finalized tip, within the margin; deep from the chunk's last block,
            // which was resolved from the canonical blocks above it.
            let held_start = progress.held.first().map(Block::height);
            let heights =
                held_start.unwrap_or(*planned.spec.heights.start())..=*planned.spec.heights.end();
            // The heights follow the last block emitted, which is their parent.
            debug_assert_eq!(*heights.start(), next_height(progress.emitted));
            let from = if planned.spec.near {
                self.finalized
                    .borrow()
                    .as_ref()
                    .map(|finalized| finalized.tip)
                    .ok_or(FinalizedEnded)?
            } else {
                let last = chunk.last().ok_or(Unlinked(*heights.start()))?;
                BlockRef {
                    hash: last.hash(),
                    height: last.height(),
                }
            };
            // Walking down from below the last height cannot reach the chunk's heights.
            if from.height < *heights.end() {
                return Err(Unlinked(*heights.start()));
            }
            warn!(
                start = *heights.start(),
                end = *heights.end(),
                from = from.height;
                "block hashes do not link, walking parent hashes down"
            );

            progress.held.clear();
            let mut hashes = self.walk(from, *heights.start()).await?;
            // The walk passes the blocks between `from` and the chunk's heights, which are dropped.
            hashes.truncate((heights.end() - heights.start() + 1) as usize);
            let expected_parent = progress.emitted.map(|emitted| emitted.hash);
            // The walk links its blocks. Check the lowest links down too, before sourcing them.
            let linked = match expected_parent {
                Some(parent) => header(&self.rpc, hashes[0]).await?.parent_hash.0 == parent.0,
                None => Some(hashes[0]) == genesis_hash,
            };
            if !linked {
                return Err(Unlinked(*heights.start()));
            }
            let chunk = source(
                &self.rpc,
                &self.metadata,
                *heights.start(),
                &hashes,
                expected_parent,
                *heights.start() == next_height(start),
            )
            .await?;
            if !links(&chunk, &heights, expected_parent, genesis_hash) {
                return Err(Unlinked(*heights.start()));
            }
            chunk
        };

        progress.held.extend(chunk);

        let confirmed = if planned.spec.near {
            // Near blocks wait until they link to the finalized tip.
            if planned.anchor.is_some() {
                std::mem::take(&mut progress.held)
            } else {
                vec![]
            }
        } else {
            // Deep blocks wait for their child to confirm them: all but the last.
            let last = progress.held.pop();
            let confirmed = std::mem::take(&mut progress.held);
            progress.held.extend(last);
            confirmed
        };

        Ok(confirmed)
    }

    /// The hashes of a block and its ancestors down to a given height, lowest first.
    async fn walk(
        &self,
        from: BlockRef<BlockNumber>,
        to: BlockNumber,
    ) -> Result<Vec<BlockHash>, Error> {
        debug_assert!(to <= from.height);
        let mut hash = from.hash;
        let mut hashes = vec![hash];
        for _ in 0..from.height - to {
            hash = header(&self.rpc, hash).await?.parent_hash.0.into();
            hashes.push(hash);
        }
        hashes.reverse();

        Ok(hashes)
    }
}

/// Whether the chunk holds exactly the given heights, the first block has the expected parent (or
/// is the genesis block with the genesis hash), and every other block's parent is its predecessor.
fn links(
    chunk: &[Block],
    heights: &RangeInclusive<BlockNumber>,
    expected_parent: Option<BlockHash>,
    genesis_hash: Option<BlockHash>,
) -> bool {
    let expected_heights = chunk.len() == (heights.end() - heights.start() + 1) as usize
        && chunk
            .iter()
            .zip(heights.clone())
            .all(|(block, height)| block.height() == height);

    let mut previous = expected_parent;
    let linked = chunk.iter().all(|block| {
        use super::Block::*;
        let linked = match block {
            Genesis { hash, .. } => Some(*hash) == genesis_hash,
            Block { parent, .. } => Some(*parent) == previous,
        };
        previous = Some(block.hash());
        linked
    });

    expected_heights && linked
}
