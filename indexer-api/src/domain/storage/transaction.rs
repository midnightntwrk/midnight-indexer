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
    Last, RegularTransaction, Transaction, TransactionFrom, TransactionPosition,
    storage::NoopStorage,
};
use futures::{Stream, stream};
use indexer_common::domain::{
    SerializedTransactionIdentifier, TransactionHash, UnshieldedAddress, ZswapIndex,
    id::Transaction as TransactionId,
};
use std::num::NonZeroU32;
use uuid::Uuid;

#[trait_variant::make(Send)]
pub trait TransactionStorage
where
    Self: Clone + Send + Sync + 'static,
{
    /// Get the transactions for the given IDs.
    async fn get_transactions_by_ids(
        &self,
        ids: &[TransactionId],
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// Get the transactions for the blocks with the given IDs, ordered by block ID and transaction
    /// ID. Each tuple carries the block ID alongside its transaction for grouping by the caller.
    async fn get_transactions_by_block_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<(u64, Transaction)>, sqlx::Error>;

    /// Get transactions for the given hash, ordered by transaction ID. Transaction hashes are
    /// unique for successful transactions, yet not for failed ones.
    async fn get_transactions_by_hash(
        &self,
        hash: TransactionHash,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// Get transactions for the given identifier, ordered by transaction ID. There can be more
    /// than one, because identifiers are not unique.
    async fn get_transactions_by_identifier(
        &self,
        identifier: &SerializedTransactionIdentifier,
    ) -> Result<Vec<Transaction>, sqlx::Error>;

    /// Get a stream of all regular transactions which are relevant for a wallet with the given
    /// wallet ID, have a zswap start index of at least the given index and an ID of at least the
    /// given transaction ID, ordered by transaction ID.
    fn get_relevant_transactions(
        &self,
        wallet_id: Uuid,
        index: ZswapIndex,
        from_transaction_id: TransactionId,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<RegularTransaction, sqlx::Error>> + Send;

    /// Get a stream of transactions which create or spend unshielded UTXOs for the given address,
    /// from the given start on, in chain order. Empty if no transaction is at or after a start
    /// position yet.
    fn get_transactions_by_unshielded_address(
        &self,
        address: UnshieldedAddress,
        from: TransactionFrom,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<Transaction, sqlx::Error>> + Send;

    /// Get the last transaction which creates or spends unshielded UTXOs for the given address:
    /// its position, and its identifier as the deprecated highest transaction ID.
    async fn get_last_transaction_for_unshielded_address(
        &self,
        address: UnshieldedAddress,
    ) -> Result<Option<Last<TransactionPosition>>, sqlx::Error>;

    /// Get a tuple of end indices, for the wallet identified by the given wallet ID:
    /// - the highest zswap state end index for all transactions,
    /// - the zswap state end index of the last transaction before where the wallet's scan
    ///   continues, i.e. after the last one scanned, else from the first one wanted, and
    /// - the highest zswap state end index for all relevant transactions for the wallet.
    async fn get_highest_zswap_end_indices(
        &self,
        wallet_id: Uuid,
    ) -> Result<(Option<ZswapIndex>, Option<ZswapIndex>, Option<ZswapIndex>), sqlx::Error>;
}

#[allow(unused_variables)]
impl TransactionStorage for NoopStorage {
    async fn get_transactions_by_ids(
        &self,
        ids: &[TransactionId],
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_transactions_by_block_ids(
        &self,
        _ids: &[u64],
    ) -> Result<Vec<(u64, Transaction)>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_transactions_by_hash(
        &self,
        hash: TransactionHash,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_transactions_by_identifier(
        &self,
        identifier: &SerializedTransactionIdentifier,
    ) -> Result<Vec<Transaction>, sqlx::Error> {
        unimplemented!()
    }

    fn get_relevant_transactions(
        &self,
        wallet_id: Uuid,
        index: ZswapIndex,
        from_transaction_id: TransactionId,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<RegularTransaction, sqlx::Error>> + Send {
        stream::empty()
    }

    fn get_transactions_by_unshielded_address(
        &self,
        address: UnshieldedAddress,
        from: TransactionFrom,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<Transaction, sqlx::Error>> + Send {
        stream::empty()
    }

    async fn get_last_transaction_for_unshielded_address(
        &self,
        address: UnshieldedAddress,
    ) -> Result<Option<Last<TransactionPosition>>, sqlx::Error> {
        unimplemented!()
    }

    async fn get_highest_zswap_end_indices(
        &self,
        wallet_id: Uuid,
    ) -> Result<(Option<ZswapIndex>, Option<ZswapIndex>, Option<ZswapIndex>), sqlx::Error> {
        unimplemented!()
    }
}
