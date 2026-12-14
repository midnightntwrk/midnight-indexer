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

use indexer_common::domain::{BlockNumber, id::LedgerEvent as LedgerEventId};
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
        let component = |column: &'static str| {
            let value = row.try_get::<i64, _>(column)?;
            u32::try_from(value).map_err(|error| sqlx::Error::ColumnDecode {
                index: column.to_owned(),
                source: error.into(),
            })
        };

        Ok(Self::Event {
            height: component("block_height")?,
            transaction_index: component("transaction_index")?,
            event_index: component("event_index")?,
        })
    }
}

/// Where a stream of ledger events starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEventFrom {
    /// At the event with the given identifier, or the first after it: the deprecated id path.
    Id(LedgerEventId),
    /// At the first event at or after the given position.
    Position(LedgerEventPosition),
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
