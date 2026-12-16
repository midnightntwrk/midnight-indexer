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

//! The read-only ledger arena beside the writer's.
//!
//! This test is its own binary: both arenas and the writer's cache counters are process-global,
//! so another test in the same process could register its own ledger DB first or move the counters.

use anyhow::Context;
use indexer_common::{
    domain::{
        LedgerVersion,
        ledger::{ContractState, LedgerState, SerializableExt},
    },
    infra::{
        ledger_db::{self, v1_1},
        pool::sqlite,
    },
};
use midnight_base_crypto_v1::hash::HashOutput;
use midnight_coin_structure_v2::{
    coin::{TokenType as MidnightTokenType, UnshieldedTokenType},
    contract::ContractAddress as ContractAddressV8,
};
use midnight_onchain_runtime_v3::state::ContractState as ContractStateV3;
use midnight_storage_core_v1::storage::default_storage;
use std::time::Duration;

/// The read-only arena works beside the writer without touching it (N6): a load does not wait for
/// a writer holding the ledger DB's write lock, and it neither hits nor misses the writer storage's
/// caches.
#[tokio::test(flavor = "multi_thread")]
async fn read_only_arena_is_independent_of_the_writer() -> anyhow::Result<()> {
    let temp_dir = tempfile::tempdir().context("create tempdir")?;
    let cnn_url = temp_dir
        .path()
        .join("ledger-db.sqlite")
        .display()
        .to_string();
    let config = ledger_db::Config {
        cache_max_nodes: 1_024,
        cnn_url: cnn_url.clone(),
        ..Default::default()
    };
    ledger_db::init(config.clone()).await?;
    ledger_db::init_read_only(config).await?;

    // Written through the writer: a ledger state holding one contract, whose state is captured and
    // persisted with it.
    let address = ContractAddressV8(HashOutput([9; 32])).serialize()?;
    let mut state =
        LedgerState::<v1_1::LedgerDb>::new("undeployed".try_into()?, LedgerVersion::V8)?;
    match &mut state {
        LedgerState::V8 { ledger_state, .. } => {
            let mut contract_state = ContractStateV3::default();
            contract_state.balance = contract_state.balance.insert(
                MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput([7; 32]))),
                1_000_000,
            );
            ledger_state.contract = ledger_state
                .contract
                .insert(ContractAddressV8(HashOutput([9; 32])), contract_state);
        }
        LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
    }
    let (contract_key, _) = state
        .contract_state(&address)?
        .expect("the contract is in the ledger state");
    let (state, ledger_state_key) = state.persist()?;
    drop(state);

    let writer_lookups = || {
        default_storage::<v1_1::LedgerDb>().with_backend(|backend| {
            let stats = backend.get_stats();
            stats.get_cache_hits + stats.get_cache_misses
        })
    };
    let writer_lookups_before = writer_lookups();

    // Hold the ledger DB's write lock from another connection, as a writer mid-block would.
    let blocker_pool = sqlite::SqlitePool::new(sqlite::Config::with_url(cnn_url)).await?;
    let blocker = blocker_pool.begin().await?;

    let loadable = tokio::time::timeout(
        Duration::from_secs(1),
        tokio::task::spawn_blocking(move || {
            LedgerState::<v1_1::LedgerDbRo>::root_loadable(&ledger_state_key, LedgerVersion::V8)
        }),
    )
    .await
    .context("root_loadable must not wait for the writer")???;
    assert!(loadable);

    let contract_state = ContractState::<v1_1::LedgerDbRo>::load_prefetched(&contract_key)?;
    assert_eq!(contract_state.balances().len(), 1);

    blocker.rollback().await?;

    assert_eq!(
        writer_lookups(),
        writer_lookups_before,
        "reads on the read-only arena must not go through the writer's storage"
    );

    Ok(())
}
