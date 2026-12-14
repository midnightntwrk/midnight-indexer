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
}
