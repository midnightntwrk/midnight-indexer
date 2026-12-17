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

use crate::{
    domain::storage::Storage,
    infra::api::{
        ApiResult, ContextExt, OptionExt, ResultExt,
        v4::{HexEncodable, HexEncoded, directives::beta, transaction::Transaction},
    },
};
use async_graphql::{ComplexObject, Context, SimpleObject, Subscription};
use async_stream::try_stream;
use futures::{Stream, StreamExt, TryStreamExt, stream};
use indexer_common::domain::{BlockIndexed, Subscriber};
use log::warn;
use std::{marker::PhantomData, ops::RangeInclusive, pin::pin};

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
    /// The transaction ID (indexer-internal BIGSERIAL, use as resumption cursor).
    pub transaction_id: u64,
    /// The hex-encoded transaction hash (32-byte chain identifier).
    pub transaction_hash: HexEncoded,
    /// The block height containing this transaction.
    pub block_height: u32,
    /// The hex-encoded block hash (use to query block with ledger parameters).
    pub block_hash: HexEncoded,

    #[graphql(skip)]
    _s: PhantomData<S>,
}

#[ComplexObject]
impl<S> DustNullifierTransaction<S>
where
    S: Storage,
{
    /// The transaction containing this nullifier match.
    #[graphql(directive = beta::apply())]
    async fn transaction(&self, cx: &Context<'_>) -> ApiResult<Transaction<S>> {
        let id = self.transaction_id;
        let transaction = cx
            .get_transaction_by_id_loader::<S>()
            .load_one(id)
            .await
            .map_err_into_server_error(|| format!("get transaction by id {id}"))?
            .some_or_server_error(|| format!("transaction with id {id} not found"))?;

        Ok(transaction.into())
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
    async fn dust_nullifier_transactions<'a>(
        &self,
        cx: &'a Context<'a>,
        nullifier_le_bytes_prefixes: Vec<HexEncoded>,
        from_block: Option<u64>,
        to_block: Option<u64>,
    ) -> impl Stream<Item = ApiResult<DustNullifierTransaction<S>>> {
        let storage = cx.get_storage::<S>();
        let subscriber = cx.get_subscriber::<B>();
        let batch_size = cx
            .get_subscription_config()
            .dust_nullifier_transactions
            .batch_size;
        let quotas = cx.get_subscription_quotas();
        let per_connection_counter = cx.get_per_connection_counter();

        let block_indexed_stream = subscriber.subscribe::<BlockIndexed>().await;

        try_stream! {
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

            let from = from_block.unwrap_or(0);
            let to = to_block.unwrap_or(u64::MAX);

            validate_block_range(from, to)?;

            // Subscribe before reading the tip so blocks committed during the historical
            // scan are buffered. The same height can then appear in both sources.
            let tip = storage
                .get_latest_block_height()
                .await
                .map_err_into_server_error(|| "get latest block height")?
                .map(|height| Ok(u64::from(height)));
            let heights = stream::iter(tip).chain(block_indexed_stream.map_ok(|block| block.height));
            let mut ranges = pin!(unscanned_blocks(from, to, heights));
            while let Some(range) = ranges
                .try_next()
                .await
                .map_err_into_server_error(|| "get next BlockIndexed event")?
            {
                let entries = storage
                    .get_dust_nullifier_transactions(
                        &prefix_bytes, *range.start(), *range.end(), batch_size,
                    )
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
                        transaction_id: entry.transaction_id,
                        transaction_hash: entry.transaction_hash.hex_encode(),
                        block_height: entry.block_height,
                        block_hash: entry.block_hash.hex_encode(),
                        _s: PhantomData,
                    };
                }
            }
        }
    }
}

/// Scan each indexed height once, including heights without a matching nullifier.
fn unscanned_blocks<E>(
    mut from: u64,
    to: u64,
    heights: impl Stream<Item = Result<u64, E>>,
) -> impl Stream<Item = Result<RangeInclusive<u64>, E>> {
    try_stream! {
        let mut heights = pin!(heights);
        while let Some(height) = heights.try_next().await? {
            let end = height.min(to);
            if end < from {
                continue;
            }
            yield from..=end;
            if end == to {
                return;
            }
            from = end + 1;
        }
        warn!("stream of BlockIndexed events completed unexpectedly");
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

#[cfg(test)]
mod tests {
    use super::{unscanned_blocks, validate_block_range};
    use futures::{StreamExt, TryStreamExt, stream};

    #[tokio::test]
    async fn scans_each_height_once_across_history_and_live_notifications() {
        // The snapshot covers height 10. Events buffered during the scan may be stale,
        // duplicated, or skip heights. The event past the upper bound must finish the stream.
        let heights = stream::iter([10, 8, 10, 12, 12, 16].map(Ok::<_, ()>))
            .chain(stream::once(async { panic!("polled beyond toBlock") }));
        let ranges: Vec<_> = unscanned_blocks(5, 15, heights)
            .try_collect()
            .await
            .unwrap();
        assert_eq!(ranges, [5..=10, 11..=12, 13..=15]);
    }

    #[tokio::test]
    async fn waits_for_a_future_start_and_finishes_at_the_maximum_height() {
        let heights = stream::iter([0, 5, u64::MAX].map(Ok::<_, ()>));
        let ranges: Vec<_> = unscanned_blocks(u64::MAX, u64::MAX, heights)
            .try_collect()
            .await
            .unwrap();
        assert_eq!(ranges, [u64::MAX..=u64::MAX]);
    }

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
}
