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

//! Leases on ledger states against the writer's gc.
//!
//! This test is its own binary: the ledger DB storages are process-global, so another test in the
//! same process could register its own ledger DB first.

use anyhow::Context;
use indexer_common::{
    domain::{LedgerVersion, ledger as domain},
    infra::ledger_db::{self, v1_1},
};
use midnight_storage_core_v1::storage::default_storage;
use std::time::Duration;

const GC_BOUND: Duration = Duration::from_secs(60);

type LedgerState = domain::LedgerState<v1_1::LedgerDb>;

/// A ledger state is leasable while persisted. Unpersisted while leased, as when it leaves the
/// writer's retention window during a reader's walk, it keeps its nodes through gc until the lease
/// is dropped, and loses them after.
#[tokio::test(flavor = "multi_thread")]
async fn gc_keeps_a_leased_ledger_state_until_released() -> anyhow::Result<()> {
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

    // Persist a state and drop it from memory, so only the ledger DB holds its nodes.
    let key = {
        let state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V9)?;
        let (_state, key) = state.persist()?;
        key
    };
    let root = LedgerState::arena_root_hash(&key, LedgerVersion::V9)?;

    {
        // A reader leases the persisted state for the rest of this scope.
        let _lease = leases
            .lease(&root)
            .await?
            .context("a persisted state can be leased")?;
        assert_eq!(leases.leased().count(), 1);

        // The writer unpersists the state. The unpersist reaches the ledger DB, which leases and
        // gc read the roots from, with the next flush; a writer's comes with the next block's
        // persist.
        LedgerState::unpersist(&key, LedgerVersion::V9)?;
        default_storage::<v1_1::LedgerDb>()
            .with_backend(|backend| backend.flush_all_changes_to_db());

        assert!(
            leases.lease(&root).await?.is_none(),
            "a state no longer persisted cannot be leased"
        );
        assert_eq!(leases.leased().count(), 1, "a refused lease is not held");

        // Unpersisted but still leased, the state survives gc.
        tokio::task::block_in_place(|| LedgerState::gc(GC_BOUND, leases.leased()));
        assert!(
            LedgerState::root_loadable(&key, LedgerVersion::V9)?,
            "gc keeps a leased state"
        );
    }

    // The lease ended with its scope, so gc culls the unpersisted state.
    assert_eq!(leases.leased().count(), 0);
    let culled = tokio::task::block_in_place(|| LedgerState::gc(GC_BOUND, leases.leased()));
    assert!(culled > 0, "gc culls the state once released");
    assert!(
        !LedgerState::root_loadable(&key, LedgerVersion::V9)?,
        "the released state is gone"
    );

    Ok(())
}
