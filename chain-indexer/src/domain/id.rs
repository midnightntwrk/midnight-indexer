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

//! Identifiers derived from chain state.
//!
//! An identifier of a kind counts the items of that kind the chain emitted since genesis, not the
//! ones the indexer stores: transactions, contract actions (applied or not), Substrate events of
//! the block and ledger events (of every variant). An item's identifier is the end of its kind
//! before its block plus its chain index, so the same chain always gives the same identifiers,
//! whatever is stored, and every identifier is known before anything is written.

use crate::domain;
use derive_more::derive::Deref;
use indexer_common::domain::{
    Index, SerializedLedgerStateKey,
    bridge::BridgeEvent,
    id::{
        Block as BlockId, BlockEvent as BlockEventId, ContractAction as ContractActionId,
        LedgerEvent as LedgerEventId, Transaction as TransactionId,
    },
};

/// Per kind, the identifier of the next item the chain emits, which is the number it has emitted so
/// far.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    /// The identifier of the next transaction.
    pub(crate) transaction: TransactionId,
    /// The identifier of the next contract action, counting those not applied.
    pub(crate) contract_action: ContractActionId,
    /// The identifier of the next Substrate event, counting those not stored.
    pub(crate) block_event: BlockEventId,
    /// The identifier of the next ledger event, counting variants not stored.
    pub(crate) ledger_event: LedgerEventId,
}

/// A block with its identifier.
#[derive(Debug, Deref)]
pub struct Block {
    /// The block's identifier: its height.
    pub(crate) id: BlockId,
    /// The block identified.
    #[deref]
    pub(crate) block: domain::Block,
    /// The identifier of the block's Substrate event at index 0: its bridge events are identified
    /// `at` their index.
    pub(crate) event_start: BlockEventId,
    /// The identifiers the next block starts from.
    pub(crate) next: Next,
    /// The key of the ledger state after the block, as persisted.
    pub(crate) ledger_state_key: SerializedLedgerStateKey,
}

impl Block {
    /// The block's bridge events, each with its identifier.
    pub fn bridge_events(&self) -> impl Iterator<Item = (BlockEventId, &BridgeEvent)> {
        self.block
            .bridge_events
            .iter()
            .map(|(index, event)| (self.event_start.at(*index), event))
    }
}

/// A transaction with its identifier.
#[derive(Debug, Deref)]
pub struct Transaction {
    /// The transaction's identifier.
    pub(crate) id: TransactionId,
    /// Index among the block's transactions, in execution order.
    pub(crate) index: Index,
    /// The transaction identified.
    #[deref]
    pub(crate) transaction: domain::Transaction,
    /// The identifier of the transaction's contract action at index 0, emitted or not: its
    /// contract actions are identified `at` their index.
    pub(crate) contract_action_start: ContractActionId,
    /// The identifier of the transaction's ledger event at index 0, emitted or not: its ledger
    /// events are identified `at` their index.
    pub(crate) ledger_event_start: LedgerEventId,
}

/// Identify the given block and its transactions, starting from the identifiers the block before
/// left next; the block carries the key of the ledger state persisted after it.
pub fn assign(
    next: Next,
    block: domain::Block,
    transactions: Vec<domain::Transaction>,
    ledger_state_key: SerializedLedgerStateKey,
) -> (Block, Vec<Transaction>) {
    let capacity = transactions.len();
    let (transactions, next) = transactions.into_iter().enumerate().fold(
        (Vec::with_capacity(capacity), next),
        |(mut transactions, next), (index, transaction)| {
            use domain::Transaction::*;
            let (contract_action_count, ledger_event_count) = match &transaction {
                Regular(transaction) => (
                    transaction.contract_action_count,
                    transaction.ledger_event_count,
                ),
                System(transaction) => (0, transaction.ledger_event_count),
            };
            transactions.push(Transaction {
                id: next.transaction,
                index: index as Index,
                transaction,
                contract_action_start: next.contract_action,
                ledger_event_start: next.ledger_event,
            });
            let next = Next {
                transaction: next.transaction.next(),
                contract_action: next.contract_action.at(contract_action_count),
                ledger_event: next.ledger_event.at(ledger_event_count),
                ..next
            };
            (transactions, next)
        },
    );

    let event_start = next.block_event;
    let next = Next {
        block_event: next.block_event.at(block.event_count),
        ..next
    };
    let block = Block {
        id: block.height.into(),
        block,
        event_start,
        next,
        ledger_state_key,
    };

    (block, transactions)
}

/// The identifier of the last regular transaction of the given ones, which wallet indexing scans
/// up to.
pub fn last_regular(transactions: &[Transaction]) -> Option<TransactionId> {
    transactions
        .iter()
        .rev()
        .find(|transaction| matches!(transaction.transaction, domain::Transaction::Regular(_)))
        .map(|transaction| transaction.id)
}

#[cfg(test)]
mod tests {
    use super::{Next, assign, last_regular};
    use crate::domain::{
        Block, ContractAction, RegularTransaction, SystemTransaction, Transaction, id, node,
    };
    use indexer_common::domain::{
        BlockNumber, ByteArray, ContractAttributes, Index, LedgerEvent, LedgerEventAttributes,
        LedgerEventGrouping, ProtocolVersion,
        bridge::BridgeEvent,
        id::{
            BlockEvent as BlockEventId, ContractAction as ContractActionId,
            LedgerEvent as LedgerEventId, Transaction as TransactionId,
        },
    };

    const NEXT: Next = Next {
        transaction: TransactionId::nth(10),
        contract_action: ContractActionId::nth(20),
        block_event: BlockEventId::nth(30),
        ledger_event: LedgerEventId::nth(40),
    };
    const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

    /// Identifiers count what the chain emitted: the next transaction's starts move past every item
    /// its transaction emitted, stored or not, so an item the indexer does not store leaves a gap
    /// instead of shifting the identifiers after it.
    #[test]
    #[allow(
        clippy::identity_op,
        reason = "each transaction's count is spelled out, including those that are 0"
    )]
    fn identifiers_count_emitted_items() {
        let transactions = vec![
            // Actions 0 and 2 of 4 applied; ledger events 1 and 3 of 5 stored.
            regular((&[0, 2], 4), (&[1, 3], 5)),
            system((&[0], 2)),
            // Failed: no actions applied out of 1, and no ledger events.
            regular((&[], 1), (&[], 0)),
            regular((&[0], 1), (&[0, 1], 2)),
        ];

        let (block, transactions) =
            assign(NEXT, block(5, 9, &[3, 7]), transactions, Default::default());

        assert_eq!(
            BlockNumber::from(block.id),
            5,
            "a block's identifier is its height"
        );
        assert_eq!(block.event_start, BlockEventId::nth(30));
        assert_eq!(
            block.bridge_events().map(|(id, _)| id).collect::<Vec<_>>(),
            [BlockEventId::nth(30 + 3), BlockEventId::nth(30 + 7)],
            "a bridge event is identified at its Substrate event index"
        );
        assert_eq!(
            block.next,
            Next {
                transaction: TransactionId::nth(10 + 4),
                contract_action: ContractActionId::nth(20 + 4 + 0 + 1 + 1),
                block_event: BlockEventId::nth(30 + 9),
                ledger_event: LedgerEventId::nth(40 + 5 + 2 + 0 + 2),
            }
        );
        assert_eq!(
            starts(&transactions),
            [
                (10, 20, 40),
                (10 + 1, 20 + 4, 40 + 5),
                (10 + 2, 20 + 4 + 0, 40 + 5 + 2),
                (10 + 3, 20 + 4 + 0 + 1, 40 + 5 + 2 + 0),
            ]
            .map(|(transaction, contract_action, ledger_event)| (
                TransactionId::nth(transaction),
                ContractActionId::nth(contract_action),
                LedgerEventId::nth(ledger_event),
            ))
        );
    }

    /// Each block starts from the next identifiers the one before left, from zero on an empty
    /// chain.
    #[test]
    fn identifiers_carry_across_blocks() {
        let blocks = [
            (block(0, 4, &[1]), vec![regular((&[0], 2), (&[0, 2], 3))]),
            (
                block(1, 2, &[]),
                vec![system((&[1], 2)), regular((&[], 0), (&[], 0))],
            ),
        ];
        let nexts = blocks
            .into_iter()
            .scan(Next::default(), |next, (block, transactions)| {
                let (block, _) = assign(*next, block, transactions, Default::default());
                *next = block.next;
                Some(block.next)
            })
            .collect::<Vec<_>>();

        let next = |transaction, contract_action, block_event, ledger_event| Next {
            transaction: TransactionId::nth(transaction),
            contract_action: ContractActionId::nth(contract_action),
            block_event: BlockEventId::nth(block_event),
            ledger_event: LedgerEventId::nth(ledger_event),
        };
        assert_eq!(nexts, [next(1, 2, 4, 3), next(1 + 2, 2, 4 + 2, 3 + 2)]);
    }

    /// A kind the block emits nothing of keeps its next identifier: an empty block keeps them all,
    /// and a block whose only transaction emits no contract actions or ledger events moves only the
    /// transaction and block event identifiers.
    #[test]
    fn kinds_without_items_keep_their_next_identifiers() {
        let (empty, transactions) = assign(NEXT, block(5, 0, &[]), vec![], Default::default());
        assert!(transactions.is_empty());
        assert_eq!(empty.next, NEXT);

        let (without_items, _) = assign(
            empty.next,
            block(6, 3, &[]),
            vec![system((&[], 0))],
            Default::default(),
        );
        assert_eq!(
            without_items.next,
            Next {
                transaction: TransactionId::nth(10 + 1),
                block_event: BlockEventId::nth(30 + 3),
                ..NEXT
            }
        );
    }

    /// The last regular transaction is the last of a block's regular ones, whatever system
    /// transactions follow it; a block without regular transactions has none.
    #[test]
    fn the_last_regular_transaction_ignores_system_ones() {
        let transactions = vec![
            regular((&[], 0), (&[], 0)),
            regular((&[], 0), (&[], 0)),
            system((&[], 0)),
        ];
        let (_, transactions) = assign(NEXT, block(5, 0, &[]), transactions, Default::default());
        assert_eq!(
            last_regular(&transactions),
            Some(TransactionId::nth(10 + 1))
        );

        let (_, transactions) = assign(
            NEXT,
            block(5, 0, &[]),
            vec![system((&[], 0))],
            Default::default(),
        );
        assert_eq!(last_regular(&transactions), None);
    }

    /// A block at the given height, its hash and its parent's derived from it, with the given
    /// number of Substrate events, bridge events at the given indices among them.
    fn block(height: BlockNumber, event_count: u32, bridge_event_indices: &[u32]) -> Block {
        // The parent of block 0 has the zero hash.
        let hash = |height: BlockNumber| {
            let mut hash = [0; 32];
            hash[28..].copy_from_slice(&height.to_be_bytes());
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
            zswap_end_index: Default::default(),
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

    /// Each transaction's identifier and the identifiers its contract actions and ledger events
    /// start from.
    fn starts(
        transactions: &[id::Transaction],
    ) -> Vec<(TransactionId, ContractActionId, LedgerEventId)> {
        transactions
            .iter()
            .map(|transaction| {
                (
                    transaction.id,
                    transaction.contract_action_start,
                    transaction.ledger_event_start,
                )
            })
            .collect()
    }
}
