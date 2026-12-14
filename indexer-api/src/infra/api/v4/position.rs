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

//! Positions in chain order, as opaque strings: the format version `1`, then each component, a
//! `u32`, as 7 base32hex digits (RFC 4648, `0-9A-V`). The number of components, and so the length,
//! gives the variant. As every digit has a fixed width and the alphabet sorts like the values, the
//! strings sort in chain order, and a block's position is a prefix of the positions in it.

use crate::domain;
use async_graphql::{InputValueError, InputValueResult, Scalar, ScalarType, Value};
use indexer_common::domain::BlockNumber;
use thiserror::Error;

/// The format version, the first character of every position.
const VERSION: char = '1';
/// Base32hex digits per component: 35 bits, enough for a `u32`.
const DIGITS: usize = 7;
/// The base32hex digits, in the order of their values.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";

fn encode(components: &[u32]) -> String {
    let mut encoded = String::with_capacity(1 + components.len() * DIGITS);
    encoded.push(VERSION);
    for component in components {
        for digit in (0..DIGITS).rev() {
            let value = (*component as u64 >> (5 * digit)) & 0x1f;
            encoded.push(ALPHABET[value as usize] as char);
        }
    }
    encoded
}

fn decode(encoded: &str) -> Result<Vec<u32>, PositionError> {
    let digits = encoded
        .strip_prefix(VERSION)
        .ok_or(PositionError::Version)?;
    // No position has more than three components; checked first, so a long string costs no work.
    if digits.is_empty() || digits.len() % DIGITS != 0 || digits.len() > 3 * DIGITS {
        return Err(PositionError::Length(encoded.len()));
    }

    digits
        .as_bytes()
        .chunks(DIGITS)
        .map(|chunk| {
            let value = chunk.iter().try_fold(0u64, |value, byte| {
                let digit = ALPHABET
                    .iter()
                    .position(|a| a == byte)
                    .ok_or(PositionError::Digit(*byte as char))?;
                Ok(value << 5 | digit as u64)
            })?;
            u32::try_from(value).map_err(|_| PositionError::Range(value))
        })
        .collect()
}

/// An invalid position.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PositionError {
    #[error("unsupported position format version, expected {VERSION}")]
    Version,
    #[error("a position of {0} characters is not one this argument takes")]
    Length(usize),
    #[error("invalid position digit {0:?}, expected one of 0-9 and A-V")]
    Digit(char),
    #[error("position component {0} exceeds the maximum of {max}", max = u32::MAX)]
    Range(u64),
}

/// A position for a stream of items of one kind, encoded as its components.
trait Position: Sized {
    /// The position's string encoding.
    fn to_encoded(&self) -> String;

    /// The position with the given components; `None` for a number of components it has none for.
    fn from_components(components: &[u32]) -> Option<Self>;

    fn parse_str(encoded: &str) -> Result<Self, PositionError> {
        let components = decode(encoded)?;
        Self::from_components(&components).ok_or(PositionError::Length(encoded.len()))
    }
}

/// Implements [ScalarType] for a [Position], parsing and formatting the string encoding.
macro_rules! position_scalar {
    ($position:ty, $description:literal) => {
        #[doc = $description]
        #[Scalar(specified_by_url = "https://github.com/midnightntwrk/midnight-indexer/blob/main/docs/api/v4/positions.md")]
        impl ScalarType for $position {
            fn parse(value: Value) -> InputValueResult<Self> {
                match value {
                    Value::String(encoded) => {
                        Self::parse_str(&encoded).map_err(InputValueError::custom)
                    }
                    other => Err(InputValueError::expected_type(other)),
                }
            }

            fn to_value(&self) -> Value {
                Value::String(self.to_encoded())
            }
        }
    };
}

/// A position in the chain's order of ledger events: the start of a block, or a ledger event, by
/// its transaction's index in the block and its index in the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerEventPosition {
    Block {
        height: BlockNumber,
    },
    Event {
        height: BlockNumber,
        transaction_index: u32,
        event_index: u32,
    },
}

impl Position for LedgerEventPosition {
    fn to_encoded(&self) -> String {
        match *self {
            Self::Block { height } => encode(&[height]),
            Self::Event {
                height,
                transaction_index,
                event_index,
            } => encode(&[height, transaction_index, event_index]),
        }
    }

    fn from_components(components: &[u32]) -> Option<Self> {
        match *components {
            [height] => Some(Self::Block { height }),
            [height, transaction_index, event_index] => Some(Self::Event {
                height,
                transaction_index,
                event_index,
            }),
            _ => None,
        }
    }
}

impl From<LedgerEventPosition> for domain::LedgerEventPosition {
    fn from(position: LedgerEventPosition) -> Self {
        match position {
            LedgerEventPosition::Block { height } => Self::Block { height },
            LedgerEventPosition::Event {
                height,
                transaction_index,
                event_index,
            } => Self::Event {
                height,
                transaction_index,
                event_index,
            },
        }
    }
}

impl From<domain::LedgerEventPosition> for LedgerEventPosition {
    fn from(position: domain::LedgerEventPosition) -> Self {
        match position {
            domain::LedgerEventPosition::Block { height } => Self::Block { height },
            domain::LedgerEventPosition::Event {
                height,
                transaction_index,
                event_index,
            } => Self::Event {
                height,
                transaction_index,
                event_index,
            },
        }
    }
}

position_scalar!(
    LedgerEventPosition,
    "A position in the order of ledger events: the start of a block, or a ledger event. Opaque, but positions sort in chain order as strings."
);

/// A position in the chain's order of transactions: the start of a block, or a transaction, by its
/// index in the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionPosition {
    Block {
        height: BlockNumber,
    },
    Transaction {
        height: BlockNumber,
        transaction_index: u32,
    },
}

impl Position for TransactionPosition {
    fn to_encoded(&self) -> String {
        match *self {
            Self::Block { height } => encode(&[height]),
            Self::Transaction {
                height,
                transaction_index,
            } => encode(&[height, transaction_index]),
        }
    }

    fn from_components(components: &[u32]) -> Option<Self> {
        match *components {
            [height] => Some(Self::Block { height }),
            [height, transaction_index] => Some(Self::Transaction {
                height,
                transaction_index,
            }),
            _ => None,
        }
    }
}

impl From<TransactionPosition> for domain::TransactionPosition {
    fn from(position: TransactionPosition) -> Self {
        match position {
            TransactionPosition::Block { height } => Self::Block { height },
            TransactionPosition::Transaction {
                height,
                transaction_index,
            } => Self::Transaction {
                height,
                transaction_index,
            },
        }
    }
}

impl From<domain::TransactionPosition> for TransactionPosition {
    fn from(position: domain::TransactionPosition) -> Self {
        match position {
            domain::TransactionPosition::Block { height } => Self::Block { height },
            domain::TransactionPosition::Transaction {
                height,
                transaction_index,
            } => Self::Transaction {
                height,
                transaction_index,
            },
        }
    }
}

position_scalar!(
    TransactionPosition,
    "A position in the order of transactions: the start of a block, or a transaction. Opaque, but positions sort in chain order as strings."
);

/// A position in the chain's order of Substrate events: the start of a block, or an event, by its
/// index in the block's `System.Events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockEventPosition {
    Block {
        height: BlockNumber,
    },
    Event {
        height: BlockNumber,
        event_index: u32,
    },
}

impl Position for BlockEventPosition {
    fn to_encoded(&self) -> String {
        match *self {
            Self::Block { height } => encode(&[height]),
            Self::Event {
                height,
                event_index,
            } => encode(&[height, event_index]),
        }
    }

    fn from_components(components: &[u32]) -> Option<Self> {
        match *components {
            [height] => Some(Self::Block { height }),
            [height, event_index] => Some(Self::Event {
                height,
                event_index,
            }),
            _ => None,
        }
    }
}

impl From<BlockEventPosition> for domain::BlockEventPosition {
    fn from(position: BlockEventPosition) -> Self {
        match position {
            BlockEventPosition::Block { height } => Self::Block { height },
            BlockEventPosition::Event {
                height,
                event_index,
            } => Self::Event {
                height,
                event_index,
            },
        }
    }
}

position_scalar!(
    BlockEventPosition,
    "A position in the order of a block's Substrate events: the start of a block, or an event. Opaque, but positions sort in chain order as strings."
);

#[cfg(test)]
mod tests {
    use super::{
        BlockEventPosition, LedgerEventPosition, Position, PositionError, TransactionPosition,
        encode,
    };
    use async_graphql::{ScalarType, Value};
    use indexer_common::domain::BlockNumber;

    /// Where the scalars' encoding is specified, as their `@specifiedBy` URL.
    const SPECIFIED_BY: &str =
        "https://github.com/midnightntwrk/midnight-indexer/blob/main/docs/api/v4/positions.md";

    #[test]
    fn examples_encode_as_specified() {
        let block = LedgerEventPosition::Block { height: 3_700_000 };
        let event = LedgerEventPosition::Event {
            height: 3_700_000,
            transaction_index: 5,
            event_index: 2,
        };

        assert_eq!(block.to_value(), Value::String("1003GT90".to_owned()));
        assert_eq!(
            event.to_value(),
            Value::String("1003GT9000000050000002".to_owned())
        );
    }

    #[test]
    fn positions_round_trip() {
        let ledger_events = [
            LedgerEventPosition::Block { height: 0 },
            LedgerEventPosition::Block {
                height: BlockNumber::MAX,
            },
            LedgerEventPosition::Event {
                height: 1,
                transaction_index: 0,
                event_index: u32::MAX,
            },
        ];
        for position in ledger_events {
            assert_eq!(
                LedgerEventPosition::parse(position.to_value()).ok(),
                Some(position)
            );
        }

        let transactions = [
            TransactionPosition::Block { height: 42 },
            TransactionPosition::Transaction {
                height: 42,
                transaction_index: 25,
            },
        ];
        for position in transactions {
            assert_eq!(
                TransactionPosition::parse(position.to_value()).ok(),
                Some(position)
            );
        }

        let block_events = [
            BlockEventPosition::Block { height: 7 },
            BlockEventPosition::Event {
                height: 7,
                event_index: 300,
            },
        ];
        for position in block_events {
            assert_eq!(
                BlockEventPosition::parse(position.to_value()).ok(),
                Some(position)
            );
        }
    }

    /// As strings, positions sort in chain order: a block's start, then its items, then the next
    /// block, whatever the magnitude of the components.
    #[test]
    fn positions_sort_in_chain_order() {
        let ordered = [
            encode(&[9]),
            encode(&[9, 0, 0]),
            encode(&[9, 0, 31]),
            encode(&[9, 0, 32]),
            encode(&[9, 1, 0]),
            encode(&[9, u32::MAX, u32::MAX]),
            encode(&[10]),
            encode(&[10, 0, 0]),
            encode(&[u32::MAX]),
        ];

        assert!(
            ordered.windows(2).all(|pair| pair[0] < pair[1]),
            "{ordered:?}"
        );
    }

    #[test]
    fn invalid_positions_are_rejected() {
        let parse = LedgerEventPosition::parse_str;

        assert_eq!(parse(""), Err(PositionError::Version));
        assert_eq!(parse("2003GT90"), Err(PositionError::Version));
        assert_eq!(parse("1"), Err(PositionError::Length(1)));
        assert_eq!(parse("1003GT9"), Err(PositionError::Length(7)));
        // Longer than any position: rejected by its length, before its digits are read.
        let long = format!("1{}", "Z".repeat(4 * 7));
        assert_eq!(parse(&long), Err(PositionError::Length(29)));
        assert_eq!(parse("1003gt90"), Err(PositionError::Digit('g')));
        assert_eq!(parse("1003GW90"), Err(PositionError::Digit('W')));
        assert_eq!(parse("1ZZZZZZZ"), Err(PositionError::Digit('Z')));
        // Seven digits hold 35 bits; a component above u32::MAX is out of range.
        assert_eq!(parse("1VVVVVVV"), Err(PositionError::Range((1 << 35) - 1)));
        assert_eq!(parse("14000000"), Err(PositionError::Range(1 << 32)));
        assert!(parse("13VVVVVV").is_ok());
    }

    /// The length gives the variant, so a position of another kind is rejected.
    #[test]
    fn positions_of_another_kind_are_rejected() {
        let transaction = encode(&[1, 2]);
        let event = encode(&[1, 2, 3]);

        assert_eq!(
            LedgerEventPosition::parse_str(&transaction),
            Err(PositionError::Length(15))
        );
        assert_eq!(
            TransactionPosition::parse_str(&event),
            Err(PositionError::Length(22))
        );
        assert_eq!(
            BlockEventPosition::parse_str(&event),
            Err(PositionError::Length(22))
        );
        assert!(LedgerEventPosition::parse(Value::Number(1.into())).is_err());
    }

    #[test]
    fn scalars_are_specified_by_the_positions_document() {
        let schema = async_graphql::Schema::build(
            Query,
            async_graphql::EmptyMutation,
            async_graphql::EmptySubscription,
        )
        .finish()
        .sdl_with_options(async_graphql::SDLExportOptions::new().include_specified_by());

        for scalar in [
            "LedgerEventPosition",
            "TransactionPosition",
            "BlockEventPosition",
        ] {
            assert!(
                schema.contains(&format!(
                    "scalar {scalar} @specifiedBy(url: \"{SPECIFIED_BY}\")"
                )),
                "{scalar}: {schema}"
            );
        }
    }

    struct Query;

    #[async_graphql::Object]
    impl Query {
        async fn ledger_event(&self) -> LedgerEventPosition {
            LedgerEventPosition::Block { height: 0 }
        }

        async fn transaction(&self) -> TransactionPosition {
            TransactionPosition::Block { height: 0 }
        }

        async fn block_event(&self) -> BlockEventPosition {
            BlockEventPosition::Block { height: 0 }
        }
    }
}
