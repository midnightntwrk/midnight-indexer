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

//! Keys derived from chain state.
//!
//! A key of a kind counts the items of that kind the chain emitted since genesis, not the ones the
//! indexer stores: transactions, contract actions (applied or not), Substrate events of the block
//! and ledger events (of every variant). An item's key is the end of its kind before its block plus
//! its chain index, so the same chain always gives the same keys, whatever is stored, and every key
//! is known before anything is written.

use crate::domain;
use derive_more::derive::Deref;
use indexer_common::domain::{Index, SerializedLedgerStateKey};
use std::num::TryFromIntError;

/// Defines key types, convertible to the integers they are stored as.
macro_rules! keys {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {$(
        $(#[$doc])*
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub(crate) u64);

        impl From<$name> for u64 {
            fn from(key: $name) -> Self {
                key.0
            }
        }

        impl From<$name> for i64 {
            fn from(key: $name) -> Self {
                key.0 as i64
            }
        }

        impl TryFrom<i64> for $name {
            type Error = TryFromIntError;

            fn try_from(key: i64) -> Result<Self, Self::Error> {
                u64::try_from(key).map(Self)
            }
        }
    )*};
}

/// Gives key types counting items within a block or transaction their offsets.
macro_rules! counted {
    ($($name:ident),*) => {$(
        impl $name {
            /// The key of the item `index` items after the one of this key.
            pub(crate) fn at(self, index: Index) -> Self {
                Self(self.0 + index as u64)
            }
        }
    )*};
}

keys! {
    /// A block's key: its height.
    BlockId,
    /// A transaction's key: the transactions the chain emitted before it.
    TransactionId,
    /// A contract action's key: the contract actions the chain emitted before it, applied or not.
    ContractActionId,
    /// A block event's key, under which a bridge event is stored: the Substrate events the
    /// chain emitted before it.
    BlockEventId,
    /// A ledger event's key: the ledger events the chain emitted before it, of every variant.
    LedgerEventId,
}

counted!(TransactionId, ContractActionId, BlockEventId, LedgerEventId);

impl TransactionId {
    /// The key of the transaction after the one of this key.
    pub(crate) fn next(self) -> Self {
        // Every Midnight transaction the chain emits is stored, so keys are consecutive: the next
        // is one on.
        self.at(1)
    }
}

/// Per kind, the key of the next item the chain emits, which is the number it has emitted so far.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    /// The key of the next transaction.
    pub(crate) transaction: TransactionId,
    /// The key of the next contract action, counting those not applied.
    pub(crate) contract_action: ContractActionId,
    /// The key of the next Substrate event, counting those not stored.
    pub(crate) block_event: BlockEventId,
    /// The key of the next ledger event, counting variants not stored.
    pub(crate) ledger_event: LedgerEventId,
}

/// A block with its key.
#[derive(Debug, Deref)]
pub struct Block {
    /// The block's key: its height.
    pub(crate) id: BlockId,
    /// The block keyed.
    #[deref]
    pub(crate) block: domain::Block,
    /// The key of the block's Substrate event 0: its bridge events are keyed `at` their index.
    pub(crate) event_start: BlockEventId,
    /// The keys the next block starts from.
    pub(crate) keys: Next,
    /// The key of the ledger state after the block, as persisted.
    pub(crate) ledger_state_key: SerializedLedgerStateKey,
}

/// A transaction with its key.
#[derive(Debug, Deref)]
pub struct Transaction {
    /// The transaction's key.
    pub(crate) id: TransactionId,
    /// Index among the block's transactions, in execution order.
    pub(crate) index: Index,
    /// The transaction keyed.
    #[deref]
    pub(crate) transaction: domain::Transaction,
    /// The key of the transaction's contract action 0, emitted or not: its contract actions are
    /// keyed `at` their index.
    pub(crate) contract_action_start: ContractActionId,
    /// The key of the transaction's ledger event 0, emitted or not: its ledger events are keyed
    /// `at` their index.
    pub(crate) ledger_event_start: LedgerEventId,
}

/// Key the given block and its transactions, starting from the keys the block before left next; the
/// block carries the key of the ledger state persisted after it.
pub fn assign(
    keys: Next,
    block: domain::Block,
    transactions: Vec<domain::Transaction>,
    ledger_state_key: SerializedLedgerStateKey,
) -> (Block, Vec<Transaction>) {
    let capacity = transactions.len();
    let (transactions, keys) = transactions.into_iter().enumerate().fold(
        (Vec::with_capacity(capacity), keys),
        |(mut transactions, keys), (index, transaction)| {
            use domain::Transaction::*;
            let (contract_action_count, ledger_event_count) = match &transaction {
                Regular(transaction) => (
                    transaction.contract_action_count,
                    transaction.ledger_event_count,
                ),
                System(transaction) => (0, transaction.ledger_event_count),
            };
            transactions.push(Transaction {
                id: keys.transaction,
                index: index as Index,
                transaction,
                contract_action_start: keys.contract_action,
                ledger_event_start: keys.ledger_event,
            });
            let keys = Next {
                transaction: keys.transaction.next(),
                contract_action: keys.contract_action.at(contract_action_count),
                ledger_event: keys.ledger_event.at(ledger_event_count),
                ..keys
            };
            (transactions, keys)
        },
    );

    let event_start = keys.block_event;
    let keys = Next {
        block_event: keys.block_event.at(block.event_count),
        ..keys
    };
    let block = Block {
        id: BlockId(block.height),
        block,
        event_start,
        keys,
        ledger_state_key,
    };

    (block, transactions)
}

#[cfg(test)]
mod tests {
    use super::{BlockEventId, ContractActionId, LedgerEventId, Next, TransactionId, assign};
    use crate::domain::{
        Block, ContractAction, RegularTransaction, SystemTransaction, Transaction, keys, node,
    };
    use indexer_common::domain::{
        ByteArray, ContractAttributes, Index, LedgerEvent, LedgerEventAttributes,
        LedgerEventGrouping, ProtocolVersion, bridge::BridgeEvent,
    };

    const KEYS: Next = Next {
        transaction: TransactionId(10),
        contract_action: ContractActionId(20),
        block_event: BlockEventId(30),
        ledger_event: LedgerEventId(40),
    };
    const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

    /// Keys count what the chain emitted: the next transaction's starts move past every item its
    /// transaction emitted, stored or not, so an item the indexer does not store leaves a gap
    /// instead of shifting the keys after it.
    #[test]
    #[allow(
        clippy::identity_op,
        reason = "each transaction's count is spelled out, including those that are 0"
    )]
    fn keys_count_emitted_items() {
        let transactions = vec![
            // Actions 0 and 2 of 4 applied; ledger events 1 and 3 of 5 stored.
            regular((&[0, 2], 4), (&[1, 3], 5)),
            system((&[0], 2)),
            // Failed: no actions applied out of 1, and no ledger events.
            regular((&[], 1), (&[], 0)),
            regular((&[0], 1), (&[0, 1], 2)),
        ];

        let (block, transactions) =
            assign(KEYS, block(5, 9, &[3, 7]), transactions, Default::default());

        assert_eq!(block.id.0, 5, "a block's key is its height");
        assert_eq!(block.event_start, BlockEventId(30));
        assert_eq!(
            block.keys,
            Next {
                transaction: TransactionId(10 + 4),
                contract_action: ContractActionId(20 + 4 + 0 + 1 + 1),
                block_event: BlockEventId(30 + 9),
                ledger_event: LedgerEventId(40 + 5 + 2 + 0 + 2),
            }
        );
        assert_eq!(
            starts(&transactions),
            vec![
                (10, 20, 40),
                (10 + 1, 20 + 4, 40 + 5),
                (10 + 2, 20 + 4 + 0, 40 + 5 + 2),
                (10 + 3, 20 + 4 + 0 + 1, 40 + 5 + 2 + 0),
            ]
        );
    }

    /// The same blocks, assigned again from the same next keys, get the same keys.
    #[test]
    fn keys_are_deterministic() {
        let blocks = || {
            [
                (block(0, 4, &[1]), vec![regular((&[0], 2), (&[0, 2], 3))]),
                (
                    block(1, 2, &[]),
                    vec![system((&[1], 2)), regular((&[], 0), (&[], 0))],
                ),
            ]
        };
        let run = || {
            blocks()
                .into_iter()
                .scan(Next::default(), |keys, (block, transactions)| {
                    let (block, transactions) =
                        assign(*keys, block, transactions, Default::default());
                    *keys = block.keys;
                    Some((starts(&transactions), block.event_start, block.keys))
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(run(), run());
    }

    /// A kind the block emits nothing of keeps its next key: an empty block keeps them all, and a
    /// block whose only transaction emits no contract actions or ledger events moves only the
    /// transaction and block event keys.
    #[test]
    fn kinds_without_items_keep_their_next_keys() {
        let (empty, transactions) = assign(KEYS, block(5, 0, &[]), vec![], Default::default());
        assert!(transactions.is_empty());
        assert_eq!(empty.keys, KEYS);

        let (without_items, _) = assign(
            empty.keys,
            block(6, 3, &[]),
            vec![system((&[], 0))],
            Default::default(),
        );
        assert_eq!(
            without_items.keys,
            Next {
                transaction: TransactionId(10 + 1),
                block_event: BlockEventId(30 + 3),
                ..KEYS
            }
        );
    }

    /// A block at the given height, its hash and its parent's derived from it, with the given
    /// number of Substrate events, bridge events at the given indices among them.
    fn block(height: u64, event_count: u32, bridge_event_indices: &[u32]) -> Block {
        // The parent of block 0 has the zero hash.
        let hash = |height: u64| {
            let mut hash = [0; 32];
            hash[24..].copy_from_slice(&height.to_be_bytes());
            ByteArray(hash)
        };
        Block {
            hash: hash(height + 1),
            height,
            protocol_version: PROTOCOL_VERSION,
            parent_hash: hash(height),
            author: None,
            timestamp: 0,
            event_count,
            dust_registration_events: vec![],
            bridge_events: bridge_event_indices
                .iter()
                .map(|index| {
                    let event = BridgeEvent::ReserveTransfer {
                        mc_tx_hash: ByteArray([*index as u8; 32]),
                        amount: 1,
                        midnight_tx_hash: ByteArray([*index as u8; 32]),
                    };
                    (*index, event)
                })
                .collect(),
            zswap_merkle_tree_root: Default::default(),
            ledger_parameters: Default::default(),
            zswap_end_index: 0,
            dust_commitment_end_index: 0,
            dust_generation_end_index: 0,
            dust_commitment_merkle_tree_root: Default::default(),
            dust_generation_merkle_tree_root: Default::default(),
        }
    }

    fn contract_action(index: Index) -> ContractAction {
        ContractAction {
            index,
            address: Default::default(),
            segment: 0,
            has_guaranteed_transcript: false,
            raw_entry_point: None,
            state_key: None,
            zswap_state_key: None,
            extracted_balances: vec![],
            attributes: ContractAttributes::Deploy,
        }
    }

    fn ledger_event(index: Index) -> LedgerEvent {
        LedgerEvent {
            index,
            grouping: LedgerEventGrouping::Zswap,
            raw: Default::default(),
            attributes: LedgerEventAttributes::ZswapOutput,
            contract_action_id: None,
            contract_address: None,
        }
    }

    /// A regular transaction with the stored contract actions and ledger events of the given
    /// indices, out of the given counts.
    fn regular(contract_actions: (&[u32], u32), ledger_events: (&[u32], u32)) -> Transaction {
        let mut transaction = RegularTransaction::from(node::RegularTransaction {
            hash: Default::default(),
            protocol_version: PROTOCOL_VERSION,
            raw: Default::default(),
            identifiers: vec![],
            contract_actions: vec![],
        });
        transaction.contract_actions = contract_actions
            .0
            .iter()
            .copied()
            .map(contract_action)
            .collect();
        transaction.contract_action_count = contract_actions.1;
        transaction.ledger_events = ledger_events.0.iter().copied().map(ledger_event).collect();
        transaction.ledger_event_count = ledger_events.1;
        Transaction::Regular(Box::new(transaction))
    }

    /// A system transaction with the stored ledger events of the given indices, out of the given
    /// count.
    fn system(ledger_events: (&[u32], u32)) -> Transaction {
        let mut transaction = SystemTransaction::from(node::SystemTransaction {
            hash: Default::default(),
            protocol_version: PROTOCOL_VERSION,
            raw: Default::default(),
        });
        transaction.ledger_events = ledger_events.0.iter().copied().map(ledger_event).collect();
        transaction.ledger_event_count = ledger_events.1;
        Transaction::System(transaction)
    }

    /// Each transaction's key and the keys its contract actions and ledger events start from.
    fn starts(transactions: &[keys::Transaction]) -> Vec<(u64, u64, u64)> {
        transactions
            .iter()
            .map(|transaction| {
                (
                    transaction.id.0,
                    transaction.contract_action_start.0,
                    transaction.ledger_event_start.0,
                )
            })
            .collect()
    }
}
