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

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOC: indexer_common::Jemalloc = indexer_common::Jemalloc;

mod config;
mod supervisor;

fn main() {
    use indexer_common::telemetry;
    use log::error;
    use std::panic;

    // Handle `--version` before anything else so it works without a config file.
    indexer_common::handle_version_flag!();

    // Initialize logging.
    telemetry::init_logging();

    // Replace the default panic hook with one that uses structured logging at ERROR level.
    panic::set_hook(Box::new(|panic| error!(panic:%; "process panicked")));

    // Run and log any error.
    if let Err(error) = run() {
        let backtrace = error.backtrace();
        let error = format!("{error:#}");
        error!(error, backtrace:%; "process exited with ERROR");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    use crate::{
        config::{Config, InfraConfig},
        supervisor::{Component, ComponentFuture, Policy, supervise},
    };
    use anyhow::Context;
    use chain_indexer::{
        application as chain_app,
        infra::storage as chain_storage,
        pipeline::{self, decode::CpuPool, sourcing::Source},
    };
    use indexer_api::{
        application as api_app,
        infra::{
            api::{
                AxumApi,
                ledger_query_limit::{
                    DEFAULT_MAX_BLOCKING_THREADS, LedgerQueryLimiter, default_permits,
                    validate_permits,
                },
            },
            storage as api_storage,
        },
    };
    use indexer_common::{
        cipher::make_cipher,
        config::ConfigExt,
        infra::{ledger_db, migrations, pool, pub_sub},
        telemetry,
    };
    use log::info;
    use spo_indexer::{
        application as spo_app,
        infra::{spo_client::SPOClient, storage as spo_storage},
    };
    use std::{num::NonZeroUsize, sync::Arc};
    use tokio::{
        runtime::Builder,
        select,
        signal::unix::{SignalKind, signal},
    };
    use wallet_indexer::{application as wallet_app, infra::storage as wallet_storage};

    // Load configuration.
    let Config {
        thread_stack_size,
        max_blocking_threads,
        ledger_query_concurrency,
        application_config,
        spo_config,
        infra_config,
        telemetry_config:
            telemetry::Config {
                tracing_config,
                metrics_config,
            },
    } = Config::load().context("load configuration")?;

    info!(
        application_config:?,
        infra_config:?;
        "starting"
    );

    // Retention/freshness invariant, enforceable here where both configs share a process: the
    // dust generations subscription accepts snapshots up to `max_snapshot_age` blocks old, but
    // the chain-indexer only keeps the newest `ledger_state_retention` blocks' ledger states
    // loadable. If retention does not exceed the freshness window, an accepted snapshot can
    // resolve to garbage-collected state and panic inside storage-core on load.
    let ledger_state_retention = application_config.ledger_state_retention.get();
    let max_snapshot_age = infra_config
        .api_config
        .subscription_config
        .dust_generations
        .max_snapshot_age;
    anyhow::ensure!(
        u64::try_from(ledger_state_retention).unwrap_or(u64::MAX) > u64::from(max_snapshot_age),
        "ledger_state_retention ({ledger_state_retention}) must exceed \
         dust_generations.max_snapshot_age ({max_snapshot_age}): otherwise a snapshot can pass \
         the freshness check yet resolve to garbage-collected ledger state and panic on load"
    );

    let InfraConfig {
        run_migrations,
        storage_config,
        ledger_db_config,
        node_config,
        spo_node_config,
        api_config,
        secret,
    } = infra_config;

    // Cap the blocking pool explicitly (issue #595): a ledger walk occupies a blocking thread for
    // its whole duration via the `block_in_place` core handoff. The chain-indexer,
    // wallet-indexer, spo-indexer and API share this one runtime and this one pool, so bounding
    // API-driven ledger queries also keeps the indexing tasks scheduled under a query storm.
    let max_blocking_threads = max_blocking_threads.unwrap_or(DEFAULT_MAX_BLOCKING_THREADS);

    // API ledger walks go through the read-only ledger storage (`ledger_db::init_read_only`), so
    // the default budgets against its pool, `read_max_connections`; the writer's single
    // connection (`ledger_db::MAX_CONNECTIONS`) serves only the chain-indexer. The walks issue
    // their DB calls one at a time on the read-only arena's lock, so the permits bound resident
    // walks and their blocking threads, not DB parallelism.
    let ledger_db_max_connections =
        NonZeroUsize::new(ledger_db_config.read_max_connections as usize)
            .context("ledger_db.read_max_connections must be at least 1")?;

    // The contract state cache bounds its own arena loads against this same read-only pool, so
    // the ledger bound budgets against it rather than alongside it.
    let contract_state_loads = api_config
        .contract_state_cache_config
        .max_concurrent_loads();

    let ledger_query_permits = ledger_query_concurrency.unwrap_or_else(|| {
        default_permits(
            ledger_db_max_connections,
            contract_state_loads,
            max_blocking_threads,
        )
    });
    validate_permits(ledger_query_permits, max_blocking_threads)
        .context("validate ledger_query_concurrency")?;
    info!(
        max_blocking_threads = max_blocking_threads.get(),
        ledger_db_max_connections = ledger_db_max_connections.get(),
        ledger_query_permits = ledger_query_permits.get();
        "runtime concurrency"
    );
    let ledger_query_limiter = LedgerQueryLimiter::new(ledger_query_permits);

    let runtime = Builder::new_multi_thread()
        .max_blocking_threads(max_blocking_threads.get())
        .enable_all()
        .thread_stack_size(thread_stack_size as usize)
        .build()
        .context("build Tokio runtime")?;

    let result = runtime.block_on(async {
        telemetry::init_tracing(tracing_config);
        let metrics = metrics_config.enabled;
        telemetry::init_metrics(metrics_config);

        let pool = pool::sqlite::SqlitePool::new(storage_config.clone())
            .await
            .context("create DB pool for Sqlite")?;
        if run_migrations {
            migrations::sqlite::run(&pool)
                .await
                .context("run Sqlite migrations")?;
        }
        // Before any component starts, so none indexes into or serves a database of another network.
        chain_app::check_network(
            &chain_storage::Storage::new(pool.clone()),
            application_config.network_id.clone(),
        )
        .await?;

        // The API reads through a query_only pool of its own, so its queries can neither write
        // nor hold the connections the indexers' writes need.
        let read_pool = pool::sqlite::SqlitePool::new(pool::sqlite::Config {
            access: pool::sqlite::Access::QueryOnly,
            ..storage_config.clone()
        })
        .await
        .context("create read-only DB pool for the API")?;

        // Likewise the wallet-indexer's reads, on an instance not shared with the API, so an API
        // query storm cannot slow wallet indexing either.
        let wallet_read_pool = pool::sqlite::SqlitePool::new(pool::sqlite::Config {
            access: pool::sqlite::Access::QueryOnly,
            ..storage_config.clone()
        })
        .await
        .context("create read-only DB pool for the wallet-indexer")?;

        let cipher = make_cipher(secret).context("make cipher")?;

        let pub_sub = pub_sub::in_mem::InMemPubSub::default();

        ledger_db::init(ledger_db_config.clone())
            .await
            .context("initialize ledger db")?;
        // After `init`, which creates and migrates the file the read-only storage opens.
        // With the leases the API takes on the ledger states it reads through its read-only arena,
        // so that the chain-indexer's gc keeps them until the API has finished reading them.
        let leases = ledger_db::init_read_only(ledger_db_config.clone())
            .await
            .context("initialize read-only ledger db")?
            .with_leases();

        // Move the node connection setup *inside* each spawned task so a slow
        // or unreachable URL only blocks its own component, not the whole
        // runtime startup. The previous shape `task::spawn({ ... .await? ... })`
        // ran the .await synchronously in the outer block_on, holding back the
        // indexer-api and wallet-indexer spawns until the node was reachable.
        // Each factory makes a fresh run of its component from clones, once at start and once
        // per restart.
        let chain_indexer = {
            let storage = chain_storage::Storage::new(pool.clone());
            let leases = leases.clone();
            let publisher = pub_sub.publisher();
            let application_config = application_config.clone();
            move || {
                let storage = storage.clone();
                let leases = leases.clone();
                let publisher = publisher.clone();
                let application_config = application_config.clone();
                let node_config = node_config.clone();
                Box::pin(async move {
                    // Before connecting, which can take a while, so a SIGTERM meanwhile ends it.
                    let mut sigterm =
                        signal(SignalKind::terminate()).expect("SIGTERM handler can be registered");
                    let source = select! {
                        source = Source::connect(&node_config.url, (&node_config).into()) => {
                            source.context("connect block source")?
                        }
                        _ = sigterm.recv() => return Ok(()),
                    };
                    let decode_pool = Arc::new(
                        CpuPool::new(
                            application_config.decode_cpu_threads,
                            thread_stack_size as usize,
                        )
                        .context("create decode pool")?,
                    );
                    let blocks =
                        |start| pipeline::finalized_blocks(&source, decode_pool, start, None);
                    chain_app::run(
                        application_config.into(),
                        metrics,
                        blocks,
                        storage,
                        publisher,
                        leases,
                        sigterm,
                    )
                    .await
                }) as ComponentFuture
            }
        };

        let spo_indexer = {
            let storage = spo_storage::Storage::new(pool.clone());
            move || {
                let storage = storage.clone();
                let spo_config = spo_config.clone();
                let spo_node_config = spo_node_config.clone();
                Box::pin(async move {
                    let node = SPOClient::new(spo_node_config.into())
                        .await
                        .context("create SPOClient")?;
                    let sigterm =
                        signal(SignalKind::terminate()).expect("SIGTERM handler can be registered");
                    spo_app::run(spo_config.into(), node, storage, sigterm).await
                }) as ComponentFuture
            }
        };

        let indexer_api = {
            let subscriber = pub_sub.subscriber();
            let storage = api_storage::Storage::new(read_pool.clone());
            let wallet_storage =
                api_storage::WalletStorage::new(cipher.clone(), pool.clone(), read_pool);
            let application_config = application_config.clone();
            move || {
                let api = AxumApi::new(
                    api_config,
                    storage.clone(),
                    wallet_storage.clone(),
                    subscriber.clone(),
                    ledger_query_limiter.clone(),
                    leases.clone(),
                );

                Box::pin(api_app::run(
                    application_config.clone().into(),
                    api,
                    subscriber.clone(),
                )) as ComponentFuture
            }
        };

        let wallet_indexer = {
            let storage = wallet_storage::Storage::new(cipher, pool, wallet_read_pool);
            let publisher = pub_sub.publisher();
            let subscriber = pub_sub.subscriber();
            move || {
                let sigterm =
                    signal(SignalKind::terminate()).expect("SIGTERM handler can be registered");

                Box::pin(wallet_app::run(
                    application_config.clone().into(),
                    storage.clone(),
                    publisher.clone(),
                    subscriber.clone(),
                    sigterm,
                )) as ComponentFuture
            }
        };

        // Registered before any component runs, so shutdown counts as begun from the first
        // SIGTERM even if no component has returned yet.
        let mut sigterm = signal(SignalKind::terminate()).context("register SIGTERM handler")?;

        let components = vec![
            Component {
                name: "chain-indexer",
                policy: Policy::Fatal,
                factory: Box::new(chain_indexer),
            },
            Component {
                name: "spo-indexer",
                policy: Policy::Restartable,
                factory: Box::new(spo_indexer),
            },
            Component {
                name: "wallet-indexer",
                policy: Policy::Restartable,
                factory: Box::new(wallet_indexer),
            },
            Component {
                name: "indexer-api",
                policy: Policy::Restartable,
                factory: Box::new(indexer_api),
            },
        ];

        supervise(components, async move {
            sigterm.recv().await;
        })
        .await?;

        info!("indexer shut down");

        Ok(())
    });

    // Components aborted at the end of the shutdown grace period may leave blocking work behind;
    // do not wait for it.
    runtime.shutdown_background();

    result
}
