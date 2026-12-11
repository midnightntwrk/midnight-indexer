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

use crate::domain::{Block, ContractAction, Transaction, extrinsic::EventIndex};
use indexer_common::domain::{LedgerEvent, bridge::BridgeEvent};

/// Added to every key. Keys are one-based for now, matching the ids the database assigned.
const KEY_OFFSET: u64 = 1;

/// Per kind, the number of items the chain emitted through a block: the next block's first key,
/// before [KEY_OFFSET].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Ends {
    pub transaction: u64,
    pub contract_action: u64,
    pub block_event: u64,
    pub ledger_event: u64,
}

/// A block's key: its height.
pub fn block_key(height: u64) -> u64 {
    height + KEY_OFFSET
}

/// A block's items with their keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockKeys<'a> {
    pub block: u64,
    pub transactions: Vec<TransactionKeys<'a>>,
    /// Bridge events with their Substrate event index.
    pub bridge_events: Vec<(u64, &'a (EventIndex, BridgeEvent))>,
}

/// A transaction with its key and the keys of its stored contract actions and ledger events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionKeys<'a> {
    pub key: u64,
    /// Index among the block's transactions, in execution order.
    pub index: u32,
    pub transaction: &'a Transaction,
    pub contract_actions: Vec<(u64, &'a ContractAction)>,
    pub ledger_events: Vec<(u64, &'a LedgerEvent)>,
}

/// Key the given block's items, starting from the ends through the block before, and return the
/// keys with the ends through this block.
pub fn assign<'a>(
    ends: Ends,
    block: &'a Block,
    transactions: &'a [Transaction],
) -> (BlockKeys<'a>, Ends) {
    let bridge_events = block
        .bridge_events
        .iter()
        .map(|event| (ends.block_event + event.0 as u64 + KEY_OFFSET, event))
        .collect();

    let (transactions, ends) = transactions.iter().enumerate().fold(
        (Vec::with_capacity(transactions.len()), ends),
        |(mut keyed, ends), (index, transaction)| {
            let (contract_actions, contract_action_count) = match transaction {
                Transaction::Regular(transaction) => (
                    transaction.contract_actions.as_slice(),
                    transaction.contract_action_count,
                ),
                Transaction::System(_) => (&[][..], 0),
            };
            let (ledger_events, ledger_event_count) = match transaction {
                Transaction::Regular(transaction) => {
                    (&transaction.ledger_events, transaction.ledger_event_count)
                }
                Transaction::System(transaction) => {
                    (&transaction.ledger_events, transaction.ledger_event_count)
                }
            };

            keyed.push(TransactionKeys {
                key: ends.transaction + index as u64 + KEY_OFFSET,
                index: index as u32,
                transaction,
                contract_actions: contract_actions
                    .iter()
                    .map(|action| {
                        (
                            ends.contract_action + action.index as u64 + KEY_OFFSET,
                            action,
                        )
                    })
                    .collect(),
                ledger_events: ledger_events
                    .iter()
                    .map(|event| (ends.ledger_event + event.index as u64 + KEY_OFFSET, event))
                    .collect(),
            });

            let ends = Ends {
                contract_action: ends.contract_action + contract_action_count as u64,
                ledger_event: ends.ledger_event + ledger_event_count as u64,
                ..ends
            };
            (keyed, ends)
        },
    );

    let ends = Ends {
        transaction: ends.transaction + transactions.len() as u64,
        block_event: ends.block_event + block.event_count as u64,
        ..ends
    };

    (
        BlockKeys {
            block: block_key(block.height),
            transactions,
            bridge_events,
        },
        ends,
    )
}

#[cfg(test)]
mod tests {
    use super::{Ends, KEY_OFFSET, assign};
    use crate::domain::{
        Block, ContractAction, RegularTransaction, SystemTransaction, Transaction, node,
    };
    use indexer_common::domain::{
        ByteArray, ContractAttributes, LedgerEvent, LedgerEventAttributes, LedgerEventGrouping,
        ProtocolVersion, bridge::BridgeEvent,
    };

    const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

    fn block(event_count: u32, bridge_event_indices: &[u32]) -> Block {
        Block {
            hash: ByteArray([1; 32]),
            height: 1,
            protocol_version: PROTOCOL_VERSION,
            parent_hash: ByteArray([0; 32]),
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

    fn ledger_event(index: u32) -> LedgerEvent {
        LedgerEvent {
            index,
            grouping: LedgerEventGrouping::Zswap,
            raw: Default::default(),
            attributes: LedgerEventAttributes::ZswapOutput,
            contract_action_id: None,
            contract_address: None,
        }
    }

    fn contract_action(index: u32) -> ContractAction {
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

    const ENDS: Ends = Ends {
        transaction: 10,
        contract_action: 20,
        block_event: 30,
        ledger_event: 40,
    };

    /// Keys count what the chain emitted: an item the indexer does not store, in the middle or at
    /// the end of its transaction, leaves a gap instead of shifting the keys after it.
    #[test]
    fn keys_count_emitted_items() {
        let block = block(9, &[3, 7]);
        let transactions = [
            // Actions 0 and 2 of 4 applied; ledger events 1 and 3 of 5 stored.
            regular((&[0, 2], 4), (&[1, 3], 5)),
            system((&[0], 2)),
            // Failed: no actions applied out of 1, and no ledger events.
            regular((&[], 1), (&[], 0)),
            regular((&[0], 1), (&[0, 1], 2)),
        ];

        let (keys, ends) = assign(ENDS, &block, &transactions);

        let key = |n: u64| n + KEY_OFFSET;
        let transaction_keys = keys.transactions.iter().map(|t| t.key).collect::<Vec<_>>();
        assert_eq!(transaction_keys, [key(10), key(11), key(12), key(13)]);
        let action_keys = keys
            .transactions
            .iter()
            .map(|t| {
                t.contract_actions
                    .iter()
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            action_keys,
            [vec![key(20), key(22)], vec![], vec![], vec![key(25)]]
        );
        let event_keys = keys
            .transactions
            .iter()
            .map(|t| {
                t.ledger_events
                    .iter()
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            event_keys,
            [
                vec![key(41), key(43)],
                vec![key(45)],
                vec![],
                vec![key(47), key(48)]
            ]
        );
        let bridge_keys = keys
            .bridge_events
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        assert_eq!(bridge_keys, [key(33), key(37)]);

        assert_eq!(
            ends,
            Ends {
                transaction: 14,
                contract_action: 26,
                block_event: 39,
                ledger_event: 49,
            }
        );
    }

    /// The same blocks, assigned again from the same ends, get the same keys and ends.
    #[test]
    fn keys_are_deterministic() {
        let blocks = [
            (block(4, &[1]), vec![regular((&[0], 2), (&[0, 2], 3))]),
            (
                block(2, &[]),
                vec![system((&[1], 2)), regular((&[], 0), (&[], 0))],
            ),
        ];
        let run = || {
            blocks
                .iter()
                .scan(Ends::default(), |ends, (block, transactions)| {
                    let (keys, next) = assign(*ends, block, transactions);
                    *ends = next;
                    Some((keys, next))
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(run(), run());
    }

    /// A block without items of a kind leaves that kind's end where it was.
    #[test]
    fn empty_kinds_keep_their_ends() {
        let empty = block(0, &[]);
        let (keys, ends) = assign(ENDS, &empty, &[]);
        assert!(keys.transactions.is_empty());
        assert!(keys.bridge_events.is_empty());
        assert_eq!(ends, ENDS);

        let (block, transactions) = (block(3, &[]), [system((&[], 0))]);
        let (_, ends) = assign(ENDS, &block, &transactions);
        assert_eq!(
            ends,
            Ends {
                transaction: 11,
                block_event: 33,
                ..ENDS
            }
        );
    }
}
