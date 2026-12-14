// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

// The deprecated ids (`LegacyId`) and `fromBlock`, served by the deprecated block-based storage
// functions, are part of this module's API, until they are removed.
#![allow(deprecated)]

use crate::{
    domain::{self, NullifierFrom, storage::Storage},
    infra::api::{
        ApiError, ApiResult, ContextExt, OptionExt, ResultExt,
        v4::{
            HexEncodable, HexEncoded, directives::beta, get_transaction_by_id, legacy_id::Legacy,
            position::TransactionPosition, transaction::Transaction,
        },
    },
};
use async_graphql::{ComplexObject, Context, SimpleObject, Subscription};
use async_stream::try_stream;
use futures::{Stream, TryStreamExt};
use indexer_common::domain::{BlockIndexed, Subscriber, id::Transaction as TransactionId};
use log::{debug, warn};
use std::{marker::PhantomData, pin::pin};

pub struct DustNullifierTransactionsSubscription<S, B> {
    _s: PhantomData<S>,
    _b: PhantomData<B>,
}

impl<S, B> Default for DustNullifierTransactionsSubscription<S, B> {
    fn default() -> Self {
        Self {
            _s: PhantomData,
            _b: PhantomData,
        }
    }
}

/// A transaction containing a dust nullifier match with block context.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct DustNullifierTransaction<S>
where
    S: Storage,
{
    /// The hex-encoded matched nullifier, in 32-byte little-endian form.
    #[graphql(directive = beta::apply())]
    pub nullifier_le_bytes: HexEncoded,
    /// The hex-encoded commitment, in 32-byte little-endian form.
    #[graphql(directive = beta::apply())]
    pub commitment_le_bytes: HexEncoded,
    /// The transaction ID, which follows the chain's transaction order.
    #[graphql(
        deprecation = "Use `blockHeight` and `transactionIndex`, the transaction's position."
    )]
    pub transaction_id: Legacy<TransactionId>,
    /// The hex-encoded transaction hash (32-byte chain identifier).
    pub transaction_hash: HexEncoded,
    /// The block height containing this transaction.
    pub block_height: u32,
    /// The index of the transaction in its block, in execution order.
    pub transaction_index: u32,
    /// The hex-encoded block hash (use to query block with ledger parameters).
    pub block_hash: HexEncoded,
    #[graphql(skip)]
    _s: PhantomData<S>,
}

impl<S> From<crate::domain::DustNullifierTransaction> for DustNullifierTransaction<S>
where
    S: Storage,
{
    fn from(entry: crate::domain::DustNullifierTransaction) -> Self {
        Self {
            nullifier_le_bytes: entry.nullifier_le_bytes.hex_encode(),
            commitment_le_bytes: entry.commitment_le_bytes.hex_encode(),
            transaction_id: Legacy(entry.transaction_id),
            transaction_hash: entry.transaction_hash.hex_encode(),
            block_height: entry.block_height,
            transaction_index: entry.transaction_index,
            block_hash: entry.block_hash.hex_encode(),
            _s: PhantomData,
        }
    }
}

#[ComplexObject]
impl<S> DustNullifierTransaction<S>
where
    S: Storage,
{
    /// The transaction containing this nullifier match.
    #[graphql(directive = beta::apply())]
    async fn transaction(&self, cx: &Context<'_>) -> ApiResult<Transaction<S>> {
        get_transaction_by_id(self.transaction_id.0, cx).await
    }
}

#[Subscription]
impl<S, B> DustNullifierTransactionsSubscription<S, B>
where
    S: Storage,
    B: Subscriber,
{
    /// Subscribe to transactions containing dust nullifiers whose 32-byte little-endian form
    /// starts with one of the provided prefixes. Returns transaction and block references for
    /// the wallet to fetch full data. If `toBlock` is specified, the subscription finishes
    /// after reaching that block.
    /// An item is one nullifier match, and a transaction can have several: to resume, pass `from`
    /// the last item's transaction position itself and drop the matches already received.
    /// With `from`, at most 1024 prefixes are allowed.
    async fn dust_nullifier_transactions<'a>(
        &self,
        cx: &'a Context<'a>,
        nullifier_le_bytes_prefixes: Vec<HexEncoded>,
        #[graphql(deprecation = "Use `from`.")] from_block: Option<u64>,
        to_block: Option<u64>,
        from: Option<TransactionPosition>,
    ) -> Result<impl Stream<Item = ApiResult<DustNullifierTransaction<S>>> + use<'a, S, B>, ApiError>
    {
        if from.is_some() && from_block.is_some() {
            return Err(ApiError::client_message(
                "`from` and `fromBlock` are exclusive",
            ));
        }

        let storage = cx.get_storage::<S>();
        let subscriber = cx.get_subscriber::<B>();
        let batch_size = cx
            .get_subscription_config()
            .dust_nullifier_transactions
            .batch_size;
        let quotas = cx.get_subscription_quotas();
        let per_connection_counter = cx.get_per_connection_counter();

        let block_indexed_stream = subscriber.subscribe::<BlockIndexed>().await;

        let stream = try_stream! {
            let _quota_guard = quotas
                .try_acquire(per_connection_counter, None)
                .map_err_into_client_error(|| "subscription limit exceeded")?;

            (!nullifier_le_bytes_prefixes.is_empty())
                .then_some(())
                .some_or_client_error(|| "nullifierLeBytesPrefixes must not be empty")?;

            let prefix_bytes = nullifier_le_bytes_prefixes
                .iter()
                .map(|p| const_hex::decode(p.as_ref()))
                .collect::<Result<Vec<_>, _>>()
                .map_err_into_client_error(|| "invalid hex-encoded nullifier prefix")?;

            prefix_bytes
                .iter()
                .all(|b| !b.is_empty())
                .then_some(())
                .some_or_client_error(|| "nullifierLeBytesPrefixes elements must not be empty")?;

            if let Some(from) = from {
                let to = to_block.unwrap_or(u64::MAX);
                validate_from(from, to)?;
                validate_from_prefix_count(prefix_bytes.len())?;
                // Advanced past each match streamed and, after each read, past the transactions
                // read, so the live tail neither repeats nor skips a match nor reads a transaction
                // twice. While the position is beyond the tip, it is resolved again with each
                // block.
                let mut from = NullifierFrom::Position(from.into());

                debug!(from:?; "streaming dust nullifier transactions from a position");
                let mut block_indexed_stream = pin!(block_indexed_stream);
                loop {
                    // Read before the matches, so a block indexed meanwhile is read next round,
                    // and the stream only ends once the matches through `toBlock` were read.
                    let tip = storage
                        .get_tip()
                        .await
                        .map_err_into_server_error(|| "get tip")?;
                    let last_round = tip
                        .zip(to_block)
                        .is_some_and(|(tip, to_block)| tip.height as u64 >= to_block);

                    let entries = storage
                        .get_dust_nullifier_transactions_from(&prefix_bytes, from, to, batch_size)
                        .await;
                    let mut entries = pin!(entries);
                    while let Some(entry) = entries
                        .try_next()
                        .await
                        .map_err_into_server_error(|| "get next dust nullifier transaction")?
                    {
                        from = NullifierFrom::After {
                            transaction_id: entry.transaction_id,
                            nullifier_id: entry.nullifier_id,
                        };
                        yield DustNullifierTransaction::from(entry);
                    }
                    if last_round {
                        return;
                    }
                    if let Some(tip) = tip {
                        from = from.past(tip);
                    }

                    if block_indexed_stream
                        .try_next()
                        .await
                        .map_err_into_server_error(|| "get next BlockIndexed event")?
                        .is_none()
                    {
                        warn!("stream of BlockIndexed events completed unexpectedly");
                        return;
                    }
                }
            }

            let from = from_block.unwrap_or(0);
            let to = to_block.unwrap_or(u64::MAX);

            validate_block_range(from, to)?;

            debug!("streaming existing dust nullifier transactions");

            let entries = storage
                .get_dust_nullifier_transactions(&prefix_bytes, from, to, batch_size)
                .await;
            let mut entries = pin!(entries);
            while let Some(entry) = entries
                .try_next()
                .await
                .map_err_into_server_error(|| "get next dust nullifier transaction")?
            {
                yield DustNullifierTransaction {
                    nullifier_le_bytes: entry.nullifier_le_bytes.hex_encode(),
                    commitment_le_bytes: entry.commitment_le_bytes.hex_encode(),
                    transaction_id: Legacy(entry.transaction_id),
                    transaction_hash: entry.transaction_hash.hex_encode(),
                    block_height: entry.block_height,
                    transaction_index: entry.transaction_index,
                    block_hash: entry.block_hash.hex_encode(),
                    _s: PhantomData,
                };
            }

            // If to_block is set, check if the current max block height already covers it.
            if let Some(to_block) = to_block {
                let latest_block = storage
                    .get_latest_block()
                    .await
                    .map_err_into_server_error(|| "get latest block")?;
                if let Some(block) = latest_block
                    && block.height as u64 >= to_block
                {
                    return;
                }
            }

            debug!("streaming live dust nullifier transactions");
            let mut block_indexed_stream = pin!(block_indexed_stream);
            while block_indexed_stream
                .try_next()
                .await
                .map_err_into_server_error(|| "get next BlockIndexed event")?
                .is_some()
            {
                let entries = storage
                    .get_dust_nullifier_transactions(&prefix_bytes, from, to, batch_size)
                    .await;
                let mut entries = pin!(entries);
                while let Some(entry) = entries
                    .try_next()
                    .await
                    .map_err_into_server_error(|| "get next dust nullifier transaction")?
                {
                    yield DustNullifierTransaction {
                        nullifier_le_bytes: entry.nullifier_le_bytes.hex_encode(),
                        commitment_le_bytes: entry.commitment_le_bytes.hex_encode(),
                        transaction_id: Legacy(entry.transaction_id),
                        transaction_hash: entry.transaction_hash.hex_encode(),
                        block_height: entry.block_height,
                        transaction_index: entry.transaction_index,
                        block_hash: entry.block_hash.hex_encode(),
                        _s: PhantomData,
                    };
                }

                // Check if we've reached to_block after processing each BlockIndexed event.
                if let Some(to_block) = to_block {
                    let latest_block = storage
                        .get_latest_block()
                        .await
                        .map_err_into_server_error(|| "get latest block")?;
                    if let Some(block) = latest_block
                        && block.height as u64 >= to_block
                    {
                        return;
                    }
                }
            }

            warn!("stream of BlockIndexed events completed unexpectedly");
        };

        Ok(stream)
    }
}

/// Reject `fromBlock > toBlock` with a client error so callers get a clear
/// signal that they likely have a bug in their request rather than thinking
/// their query just happens to match nothing (#1095).
fn validate_block_range(from: u64, to: u64) -> ApiResult<()> {
    (from <= to)
        .then_some(())
        .some_or_client_error(|| "fromBlock must not exceed toBlock")
}

/// Reject a `from` position in a block beyond `toBlock` with a client error, as
/// [validate_block_range] does `fromBlock > toBlock`.
fn validate_from(from: TransactionPosition, to: u64) -> ApiResult<()> {
    let (height, _) = domain::TransactionPosition::from(from).components();
    (u64::from(height) <= to)
        .then_some(())
        .some_or_client_error(|| "`from` must not be beyond `toBlock`")
}

/// The most prefixes a subscription `from` a position takes. Each live-tail round reduces them and
/// matches nullifiers against all of them; a wallet sends one per unspent DUST nullifier.
const MAX_FROM_PREFIXES: usize = 1024;

/// Reject more than [MAX_FROM_PREFIXES] prefixes on the `from` path with a client error. The
/// deprecated `fromBlock` path keeps taking any number.
fn validate_from_prefix_count(count: usize) -> ApiResult<()> {
    (count <= MAX_FROM_PREFIXES)
        .then_some(())
        .some_or_client_error(|| "with `from`, at most 1024 nullifier prefixes are allowed")
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_FROM_PREFIXES, validate_block_range, validate_from, validate_from_prefix_count,
    };
    use crate::infra::api::v4::position::TransactionPosition;

    #[test]
    fn test_validate_block_range_accepts_valid_ranges() {
        assert!(validate_block_range(0, 0).is_ok());
        assert!(validate_block_range(5, 10).is_ok());
        assert!(validate_block_range(0, u64::MAX).is_ok());
    }

    #[test]
    fn test_validate_block_range_rejects_from_greater_than_to() {
        assert!(validate_block_range(1, 0).is_err());
        assert!(validate_block_range(10, 5).is_err());
        assert!(validate_block_range(u64::MAX, 0).is_err());
    }

    #[test]
    fn validate_from_rejects_a_position_beyond_to_block() {
        let transaction = |height| TransactionPosition::Transaction {
            height,
            transaction_index: 3,
        };
        assert!(validate_from(TransactionPosition::Block { height: 5 }, 5).is_ok());
        assert!(validate_from(transaction(5), 5).is_ok());
        assert!(validate_from(transaction(5), u64::MAX).is_ok());
        assert!(validate_from(TransactionPosition::Block { height: 6 }, 5).is_err());
        assert!(validate_from(transaction(6), 5).is_err());
    }

    #[test]
    fn validate_from_prefix_count_rejects_more_than_the_maximum() {
        assert!(validate_from_prefix_count(1).is_ok());
        assert!(validate_from_prefix_count(MAX_FROM_PREFIXES).is_ok());
        assert!(validate_from_prefix_count(MAX_FROM_PREFIXES + 1).is_err());
    }
}
