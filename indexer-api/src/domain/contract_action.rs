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

use crate::domain::BlockReference;
use indexer_common::{
    domain::{
        BlockNumber, ContractAttributes, SerializedContractAddress, SerializedContractStateKey,
        SerializedZswapStateKey,
        id::{ContractAction as ContractActionId, Transaction as TransactionId},
    },
    infra::sqlx::SqlxOption,
};
use sqlx::FromRow;

/// A contract action.
///
/// The states are ledger-arena keys, resolved to bytes on demand: a row is tens of bytes rather
/// than the ~860 KB the state blob used to cost, which matters most for the queries that return up
/// to 500 rows or drive `Transaction.contractActions` through the loader.
///
/// Both keys are nullable. A failed action has no contract state, which is represented today as an
/// empty `state` blob, so the API resolves a missing key to the empty string.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ContractAction {
    pub id: ContractActionId,

    pub address: SerializedContractAddress,

    pub state_key: Option<SerializedContractStateKey>,

    #[sqlx(json)]
    pub attributes: ContractAttributes,

    pub zswap_state_key: Option<SerializedZswapStateKey>,

    pub transaction_id: TransactionId,

    /// The height of the block at which the state was translated to a new ledger version, if a
    /// current or as-of view applied a translation. `None` on every other query.
    #[sqlx(try_from = "SqlxOption<i64>", default)]
    pub(crate) translated_at: Option<BlockNumber>,
}

/// A contract action with a reference to its block.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ContractActionAtBlock {
    #[sqlx(flatten)]
    pub(crate) action: ContractAction,

    #[sqlx(flatten)]
    pub(crate) block: BlockReference,
}
