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

#![allow(clippy::zero_prefixed_literal)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod application;
pub mod domain;
pub mod infra;

use indexer_common::{domain::ledger, infra::ledger_db::v1_1::LedgerDbRo};

/// The ledger state as the API reads it: the API only reads the ledger arena, through the
/// read-only storage.
pub(crate) type LedgerState = ledger::LedgerState<LedgerDbRo>;

/// A contract's state as the API reads it, through the read-only storage.
pub(crate) type LedgerDbContractState = ledger::ContractState<LedgerDbRo>;

/// A contract's zswap state as the API reads it, through the read-only storage.
pub(crate) type ContractZswapState = ledger::ContractZswapState<LedgerDbRo>;
