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

//! Blocks produced by the node 1.0 runtime — the runtime mainnet upgraded to at block
//! 1_774_492 (protocol version 1_000_000) — must be ingestible. Indexer versions without
//! node 1.0 support fail here, either with `ProtocolVersionError::Unsupported(1_000_000)`
//! or with subxt metadata validation errors.

#![cfg(any(feature = "cloud", feature = "standalone"))]

use anyhow::Context;
use chain_indexer::{
    application::make_transaction,
    domain::{BlockRef, node::Transaction},
    infra::subxt_node::Config,
    pipeline::{self, decode::CpuPool, sourcing::Source},
};
use fs_extra::dir::{CopyOptions, copy};
use futures::{StreamExt, TryStreamExt, stream};
#[cfg(feature = "cloud")]
use indexer_common::testing::POSTGRES_IMAGE_TAG;
use std::{fs, num::NonZeroUsize, path::Path, pin::pin, sync::Arc, time::Duration};
use testcontainers::{
    ContainerAsync, ContainerRequest, GenericImage, ImageExt,
    core::{Mount, WaitFor},
    runners::AsyncRunner,
};
use walkdir::WalkDir;

const NODE_IMAGE: &str = "ghcr.io/midnightntwrk/midnight-node";

/// The node version running the same runtime (identical metadata) as mainnet after the
/// upgrade at block 1_774_492.
///
/// Not in `NODE_VERSIONS`; its `.node/` snapshot is kept for this test alone.
const NODE_VERSION: &str = "1.0.0";

#[tokio::test(flavor = "multi_thread")]
async fn test_source_node_1_0() -> anyhow::Result<()> {
    let _ledger_db = init_ledger_db().await?;
    let node = start_node().await?;

    let source = Source::connect(&node.url, (&config(&node.url)).into())
        .await
        .context("connect block source")?;
    let pool = Arc::new(CpuPool::new(NonZeroUsize::MIN).context("create decode pool")?);

    let (blocks, _) = pipeline::finalized_blocks(&source, pool, None, Some(2));
    let mut blocks = pin!(blocks);
    for _ in 0..3 {
        let block = blocks
            .try_next()
            .await
            .context("get next block")?
            .context("block stream must not end")?;
        assert_eq!(u32::from(block.protocol_version), 1_000_000);
    }

    // Only the new JSON-RPC spec's methods are called.
    let legacy = source
        .counters()
        .counts()
        .into_keys()
        .filter(|key| {
            ["chain_", "state_", "system_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
        .collect::<Vec<_>>();
    assert!(legacy.is_empty(), "legacy methods called: {legacy:?}");

    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn test_source_requires_archive() -> anyhow::Result<()> {
    // The dev preset's arguments, pruning state and blocks instead of archiving them. The node
    // refuses to open the archived snapshot with another pruning mode, so it starts on an empty
    // base path.
    let args = [
        "--base-path",
        "/tmp/node",
        "--dev",
        "--node-key",
        "0000000000000000000000000000000000000000000000000000000000000001",
        "--rpc-external",
        "--rpc-cors=all",
        "--state-pruning",
        "256",
        "--blocks-pruning",
        "256",
    ];
    let node = start_bare_node(&args.join(" ")).await?;

    let Err(error) = Source::connect(&node.url, (&config(&node.url)).into()).await else {
        panic!("connecting to a node without archive pruning must fail");
    };
    let error = format!("{:#}", anyhow::Error::from(error));
    assert!(error.contains("archive_v1_"), "{error}");
    assert!(error.contains("--state-pruning archive"), "{error}");

    Ok(())
}

/// A running node container of [NODE_VERSION], and the copy of its `.node` snapshot it runs on, if
/// any.
struct Node {
    url: String,
    _container: ContainerAsync<GenericImage>,
    _snapshot: Option<tempfile::TempDir>,
}

/// Start a [NODE_VERSION] node on a copy of its snapshot with the dev preset.
async fn start_node() -> anyhow::Result<Node> {
    let node_dir = Path::new(&format!("{}/../.node", env!("CARGO_MANIFEST_DIR")))
        .join(NODE_VERSION)
        .canonicalize()
        .context("create path to node directory")?;
    let snapshot = tempfile::tempdir().context("create tempdir")?;
    copy(&node_dir, &snapshot, &CopyOptions::default())
        .context("copy .node directory into tempdir")?;

    // The node container runs as non-root user (appuser), so the bind-mounted directory
    // must be writable by all users.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let chain_dir = snapshot.path().join(NODE_VERSION).join("chain");
        if chain_dir.exists() {
            for entry in WalkDir::new(&chain_dir) {
                let entry = entry.context("walk chain directory")?;
                let path = entry.path();
                let mode = if path.is_dir() { 0o777 } else { 0o666 };
                fs::set_permissions(path, fs::Permissions::from_mode(mode))
                    .with_context(|| format!("set permissions on {}", path.display()))?;
            }
        }
    }

    let node_path = snapshot.path().join(NODE_VERSION).display().to_string();
    let image = node_image().with_mount(Mount::bind_mount(node_path, "/node"));
    run_node(image, Some(snapshot)).await
}

/// Start a [NODE_VERSION] node with the dev preset's arguments replaced by `args`, on no snapshot.
async fn start_bare_node(args: &str) -> anyhow::Result<Node> {
    run_node(node_image().with_env_var("ARGS", args), None).await
}

/// The [NODE_VERSION] node image with the dev preset.
fn node_image() -> ContainerRequest<GenericImage> {
    GenericImage::new(NODE_IMAGE, NODE_VERSION)
        .with_wait_for(WaitFor::message_on_stderr("9944"))
        .with_env_var("SHOW_CONFIG", "false")
        .with_env_var("CFG_PRESET", "dev")
}

/// Run a node container from `image`, on `snapshot` if given.
async fn run_node(
    image: ContainerRequest<GenericImage>,
    snapshot: Option<tempfile::TempDir>,
) -> anyhow::Result<Node> {
    let container = image.start().await.context("start node container")?;
    let port = container
        .get_host_port_ipv4(9944)
        .await
        .context("get node port")?;

    Ok(Node {
        url: format!("ws://localhost:{port}"),
        _container: container,
        _snapshot: snapshot,
    })
}

fn config(url: &str) -> Config {
    Config {
        url: url.to_owned(),
        reconnect_max_delay: Duration::from_secs(1),
        reconnect_max_attempts: 1,
        subscription_recovery_timeout: Duration::from_secs(30),
        source_chunk_size: NonZeroUsize::new(64).unwrap(),
        source_chunks_ahead: NonZeroUsize::new(8).unwrap(),
        rpc_batch_size: NonZeroUsize::new(64).unwrap(),
        rpc_batches_in_flight: NonZeroUsize::new(16).unwrap(),
    }
}

/// Ingest the exact mainnet blocks at the runtime upgrade boundary via the public mainnet
/// RPC. This covers both v4.0.x outage failure modes on the very blocks where they occurred:
/// block 1_774_491 contains a contract call, so ingesting it exercises decoding a block whose
/// content runtime differs from its state runtime ("The static Runtime API address used is not
/// compatible with the live chain" on v4.0.x); block 1_774_492 is the first block built by the
/// 1.0 runtime ("unsupported protocol version 1000000" on v4.0.x).
///
/// Requires network access, hence ignored by default; run explicitly:
/// `cargo nextest run -p chain-indexer --features cloud --run-ignored all -E
/// 'test(test_mainnet_runtime_upgrade_boundary)'`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires network access to the public mainnet RPC"]
async fn test_mainnet_runtime_upgrade_boundary() -> anyhow::Result<()> {
    const CONTRACT_ADDRESS: &str =
        "9ef16e583fbc361ba6016b2751e6f26a5ab2bbf2f7102ea5e28dc8810696eb9c";

    let _ledger_db = init_ledger_db().await?;

    let config = Config {
        url: "wss://rpc.mainnet.midnight.network".to_string(),
        reconnect_max_delay: Duration::from_secs(1),
        reconnect_max_attempts: 3,
        subscription_recovery_timeout: Duration::from_secs(30),
        source_chunk_size: NonZeroUsize::new(64).unwrap(),
        source_chunks_ahead: NonZeroUsize::new(8).unwrap(),
        rpc_batch_size: NonZeroUsize::new(64).unwrap(),
        rpc_batches_in_flight: NonZeroUsize::new(16).unwrap(),
    };
    let source = Source::connect(&config.url, (&config).into())
        .await
        .context("connect block source")?;
    let pool = Arc::new(CpuPool::new(NonZeroUsize::MIN).context("create decode pool")?);

    let after = BlockRef {
        hash: const_hex::decode_to_array::<_, 32>(
            "e23dc07f65b1194d134b6d9b3c2f7433329d0512896a1c4543048a166d4fabd9",
        )
        .expect("valid block hash")
        .into(),
        height: 1_774_490,
    };
    let (blocks, _) = pipeline::finalized_blocks(&source, pool, Some(after), Some(1_774_492));
    let mut blocks = pin!(blocks);

    let block = blocks
        .try_next()
        .await
        .context("get mainnet block 1_774_491")?
        .context("block stream must not end")?;
    assert_eq!(block.height, 1_774_491);
    assert_eq!(u32::from(block.protocol_version), 22_000);
    let transactions = stream::iter(block.transactions)
        .then(|(phase, hash, transaction, outcome)| async move {
            make_transaction(transaction, hash, block.protocol_version)
                .await
                .map(|transaction| (phase, transaction, outcome))
        })
        .try_collect::<Vec<_>>()
        .await
        .context("make transactions of mainnet block 1_774_491")?;
    let contract_action = transactions
        .iter()
        .filter_map(|(_, transaction, _)| match transaction {
            Transaction::Regular(transaction) => Some(&transaction.contract_actions),
            Transaction::System(_) => None,
        })
        .flatten()
        .find(|contract_action| {
            contract_action.address.as_ref()
                == const_hex::decode(CONTRACT_ADDRESS).expect("valid address")
        })
        .context("mainnet block 1_774_491 must contain the known contract call")?;
    // Contract state is not fetched from the node: it is captured from the indexer's own ledger
    // state once per block, after all transactions are applied, so an action coming straight off
    // the block stream carries no key yet. Asserting that guards against reintroducing a
    // per-action runtime API call here.
    assert!(contract_action.state_key.is_none());
    assert!(contract_action.zswap_state_key.is_none());

    let block = blocks
        .try_next()
        .await
        .context("get mainnet block 1_774_492")?
        .context("block stream must not end")?;
    assert_eq!(block.height, 1_774_492);
    assert_eq!(u32::from(block.protocol_version), 1_000_000);

    Ok(())
}

#[cfg(feature = "cloud")]
async fn init_ledger_db()
-> anyhow::Result<testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>> {
    use indexer_common::infra::{
        ledger_db, migrations,
        pool::postgres::{Config, PostgresPool},
    };
    use sqlx::postgres::PgSslMode;
    use testcontainers_modules::postgres::Postgres;

    let postgres_container = Postgres::default()
        .with_db_name("indexer")
        .with_user("indexer")
        .with_password("postgres")
        .with_tag(POSTGRES_IMAGE_TAG)
        .start()
        .await
        .context("start Postgres container")?;
    let postgres_port = postgres_container
        .get_host_port_ipv4(5432)
        .await
        .context("get Postgres port")?;

    let config = Config {
        host: "localhost".to_string(),
        port: postgres_port,
        dbname: "indexer".to_string(),
        user: "indexer".to_string(),
        password: "postgres".to_string().into(),
        sslmode: PgSslMode::Prefer,
        max_connections: 10,
        idle_timeout: Duration::from_secs(60),
        max_lifetime: Duration::from_secs(5 * 60),
        test_before_acquire: true,
    };
    let pool = PostgresPool::new(config)
        .await
        .context("create PostgresPool")?;
    migrations::postgres::run(&pool)
        .await
        .context("run Postgres migrations")?;

    ledger_db::init(
        ledger_db::Config {
            cache_max_nodes: 1_024,
        },
        pool,
    );

    Ok(postgres_container)
}

#[cfg(feature = "standalone")]
async fn init_ledger_db() -> anyhow::Result<tempfile::TempDir> {
    use indexer_common::infra::ledger_db;

    let temp_dir = tempfile::tempdir().context("create tempdir")?;
    let cnn_url = temp_dir
        .path()
        .join("ledger-db.sqlite")
        .display()
        .to_string();

    ledger_db::init(ledger_db::Config {
        cache_max_nodes: 1_024,
        cnn_url,
    })
    .await
    .context("init ledger db")?;

    Ok(temp_dir)
}
