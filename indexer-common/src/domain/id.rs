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

//! The identifiers of chain data, derived from chain state and never assigned by the database. A
//! block's identifier is its height. Any other item's identifier is the number of items of its kind
//! the chain emitted before it, so identifiers count from zero and leave a gap for each item not
//! stored, which indexing it later fills.
//!
//! Each kind has its own type: a transaction identifier cannot be used for a ledger event. Outside
//! this crate, an identifier is made only from its height or count, by arithmetic on another
//! identifier, or by decoding.

use crate::domain::{BlockNumber, Index};
use derive_more::Display;
use serde::{Deserialize, Serialize};

/// The version of the numbering of contract action, ledger event and bridge event identifiers,
/// served to clients, which must discard identifiers stored under another version. Bump it with
/// any change that renumbers them; version 1 is the database-assigned numbering before it.
pub const VERSION: u32 = 2;

/// A block's identifier: its height.
#[derive(
    Debug,
    Display,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
)]
#[serde(transparent)]
pub struct Block(pub(crate) BlockNumber);

impl From<BlockNumber> for Block {
    fn from(height: BlockNumber) -> Self {
        Self(height)
    }
}

impl From<Block> for BlockNumber {
    fn from(id: Block) -> Self {
        id.0
    }
}

/// Defines the identifier types of the kinds the chain counts.
macro_rules! identifiers {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {$(
        $(#[$doc])*
        #[derive(
            Debug, Display, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize,
            Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub(crate) u64);

        impl $name {
            /// The identifier of the next item of this kind the chain emitted, stored or not.
            pub fn after(self) -> Self {
                Self(self.0 + 1)
            }

            /// The identifier `index` items after this one.
            pub fn at(self, index: Index) -> Self {
                Self(self.0 + index as u64)
            }

            /// The identifier `count` items after the first.
            pub const fn nth(count: u64) -> Self {
                Self(count)
            }
        }

        impl From<$name> for u64 {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    )*};
}

identifiers! {
    /// A transaction's identifier: the transactions the chain emitted before it.
    Transaction,
    /// A contract action's identifier: the contract actions the chain emitted before it, applied or
    /// not.
    ContractAction,
    /// A block event's identifier: the Substrate events the chain emitted before it.
    BlockEvent,
    /// A ledger event's identifier: the ledger events the chain emitted before it, of every
    /// variant.
    LedgerEvent,
}

impl Transaction {
    /// The identifier of the next transaction.
    pub fn next(self) -> Self {
        // Every Midnight transaction the chain emits is stored, so identifiers are consecutive: the
        // next is one on.
        self.at(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{LedgerEvent, Transaction};

    #[test]
    fn identifiers_count_on_from_an_item() {
        assert_eq!(LedgerEvent::nth(7).at(0), LedgerEvent::nth(7));
        assert_eq!(LedgerEvent::nth(7).at(3), LedgerEvent::nth(10));
        assert_eq!(Transaction::nth(7).next(), Transaction::nth(8));
        assert_eq!(LedgerEvent::nth(7).after(), LedgerEvent::nth(8));
    }
}
