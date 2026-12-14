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

// The deprecated ids (`LegacyId`) are part of this module's API, until they are removed.
#![allow(deprecated)]

use crate::{
    domain::{self, Last, LedgerEvent},
    infra::api::v4::{HexEncodable, HexEncoded, legacy_id::Legacy, position::LedgerEventPosition},
};
use async_graphql::{Interface, SimpleObject};
use indexer_common::domain::{
    BlockNumber, LedgerEventAttributes, id::LedgerEvent as LedgerEventId,
};
use thiserror::Error;

/// A zswap related ledger event.
#[derive(Debug, SimpleObject)]
pub struct ZswapLedgerEvent {
    /// The ID of this zswap ledger event.
    #[graphql(
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    )]
    id: Legacy<LedgerEventId>,
    /// The hex-encoded serialized event.
    raw: HexEncoded,
    /// The maximum ID of all zswap ledger events.
    #[graphql(deprecation = "Use `last`.")]
    max_id: Legacy<LedgerEventId>,
    /// The protocol version.
    protocol_version: u32,
    /// The height of the block of the event's transaction.
    block_height: BlockNumber,
    /// The index of the event's transaction in its block, in execution order.
    transaction_index: u32,
    /// The index of the event in its transaction's ledger events, counting the variants not
    /// indexed.
    event_index: u32,
    /// The position of the last event of this grouping: the tip of a stream of them.
    last: LedgerEventPosition,
}

impl TryFrom<(LedgerEvent, Last<domain::LedgerEventPosition>)> for ZswapLedgerEvent {
    type Error = UnexpectedLedgerEvent;

    fn try_from(
        (ledger_event, last): (LedgerEvent, Last<domain::LedgerEventPosition>),
    ) -> Result<Self, Self::Error> {
        let (block_height, transaction_index, event_index) = ledger_event.position.components();
        match ledger_event.attributes {
            LedgerEventAttributes::ZswapInput { .. } | LedgerEventAttributes::ZswapOutput => {
                Ok(Self {
                    id: Legacy(ledger_event.id),
                    raw: ledger_event.raw.hex_encode(),
                    max_id: Legacy(LedgerEventId::nth(last.max_id)),
                    protocol_version: ledger_event.protocol_version.into(),
                    block_height,
                    transaction_index,
                    event_index,
                    last: last.position.into(),
                })
            }
            other => Err(UnexpectedLedgerEvent(other)),
        }
    }
}

/// A dust related ledger event.
#[derive(Debug, Interface)]
#[allow(clippy::duplicated_attributes)]
#[graphql(
    field(
        name = "id",
        ty = "&Legacy<LedgerEventId>",
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    ),
    field(name = "raw", ty = "&HexEncoded"),
    field(
        name = "max_id",
        ty = "&Legacy<LedgerEventId>",
        deprecation = "Use `last`."
    ),
    field(name = "protocol_version", ty = "&u32"),
    field(name = "block_height", ty = "&BlockNumber"),
    field(name = "transaction_index", ty = "&u32"),
    field(name = "event_index", ty = "&u32"),
    field(name = "last", ty = "&LedgerEventPosition")
)]
pub enum DustLedgerEvent {
    // A general parameter change; possibly conveys modified dust related parameters like
    // generation rate or decay.
    ParamChange(ParamChange),
    // An initial dust UTXO.
    DustInitialUtxo(DustInitialUtxo),
    // A dtime update for a dust generation.
    DustGenerationDtimeUpdate(DustGenerationDtimeUpdate),
    // A processed dust spend.
    DustSpendProcessed(DustSpendProcessed),
}

impl TryFrom<(LedgerEvent, Last<domain::LedgerEventPosition>)> for DustLedgerEvent {
    type Error = UnexpectedLedgerEvent;

    fn try_from(
        (ledger_event, last): (LedgerEvent, Last<domain::LedgerEventPosition>),
    ) -> Result<Self, Self::Error> {
        let (block_height, transaction_index, event_index) = ledger_event.position.components();
        let id = Legacy(ledger_event.id);
        let raw = ledger_event.raw.hex_encode();
        let max_id = Legacy(LedgerEventId::nth(last.max_id));
        let protocol_version = ledger_event.protocol_version.into();
        let last = LedgerEventPosition::from(last.position);
        match ledger_event.attributes {
            LedgerEventAttributes::ParamChange => Ok(DustLedgerEvent::ParamChange(ParamChange {
                id,
                raw,
                max_id,
                protocol_version,
                block_height,
                transaction_index,
                event_index,
                last,
            })),
            LedgerEventAttributes::DustInitialUtxo { output, .. } => {
                Ok(DustLedgerEvent::DustInitialUtxo(DustInitialUtxo {
                    id,
                    raw,
                    max_id,
                    protocol_version,
                    block_height,
                    transaction_index,
                    event_index,
                    last,
                    output: DustOutput {
                        nonce: output.nonce.hex_encode(),
                    },
                }))
            }
            LedgerEventAttributes::DustGenerationDtimeUpdate { .. } => Ok(
                DustLedgerEvent::DustGenerationDtimeUpdate(DustGenerationDtimeUpdate {
                    id,
                    raw,
                    max_id,
                    protocol_version,
                    block_height,
                    transaction_index,
                    event_index,
                    last,
                }),
            ),
            LedgerEventAttributes::DustSpendProcessed { .. } => {
                Ok(DustLedgerEvent::DustSpendProcessed(DustSpendProcessed {
                    id,
                    raw,
                    max_id,
                    protocol_version,
                    block_height,
                    transaction_index,
                    event_index,
                    last,
                }))
            }
            other => Err(UnexpectedLedgerEvent(other)),
        }
    }
}

#[derive(Debug, Error)]
#[error("unexpected ledger event {0:?}")]
pub struct UnexpectedLedgerEvent(LedgerEventAttributes);

#[derive(Debug, SimpleObject)]
// A general parameter change; possibly conveys modified dust related parameters like
// generation rate or decay.
pub struct ParamChange {
    /// The ID of this dust ledger event.
    #[graphql(
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    )]
    id: Legacy<LedgerEventId>,
    /// The hex-encoded serialized event.
    raw: HexEncoded,
    /// The maximum ID of all dust ledger events.
    #[graphql(deprecation = "Use `last`.")]
    max_id: Legacy<LedgerEventId>,
    /// The protocol version.
    protocol_version: u32,
    /// The height of the block of the event's transaction.
    block_height: BlockNumber,
    /// The index of the event's transaction in its block, in execution order.
    transaction_index: u32,
    /// The index of the event in its transaction's ledger events, counting the variants not
    /// indexed.
    event_index: u32,
    /// The position of the last event of this grouping: the tip of a stream of them.
    last: LedgerEventPosition,
}

// An initial dust UTXO.
#[derive(Debug, SimpleObject)]
pub struct DustInitialUtxo {
    /// The ID of this dust ledger event.
    #[graphql(
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    )]
    id: Legacy<LedgerEventId>,
    /// The hex-encoded serialized event.
    raw: HexEncoded,
    /// The maximum ID of all dust ledger events.
    #[graphql(deprecation = "Use `last`.")]
    max_id: Legacy<LedgerEventId>,
    /// The protocol version.
    protocol_version: u32,
    /// The height of the block of the event's transaction.
    block_height: BlockNumber,
    /// The index of the event's transaction in its block, in execution order.
    transaction_index: u32,
    /// The index of the event in its transaction's ledger events, counting the variants not
    /// indexed.
    event_index: u32,
    /// The position of the last event of this grouping: the tip of a stream of them.
    last: LedgerEventPosition,
    /// The dust output.
    output: DustOutput,
}

// A dtime update for a dust generation.
#[derive(Debug, SimpleObject)]
pub struct DustGenerationDtimeUpdate {
    /// The ID of this dust ledger event.
    #[graphql(
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    )]
    id: Legacy<LedgerEventId>,
    /// The hex-encoded serialized event.
    raw: HexEncoded,
    /// The maximum ID of all dust ledger events.
    #[graphql(deprecation = "Use `last`.")]
    max_id: Legacy<LedgerEventId>,
    /// The protocol version.
    protocol_version: u32,
    /// The height of the block of the event's transaction.
    block_height: BlockNumber,
    /// The index of the event's transaction in its block, in execution order.
    transaction_index: u32,
    /// The index of the event in its transaction's ledger events, counting the variants not
    /// indexed.
    event_index: u32,
    /// The position of the last event of this grouping: the tip of a stream of them.
    last: LedgerEventPosition,
}

// A processed dust spend.
#[derive(Debug, SimpleObject)]
pub struct DustSpendProcessed {
    /// The ID of this dust ledger event.
    #[graphql(
        deprecation = "Use `blockHeight`, `transactionIndex` and `eventIndex`, the event's position."
    )]
    id: Legacy<LedgerEventId>,
    /// The hex-encoded serialized event.
    raw: HexEncoded,
    /// The maximum ID of all dust ledger events.
    #[graphql(deprecation = "Use `last`.")]
    max_id: Legacy<LedgerEventId>,
    /// The protocol version.
    protocol_version: u32,
    /// The height of the block of the event's transaction.
    block_height: BlockNumber,
    /// The index of the event's transaction in its block, in execution order.
    transaction_index: u32,
    /// The index of the event in its transaction's ledger events, counting the variants not
    /// indexed.
    event_index: u32,
    /// The position of the last event of this grouping: the tip of a stream of them.
    last: LedgerEventPosition,
}

/// A dust output.
#[derive(Debug, SimpleObject)]
pub struct DustOutput {
    /// The hex-encoded 32-byte nonce.
    nonce: HexEncoded,
}

impl From<indexer_common::domain::DustOutput> for DustOutput {
    fn from(dust_output: indexer_common::domain::DustOutput) -> Self {
        Self {
            nonce: dust_output.nonce.hex_encode(),
        }
    }
}
