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

//! The Chunk stage: cut the heights up to the finalized tip into chunks.

use crate::{
    domain::BlockRef,
    infra::subxt_node::rpc::Transport,
    pipeline::sourcing::{Producer, next_height},
};
use indexer_common::domain::{BlockHash, BlockNumber};
use std::{num::NonZeroUsize, ops::RangeInclusive};

/// How far below the finalized tip a chunk must end, unless it ends at the tip: the blocks within
/// this distance of the tip are sourced as one chunk ending there, whatever the chunk size, and so
/// are emitted only once they link by hash to the finalized block. A chunk ending further below is
/// emitted on the node's word that its heights are finalized. 0 disables the margin.
///
/// 256 blocks: four chunks at the default chunk size, and most of a GRANDPA session, which is 300
/// slots on Midnight's networks.
const FINALITY_MARGIN: BlockNumber = 256;

/// The heights of the chunk starting at `next`: up to `max_size` of them, cut `margin` below
/// `finalized_height`, or every height up to `finalized_height` if `next` is within `margin` of
/// it; `None` if `next` is above `finalized_height`.
pub(super) fn next_chunk(
    next: BlockNumber,
    finalized_height: BlockNumber,
    max_size: NonZeroUsize,
    margin: BlockNumber,
) -> Option<RangeInclusive<BlockNumber>> {
    (next <= finalized_height).then(|| {
        let end = match finalized_height.checked_sub(margin) {
            Some(below_margin) if next <= below_margin => {
                (next + max_size.get() as BlockNumber - 1).min(below_margin)
            }
            _ => finalized_height,
        };

        next..=end
    })
}

/// A planned chunk.
pub(super) struct Planned {
    pub(super) heights: RangeInclusive<BlockNumber>,
    /// The finalized block, if the chunk ends at its height: the chunk's last block must be it.
    pub(super) anchor: Option<BlockRef<BlockNumber>>,
    pub(super) first_of_run: bool,
    /// The parent of the chunk's first block, if known.
    pub(super) parent: Option<BlockHash>,
}

impl<T: Transport> Producer<T> {
    /// The chunk from `height` once finalized. Returns nothing if the chain is not finalized up to
    /// `height` yet. Without `start`, the run begins at genesis.
    pub(super) fn plan(
        &self,
        height: BlockNumber,
        start: Option<BlockRef<BlockNumber>>,
    ) -> Option<Planned> {
        let finalized = (*self.finalized.borrow())?;
        let heights = next_chunk(
            height,
            finalized.height,
            self.config.chunk_size,
            FINALITY_MARGIN,
        )?;
        let heights = match self.end {
            // A chunk ending at the finalized block is sourced whole, even if the run ends below
            // it: the blocks up to the end are then emitted once they link to the finalized block.
            Some(end) if *heights.end() != finalized.height => {
                *heights.start()..=(*heights.end()).min(end)
            }
            _ => heights,
        };

        let anchor = (*heights.end() == finalized.height).then_some(finalized);
        let first_of_run = height == next_height(start);

        Some(Planned {
            heights,
            anchor,
            first_of_run,
            parent: start.filter(|_| first_of_run).map(|block| block.hash),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::pipeline::sourcing::chunk::next_chunk;
    use std::num::NonZeroUsize;

    #[test]
    fn above_tip() {
        assert_eq!(next_chunk(101, 100, size(10), 0), None);
        assert_eq!(next_chunk(101, 100, size(10), 256), None);
    }

    #[test]
    fn up_to_size_and_tip() {
        let tip = 10_000;
        assert_eq!(next_chunk(0, tip, size(512), 0), Some(0..=511));
        assert_eq!(
            next_chunk(tip - 10, tip, size(512), 0),
            Some(tip - 10..=tip)
        );
    }

    #[test]
    fn ends_at_the_tip_or_the_margin_below_it() {
        let (tip, margin) = (10_000, 256);
        let below_margin = tip - margin;

        // Far below the tip: up to the chunk size.
        assert_eq!(next_chunk(0, tip, size(64), margin), Some(0..=63));
        // A chunk that would end within the margin is cut where the margin begins.
        assert_eq!(
            next_chunk(below_margin - 10, tip, size(64), margin),
            Some(below_margin - 10..=below_margin)
        );
        assert_eq!(
            next_chunk(below_margin, tip, size(64), margin),
            Some(below_margin..=below_margin)
        );
        // Within the margin: every height up to the tip, beyond the chunk size.
        assert_eq!(
            next_chunk(below_margin + 1, tip, size(64), margin),
            Some(below_margin + 1..=tip)
        );
        assert_eq!(next_chunk(tip, tip, size(64), margin), Some(tip..=tip));
    }

    #[test]
    fn tip_within_the_margin_of_genesis() {
        // The whole chain is within the margin of the tip: one chunk from genesis.
        assert_eq!(next_chunk(0, 255, size(64), 256), Some(0..=255));
        // Genesis is exactly the margin below the tip.
        assert_eq!(next_chunk(0, 256, size(64), 256), Some(0..=0));
        assert_eq!(next_chunk(1, 256, size(64), 256), Some(1..=256));
    }

    fn size(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }
}
