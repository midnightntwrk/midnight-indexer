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

use crate::{
    domain::{
        self, BlockRef, ContractAction, DParameter, DustRegistrationEvent, TermsAndConditions,
        extrinsic::{Applied, EventIndex, Phase},
    },
    infra::subxt_node::runtimes,
};
use futures::Stream;
use indexer_common::domain::{
    BlockAuthor, BlockHash, ByteVec, ProtocolVersion, SerializedTransaction,
    SerializedTransactionIdentifier, TransactionHash, bridge::BridgeEvent,
};
use std::{error::Error as StdError, fmt::Debug};

/// Node abstraction.
#[trait_variant::make(Send)]
pub trait Node
where
    Self: Clone + Send + Sync + 'static,
{
    /// Error type for items of the stream of finalized [Block]s.
    type Error: StdError + Send + Sync + 'static;

    /// A stream of the latest/highest finalized blocks.
    async fn highest_blocks(
        &self,
    ) -> Result<impl Stream<Item = Result<BlockRef, Self::Error>> + Send, Self::Error>;

    /// A stream of finalized [Block]s in natural parent-child order without duplicates but possibly
    /// with gaps, starting after the given block.
    fn finalized_blocks(
        &mut self,
        after: Option<BlockRef>,
    ) -> impl Stream<Item = Result<Block, Self::Error>>;

    /// Fetch serialized genesis ledger state from the chain spec's system properties.
    /// Returns the raw bytes of the genesis `LedgerState`, errs if unavailable.
    async fn fetch_genesis_ledger_state(&self) -> Result<ByteVec, Self::Error>;
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub struct Block {
    pub hash: BlockHash,
    pub height: u64,
    pub protocol_version: ProtocolVersion,
    pub parent_hash: BlockHash,
    pub author: Option<BlockAuthor>,
    pub timestamp: u64,
    /// The node's end-of-block `pallet_midnight::StateKey`: the tagged arena key of its ledger.
    pub state_key: ByteVec,
    /// Serialized Midnight transactions in execution order, each with its phase and how it was
    /// applied or why it failed.
    pub transactions: Vec<(Phase, runtimes::Transaction, Result<Applied, String>)>,
    /// DUST registration events in execution order, each with its phase and event index.
    pub dust_registration_events: Vec<(Phase, EventIndex, DustRegistrationEvent)>,
    /// c2m-bridge events in execution order, each with its phase and event index.
    pub bridge_events: Vec<(Phase, EventIndex, BridgeEvent)>,
    /// D-parameter in this block's state, if fetched: at genesis, at a run's first block and where
    /// the system parameters' storage changed; `None` otherwise.
    pub d_parameter: Option<DParameter>,
    /// Terms and conditions in this block's state, if fetched (as the D-parameter) and set.
    pub terms_and_conditions: Option<TermsAndConditions>,
    /// Serialized genesis ledger state; present at height 0.
    pub genesis_ledger_state: Option<ByteVec>,
}

impl From<Block>
    for (
        domain::Block,
        Vec<(Phase, runtimes::Transaction, Result<Applied, String>)>,
    )
{
    fn from(block: Block) -> Self {
        let transactions = block.transactions;
        // Phase and event index are not persisted; the order is kept.
        let dust_registration_events = block
            .dust_registration_events
            .into_iter()
            .map(|(_, _, event)| event)
            .collect();
        let bridge_events = block
            .bridge_events
            .into_iter()
            .map(|(_, _, event)| event)
            .collect();

        let block = domain::Block {
            hash: block.hash,
            height: block.height,
            protocol_version: block.protocol_version,
            parent_hash: block.parent_hash,
            author: block.author,
            timestamp: block.timestamp,
            zswap_merkle_tree_root: Default::default(),
            dust_registration_events,
            bridge_events,
            ledger_parameters: Default::default(),
            zswap_end_index: 0,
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
