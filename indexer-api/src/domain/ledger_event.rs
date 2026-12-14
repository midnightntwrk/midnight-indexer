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

use indexer_common::domain::{
    LedgerEventAttributes, ProtocolVersion, SerializedLedgerEvent, id::LedgerEvent as LedgerEventId,
};
use sqlx::prelude::FromRow;

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct LedgerEvent {
    pub id: LedgerEventId,

    pub raw: SerializedLedgerEvent,

    #[sqlx(json)]
    pub attributes: LedgerEventAttributes,

    pub max_id: LedgerEventId,

    #[sqlx(try_from = "i64")]
    pub protocol_version: ProtocolVersion,
    /// The height of the block of the event's transaction.
    #[sqlx(try_from = "i64")]
    pub block_height: u32,
    /// The index of the event's transaction in its block.
    #[sqlx(try_from = "i64")]
    pub transaction_index: u32,
    /// The index of the event in its transaction's ledger events.
    #[sqlx(try_from = "i64")]
    pub event_index: u32,
    /// The block height of the last event matching the query or stream, its tip.
    #[sqlx(try_from = "i64")]
    pub last_block_height: u32,
    /// The transaction index of the tip.
    #[sqlx(try_from = "i64")]
    pub last_transaction_index: u32,
    /// The event index of the tip.
    #[sqlx(try_from = "i64")]
    pub last_event_index: u32,
}

impl LedgerEvent {
    /// The point of the last event matching the query or stream, its tip.
    pub fn last(&self) -> LedgerEventPoint {
        LedgerEventPoint {
            height: self.last_block_height,
            transaction_index: self.last_transaction_index,
            event_index: self.last_event_index,
        }
    }
}

/// A point in the order of ledger events: the event `event_index` of the transaction
/// `transaction_index` of the block `height`, whether or not there is one. The start of a block is
/// its point `(height, 0, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerEventPoint {
    pub height: u32,
    pub transaction_index: u32,
    pub event_index: u32,
}

/// Where a stream of ledger events starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEventStart {
    /// At the event with the given identifier, or the first after it.
    Id(LedgerEventId),
    /// At the first event at or after the given point.
    Point(LedgerEventPoint),
}
