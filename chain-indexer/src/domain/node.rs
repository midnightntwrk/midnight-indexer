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

use crate::domain::{
    self, BlockRef, ContractAction, DParameter, DustRegistrationEvent, TermsAndConditions,
    extrinsic::{Applied, EventIndex, Phase},
};
use indexer_common::domain::{
    BlockAuthor, BlockHash, BlockNumber, ByteVec, ProtocolVersion, SerializedTransaction,
    SerializedTransactionIdentifier, TransactionHash, bridge::BridgeEvent,
};
use std::fmt::Debug;

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub struct Block {
    pub hash: BlockHash,
    pub height: BlockNumber,
    pub protocol_version: ProtocolVersion,
    pub parent_hash: BlockHash,
    pub author: Option<BlockAuthor>,
    pub timestamp: u64,
    /// The node's end-of-block `pallet_midnight::StateKey`: the tagged arena key of its ledger.
    pub state_key: ByteVec,
    /// Transactions in execution order, each with its phase and how it was applied or why it
    /// failed.
    pub transactions: Vec<(Phase, Transaction, Result<Applied, String>)>,
    /// DUST registration events in execution order, each with its phase and event index.
    pub dust_registration_events: Vec<(Phase, EventIndex, DustRegistrationEvent)>,
    /// The number of events in `System.Events`.
    pub event_count: u32,
    /// c2m-bridge events in execution order, each with its phase and event index.
    pub bridge_events: Vec<(Phase, EventIndex, BridgeEvent)>,
    /// D-parameter in this block's state.
    pub d_parameter: Option<DParameter>,
    /// Terms and conditions in this block's state, if set and read: at genesis, at a run's first
    /// block and where they changed; `None` otherwise.
    pub terms_and_conditions: Option<TermsAndConditions>,
    /// Serialized genesis ledger state; present at height 0.
    pub genesis_ledger_state: Option<ByteVec>,
}

impl From<Block>
    for (
        domain::Block,
        Vec<(Phase, Transaction, Result<Applied, String>)>,
    )
{
    fn from(block: Block) -> Self {
        let transactions = block.transactions;
        // Phase is not persisted, and neither is the event index of a DUST registration; their
        // order is kept.
        let dust_registration_events = block
            .dust_registration_events
            .into_iter()
            .map(|(_, _, event)| event)
            .collect();
        let bridge_events = block
            .bridge_events
            .into_iter()
            .map(|(_, index, event)| (index, event))
            .collect();

        let block = domain::Block {
            hash: block.hash,
            height: block.height,
            protocol_version: block.protocol_version,
            parent_hash: block.parent_hash,
            author: block.author,
            timestamp: block.timestamp,
            event_count: block.event_count,
            zswap_merkle_tree_root: Default::default(),
            dust_registration_events,
            bridge_events,
            ledger_parameters: Default::default(),
            zswap_end_index: Default::default(),
            dust_commitment_end_index: 0,
            dust_generation_end_index: 0,
            dust_commitment_merkle_tree_root: Default::default(),
            dust_generation_merkle_tree_root: Default::default(),
        };

        (block, transactions)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transaction {
    Regular(RegularTransaction),
    System(SystemTransaction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegularTransaction {
    pub hash: TransactionHash,
    pub protocol_version: ProtocolVersion,
    pub raw: SerializedTransaction,
    pub identifiers: Vec<SerializedTransactionIdentifier>,
    pub contract_actions: Vec<ContractAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTransaction {
    pub hash: TransactionHash,
    pub protocol_version: ProtocolVersion,
    pub raw: SerializedTransaction,
}

impl From<&Block> for BlockRef {
    fn from(block: &Block) -> Self {
        Self {
            hash: block.hash,
            height: block.height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexer_common::domain::ByteArray;

    fn reserve_transfer(seed: u8) -> BridgeEvent {
        BridgeEvent::ReserveTransfer {
            mc_tx_hash: ByteArray([seed; 32]),
            amount: 1,
            midnight_tx_hash: ByteArray([seed; 32]),
        }
    }

    /// Bridge events keep their Substrate event index, and the block its event count.
    #[test]
    fn bridge_event_index_and_event_count_reach_the_domain_block() {
        let block = Block {
            hash: ByteArray([1; 32]),
            height: 7,
            protocol_version: ProtocolVersion::V2_0(2_000_000),
            parent_hash: ByteArray([0; 32]),
            author: None,
            timestamp: 0,
            state_key: Default::default(),
            transactions: vec![],
            dust_registration_events: vec![],
            event_count: 9,
            bridge_events: vec![
                (Phase::ApplyExtrinsic(1), 3, reserve_transfer(1)),
                (Phase::ApplyExtrinsic(2), 7, reserve_transfer(2)),
            ],
            d_parameter: None,
            terms_and_conditions: None,
            genesis_ledger_state: None,
        };

        let (block, _) = <(domain::Block, Vec<_>)>::from(block);

        assert_eq!(block.event_count, 9);
        assert_eq!(
            block.bridge_events,
            vec![(3, reserve_transfer(1)), (7, reserve_transfer(2))]
        );
    }
}
