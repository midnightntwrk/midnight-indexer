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

use indexer_common::{
    domain::{
        ProtocolVersion, SerializedContractStateKey, SerializedLedgerStateKey,
        SerializedZswapStateKey, id::ContractAction as ContractActionId,
    },
    startup::Journal,
};
use std::num::NonZeroUsize;

use crate::domain::{
    BlockRef, ContractStateTranslation, DParameter, LatestContractAction, SystemParametersChange,
    TermsAndConditions,
    id::{Block, Next, Transaction},
};

/// Storage abstraction.
#[trait_variant::make(Send)]
pub trait Storage
where
    Self: Clone + Send + Sync + Journal + 'static,
{
    /// Save the given block and its transactions with their identifiers, and its parameters,
    /// atomically. `new_protocol_version` says whether the block starts a run of a protocol
    /// version: whether it is genesis or its protocol version differs from its parent's.
    async fn save_block(
        &mut self,
        block: Block,
        transactions: Vec<Transaction>,
        new_protocol_version: bool,
        system_parameters_change: Option<&SystemParametersChange>,
        contract_state_translations: &[(ContractActionId, ContractStateTranslation)],
    ) -> Result<(), sqlx::Error>;

    /// The identifiers the next block starts from; the default for an empty database.
    async fn get_next_ids(&self) -> Result<Next, sqlx::Error>;

    /// The latest contract action of every contract.
    async fn get_latest_contract_actions(
        &self,
    ) -> Result<Vec<(ContractActionId, LatestContractAction)>, sqlx::Error>;

    /// Get the block ref, ledger state key and protocol version of the highest stored block.
    async fn get_highest_block(
        &self,
    ) -> Result<Option<(BlockRef, ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error>;

    /// Get the timestamp (milliseconds) of the highest stored block, if any. Used on resume to seed
    /// the parent-block timestamp, so the first block processed after a restart bumps its first
    /// regular transaction's well-formed `tblock` off the true parent block time rather than off its
    /// own timestamp (see chain-indexer's `apply_transactions`).
    async fn get_highest_block_timestamp(&self) -> Result<Option<u64>, sqlx::Error>;

    /// Get the protocol versions and ledger state keys of the newest `limit` blocks, ordered
    /// from oldest to newest.
    async fn get_newest_ledger_state_keys(
        &self,
        limit: NonZeroUsize,
    ) -> Result<Vec<(ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error>;

    /// Get the number of stored transactions.
    async fn get_transaction_count(&self) -> Result<u64, sqlx::Error>;

    /// Get the number of stored contract actions: deploys, calls, updates.
    async fn get_contract_action_count(&self) -> Result<(u64, u64, u64), sqlx::Error>;

    /// Whether any stored contract action predates contract states being referenced by
    /// ledger-arena key, i.e. has neither key set. Such rows were written by a version that stored
    /// the states as blobs; those blobs are gone and cannot be recreated, so the database must be
    /// reindexed rather than resumed.
    async fn contract_actions_without_state_keys_exist(&self) -> Result<bool, sqlx::Error>;

    /// Get the latest D-Parameter.
    async fn get_latest_d_parameter(&self) -> Result<Option<DParameter>, sqlx::Error>;

    /// Get the latest Terms and Conditions.
    async fn get_latest_terms_and_conditions(
        &self,
    ) -> Result<Option<TermsAndConditions>, sqlx::Error>;

    /// The keys of every contract state and contract zswap state stored, translations included,
    /// each once.
    async fn get_contract_state_keys(
        &self,
    ) -> Result<
        (
            Vec<SerializedContractStateKey>,
            Vec<SerializedZswapStateKey>,
        ),
        sqlx::Error,
    >;
}
