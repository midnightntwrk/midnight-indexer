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

// The deprecated ids (`LegacyId`) name items in this module's messages, until they are removed.
#![allow(deprecated)]

use crate::{
    domain::{self, storage::Storage},
    infra::api::{
        ApiResult, ContextExt, OptionExt, ResultExt,
        v4::{
            HexEncodable, HexEncoded,
            block::{BlockOffset, BlockReference},
            contract_event::ContractEvent,
            directives::beta,
            get_transaction_by_id,
            legacy_id::LegacyId,
            transaction::{Transaction, TransactionOffset},
            unshielded::ContractBalance,
        },
    },
};
use async_graphql::{ComplexObject, Context, Interface, OneofObject, SimpleObject};
use derive_more::Debug;
use indexer_common::domain::{
    ByteVec, ContractAttributes, SerializedContractAddress, SerializedContractStateKey,
    SerializedZswapStateKey,
    id::{ContractAction as ContractActionId, Transaction as TransactionId},
};
use std::marker::PhantomData;

/// A contract action.
// `state` and `zswapState` are resolved lazily out of the ledger arena rather than being read from
// a column, so they are fallible and owned rather than borrowed. `ApiResult<HexEncoded>` still
// renders as `HexEncoded!`, so their nullability in the schema is unchanged.
#[derive(Debug, Clone, Interface)]
#[allow(clippy::duplicated_attributes)]
#[graphql(
    field(name = "address", ty = "&HexEncoded"),
    field(name = "state", ty = "ApiResult<HexEncoded>"),
    field(name = "state_at", ty = "ApiResult<BlockReference>"),
    field(name = "zswap_state", ty = "ApiResult<HexEncoded>"),
    field(name = "transaction", ty = "ApiResult<Transaction<S>>"),
    field(name = "unshielded_balances", ty = "ApiResult<Vec<ContractBalance>>")
)]
pub enum ContractAction<S: Storage> {
    /// A contract deployment.
    Deploy(ContractDeploy<S>),

    /// A contract call.
    Call(ContractCall<S>),

    /// A contract update.
    Update(ContractUpdate<S>),
}

impl<S> From<domain::ContractAction> for ContractAction<S>
where
    S: Storage,
{
    fn from(action: domain::ContractAction) -> Self {
        contract_action(action, None)
    }
}

impl<S> From<domain::ContractActionAtBlock> for ContractAction<S>
where
    S: Storage,
{
    fn from(action: domain::ContractActionAtBlock) -> Self {
        contract_action(action.action, Some(action.block))
    }
}

/// A contract action whose `stateAt` resolves to `state_at` if given.
fn contract_action<S>(
    action: domain::ContractAction,
    state_at: Option<domain::BlockReference>,
) -> ContractAction<S>
where
    S: Storage,
{
    let domain::ContractAction {
        id,
        address,
        state_key,
        attributes,
        zswap_state_key,
        transaction_id,
        translated_at,
    } = action;

    match attributes {
        ContractAttributes::Deploy => ContractAction::Deploy(ContractDeploy {
            address: address.hex_encode(),
            state_key,
            zswap_state_key,
            transaction_id,
            contract_action_id: id,
            translated_at,
            state_at,
            _s: PhantomData,
        }),

        ContractAttributes::Call { entry_point } => ContractAction::Call(ContractCall {
            address: address.hex_encode(),
            state_key,
            entry_point,
            zswap_state_key,
            transaction_id,
            contract_action_id: id,
            translated_at,
            state_at,
            raw_address: address,
            _s: PhantomData,
        }),

        ContractAttributes::Update => ContractAction::Update(ContractUpdate {
            address: address.hex_encode(),
            state_key,
            zswap_state_key,
            transaction_id,
            contract_action_id: id,
            translated_at,
            state_at,
            _s: PhantomData,
        }),
    }
}

/// Resolve a contract state out of the ledger arena, hex-encoding it for the wire. A missing key
/// resolves to the empty string, which is what an action with no contract state — a failed action —
/// resolved to when the state was stored as an (empty) blob.
pub(super) async fn resolve_state(
    state_key: Option<&SerializedContractStateKey>,
    cx: &Context<'_>,
) -> ApiResult<HexEncoded> {
    match state_key {
        Some(state_key) => {
            let state = cx
                .get_contract_state_cache()
                .contract_state(state_key)
                .await?;

            Ok(state.hex_encode())
        }

        None => Ok(ByteVec::default().hex_encode()),
    }
}

/// Resolve `stateAt`: the given block reference if any, else the block at the translation height if
/// any, else the action's own block.
pub(super) async fn resolve_state_at<S>(
    state_at: Option<domain::BlockReference>,
    translated_at: Option<u32>,
    transaction_id: TransactionId,
    cx: &Context<'_>,
) -> ApiResult<BlockReference>
where
    S: Storage,
{
    let block = match (state_at, translated_at) {
        (Some(block), _) => block,
        (None, Some(height)) => cx
            .get_storage::<S>()
            .get_block_reference_by_height(height)
            .await
            .map_err_into_server_error(|| format!("get block reference by height {height}"))?
            .some_or_server_error(|| format!("block with height {height} not found"))?,
        (None, None) => cx
            .get_block_reference_by_transaction_id_loader::<S>()
            .load_one(transaction_id)
            .await
            .map_err_into_server_error(|| {
                format!(
                    "get block reference by transaction id {}",
                    LegacyId::from(transaction_id)
                )
            })?
            .some_or_server_error(|| {
                format!(
                    "transaction with id {} not found",
                    LegacyId::from(transaction_id)
                )
            })?,
    };

    Ok(block.into())
}

/// Resolve a contract's zswap state out of the ledger arena. See [resolve_state].
async fn resolve_zswap_state(
    zswap_state_key: Option<&SerializedZswapStateKey>,
    cx: &Context<'_>,
) -> ApiResult<HexEncoded> {
    match zswap_state_key {
        Some(zswap_state_key) => {
            let zswap_state = cx
                .get_contract_state_cache()
                .zswap_state(zswap_state_key)
                .await?;

            Ok(zswap_state.hex_encode())
        }

        None => Ok(ByteVec::default().hex_encode()),
    }
}

/// A contract deployment.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct ContractDeploy<S>
where
    S: Storage,
{
    /// The hex-encoded serialized address.
    address: HexEncoded,

    #[graphql(skip)]
    state_key: Option<SerializedContractStateKey>,

    #[graphql(skip)]
    zswap_state_key: Option<SerializedZswapStateKey>,

    #[graphql(skip)]
    transaction_id: TransactionId,

    #[graphql(skip)]
    contract_action_id: ContractActionId,

    #[graphql(skip)]
    translated_at: Option<u32>,

    #[graphql(skip)]
    state_at: Option<domain::BlockReference>,

    #[graphql(skip)]
    _s: PhantomData<S>,
}

#[ComplexObject]
impl<S> ContractDeploy<S>
where
    S: Storage,
{
    /// The hex-encoded serialized contract state at the end of this action's block, in the encoding
    /// of the block the query is anchored to: the latest block for `contractAction` without an
    /// offset, the fork block for a `contractActions` re-emission, otherwise the action's own
    /// block.
    async fn state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_state(self.state_key.as_ref(), cx).await
    }

    /// The block at which `state` last changed: this action's block, or a later block at which the
    /// state was translated to a new ledger version.
    async fn state_at(&self, cx: &Context<'_>) -> ApiResult<BlockReference> {
        resolve_state_at::<S>(self.state_at, self.translated_at, self.transaction_id, cx).await
    }

    /// The hex-encoded serialized contract-specific zswap state.
    async fn zswap_state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_zswap_state(self.zswap_state_key.as_ref(), cx).await
    }

    /// Transaction for this contract deploy.
    async fn transaction(&self, cx: &Context<'_>) -> ApiResult<Transaction<S>> {
        get_transaction_by_id(self.transaction_id, cx).await
    }

    /// Unshielded token balances held by this contract.
    async fn unshielded_balances(&self, cx: &Context<'_>) -> ApiResult<Vec<ContractBalance>> {
        let storage = cx.get_storage::<S>();
        let balances = storage
            .get_unshielded_balances_by_contract_action_id(self.contract_action_id)
            .await
            .map_err_into_server_error(|| {
                format!(
                    "get contract balances by action id {}",
                    self.contract_action_id
                )
            })?;

        Ok(balances.into_iter().map(Into::into).collect())
    }
}

/// A contract call.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct ContractCall<S>
where
    S: Storage,
{
    /// The hex-encoded serialized address.
    address: HexEncoded,

    /// The entry point.
    entry_point: String,

    #[graphql(skip)]
    state_key: Option<SerializedContractStateKey>,

    #[graphql(skip)]
    zswap_state_key: Option<SerializedZswapStateKey>,

    #[graphql(skip)]
    transaction_id: TransactionId,

    #[graphql(skip)]
    contract_action_id: ContractActionId,

    #[graphql(skip)]
    translated_at: Option<u32>,

    #[graphql(skip)]
    state_at: Option<domain::BlockReference>,

    #[graphql(skip)]
    raw_address: SerializedContractAddress,

    #[graphql(skip)]
    _s: PhantomData<S>,
}

#[ComplexObject]
impl<S> ContractCall<S>
where
    S: Storage,
{
    /// The hex-encoded serialized contract state at the end of this action's block, in the encoding
    /// of the block the query is anchored to: the latest block for `contractAction` without an
    /// offset, the fork block for a `contractActions` re-emission, otherwise the action's own
    /// block.
    async fn state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_state(self.state_key.as_ref(), cx).await
    }

    /// The block at which `state` last changed: this action's block, or a later block at which the
    /// state was translated to a new ledger version.
    async fn state_at(&self, cx: &Context<'_>) -> ApiResult<BlockReference> {
        resolve_state_at::<S>(self.state_at, self.translated_at, self.transaction_id, cx).await
    }

    /// The hex-encoded serialized contract-specific zswap state.
    async fn zswap_state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_zswap_state(self.zswap_state_key.as_ref(), cx).await
    }

    /// Transaction for this contract call.
    async fn transaction(&self, cx: &Context<'_>) -> ApiResult<Transaction<S>> {
        get_transaction_by_id(self.transaction_id, cx).await
    }

    /// Contract deploy for this contract call.
    async fn deploy(&self, cx: &Context<'_>) -> ApiResult<ContractDeploy<S>> {
        let action = cx
            .get_storage::<S>()
            .get_contract_deploy_by_address(&self.raw_address)
            .await
            .map_err_into_server_error(|| {
                format!("get contract deploy by address {}", self.raw_address)
            })?
            .some_or_server_error(|| {
                format!(
                    "no contract deploy for contract call address {}",
                    self.raw_address
                )
            })?;

        into_deploy(action, &self.raw_address)
    }

    /// Unshielded token balances held by this contract.
    async fn unshielded_balances(&self, cx: &Context<'_>) -> ApiResult<Vec<ContractBalance>> {
        let storage = cx.get_storage::<S>();
        let balances = storage
            .get_unshielded_balances_by_contract_action_id(self.contract_action_id)
            .await
            .map_err_into_server_error(|| {
                format!(
                    "get contract balances by action id {}",
                    self.contract_action_id
                )
            })?;

        Ok(balances.into_iter().map(Into::into).collect())
    }

    /// Contract events emitted by this contract call.
    ///
    /// Only `ContractCall` exposes this field — `ContractDeploy` and
    /// `ContractUpdate` don't execute circuits with the `emit` expression.
    ///
    /// Events are attributed to a call by matching contract address and entry
    /// point within the transaction; if several calls in one transaction share
    /// both, their events are not attributed here and remain reachable via the
    /// top-level `contractEvents` query.
    #[graphql(directive = beta::apply())]
    async fn contract_events(&self, cx: &Context<'_>) -> ApiResult<Vec<ContractEvent<S>>> {
        let rows = cx
            .get_contract_events_by_contract_action_id_loader::<S>()
            .load_one(self.contract_action_id)
            .await
            .map_err_into_server_error(|| {
                format!(
                    "load contract events for contract action id {}",
                    self.contract_action_id
                )
            })?
            .unwrap_or_default();

        rows.into_iter()
            .map(ContractEvent::try_from)
            .collect::<Result<Vec<_>, _>>()
            .map_err_into_server_error(|| {
                format!(
                    "convert contract event row for contract action id {}",
                    self.contract_action_id
                )
            })
    }
}

/// A contract update.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct ContractUpdate<S>
where
    S: Storage,
{
    /// The hex-encoded serialized address.
    address: HexEncoded,

    #[graphql(skip)]
    state_key: Option<SerializedContractStateKey>,

    #[graphql(skip)]
    zswap_state_key: Option<SerializedZswapStateKey>,

    #[graphql(skip)]
    transaction_id: TransactionId,

    #[graphql(skip)]
    contract_action_id: ContractActionId,

    #[graphql(skip)]
    translated_at: Option<u32>,

    #[graphql(skip)]
    state_at: Option<domain::BlockReference>,

    #[graphql(skip)]
    _s: PhantomData<S>,
}

#[ComplexObject]
impl<S> ContractUpdate<S>
where
    S: Storage,
{
    /// The hex-encoded serialized contract state at the end of this action's block, in the encoding
    /// of the block the query is anchored to: the latest block for `contractAction` without an
    /// offset, the fork block for a `contractActions` re-emission, otherwise the action's own
    /// block.
    async fn state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_state(self.state_key.as_ref(), cx).await
    }

    /// The block at which `state` last changed: this action's block, or a later block at which the
    /// state was translated to a new ledger version.
    async fn state_at(&self, cx: &Context<'_>) -> ApiResult<BlockReference> {
        resolve_state_at::<S>(self.state_at, self.translated_at, self.transaction_id, cx).await
    }

    /// The hex-encoded serialized contract-specific zswap state.
    async fn zswap_state(&self, cx: &Context<'_>) -> ApiResult<HexEncoded> {
        resolve_zswap_state(self.zswap_state_key.as_ref(), cx).await
    }

    /// Transaction for this contract update.
    async fn transaction(&self, cx: &Context<'_>) -> ApiResult<Transaction<S>> {
        get_transaction_by_id(self.transaction_id, cx).await
    }

    /// Unshielded token balances held by this contract after the update.
    async fn unshielded_balances(&self, cx: &Context<'_>) -> ApiResult<Vec<ContractBalance>> {
        let storage = cx.get_storage::<S>();
        let balances = storage
            .get_unshielded_balances_by_contract_action_id(self.contract_action_id)
            .await
            .map_err_into_server_error(|| {
                format!(
                    "get contract balances by action id {}",
                    self.contract_action_id
                )
            })?;

        Ok(balances.into_iter().map(Into::into).collect())
    }
}

/// Either a block offset or a transaction offset.
#[derive(Debug, OneofObject)]
pub enum ContractActionOffset {
    /// Either a block hash or a block height.
    BlockOffset(BlockOffset),

    /// Either a transaction hash or a transaction identifier.
    TransactionOffset(TransactionOffset),
}

/// The contract deploy for a contract call address from the address's first contract action, a
/// server error if that is not a deploy.
fn into_deploy<S: Storage>(
    action: domain::ContractAction,
    address: &SerializedContractAddress,
) -> ApiResult<ContractDeploy<S>> {
    match ContractAction::from(action) {
        ContractAction::Deploy(deploy) => Some(deploy),
        _ => None,
    }
    .some_or_server_error(|| {
        format!("expected ContractDeploy variant for contract call address {address}")
    })
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{self, storage::NoopStorage},
        infra::api::v4::contract_action::into_deploy,
    };
    use indexer_common::domain::{
        ContractAttributes,
        id::{ContractAction as ContractActionId, Transaction as TransactionId},
    };

    fn action(attributes: ContractAttributes) -> domain::ContractAction {
        domain::ContractAction {
            id: ContractActionId::nth(1),
            address: vec![1].into(),
            state_key: None,
            attributes,
            zswap_state_key: None,
            transaction_id: TransactionId::nth(1),
            translated_at: None,
        }
    }

    #[test]
    fn into_deploy_accepts_a_deploy() {
        let address = vec![1].into();
        let deploy = into_deploy::<NoopStorage>(action(ContractAttributes::Deploy), &address);
        assert!(deploy.is_ok());
    }

    /// A first contract action that is not a deploy is a server error, not a panic.
    #[test]
    fn into_deploy_rejects_a_non_deploy() {
        let address = vec![1].into();
        let call = ContractAttributes::Call {
            entry_point: "ep".to_owned(),
        };
        assert!(into_deploy::<NoopStorage>(action(call), &address).is_err());
        assert!(into_deploy::<NoopStorage>(action(ContractAttributes::Update), &address).is_err());
    }
}
