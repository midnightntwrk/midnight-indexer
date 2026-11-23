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
    pipeline::sourcing::{Finalized, Producer, next_height},
};
use indexer_common::domain::{BlockHash, BlockNumber};
use std::{num::NonZeroUsize, ops::RangeInclusive};

/// Distance below the finalized tip within which a chunk is *near*: it is only emitted once it links
/// to the finalized hash. Chunks further down are *deep*: anchored at their start and confirmed
/// block by block. Two GRANDPA sessions' worth of blocks (#1038).
pub(super) const FINALIZATION_SAFETY_MARGIN: BlockNumber = 400;

/// A run of heights to source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChunkSpec {
    pub(super) heights: RangeInclusive<BlockNumber>,
    /// Whether the chunk lies within [FINALIZATION_SAFETY_MARGIN] of the finalized tip.
    pub(super) near: bool,
    /// The hashes at these heights, if the [Finalized] window covers all of them.
    pub(super) hashes: Option<Vec<BlockHash>>,
}

/// The chunk starting at height `next`: up to `max_size` heights, cut at the finalized tip and at
/// the boundary between deep and near heights; `None` if `next` is above the tip.
pub(super) fn next_chunk(
    next: BlockNumber,
    finalized: &Finalized,
    max_size: NonZeroUsize,
) -> Option<ChunkSpec> {
    let tip = finalized.tip.height;
    if next > tip {
        return None;
    }

    let boundary = tip.saturating_sub(FINALIZATION_SAFETY_MARGIN);
    let near = next >= boundary;
    let end = (next + max_size.get() as BlockNumber - 1).min(tip);
    let end = if near { end } else { end.min(boundary - 1) };

    let window_start = tip + 1 - finalized.hashes.len() as BlockNumber;
    let hashes = (next >= window_start).then(|| {
        let start = (next - window_start) as usize;
        let end = (end - window_start) as usize;
        finalized.hashes[start..=end].to_vec()
    });

    Some(ChunkSpec {
        heights: next..=end,
        near,
        hashes,
    })
}

/// A planned chunk, and the finalized tip it must link to before it is emitted, if near.
pub(super) struct Planned {
    pub(super) spec: ChunkSpec,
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
        let finalized = self.finalized.borrow();
        let finalized = finalized.as_ref()?;
        let mut spec = next_chunk(height, finalized, self.config.chunk_size)?;
        if let Some(end) = self.end {
            let chunk_end = (*spec.heights.end()).min(end);
            spec.heights = *spec.heights.start()..=chunk_end;
            if let Some(hashes) = spec.hashes.as_mut() {
                hashes.truncate((chunk_end - height + 1) as usize);
            }
        }

        let anchor =
            (spec.near && *spec.heights.end() == finalized.tip.height).then_some(finalized.tip);
        let first_of_run = height == next_height(start);

        Some(Planned {
            spec,
            anchor,
            first_of_run,
            parent: start.filter(|_| first_of_run).map(|block| block.hash),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::BlockRef,
        pipeline::sourcing::{
            Finalized,
            chunk::{ChunkSpec, FINALIZATION_SAFETY_MARGIN, next_chunk},
        },
    };
    use indexer_common::domain::{BlockNumber, ByteArray};
    use std::num::NonZeroUsize;

    #[test]
    fn above_tip() {
        assert_eq!(next_chunk(101, &finalized(100, 1), size(10)), None);
    }

    #[test]
    fn up_to_size_and_tip() {
        let tip = 10_000;
        let deep = next_chunk(0, &finalized(tip, 1), size(512)).unwrap();
        assert_eq!(deep.heights, 0..=511);
        assert!(!deep.near);
        assert_eq!(deep.hashes, None);

        let last = next_chunk(tip - 10, &finalized(tip, 1), size(512)).unwrap();
        assert_eq!(last.heights, tip - 10..=tip);
        assert!(last.near);
    }

    #[test]
    fn test_cut_at_margin() {
        let tip = 10_000;
        let boundary = tip - FINALIZATION_SAFETY_MARGIN;

        let deep = next_chunk(boundary - 100, &finalized(tip, 1), size(512)).unwrap();
        assert_eq!(deep.heights, boundary - 100..=boundary - 1);
        assert!(!deep.near);

        let near = next_chunk(boundary, &finalized(tip, 1), size(512)).unwrap();
        assert_eq!(near.heights, boundary..=tip);
        assert!(near.near);
    }

    #[test]
    fn test_young_chain_is_near() {
        let chunk = next_chunk(0, &finalized(100, 1), size(512)).unwrap();
        assert_eq!(chunk.heights, 0..=100);
        assert!(chunk.near);
    }

    #[test]
    fn test_hashes_from_window() {
        // Window of 3 hashes at heights 98, 99, 100.
        let finalized = finalized(100, 3);

        assert_eq!(
            next_chunk(99, &finalized, size(512)),
            Some(ChunkSpec {
                heights: 99..=100,
                near: true,
                hashes: Some(finalized.hashes[1..=2].to_vec()),
            })
        );
        assert_eq!(next_chunk(97, &finalized, size(512)).unwrap().hashes, None);
    }

    fn finalized(tip: BlockNumber, window: u8) -> Finalized {
        Finalized {
            hashes: (0..window).map(|n| ByteArray([n; 32])).collect(),
            tip: BlockRef {
                hash: ByteArray([window.saturating_sub(1); 32]),
                height: tip,
            },
        }
    }

    fn size(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }
}
