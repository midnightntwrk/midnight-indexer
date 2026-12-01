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

//! The Verify stage: check that a chunk links to the blocks before it, and release the blocks that
//! are confirmed.

use crate::pipeline::{
    metric::{self, Timer},
    sourcing::{Block, Chunk, Error, Progress, chunk::Planned},
};
use indexer_common::domain::{BlockHash, BlockNumber};
use std::ops::RangeInclusive;

/// Verify a sourced chunk against the blocks before it, and return the blocks now confirmed. A
/// block is confirmed once the next block links to it, or if it is the finalized block, so the
/// chunk's last block is held back in `progress` unless the chunk ends at the finalized block. A
/// chunk that does not link, or ends at the finalized height with another block, fails.
pub(super) fn verify(
    progress: &mut Progress,
    planned: &Planned,
    chunk: Chunk,
    genesis_hash: Option<BlockHash>,
) -> Result<Chunk, Error> {
    let _timer = Timer::start(metric::VERIFY_DURATION);
    let linked = links(&chunk, &planned.heights, progress.last_hash(), genesis_hash);
    let anchored = planned
        .anchor
        .is_none_or(|anchor| chunk.last().map(Block::hash) == Some(anchor.hash));
    if !linked || !anchored {
        // A run's first block is the finalized block at its height, and finality does not revert:
        // if it is not the stored block's child, the stored block is not on the finalized chain,
        // and no retry links it.
        let height = *planned.heights.start();
        if let (Some(stored), Some(first @ Block::Block { parent, .. })) =
            (planned.parent, chunk.first())
            && first.height() == height
            && *parent != stored
        {
            return Err(Error::NotOnFinalizedChain {
                height,
                stored,
                parent: *parent,
            });
        }
        // Otherwise, e.g. after a switch of backend or a race with finality, a retry can link it.
        return Err(Error::Unlinked(height));
    }

    let mut confirmed = progress
        .held
        .take()
        .into_iter()
        .chain(chunk)
        .collect::<Vec<_>>();
    if planned.anchor.is_none() {
        progress.held = confirmed.pop();
    }

    Ok(confirmed)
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
