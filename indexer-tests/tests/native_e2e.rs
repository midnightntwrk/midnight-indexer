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

use anyhow::Context;
use futures::StreamExt;
use nix::{
    sys::signal::{self, Signal},
    unistd::Pid,
};
use std::{
    env, fs,
    io::Read,
    net::TcpListener,
    path::Path,
    pin::pin,
    process::{Child, Command, ExitStatus, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use testcontainers::{
    ContainerAsync, GenericImage, ImageExt,
    core::{Mount, WaitFor},
    runners::AsyncRunner,
};
use tokio::time::sleep;
use walkdir::WalkDir;

const API_READY_TIMEOUT: Duration = Duration::from_secs(30);
/// The supervisor's `SHUTDOWN_GRACE` plus a margin for the process to exit.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(60 + 5);
/// An address nothing listens on.
const UNREACHABLE_URL: &str = "ws://127.0.0.1:9";

// The `NODE_IMAGE` environment variable overrides the default.
static NODE_IMAGE: LazyLock<String> = LazyLock::new(|| {
    env::var("NODE_IMAGE").unwrap_or_else(|_| "ghcr.io/midnightntwrk/midnight-node".to_owned())
});

static LATEST_NODE_VERSION: LazyLock<String> = LazyLock::new(|| {
    let node_versions_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../NODE_VERSIONS");
    let node_versions = fs::read_to_string(&node_versions_path).unwrap_or_else(|error| {
        panic!(
            "cannot read node versions file at {}: {error}",
            node_versions_path.display()
        );
    });
    node_versions
        .lines()
        .last()
        .expect("node versions must not be empty")
        .to_string()
});

static WS_DIR: LazyLock<String> = LazyLock::new(|| format!("{}/..", env!("CARGO_MANIFEST_DIR")));
static TARGET_DIR: LazyLock<String> = LazyLock::new(|| {
    env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{}/target", *WS_DIR))
});

/// Setup for e2e testing using workspace executables built by cargo. Sets up the Indexer, a single
/// process. This is intended to be executed locally
/// (`just test`) as well as on CI. This setup is also intended to be used for test coverage
/// measurements using `cargo llvm-cov`.
#[tokio::test]
async fn main() -> anyhow::Result<()> {
    /// Run a GraphQL operation against the API and return its `data`, failing on any error.
    async fn graphql(
        api_port: u16,
        query: &str,
        variables: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let response = reqwest::Client::new()
            .post(format!("http://localhost:{api_port}/api/v4/graphql"))
            .json(&serde_json::json!({ "query": query, "variables": variables }))
            .send()
            .await
            .context("send GraphQL request")?
            .json::<serde_json::Value>()
            .await
            .context("read GraphQL response")?;
        anyhow::ensure!(
            response.get("errors").is_none(),
            "GraphQL errors: {}",
            response["errors"]
        );
        Ok(response["data"].clone())
    }

    // Start node.
    let node_handle = start_node().await?;
    println!("Node started");

    // Start Indexer.
    let data_dir = tempfile::tempdir().context("cannot create tempdir")?;
    let (mut indexer, api_port) =
        start(&node_handle.node_url, data_dir.path()).context("start midnight-indexer")?;
    println!("Indexer started");

    // Wait for indexer-api to become ready.
    wait_for_api_ready(api_port, API_READY_TIMEOUT).await?;
    println!("Indexer API ready");

    // A wallet session only this run's database knows: a fresh database after the restart, e.g.
    // replaying from genesis, would serve everything below but not this session.
    let session_id = graphql(
        api_port,
        "mutation Connect($viewingKey: ViewingKey!) { connect(viewingKey: $viewingKey) }",
        serde_json::json!({ "viewingKey": indexer_tests::e2e::viewing_key(&"undeployed".try_into().unwrap()) }),
    )
    .await
    .context("connect a wallet")?["connect"]
        .as_str()
        .context("connect returned no session ID")?
        .to_owned();

    // Terminate Indexer, then start it again on the same data directory.
    signal::kill(Pid::from_raw(indexer.id() as i32), Signal::SIGTERM)
        .context("terminate Indexer")?;
    indexer.wait().context("wait for Indexer termination")?;
    let (mut indexer, api_port) =
        start(&node_handle.node_url, data_dir.path()).context("start midnight-indexer again")?;
    println!("Indexer started again");

    // Wait for indexer-api to become ready again.
    wait_for_api_ready(api_port, API_READY_TIMEOUT).await?;
    println!("Indexer API ready again");

    // The session from before the restart is still known, so the database is the same one.
    graphql(
        api_port,
        "mutation Disconnect($sessionId: HexEncoded!) { disconnect(sessionId: $sessionId) }",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
    .context("disconnect the wallet connected before the restart")?;

    // Run the tests.
    let result = indexer_tests::e2e::run(
        "undeployed".try_into().unwrap(),
        "localhost",
        api_port,
        false,
    )
    .await;

    // Keep a `blocks` subscription open across the shutdown: axum waits for open connections, so
    // the API is the straggler the supervisor aborts once the shutdown grace has passed.
    let blocks = indexer_tests::graphql_ws_client::subscribe_raw(
        &format!("ws://localhost:{api_port}/api/v4/graphql/ws"),
        "Blocks",
        "subscription Blocks { blocks { height } }",
        serde_json::json!({}),
    )
    .await
    .context("subscribe to blocks")?;
    let mut blocks = pin!(blocks);
    blocks
        .next()
        .await
        .context("blocks subscription ended before its first block")?
        .context("receive first block")?;

    // Terminate Indexer using SIGTERM and wait which is imporant for coverage data to be written
    // and to avoid zombie processes.
    let shutdown_started = Instant::now();
    signal::kill(Pid::from_raw(indexer.id() as i32), Signal::SIGTERM)
        .context("terminate Indexer")?;
    let status = wait_with_timeout(&mut indexer, SHUTDOWN_TIMEOUT).await?;

    result?;
    anyhow::ensure!(
        status.code() == Some(0),
        "Indexer exited with {status} on SIGTERM"
    );
    println!(
        "Indexer exited 0 on SIGTERM after {:?}",
        shutdown_started.elapsed()
    );

    Ok(())
}

/// A chain-indexer that cannot index from its node is fatal: the process exits 1. A node without
/// the archive RPC methods is one, as the chain-indexer refuses to start against it; an unreachable
/// node is not, as the chain-indexer waits for it.
#[tokio::test]
async fn exits_1_on_node_without_archive_methods() -> anyhow::Result<()> {
    let node_url = start_node_without_archive_methods().await?;
    let data_dir = tempfile::tempdir().context("cannot create tempdir")?;
    let indexer = indexer_command(&node_url, data_dir.path())?
        .0
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawn midnight-indexer process")?;

    let (status, output) = wait_for_output(indexer, Duration::from_secs(60)).await?;
    anyhow::ensure!(status.code() == Some(1), "expected exit 1, got {status}");
    anyhow::ensure!(
        output.contains("chain-indexer exited with ERROR")
            && output.contains("lacks the required RPC methods"),
        "expected the chain-indexer to fail on the missing methods, got: {output}"
    );

    Ok(())
}

/// A retention that does not exceed `max_snapshot_age` is a configuration error: exit 1 with an
/// error message, not a panic.
#[tokio::test]
async fn invalid_retention_config_exits_1() -> anyhow::Result<()> {
    let data_dir = tempfile::tempdir().context("cannot create tempdir")?;
    let indexer = indexer_command(UNREACHABLE_URL, data_dir.path())?
        .0
        .env("APP__APPLICATION__LEDGER_STATE_RETENTION", "10")
        .env(
            "APP__INFRA__API__SUBSCRIPTION__DUST_GENERATIONS__MAX_SNAPSHOT_AGE",
            "500",
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawn midnight-indexer process")?;

    let (status, output) = wait_for_output(indexer, Duration::from_secs(60)).await?;
    anyhow::ensure!(status.code() == Some(1), "expected exit 1, got {status}");
    anyhow::ensure!(
        output.contains("ledger_state_retention (10) must exceed"),
        "expected the retention error, got: {output}"
    );
    anyhow::ensure!(
        !output.contains("panicked"),
        "expected no panic, got: {output}"
    );

    Ok(())
}

/// A failing spo-indexer is restarted without stopping chain indexing: the API becomes ready, the
/// restarted spo-indexer runs (and fails again, so a second restart is counted), and the
/// chain-indexer indexes a new block meanwhile.
#[tokio::test]
async fn spo_failure_restarts_without_stopping_indexing() -> anyhow::Result<()> {
    let node_handle = start_node().await?;
    let data_dir = tempfile::tempdir().context("cannot create tempdir")?;
    let metrics_port = find_free_port()?;
    let (mut command, api_port) = indexer_command(&node_handle.node_url, data_dir.path())?;
    let mut indexer = command
        .env("APP__INFRA__SPO_NODE__URL", UNREACHABLE_URL)
        .env("APP__INFRA__SPO_NODE__RECONNECT_MAX_ATTEMPTS", "1")
        .env("APP__TELEMETRY__METRICS__ENABLED", "true")
        .env("APP__TELEMETRY__METRICS__PORT", metrics_port.to_string())
        .spawn()
        .context("spawn midnight-indexer process")?;

    let result = async {
        wait_for_api_ready(api_port, API_READY_TIMEOUT).await?;
        wait_for_spo_restarts(metrics_port, 2, Duration::from_secs(60)).await?;
        let height = indexed_height(api_port).await?;
        wait_for_indexed_height_above(api_port, height, Duration::from_secs(60)).await
    }
    .await;

    let _ = signal::kill(Pid::from_raw(indexer.id() as i32), Signal::SIGTERM);
    let _ = indexer.wait();

    result
}

/// A WebSocket JSON-RPC server answering every call, alone or in a batch, as `rpc_methods` of a
/// node that is not an archive node: it serves no method at all. Returns its URL.
async fn start_node_without_archive_methods() -> anyhow::Result<String> {
    use futures::SinkExt;
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    fn answer(call: &Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": call["id"], "result": { "methods": [] } })
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("bind fake node")?;
    let address = listener.local_addr().context("get fake node address")?;

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut socket) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(message)) = socket.next().await {
                    // The client pings as soon as it connects, and tungstenite queues the pong.
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(request) = serde_json::from_str::<Value>(&text) else {
                        return;
                    };
                    let response = match request {
                        Value::Array(calls) => Value::Array(calls.iter().map(answer).collect()),
                        call => answer(&call),
                    };
                    if socket
                        .send(Message::Text(response.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });

    Ok(format!("ws://{address}"))
}

struct NodeHandle {
    node_url: String,

    // Needed to extend the lifetime over the execution of `start_node`.
    _temp_dir: TempDir,

    // Needed to extend the lifetime over the execution of `start_node`.
    _node_container: ContainerAsync<GenericImage>,
}

async fn start_node() -> anyhow::Result<NodeHandle> {
    use fs_extra::dir::{CopyOptions, copy};

    let node_dir = Path::new(&format!("{}/../.node", env!("CARGO_MANIFEST_DIR")))
        .join(LATEST_NODE_VERSION.trim())
        .canonicalize()
        .context("create path to node directory")?;
    let temp_dir = tempfile::tempdir().context("cannot create tempdir")?;
    copy(&node_dir, &temp_dir, &CopyOptions::default())
        .context("copy .node directory into tempdir")?;

    // Make chain directory writable by container user (appuser).
    // The new node container runs as non-root user (appuser) for security,
    // so the bind-mounted directory needs to be writable by all users.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let chain_dir = temp_dir
            .path()
            .join(LATEST_NODE_VERSION.trim())
            .join("chain");
        if chain_dir.exists() {
            fs::set_permissions(&chain_dir, fs::Permissions::from_mode(0o777))
                .context("set permissions on chain directory")?;

            // Recursively set permissions on all subdirectories and files.
            for entry in WalkDir::new(&chain_dir) {
                let entry = entry.context("walk chain directory")?;
                let path = entry.path();
                let mode = if path.is_dir() { 0o777 } else { 0o666 };
                fs::set_permissions(path, fs::Permissions::from_mode(mode))
                    .with_context(|| format!("set permissions on {}", path.display()))?;
            }
        }
    }

    let node_path = temp_dir
        .path()
        .join(LATEST_NODE_VERSION.trim())
        .display()
        .to_string();

    let node_image = GenericImage::new(NODE_IMAGE.as_str(), LATEST_NODE_VERSION.trim())
        .with_wait_for(WaitFor::message_on_stderr("9944"))
        .with_mount(Mount::bind_mount(node_path, "/node"))
        .with_env_var("SHOW_CONFIG", "false")
        .with_env_var("CFG_PRESET", "dev");
    // Docker Desktop for Mac's VirtioFS bind mounts make the node's Landlock sandbox deny writes
    // to its own base path (midnightntwrk/midnight-node#2600).
    let node_image = if cfg!(target_os = "macos") {
        node_image.with_env_var("LANDLOCK", "false")
    } else {
        node_image
    };

    let node_container = node_image.start().await.context("start node container")?;

    let node_port = node_container
        .get_host_port_ipv4(9944)
        .await
        .context("failed to get node port")?;
    let node_url = format!("ws://localhost:{node_port}");

    Ok(NodeHandle {
        node_url,
        _temp_dir: temp_dir,
        _node_container: node_container,
    })
}

fn start(node_url: &str, data_dir: &Path) -> anyhow::Result<(Child, u16)> {
    let (mut command, api_port) = indexer_command(node_url, data_dir)?;
    command
        .spawn()
        .context("spawn midnight-indexer process")
        .map(|child| (child, api_port))
}

/// The midnight-indexer command for the given node and data directory, with a free API port.
fn indexer_command(node_url: &str, data_dir: &Path) -> anyhow::Result<(Command, u16)> {
    let api_port = find_free_port()?;
    let sqlite_file = data_dir.join("indexer.sqlite").display().to_string();
    let sqlite_ledger_db_file = data_dir.join("ledger-db.sqlite").display().to_string();

    let mut command = Command::new(format!("{}/debug/midnight-indexer", *TARGET_DIR));
    command
        .env(
            "RUST_LOG",
            "midnight_indexer=info,chain_indexer=info,indexer_api=info,wallet_indexer=debug,fastrace_opentelemetry=off,error",
        )
        .env(
            "CONFIG_FILE",
            format!("{}/midnight-indexer/config.yaml", *WS_DIR),
        )
        .env("APP__INFRA__API__PORT", api_port.to_string())
        .env("APP__INFRA__API__MAX_COMPLEXITY", "600")
        .env("APP__INFRA__NODE__URL", node_url)
        .env("APP__INFRA__SPO_NODE__BLOCKFROST_ID", "e2e-test-dummy")
        .env("APP__INFRA__STORAGE__CNN_URL", sqlite_file)
        .env("APP__INFRA__LEDGER_DB__CNN_URL", sqlite_ledger_db_file)
        .env("APP__TELEMETRY__TRACING__ENABLED", "true");

    Ok((command, api_port))
}

/// Wait for the process to exit, failing (after killing it) if it has not within `timeout`.
async fn wait_with_timeout(child: &mut Child, timeout: Duration) -> anyhow::Result<ExitStatus> {
    let start_time = Instant::now();
    while start_time.elapsed() < timeout {
        if let Some(status) = child.try_wait().context("poll midnight-indexer")? {
            return Ok(status);
        }
        sleep(Duration::from_millis(100)).await;
    }

    let _ = child.kill();
    let _ = child.wait();
    anyhow::bail!("midnight-indexer has not exited within {timeout:?}")
}

/// Wait for the process, spawned with piped stdout and stderr, to exit within `timeout`, and
/// return its exit status and its stdout and stderr together. On timeout the process is killed
/// and reaped, as by [wait_with_timeout].
async fn wait_for_output(
    mut child: Child,
    timeout: Duration,
) -> anyhow::Result<(ExitStatus, String)> {
    // Drained while waiting, so the process never blocks on a full pipe. Its exit closes both,
    // which ends the readers.
    let stdout = drain(child.stdout.take().context("stdout is not piped")?);
    let stderr = drain(child.stderr.take().context("stderr is not piped")?);

    let status = wait_with_timeout(&mut child, timeout).await?;
    let text = [stdout, stderr]
        .map(|reader| String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned())
        .concat();
    Ok((status, text))
}

/// Read `pipe` to its end on a thread of its own.
fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut output = Vec::new();
        let _ = pipe.read_to_end(&mut output);
        output
    })
}

/// The height of the latest block the API serves.
async fn indexed_height(api_port: u16) -> anyhow::Result<u64> {
    let response = reqwest::Client::new()
        .post(format!("http://localhost:{api_port}/api/v4/graphql"))
        .json(&serde_json::json!({ "query": "{ block { height } }" }))
        .send()
        .await
        .context("query the latest block")?
        .json::<serde_json::Value>()
        .await
        .context("read the latest block")?;
    response["data"]["block"]["height"]
        .as_u64()
        .with_context(|| format!("no block height in {response}"))
}

/// Wait until the API serves a block above `height`.
async fn wait_for_indexed_height_above(
    api_port: u16,
    height: u64,
    timeout: Duration,
) -> anyhow::Result<()> {
    let start_time = Instant::now();
    while start_time.elapsed() < timeout {
        if indexed_height(api_port)
            .await
            .is_ok_and(|indexed| indexed > height)
        {
            return Ok(());
        }
        sleep(Duration::from_millis(500)).await;
    }

    anyhow::bail!("no block above height {height} indexed within {timeout:?}")
}

/// Wait until the metrics endpoint counts at least `restarts` spo-indexer restarts.
async fn wait_for_spo_restarts(
    metrics_port: u16,
    restarts: u64,
    timeout: Duration,
) -> anyhow::Result<()> {
    let client = reqwest::Client::new();
    let metrics_url = format!("http://localhost:{metrics_port}/metrics");

    let start_time = Instant::now();
    while start_time.elapsed() < timeout {
        if let Ok(response) = client.get(&metrics_url).send().await
            && let Ok(body) = response.text().await
            && spo_restarts(&body) >= restarts
        {
            return Ok(());
        }
        sleep(Duration::from_millis(500)).await;
    }

    anyhow::bail!("fewer than {restarts} spo-indexer restarts counted within {timeout:?}")
}

/// The value of `component_restarts_total{component="spo-indexer"}` in a Prometheus text body.
fn spo_restarts(body: &str) -> u64 {
    body.lines()
        .filter_map(|line| {
            line.strip_prefix(r#"component_restarts_total{component="spo-indexer"} "#)
        })
        .filter_map(|value| value.trim().parse().ok())
        .next()
        .unwrap_or_default()
}

async fn wait_for_api_ready(api_port: u16, timeout: Duration) -> anyhow::Result<()> {
    use reqwest::StatusCode;

    let client = reqwest::Client::new();
    let ready_url = format!("http://localhost:{api_port}/ready");

    let start_time = Instant::now();
    while start_time.elapsed() < timeout {
        match client.get(&ready_url).send().await {
            Ok(response) if response.status() == StatusCode::OK => {
                return Ok(());
            }

            _ => {
                sleep(Duration::from_millis(500)).await;
            }
        }
    }

    anyhow::bail!("indexer-api has not become ready within {timeout:?}")
}

fn find_free_port() -> anyhow::Result<u16> {
    // Bind to port 0, which tells the OS to assign a free port.
    let listener = TcpListener::bind("127.0.0.1:0").context("bind to 127.0.0.1:0")?;
    let address = listener.local_addr().context("get local address")?;
    Ok(address.port())
}
