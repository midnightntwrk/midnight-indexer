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

use crate::domain::{ContractAction, ContractActionAtBlock, ContractBalance, storage::NoopStorage};
use futures::{Stream, stream};
use indexer_common::domain::{
    BlockHash, SerializedContractAddress, SerializedTransactionIdentifier, TransactionHash,
    id::{ContractAction as ContractActionId, Transaction as TransactionId},
};
use std::num::NonZeroU32;

#[trait_variant::make(Send)]
pub trait ContractActionStorage
where
    Self: Clone + Send + Sync + 'static,
{
    /// Get the contract deploy for the given address.
    async fn get_contract_deploy_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the latest contract action for the given address.
    async fn get_latest_contract_action_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the latest contract action for the given address and block hash.
    async fn get_contract_action_by_address_and_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the latest contract action for the given address and block height.
    async fn get_contract_action_by_address_and_block_height(
        &self,
        address: &SerializedContractAddress,
        height: u32,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the contract action giving the address's state as of (the latest action in any block at
    /// or before) the block with the given hash.
    async fn get_contract_action_by_address_as_of_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Whether any contract action exists for the given address as of (in any block at or before)
    /// the block with the given hash.
    async fn contract_action_exists_by_address_as_of_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<bool, sqlx::Error>;

    /// Get the contract action giving the address's state as of (the latest action in any block at
    /// or before) the given block height.
    async fn get_contract_action_by_address_as_of_block_height(
        &self,
        address: &SerializedContractAddress,
        height: u32,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the latest contract action for the given address and transaction hash.
    async fn get_contract_action_by_address_and_transaction_hash(
        &self,
        address: &SerializedContractAddress,
        hash: TransactionHash,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the latest contract action for the given address and transaction identifier.
    async fn get_contract_action_by_address_and_transaction_identifier(
        &self,
        address: &SerializedContractAddress,
        identifier: &SerializedTransactionIdentifier,
    ) -> Result<Option<ContractAction>, sqlx::Error>;

    /// Get the contract actions for the transaction with the given id, ordered by transaction ID.
    async fn get_contract_actions_by_transaction_id(
        &self,
        id: TransactionId,
    ) -> Result<Vec<ContractAction>, sqlx::Error>;

    /// Get the contract actions for the transactions with the given ids, ordered by transaction ID.
    async fn get_contract_actions_by_transaction_ids(
        &self,
        ids: &[TransactionId],
    ) -> Result<Vec<ContractAction>, sqlx::Error>;

    /// Get up to `limit` most recent contract actions for the given address, newest first,
    /// optionally filtered to a single variant ("Deploy" | "Call" | "Update"). Backs the bounded
    /// `Contract.actions(limit, type)` sub-query; full enumeration uses the `contractActions`
    /// subscription instead.
    async fn get_recent_contract_actions_by_address(
        &self,
        address: &SerializedContractAddress,
        limit: u32,
        variant: Option<&str>,
    ) -> Result<Vec<ContractAction>, sqlx::Error>;

    /// Get a stream of contract actions for the given address starting at the given contract_action
    /// ID, ordered by transaction ID, each with a reference to its block.
    fn get_contract_actions_by_address(
        &self,
        address: &SerializedContractAddress,
        contract_action_id: ContractActionId,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<ContractActionAtBlock, sqlx::Error>> + Send;

    /// The contract state translations of the given address, ordered by block height, each as its
    /// action with the translated state key and a reference to the block it was translated at.
    async fn get_contract_state_translations_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Vec<ContractActionAtBlock>, sqlx::Error>;

    /// As [Self::get_contract_state_translations_by_address], for blocks with heights in
    /// `(after_height, through_height]`.
    async fn get_contract_state_translations_between(
        &self,
        address: &SerializedContractAddress,
        after_height: u32,
        through_height: u32,
    ) -> Result<Vec<ContractActionAtBlock>, sqlx::Error>;

    /// Get unshielded token balances for a contract action.
    async fn get_unshielded_balances_by_contract_action_id(
        &self,
        contract_action_id: ContractActionId,
    ) -> Result<Vec<ContractBalance>, sqlx::Error>;

    /// The identifier of the first contract action from the given block height on, else the
    /// identifier after the highest, else `0`.
    async fn get_contract_action_id_by_block_height(
        &self,
        block_height: u32,
    ) -> Result<ContractActionId, sqlx::Error>;
}

#[allow(unused_variables)]
impl ContractActionStorage for NoopStorage {
    async fn get_contract_deploy_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_latest_contract_action_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_and_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_and_block_height(
        &self,
        address: &SerializedContractAddress,
        height: u32,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_as_of_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn contract_action_exists_by_address_as_of_block_hash(
        &self,
        address: &SerializedContractAddress,
        hash: BlockHash,
    ) -> Result<bool, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_as_of_block_height(
        &self,
        address: &SerializedContractAddress,
        height: u32,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_and_transaction_hash(
        &self,
        address: &SerializedContractAddress,
        hash: TransactionHash,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_by_address_and_transaction_identifier(
        &self,
        address: &SerializedContractAddress,
        identifier: &SerializedTransactionIdentifier,
    ) -> Result<Option<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_actions_by_transaction_id(
        &self,
        id: TransactionId,
    ) -> Result<Vec<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_actions_by_transaction_ids(
        &self,
        _ids: &[TransactionId],
    ) -> Result<Vec<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_recent_contract_actions_by_address(
        &self,
        address: &SerializedContractAddress,
        limit: u32,
        variant: Option<&str>,
    ) -> Result<Vec<ContractAction>, sqlx::Error> {
        unimplemented!()
    }

    fn get_contract_actions_by_address(
        &self,
        address: &SerializedContractAddress,
        contract_action_id: ContractActionId,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<ContractActionAtBlock, sqlx::Error>> + Send {
        stream::empty()
    }

    async fn get_contract_state_translations_by_address(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Vec<ContractActionAtBlock>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_state_translations_between(
        &self,
        address: &SerializedContractAddress,
        after_height: u32,
        through_height: u32,
    ) -> Result<Vec<ContractActionAtBlock>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_unshielded_balances_by_contract_action_id(
        &self,
        contract_action_id: ContractActionId,
    ) -> Result<Vec<ContractBalance>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_contract_action_id_by_block_height(
        &self,
        block_height: u32,
    ) -> Result<ContractActionId, sqlx::Error> {
        unimplemented!()
    }
}
