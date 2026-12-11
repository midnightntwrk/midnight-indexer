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

pub mod storage;

use fastrace::trace;
use indexer_common::domain::{
    ProtocolVersion, SerializedTransaction, ViewingKey, id::Transaction as TransactionId, ledger,
};
use sqlx::prelude::FromRow;

/// Relevant data of a wallet from the perspective of the Wallet Indexer. Its cursors bound the
/// transactions scanned for it, which are consecutive.
#[derive(Debug, Clone)]
pub struct Wallet {
    pub viewing_key: ViewingKey,
    /// The first transaction wanted, if given; else the first transaction.
    pub wanted_start: Option<TransactionId>,
    /// The first transaction scanned, if any.
    pub first_indexed: Option<TransactionId>,
    /// The last transaction scanned, if any.
    pub last_indexed: Option<TransactionId>,
}

impl Wallet {
    /// The first transaction wanted, the first transaction if none was given.
    pub fn start(&self) -> TransactionId {
        self.wanted_start.unwrap_or_default()
    }

    /// Where the forward scan continues, inclusive: after the last transaction scanned, else from
    /// the first one wanted.
    pub fn scan_from(&self) -> TransactionId {
        self.last_indexed.map_or(self.start(), TransactionId::after)
    }
}

/// Relevant data of a transaction from the perspective of the Wallet Indexer.
#[derive(Debug, Clone, FromRow)]
pub struct Transaction {
    pub id: TransactionId,
    #[sqlx(try_from = "i64")]
    pub protocol_version: ProtocolVersion,
    pub raw: SerializedTransaction,
}

impl Transaction {
    /// Check the relevance of this transaction for the given wallet.
    #[trace]
    pub fn relevant(&self, wallet: &Wallet) -> Result<bool, ledger::Error> {
        let transaction =
            ledger::Transaction::deserialize(&self.raw, self.protocol_version.ledger_version())?;
        Ok(transaction.relevant(&wallet.viewing_key))
    }
}

#[cfg(test)]
mod tests {
    use crate::domain::Wallet;
    use indexer_common::domain::{ViewingKey, id::Transaction as TransactionId};

    fn wallet(wanted_start: Option<u64>, last_indexed: Option<u64>) -> Wallet {
        Wallet {
            viewing_key: ViewingKey::from([1u8; 32]),
            wanted_start: wanted_start.map(TransactionId::nth),
            first_indexed: last_indexed.map(|_| TransactionId::nth(0)),
            last_indexed: last_indexed.map(TransactionId::nth),
        }
    }

    /// A wallet scans from the first transaction wanted, else the first transaction, until it has
    /// scanned one, then from the one after the last scanned.
    #[test]
    fn scan_continues_after_the_last_transaction_scanned() {
        let cases = [
            ((None, None), 0),
            ((Some(3), None), 3),
            ((None, Some(0)), 1),
            ((Some(3), Some(7)), 8),
        ];
        for ((wanted_start, last_indexed), expected) in cases {
            assert_eq!(
                wallet(wanted_start, last_indexed).scan_from(),
                TransactionId::nth(expected),
                "wanted start {wanted_start:?}, last indexed {last_indexed:?}"
            );
        }
    }
}
