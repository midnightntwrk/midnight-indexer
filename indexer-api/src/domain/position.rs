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

//! Positions in the chain's order of items of one kind, as the API takes and returns them.

use indexer_common::domain::{
    BlockNumber, ZswapIndex,
    id::{BlockEvent as BlockEventId, LedgerEvent as LedgerEventId, Transaction as TransactionId},
};
use sqlx::{ColumnIndex, Decode, FromRow, Row, Type};

/// A position in the order of ledger events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEventPosition {
    /// The start of the block, before its first event.
    Block { height: BlockNumber },
    /// The event `event_index` of the transaction `transaction_index` of the block, whether or
    /// not there is one.
    Event {
        height: BlockNumber,
        transaction_index: u32,
        event_index: u32,
    },
}

impl LedgerEventPosition {
    /// The block height, transaction index and event index; the start of a block is the position
    /// of its transaction 0's event 0.
    pub fn components(&self) -> (BlockNumber, u32, u32) {
        match *self {
            Self::Block { height } => (height, 0, 0),
            Self::Event {
                height,
                transaction_index,
                event_index,
            } => (height, transaction_index, event_index),
        }
    }
}

/// The position of a stored ledger event, read from the columns `block_height`,
/// `transaction_index` and `event_index`.
impl<'r, R> FromRow<'r, R> for LedgerEventPosition
where
    R: Row,
    &'static str: ColumnIndex<R>,
    i64: Decode<'r, R::Database> + Type<R::Database>,
{
    fn from_row(row: &'r R) -> Result<Self, sqlx::Error> {
        Ok(Self::Event {
            height: u32_column(row, "block_height")?,
            transaction_index: u32_column(row, "transaction_index")?,
            event_index: u32_column(row, "event_index")?,
        })
    }
}

/// The given column of the row, an integer which must fit a `u32`.
fn u32_column<'r, R>(row: &'r R, column: &'static str) -> Result<u32, sqlx::Error>
where
    R: Row,
    &'static str: ColumnIndex<R>,
    i64: Decode<'r, R::Database> + Type<R::Database>,
{
    let value = row.try_get::<i64, _>(column)?;
    u32::try_from(value).map_err(|error| sqlx::Error::ColumnDecode {
        index: column.to_owned(),
        source: error.into(),
    })
}

/// Where a stream of ledger events starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEventFrom {
    /// At the event with the given identifier, or the first after it: the deprecated id path.
    Id(LedgerEventId),
    /// At the first event at or after the given position.
    Position(LedgerEventPosition),
}

/// A position in the order of transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionPosition {
    /// The start of the block, before its first transaction.
    Block { height: BlockNumber },
    /// The transaction `transaction_index` of the block, whether or not there is one.
    Transaction {
        height: BlockNumber,
        transaction_index: u32,
    },
}

impl TransactionPosition {
    /// The block height and transaction index; the start of a block is the position of its
    /// transaction 0.
    pub fn components(&self) -> (BlockNumber, u32) {
        match *self {
            Self::Block { height } => (height, 0),
            Self::Transaction {
                height,
                transaction_index,
            } => (height, transaction_index),
        }
    }
}

/// The position of a stored transaction, read from the columns `block_height` and
/// `transaction_index`.
impl<'r, R> FromRow<'r, R> for TransactionPosition
where
    R: Row,
    &'static str: ColumnIndex<R>,
    i64: Decode<'r, R::Database> + Type<R::Database>,
{
    fn from_row(row: &'r R) -> Result<Self, sqlx::Error> {
        Ok(Self::Transaction {
            height: u32_column(row, "block_height")?,
            transaction_index: u32_column(row, "transaction_index")?,
        })
    }
}

/// Where a stream of transactions starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionFrom {
    /// At the transaction with the given identifier, or the first after it: the deprecated id
    /// path.
    Id(TransactionId),
    /// At the first transaction at or after the given position.
    Position(TransactionPosition),
}

/// A position in the order of a block's Substrate events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockEventPosition {
    /// The start of the block, before its first event.
    Block { height: BlockNumber },
    /// The event `event_index` of the block's `System.Events`, whether or not there is one.
    Event {
        height: BlockNumber,
        event_index: u32,
    },
}

impl BlockEventPosition {
    /// The block height and event index; the start of a block is the position of its event 0.
    pub fn components(&self) -> (BlockNumber, u32) {
        match *self {
            Self::Block { height } => (height, 0),
            Self::Event {
                height,
                event_index,
            } => (height, event_index),
        }
    }
}

/// Where a stream of block events starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockEventFrom {
    /// At the event with the given identifier, or the first after it.
    Id(BlockEventId),
    /// At the first event at or after the given position.
    Position(BlockEventPosition),
}

/// Where a wallet starts looking for its relevant transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalletFrom {
    /// From the transaction holding the commitment at the given deprecated zswap start index,
    /// inclusive, or from the next transaction indexed if that commitment is not indexed yet.
    StartIndex(ZswapIndex),
    /// At the first transaction at or after the given position.
    Position(TransactionPosition),
}

/// Where a stream of nullifier matches starts or resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NullifierFrom {
    /// At the first match in a transaction at or after the given position.
    Position(TransactionPosition),
    /// Right after the given match: by its transaction's identifier, then the nullifier's key.
    After {
        transaction_id: TransactionId,
        nullifier_id: u64,
    },
}

impl NullifierFrom {
    /// Where to resume once every match up to `tip` was streamed: right after the tip's last
    /// transaction, so the next read skips the transactions before it that did not match.
    /// Unchanged while a position is still beyond the tip, or after a match beyond it.
    pub fn past(self, tip: Tip) -> Self {
        let Some(tip_transaction_id) = tip.transaction_id else {
            return self;
        };
        match self {
            Self::Position(position) if position.components().0 > tip.height => self,
            Self::After { transaction_id, .. } if transaction_id > tip_transaction_id => self,
            _ => Self::After {
                transaction_id: tip_transaction_id,
                nullifier_id: i64::MAX as u64,
            },
        }
    }
}

/// The latest block: its height and the identifier of the latest transaction, if there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tip {
    pub height: BlockNumber,
    pub transaction_id: Option<TransactionId>,
}

/// The last item matching a query or stream when a page of it was read: its position, returned as
/// `last`, and the deprecated `maxId`, the highest identifier of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Last<P> {
    pub position: P,
    pub max_id: u64,
}

/// A page of items with the last item matching its query or stream, which comes with any items.
pub type Page<T, P> = (Vec<T>, Option<Last<P>>);

/// Pair each item of a page with the page's last item; `None` if there are items but no last item,
/// which a page always has with them.
pub fn with_last<T, P>((items, last): Page<T, P>) -> Option<Vec<(T, Last<P>)>>
where
    P: Copy,
{
    match last {
        Some(last) => Some(items.into_iter().map(|item| (item, last)).collect()),
        None => items.is_empty().then(Vec::new),
    }
}

#[cfg(test)]
mod tests {
    use super::{Last, NullifierFrom, Tip, TransactionPosition, with_last};
    use indexer_common::domain::id::Transaction as TransactionId;

    /// After a read up to the tip, the stream resumes past the tip's last transaction, unless a
    /// position is still beyond the tip or a match beyond it was streamed.
    #[test]
    fn nullifier_from_moves_past_the_tip() {
        let tip = Tip {
            height: 5,
            transaction_id: Some(TransactionId::nth(9)),
        };
        let past_tip = NullifierFrom::After {
            transaction_id: TransactionId::nth(9),
            nullifier_id: i64::MAX as u64,
        };

        let at = |height| NullifierFrom::Position(TransactionPosition::Block { height });
        assert_eq!(at(5).past(tip), past_tip);
        assert_eq!(at(6).past(tip), at(6), "position beyond the tip");

        let after = |transaction_id| NullifierFrom::After {
            transaction_id: TransactionId::nth(transaction_id),
            nullifier_id: 3,
        };
        assert_eq!(after(4).past(tip), past_tip);
        assert_eq!(after(9).past(tip), past_tip);
        assert_eq!(after(10).past(tip), after(10), "match beyond the tip");

        let empty = Tip {
            height: 0,
            transaction_id: None,
        };
        assert_eq!(at(0).past(empty), at(0), "no transaction yet");
    }

    /// Each item of a page is paired with the page's last item; a page without a last item is
    /// valid only when it has no items.
    #[test]
    fn with_last_pairs_items_with_the_last_item() {
        let last = Last {
            position: TransactionPosition::Block { height: 7 },
            max_id: 3,
        };
        assert_eq!(
            with_last((vec!['a', 'b'], Some(last))),
            Some(vec![('a', last), ('b', last)])
        );
        assert_eq!(with_last((Vec::<char>::new(), Some(last))), Some(vec![]));
        assert_eq!(
            with_last::<_, TransactionPosition>((Vec::<char>::new(), None)),
            Some(vec![])
        );
        assert_eq!(
            with_last::<_, TransactionPosition>((vec!['a'], None)),
            None,
            "items without a last item"
        );
    }
}
