// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Domain representation of a contract event row read from `ledger_events`
//! plus the `contract_address` envelope column. Used by the `contractEvents`
//! query and subscription resolvers.

use crate::domain::LedgerEventPoint;
use indexer_common::domain::{
    ByteVec, LedgerEventAttributes, ProtocolVersion, SerializedLedgerEvent,
    id::{
        ContractAction as ContractActionId, LedgerEvent as LedgerEventId,
        Transaction as TransactionId,
    },
};
use sqlx::prelude::FromRow;

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ContractEventRow {
    pub id: LedgerEventId,

    /// Emitting contract address from `ledger_events.contract_address`.
    /// Required for contract events (grouping = 'Contract').
    pub contract_address: ByteVec,

    /// The originating transaction id, surfaced to clients for
    /// `Transaction.contractActions[*]` resolution.
    pub transaction_id: TransactionId,

    /// The contract_action_id linking the event to the specific `ContractCall`
    /// that emitted it. `None` when attribution is ambiguous (several calls in
    /// one transaction sharing contract address and entry point) and for rows
    /// indexed before the correlation landed; such events are excluded from
    /// the nested `ContractCall.contractEvents` surface but stay reachable via
    /// the top-level `contractEvents` query.
    #[sqlx(default)]
    pub contract_action_id: Option<ContractActionId>,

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

impl ContractEventRow {
    /// The point of the last event matching the query or stream, its tip.
    pub fn last(&self) -> LedgerEventPoint {
        LedgerEventPoint {
            height: self.last_block_height,
            transaction_index: self.last_transaction_index,
            event_index: self.last_event_index,
        }
    }
}
