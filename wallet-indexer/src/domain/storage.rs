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
use indexer_common::domain::ViewingKey;
use std::{num::NonZeroUsize, time::Duration};
use uuid::Uuid;

/// Storage abstraction. The reads are plain reads without an enclosing transaction; the save
/// functions open and commit their own write transaction.
///
/// An indexing pass reads the wallet and then a transaction batch without a shared snapshot.
/// That is safe because `transactions` is append-only and committed a block at a time, only the
/// pass itself moves the wallet's cursors (passes of one wallet never overlap), and the other
/// writers to `wallets` touch only `last_active`, `session_id` and `wanted_start_index`, the
/// last of which only ever decreases. A change that breaks one of these invalidates the pass.
#[trait_variant::make(Send)]
pub trait Storage
where
    Self: Clone + Send + Sync + 'static,
{
    /// Try to take the cloud wallet-indexer's lock for the given wallet, so that no other replica
    /// runs a pass of it meanwhile. Return the transaction holding it, the lock ending with that
    /// transaction, or `None` if another replica holds it.
    #[cfg(feature = "cloud")]
    async fn acquire_lock(
        &self,
        wallet_id: Uuid,
    ) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, sqlx::Error>;

    /// Get at most `limit` transactions starting at the given `from` ID; it is supposed that the
    /// IDs are a gapless strictly monotonically increasing sequence.
    async fn get_transactions(
        &self,
        from: u64,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// Get at most `limit` transactions in the range `[from, to)`.
    async fn get_transactions_in_range(
        &self,
        from: u64,
        to: u64,
        limit: NonZeroUsize,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// For the given session ID, transactionally save the given relevant `transactions` and
    /// update the last indexed transaction ID.
    async fn save_relevant_transactions(
        &self,
        viewing_key: &ViewingKey,
        transactions: &[Transaction],
        last_indexed_transaction_id: u64,
    ) -> Result<(), sqlx::Error>;

    /// Transactionally save backward-scanned relevant transactions and update the first indexed
    /// transaction ID.
    async fn save_backward_relevant_transactions(
        &self,
        wallet_id: Uuid,
        transactions: &[Transaction],
        first_indexed_transaction_id: u64,
    ) -> Result<(), sqlx::Error>;

    /// Get the IDs of active wallets, thereby deactivating outdated ones.
    async fn active_wallet_ids(&self, ttl: Duration) -> Result<Vec<Uuid>, sqlx::Error>;

    /// Get the wallet with the given ID.
    async fn get_wallet_by_id(&self, id: Uuid) -> Result<Wallet, sqlx::Error>;
}
