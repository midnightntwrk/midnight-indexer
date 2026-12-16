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

//! Leases on the ledger states the API's cache serves.
//!
//! This test is its own binary: the ledger DB storages are process-global, so another test in the
//! same process could register its own ledger DB first.

use anyhow::Context;
use indexer_api::domain::LedgerStateCache;
use indexer_common::{
    domain::{LedgerVersion, ProtocolVersion, ledger as domain},
    infra::ledger_db::{self, v1_1},
};
use midnight_storage_core_v1::storage::default_storage;

type LedgerState = domain::LedgerState<v1_1::LedgerDb>;

const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

/// The cache serves a persisted ledger state leased for the caller's walk. Asked for an older one,
/// it serves the newer cached one, leasing that one instead, even once the older one is no longer
/// persisted, and refuses once the newer one is not: it is the served ledger state that must be
/// persisted, not the requested one.
#[tokio::test(flavor = "multi_thread")]
async fn the_cache_leases_what_it_serves() -> anyhow::Result<()> {
    let temp_dir = tempfile::tempdir().context("create tempdir")?;
    let config = ledger_db::Config {
        cache_max_nodes: 1_024,
        cnn_url: temp_dir
            .path()
            .join("ledger-db.sqlite")
            .display()
            .to_string(),
        ..Default::default()
    };
    ledger_db::init(config.clone()).await?;
    let leases = ledger_db::init_read_only(config).await?.with_leases();

    // Persist a ledger state and the one after the next block, and drop them from memory.
    let (older, newer) = {
        let ledger_state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V9)?;
        let (mut ledger_state, older) = ledger_state.persist()?;
        ledger_state.finalize_apply_transactions(1_000)?;
        let (_, newer) = ledger_state.persist()?;
        (older, newer)
    };
    assert_ne!(older, newer);
    let newer_root = LedgerState::arena_root_hash(&newer, LedgerVersion::V9)?;

    // The newer ledger state is served leased, and the lease ends with the caller's walk.
    let cache = LedgerStateCache::new(leases.clone());
    {
        let _served = cache
            .at_least(2, &newer, PROTOCOL_VERSION)
            .await?
            .context("a persisted ledger state is served")?;
        assert_eq!(
            leases.leased().collect::<Vec<_>>(),
            std::slice::from_ref(&newer_root)
        );
    }
    assert_eq!(leases.leased().count(), 0);

    // Asked for the older ledger state, the cache serves the newer one, which is the one leased.
    {
        let _served = cache
            .at_least(1, &older, PROTOCOL_VERSION)
            .await?
            .context("the newer cached ledger state is served")?;
        assert_eq!(
            leases.leased().collect::<Vec<_>>(),
            std::slice::from_ref(&newer_root)
        );
    }
    assert_eq!(leases.leased().count(), 0);

    // The writer unpersists the older ledger state, as when it moves past its retention window
    // after the caller read the tip.
    LedgerState::unpersist(&older, LedgerVersion::V9)?;
    default_storage::<v1_1::LedgerDb>().with_backend(|backend| backend.flush_all_changes_to_db());

    // Asked for the older ledger state, the cache still serves the newer one, which is persisted.
    {
        let _served = cache
            .at_least(1, &older, PROTOCOL_VERSION)
            .await?
            .context("the newer cached ledger state is served")?;
        assert_eq!(leases.leased().collect::<Vec<_>>(), [newer_root]);
    }
    assert_eq!(leases.leased().count(), 0);

    // The writer unpersists the newer ledger state, which stays cached.
    LedgerState::unpersist(&newer, LedgerVersion::V9)?;
    default_storage::<v1_1::LedgerDb>().with_backend(|backend| backend.flush_all_changes_to_db());

    // Asked for the older ledger state, the cache refuses: it would serve the newer one, which is
    // no longer persisted.
    assert!(
        cache.at_least(1, &older, PROTOCOL_VERSION).await?.is_none(),
        "a cached ledger state no longer persisted is not served"
    );
    assert_eq!(leases.leased().count(), 0, "refused leases are not held");

    Ok(())
}
