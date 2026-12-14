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

//! Cross-subscriber cache for shielded and unshielded progress polling. Concurrent subscribers
//! for the same wallet or address collapse into a single database hit instead of each polling.
//! Each entry is served for a short time-to-live, after which the next poll re-queries, so a
//! shared value is at most one time-to-live stale.

use crate::{
    domain::{Last, TransactionPosition},
    infra::api::ApiResult,
};
use indexer_common::domain::{ProtocolVersion, UnshieldedAddress, ZswapIndex};
use moka::future::Cache;
use serde::Deserialize;
use std::{future::Future, time::Duration};
use uuid::Uuid;

/// The cached shielded progress: the highest, highest checked and highest relevant zswap
/// end indices.
type ShieldedIndices = (Option<ZswapIndex>, Option<ZswapIndex>, Option<ZswapIndex>);

/// Configuration for the [`ProgressCache`].
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ProgressCacheConfig {
    /// Maximum number of entries, applied independently to the shielded and unshielded caches.
    max_capacity: u64,

    /// How long a cached progress value is served before the next poll re-queries. Kept short
    /// (around the block interval) so a shared value is at most this stale.
    #[serde(with = "humantime_serde")]
    time_to_live: Duration,
}

/// Per-process cache of the most recent progress query result, keyed by wallet ID for
/// shielded subscriptions and by address for unshielded ones.
#[derive(Clone)]
pub struct ProgressCache {
    shielded: Cache<Uuid, ShieldedIndices>,
    /// `UnshieldedAddress` => highest transaction ID for that address.
    unshielded: Cache<UnshieldedAddress, Option<Last<TransactionPosition>>>,
    /// The tip protocol version, shared by all subscribers; a single entry under the unit key.
    protocol_version: Cache<(), Option<ProtocolVersion>>,
}

impl ProgressCache {
    pub fn new(config: ProgressCacheConfig) -> Self {
        let shielded = Cache::builder()
            .max_capacity(config.max_capacity)
            .time_to_live(config.time_to_live)
            .build();
        let unshielded = Cache::builder()
            .max_capacity(config.max_capacity)
            .time_to_live(config.time_to_live)
            .build();

        // Only ever holds the single unit key, so it needs no size bound; the time-to-live is
        // what bounds staleness. A `max_capacity` of one would put the sole entry at the mercy
        // of the admission policy for no benefit.
        let protocol_version = Cache::builder().time_to_live(config.time_to_live).build();

        Self {
            shielded,
            unshielded,
            protocol_version,
        }
    }

    /// Return the cached shielded indices for `wallet_id`, else run `query`, cache and return
    /// its result. Concurrent subscribers for the same wallet collapse into a single database
    /// hit via `try_get_with`; the value is served for at most the configured time-to-live.
    pub async fn shielded_indices(
        &self,
        wallet_id: Uuid,
        query: impl Future<Output = ApiResult<ShieldedIndices>>,
    ) -> ApiResult<ShieldedIndices> {
        self.shielded
            .try_get_with(wallet_id, query)
            .await
            .map_err(|error| (*error).clone())
    }

    /// Return the cached highest transaction ID for `address`, else run `query`, cache and
    /// return its result. Concurrent subscribers for the same address collapse into a single
    /// database hit via `try_get_with`; the value is served for at most the configured
    /// time-to-live.
    pub async fn unshielded_last_transaction(
        &self,
        address: UnshieldedAddress,
        query: impl Future<Output = ApiResult<Option<Last<TransactionPosition>>>>,
    ) -> ApiResult<Option<Last<TransactionPosition>>> {
        self.unshielded
            .try_get_with(address, query)
            .await
            .map_err(|error| (*error).clone())
    }

    /// Return the cached tip protocol version, else run `query`, cache and return its result.
    /// Unlike the other entries this one is not keyed by subscriber: the tip protocol version is
    /// the same for everybody, so all progress streams across all subscriptions collapse into a
    /// single database hit per time-to-live.
    pub async fn protocol_version(
        &self,
        query: impl Future<Output = ApiResult<Option<ProtocolVersion>>>,
    ) -> ApiResult<Option<ProtocolVersion>> {
        self.protocol_version
            .try_get_with((), query)
            .await
            .map_err(|error| (*error).clone())
    }
}

#[cfg(test)]
mod tests {
    use crate::domain::{Last, TransactionPosition};
    use crate::infra::api::{
        ApiError,
        progress_cache::{ProgressCache, ProgressCacheConfig},
    };
    use futures::future::join_all;
    use indexer_common::domain::{ProtocolVersion, UnshieldedAddress, ZswapIndex};
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use uuid::Uuid;

    fn indices() -> super::ShieldedIndices {
        (
            Some(ZswapIndex::from(1)),
            Some(ZswapIndex::from(2)),
            Some(ZswapIndex::from(3)),
        )
    }

    fn config() -> ProgressCacheConfig {
        ProgressCacheConfig {
            max_capacity: 100,
            time_to_live: Duration::from_secs(60),
        }
    }

    #[tokio::test]
    async fn shielded_dedups_within_ttl() {
        let cache = ProgressCache::new(config());
        let wallet_id = Uuid::from_u128(1);
        let calls = AtomicUsize::new(0);
        let query = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ApiError>(indices())
        };

        let first = cache.shielded_indices(wallet_id, query()).await.unwrap();
        let second = cache.shielded_indices(wallet_id, query()).await.unwrap();

        assert_eq!(first, indices());
        assert_eq!(second, first);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second read should hit the cache"
        );
    }

    #[tokio::test]
    async fn shielded_coalesces_concurrent_misses() {
        let cache = ProgressCache::new(config());
        let wallet_id = Uuid::from_u128(1);
        let calls = AtomicUsize::new(0);

        // The slow query keeps the load in flight so all callers overlap on the same cold key.
        let reads = (0..16).map(|_| {
            cache.shielded_indices(wallet_id, async {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok::<_, ApiError>(indices())
            })
        });

        for result in join_all(reads).await {
            assert_eq!(result.unwrap(), indices());
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "concurrent cold misses should coalesce into one query"
        );
    }

    fn last() -> Last<TransactionPosition> {
        Last {
            position: TransactionPosition::Transaction {
                height: 1,
                transaction_index: 0,
            },
            max_id: 7,
        }
    }

    #[tokio::test]
    async fn unshielded_dedups_within_ttl() {
        let cache = ProgressCache::new(config());
        let address = UnshieldedAddress::from([1u8; 32]);
        let calls = AtomicUsize::new(0);
        let query = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ApiError>(Some(last()))
        };

        let first = cache
            .unshielded_last_transaction(address, query())
            .await
            .unwrap();
        let second = cache
            .unshielded_last_transaction(address, query())
            .await
            .unwrap();

        assert_eq!(first, Some(last()));
        assert_eq!(second, first);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second read should hit the cache"
        );
    }

    #[tokio::test]
    async fn protocol_version_dedups_within_ttl() {
        let cache = ProgressCache::new(config());
        let calls = AtomicUsize::new(0);
        let query = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ApiError>(Some(ProtocolVersion::V2_0(2_000_000)))
        };

        let first = cache.protocol_version(query()).await.unwrap();
        let second = cache.protocol_version(query()).await.unwrap();

        assert_eq!(first, Some(ProtocolVersion::V2_0(2_000_000)));
        assert_eq!(second, first);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second read should hit the cache"
        );
    }

    #[tokio::test]
    async fn unshielded_coalesces_concurrent_misses() {
        let cache = ProgressCache::new(config());
        let address = UnshieldedAddress::from([1u8; 32]);
        let calls = AtomicUsize::new(0);

        let reads = (0..16).map(|_| {
            cache.unshielded_last_transaction(address, async {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok::<_, ApiError>(Some(last()))
            })
        });

        for result in join_all(reads).await {
            assert_eq!(result.unwrap(), Some(last()));
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "concurrent cold misses should coalesce into one query"
        );
    }
}
