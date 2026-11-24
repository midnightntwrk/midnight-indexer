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

/// The heights of the chunk starting at `next`: up to `max_size` of them, cut at
/// `finalized_height`; `None` if `next` is above `finalized_height`.
pub(super) fn next_chunk(
    next: BlockNumber,
    finalized_height: BlockNumber,
    max_size: NonZeroUsize,
) -> Option<RangeInclusive<BlockNumber>> {
    (next <= finalized_height)
        .then(|| next..=(next + max_size.get() as BlockNumber - 1).min(finalized_height))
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
        let heights = next_chunk(height, finalized.height, self.config.chunk_size)?;
        let heights = match self.end {
            Some(end) => *heights.start()..=(*heights.end()).min(end),
            None => heights,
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
        assert_eq!(next_chunk(101, 100, size(10)), None);
    }

    #[test]
    fn up_to_size_and_tip() {
        let tip = 10_000;
        assert_eq!(next_chunk(0, tip, size(512)), Some(0..=511));
        assert_eq!(next_chunk(tip - 10, tip, size(512)), Some(tip - 10..=tip));
    }

    fn size(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }
}
