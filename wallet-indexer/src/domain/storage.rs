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

use crate::domain::{Transaction, Wallet};
use indexer_common::domain::{ViewingKey, id::Transaction as TransactionId};
use std::{num::NonZeroUsize, time::Duration};
use uuid::Uuid;

/// Storage abstraction. The reads are plain reads without an enclosing transaction; the save
/// functions open and commit their own write transaction.
///
/// An indexing pass reads the wallet and then a transaction batch without a shared snapshot.
/// That is safe because `transactions` is append-only and committed a block at a time, only the
/// pass itself moves the wallet's cursors (passes of one wallet never overlap), and the other
/// writers to `wallets` touch only `last_active`, `session_id` and
/// `wanted_start_transaction_id`, the last of which only ever decreases. A change that breaks one
/// of these invalidates the pass.
#[trait_variant::make(Send)]
pub trait Storage
where
    Self: Clone + Send + Sync + 'static,
{
    /// Get the identifier after the last regular transaction, else the first.
    async fn next_regular_transaction_id(&self) -> Result<TransactionId, sqlx::Error>;

    /// Get at most `limit` regular transactions from the given one on, in ascending order.
    async fn get_transactions(
        &self,
        from: TransactionId,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// Get at most `limit` regular transactions in the range `[from, to)`, in descending order.
    async fn get_transactions_in_range(
        &self,
        from: TransactionId,
        to: TransactionId,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// For the given session ID, transactionally save the given relevant `transactions` of a
    /// forward scan from `from`, update the last indexed transaction and, if none was indexed yet,
    /// set the first indexed one to `from`.
    async fn save_relevant_transactions(
        &self,
        viewing_key: &ViewingKey,
        transactions: &[Transaction],
        from: TransactionId,
        last_indexed: TransactionId,
    ) -> Result<(), sqlx::Error>;

    /// Transactionally save backward-scanned relevant transactions and update the first indexed
    /// transaction.
    async fn save_backward_relevant_transactions(
        &self,
        wallet_id: Uuid,
        transactions: &[Transaction],
        first_indexed: TransactionId,
    ) -> Result<(), sqlx::Error>;

    /// Get the IDs of active wallets, thereby deactivating outdated ones.
    async fn active_wallet_ids(&self, ttl: Duration) -> Result<Vec<Uuid>, sqlx::Error>;

    /// Get the wallet with the given ID.
    async fn get_wallet_by_id(&self, id: Uuid) -> Result<Wallet, sqlx::Error>;
}
