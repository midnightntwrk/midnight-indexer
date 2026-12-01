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

//! The indexer reads finalized blocks only, against a dev chain of two authorities, Alice and
//! Bob, whose finality needs both: with Bob's node stopped or the two partitioned, Alice's best
//! chain grows past the finalized height until the nodes meet again. Each test starts the nodes in
//! Docker containers, from `NODE_IMAGE` or the latest image in `NODE_VERSIONS`.
//!
//! The indexer tests run the release build of `indexer-standalone`:
//!
//! ```text
//! cargo build --release -p indexer-standalone --features standalone
//! ```

use anyhow::{Context, bail, ensure};
use chain_indexer::{
    infra::subxt_node::rpc::{NodeRpc, ReconnectPolicy, WsTransport},
    pipeline::sourcing::{self, resolve},
};
use http::HeaderMap;
use indexer_common::domain::{BlockHash, BlockNumber};
use serde_json::{Value, json};
use std::{
    env, fs,
    net::TcpListener,
    num::NonZeroUsize,
    process::{Child, Command},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::time::sleep;

/// Alice's node key, and the peer id it gives.
const ALICE_NODE_KEY: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const ALICE_PEER_ID: &str = "12D3KooWEyoppNCUx8Yx66oV9fJnriXwCcXwDDUA2kj6vnc6iDEp";
/// Bob's keys as an authority: `//Bob` in ECDSA, ed25519 and sr25519.
const BOB_ECDSA: &str = "KWByAN7WfZABWS5AoWqxriRmF5f2jnDqy3rB5pfHLGkY93ibN";
const BOB_ED25519: &str = "5GoNkf6WdbxCFnPdAnYYQyCjAKPJgLNxXwPjwTh6DGg6gN3E";
/// Bob's node key, and the peer id it gives.
const BOB_NODE_KEY: &str = "0000000000000000000000000000000000000000000000000000000000000002";
const BOB_PEER_ID: &str = "12D3KooWHdiAxVd8uMQR1hGWXccidmfCwLqcMpGwR6QcTP6QRMuD";
const BOB_SR25519: &str = "5FHneW46xGXgs5mUiveU4sbTyGBzmstUspZC92UhjJM694ty";
/// Heights per resolve request when switching nodes between requests.
const CHUNK_SIZE: usize = 16;
/// The indexer secret used when `APP__INFRA__SECRET` is unset.
const FALLBACK_SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
/// How long a node may take to serve, finalize or author what a test waits for.
const NODE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long finality may take to resume, and the indexer to follow it.
const RESUME_TIMEOUT: Duration = Duration::from_secs(300);
/// The dev preset's block beneficiary.
const SIDECHAIN_BLOCK_BENEFICIARY: &str =
    "04bcf7ad3be7a5c790460be82a713af570f22e0f801f6659ab8e84a52be6969e";
/// Slots per committee epoch, a day at 6-second slots, so that the committee of both stays.
const SLOTS_PER_EPOCH: u64 = 14_400;
/// How long the indexer is watched while finality is stalled, catching up and then live.
const STALLED_WATCH: Duration = Duration::from_secs(90);

/// Resolve answers heights at or below the node's finalized height with the node's blocks there,
/// and fails a height above it, where the node has a block on its best chain only. Finality is
/// stalled with Bob's node stopped.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots docker containers; run explicitly"]
async fn resolve_answers_finalized_heights_only() -> anyhow::Result<()> {
    let chain = Chain::stalled().await?;
    let [alice, _] = &chain.authorities;
    let url = alice.url.clone();

    // The smallest batch size resolve accepts, and the default.
    for batch_size in [2, 64] {
        let rpc = node_rpc(&url, batch_size).await?;

        // The stall this test needs: finalized blocks to resolve, and a best block above them.
        let finalized = finalized_height(&url).await?;
        let best = best_height(&url).await?;
        ensure!(
            finalized >= 3 && best >= finalized + 2,
            "finality is not stalled: finalized {finalized}, best {best}"
        );

        // Every finalized height resolves to the node's block there.
        let resolved = resolve(&rpc, 0..=finalized).await.context("resolve")?;
        let mut node_hashes = vec![];
        for height in 0..=finalized {
            node_hashes.push(block_hash(&url, height).await?);
        }
        assert_eq!(resolved, node_hashes, "batch size {batch_size}");

        // The node has a block above the finalized height, on its best chain only.
        block_hash(&url, finalized + 1).await?;
        ensure!(
            finalized_height(&url).await? == finalized,
            "finality resumed past {finalized} during the test"
        );
        let error = resolve(&rpc, finalized + 1..=finalized + 1)
            .await
            .expect_err("a height above the finalized one fails");
        assert!(
            matches!(
                error,
                sourcing::Error::FinalityLagged { height, finalized: lagged }
                    if height == finalized + 1 && lagged == finalized
            ),
            "batch size {batch_size}: {error:?}"
        );
    }

    Ok(())
}

/// Resolve answers with the finalized chain whichever node it asks, across a fork. Alice's and
/// Bob's nodes are partitioned, each with a fork of its own above the finalized height: both answer
/// the finalized heights with the same blocks, and fail the height above. Once the test peers them
/// and finality resumes on Bob's fork, resolving chunk by chunk from either node in turn gives one linked chain, the same as
/// from each node alone, without the blocks of Alice's fork.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots docker containers; run explicitly"]
async fn resolve_answers_the_finalized_chain_from_either_node() -> anyhow::Result<()> {
    let chain = Chain::forked().await?;
    let [alice, bob] = chain.authorities.each_ref().map(|node| node.url.clone());
    let rpcs = [node_rpc(&alice, 64).await?, node_rpc(&bob, 64).await?];

    // The partition this test needs: no peers, the same finalized height, and different blocks
    // above it.
    for url in [&alice, &bob] {
        let peers = call::<Vec<Value>>(url, "system_peers", json!([])).await?;
        ensure!(peers.is_empty(), "{url} is not partitioned: {peers:?}");
    }
    let stalled = finalized_height(&alice).await?;
    ensure!(
        stalled >= 3 && finalized_height(&bob).await? == stalled,
        "the nodes are not finalized at the same height {stalled}"
    );
    let alices_best = best_height(&alice).await?;
    ensure!(
        block_hash(&alice, alices_best).await? != block_hash(&bob, alices_best).await?,
        "the nodes have not forked by {alices_best}"
    );

    // While partitioned, both answer the finalized heights alike and fail the height above.
    let finalized_chain = resolve(&rpcs[0], 0..=stalled).await.context("resolve")?;
    ensure!(
        resolve(&rpcs[1], 0..=stalled).await.context("resolve")? == finalized_chain,
        "the nodes answer the finalized heights differently"
    );
    for rpc in &rpcs {
        let error = resolve(rpc, stalled + 1..=stalled + 1)
            .await
            .expect_err("a height above the finalized one fails");
        assert!(
            matches!(error, sourcing::Error::FinalityLagged { .. }),
            "{error:?}"
        );
    }

    // Alice's fork, as her node has it before it hears of Bob's: her blocks above the finalized
    // height that Bob's node does not have.
    let forks_best = best_height(&alice).await?.max(best_height(&bob).await?);
    let mut alices_fork = vec![];
    for height in stalled + 1..=best_height(&alice).await? {
        let hash = block_hash(&alice, height).await?;
        if block_hash(&bob, height).await? != hash {
            alices_fork.push((height, hash));
        }
    }

    // End the partition, and wait for both nodes to finalize beyond both forks.
    chain.peer().await?;
    let start = Instant::now();
    let finalized = loop {
        let finalized = finalized_height(&alice)
            .await?
            .min(finalized_height(&bob).await?);
        if finalized > forks_best {
            break finalized;
        }
        if start.elapsed() > RESUME_TIMEOUT {
            bail!("finality did not pass {forks_best} on both nodes in {RESUME_TIMEOUT:?}");
        }
        sleep(Duration::from_secs(1)).await;
    };

    // As if the indexer switched nodes between requests: the finalized range is resolved in chunks,
    // each asked of Alice's and Bob's nodes in turn.
    let mut switched = vec![];
    for (chunk, start) in (0..=finalized).step_by(CHUNK_SIZE).enumerate() {
        let end = finalized.min(start + CHUNK_SIZE as BlockNumber - 1);
        switched.extend(
            resolve(&rpcs[chunk % 2], start..=end)
                .await
                .context("resolve")?,
        );
    }
    // It is the chain each node gives alone.
    for rpc in &rpcs {
        assert_eq!(resolve(rpc, 0..=finalized).await?, switched);
    }

    // It is one chain: each block's parent is the block before.
    for height in 1..=finalized {
        let parent = parent_hash(&alice, switched[height as usize]).await?;
        assert_eq!(parent, switched[height as usize - 1], "parent at {height}");
    }

    // None of the blocks of Alice's fork is in the chain.
    for (height, hash) in &alices_fork {
        assert_ne!(
            switched[*height as usize], *hash,
            "a block of Alice's fork resolved at height {height}"
        );
    }

    Ok(())
}

/// The indexer never indexes above the node's finalized height while the node's best chain is ahead
/// of it, catching up and then live, and once finality resumes, every block it indexed is the
/// node's block at its height. Finality is stalled with Bob's node stopped, and resumes when the
/// test starts it again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots docker containers and needs a release build of indexer-standalone; run explicitly"]
async fn indexer_waits_for_finality() -> anyhow::Result<()> {
    let chain = Chain::stalled().await?;
    let [alice, bob] = &chain.authorities;
    let url = alice.url.clone();
    let stalled = finalized_height(&url).await?;
    let best = best_height(&url).await?;
    ensure!(
        stalled >= 3 && best >= stalled + 2,
        "finality is not stalled: finalized {stalled}, best {best}"
    );

    let mut indexer = Indexer::start(&url)?;
    indexer.wait_until_ready().await?;

    // Catching up and then live: the indexed height, read before the finalized one, never passes
    // it, and does reach it, or the check would hold trivially.
    let mut reached = false;
    let start = Instant::now();
    while start.elapsed() < STALLED_WATCH {
        let indexed = indexer.indexed_height().await?;
        let finalized = finalized_height(&url).await?;
        ensure!(
            indexed.is_none_or(|indexed| indexed <= finalized),
            "indexed {indexed:?} above finalized {finalized}"
        );
        reached |= indexed == Some(finalized);
        sleep(Duration::from_secs(1)).await;
    }
    ensure!(
        reached,
        "the indexer never reached the finalized height {stalled}"
    );
    let finalized = finalized_height(&url).await?;
    let stall_best = best_height(&url).await?;
    ensure!(
        stall_best >= finalized + 2,
        "finality resumed during the stalled watch: finalized {finalized}, best {stall_best}"
    );

    // Finality resumes and moves beyond the best height read at the end of the stall, as the chain
    // grows on. The indexer follows it, still never above it.
    println!("finality stalled at {finalized}, best {stall_best}: starting Bob's node again");
    bob.start().await?;
    chain.peer().await?;
    let start = Instant::now();
    let resumed = loop {
        let indexed = indexer.indexed_height().await?;
        let finalized = finalized_height(&url).await?;
        ensure!(
            indexed.is_none_or(|indexed| indexed <= finalized),
            "indexed {indexed:?} above finalized {finalized}"
        );
        if finalized > stall_best && indexed == Some(finalized) {
            break finalized;
        }
        if start.elapsed() > RESUME_TIMEOUT {
            bail!("finality or the indexer did not pass {stall_best} in {RESUME_TIMEOUT:?}");
        }
        sleep(Duration::from_secs(1)).await;
    };

    // Every indexed block is the node's block at its height, which is finalized.
    for height in 0..=resumed {
        assert_eq!(
            indexer.block_hash(height).await?,
            block_hash(&url, height).await?,
            "block at height {height}"
        );
    }

    Ok(())
}

/// The indexer indexes finalized blocks only. Alice's node, partitioned from Bob's, builds a fork of
/// its own above the finalized height, while Bob's builds a longer one. Once the test peers them,
/// Alice's node reorganizes onto Bob's fork and finality resumes there: the indexer holds the finalized chain, and none of
/// the blocks of Alice's fork, which were never finalized.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots docker containers and needs a release build of indexer-standalone; run explicitly"]
async fn indexer_indexes_finalized_blocks_only() -> anyhow::Result<()> {
    let chain = Chain::forked().await?;
    let [alice, _] = &chain.authorities;
    let url = alice.url.clone();

    // The partition this test needs: no peer, and blocks of Alice's own above the finalized height.
    let peers = call::<Vec<Value>>(&url, "system_peers", json!([])).await?;
    ensure!(peers.is_empty(), "the node is not partitioned: {peers:?}");
    let stalled = finalized_height(&url).await?;
    let best = best_height(&url).await?;
    ensure!(
        stalled >= 3 && best >= stalled + 2,
        "finality is not stalled: finalized {stalled}, best {best}"
    );

    let mut indexer = Indexer::start(&url)?;
    indexer.wait_until_ready().await?;

    // While partitioned, the indexer reaches the finalized height and goes no further.
    let start = Instant::now();
    let mut reached = false;
    while start.elapsed() < STALLED_WATCH {
        let indexed = indexer.indexed_height().await?;
        let finalized = finalized_height(&url).await?;
        ensure!(
            indexed.is_none_or(|indexed| indexed <= finalized),
            "indexed {indexed:?} above finalized {finalized}"
        );
        reached |= indexed == Some(finalized);
        sleep(Duration::from_secs(1)).await;
    }
    ensure!(
        reached,
        "the indexer never reached the finalized height {stalled}"
    );

    // Alice's fork, as her node has it before it hears of Bob's.
    let fork_best = best_height(&url).await?;
    let mut alices_fork = vec![];
    for height in stalled + 1..=fork_best {
        alices_fork.push((height, block_hash(&url, height).await?));
    }

    // End the partition: the nodes connect, each the other's reserved peer.
    chain.peer().await?;
    println!("partitioned at {stalled}, Alice's fork up to {fork_best}: peered with Bob's node");

    // Finality resumes on Bob's fork and moves beyond the height Alice's fork reached. The indexer
    // follows it, still never above it.
    let start = Instant::now();
    let resumed = loop {
        let indexed = indexer.indexed_height().await?;
        let finalized = finalized_height(&url).await?;
        ensure!(
            indexed.is_none_or(|indexed| indexed <= finalized),
            "indexed {indexed:?} above finalized {finalized}"
        );
        if finalized > fork_best && indexed == Some(finalized) {
            break finalized;
        }
        if start.elapsed() > RESUME_TIMEOUT {
            bail!("finality or the indexer did not pass {fork_best} in {RESUME_TIMEOUT:?}");
        }
        sleep(Duration::from_secs(1)).await;
    };

    // Alice's fork was abandoned, or there was no fork to test.
    let mut abandoned = vec![];
    for (height, hash) in alices_fork {
        if block_hash(&url, height).await? != hash {
            abandoned.push((height, hash));
        }
    }
    ensure!(!abandoned.is_empty(), "Alice's fork was not abandoned");

    // None of the abandoned blocks is indexed, and every indexed block is the node's finalized
    // block at its height.
    for (height, hash) in &abandoned {
        assert_ne!(
            indexer.block_hash(*height).await?,
            *hash,
            "indexed a block of Alice's abandoned fork at height {height}"
        );
    }
    for height in 0..=resumed {
        assert_eq!(
            indexer.block_hash(height).await?,
            block_hash(&url, height).await?,
            "block at height {height}"
        );
    }
    println!("{} blocks of Alice's fork abandoned", abandoned.len());

    Ok(())
}

/// A dev chain of two authorities, Alice and Bob, whose finality needs both, each authority's node
/// in a container on a network of its own, removed when dropped. Both nodes are reserved-only, so
/// they connect only once the test makes each the other's reserved peer.
struct Chain {
    /// The nodes of Alice and of Bob.
    authorities: [Node; 2],
    network: String,
    _dir: TempDir,
}

/// The node of an authority of the chain.
struct Node {
    container: String,
    /// The node's peer id and its address on the chain's network.
    peer_id: &'static str,
    address: String,
    /// Its RPC on the host.
    url: String,
}

impl Chain {
    /// Finality stalled: the nodes finalize a few blocks together, then are partitioned and Bob's
    /// node stops, and Alice's best chain grows past the finalized height.
    async fn stalled() -> anyhow::Result<Self> {
        let chain = Self::start().await?;
        let [alice, bob] = &chain.authorities;
        chain.peer().await?;
        let finalized = alice.wait_until_finalized(5).await?;
        chain.partition().await?;
        bob.stop()?;
        alice.wait_until_best(finalized + 3).await?;

        Ok(chain)
    }

    /// Forked: the nodes finalize a few blocks together, then are partitioned, and each builds a
    /// fork of its own above the finalized height, Bob's the longer, as Alice's node is stopped
    /// for a while first.
    async fn forked() -> anyhow::Result<Self> {
        let chain = Self::start().await?;
        let [alice, bob] = &chain.authorities;
        chain.peer().await?;
        alice.wait_until_finalized(5).await?;
        chain.partition().await?;
        alice.stop()?;
        let bobs_best = best_height(&bob.url).await?;
        bob.wait_until_best(bobs_best + 6).await?;
        alice.start().await?;
        let finalized = finalized_height(&alice.url).await?;
        alice.wait_until_best(finalized + 3).await?;

        Ok(chain)
    }

    /// The chain spec and both nodes, not yet connected.
    async fn start() -> anyhow::Result<Self> {
        let image = match env::var("NODE_IMAGE") {
            Ok(image) => image,
            Err(_) => format!(
                "ghcr.io/midnightntwrk/midnight-node:{}",
                latest_node_version()?
            ),
        };
        let dir = tempfile::tempdir().context("create chain directory")?;

        // The dev chain spec, with Bob as a second authority and a committee kept for a day.
        let chain_spec = docker(&["run", "--rm", "-e", "CFG_PRESET=dev", &image, "build-spec"])?;
        let mut chain_spec =
            serde_json::from_str::<Value>(&chain_spec).context("parse chain spec")?;
        let config = &mut chain_spec["genesis"]["runtimeGenesis"]["config"];
        config["sessionCommitteeManagement"]["initialAuthorities"]
            .as_array_mut()
            .context("chain spec has initial authorities")?
            .push(json!({ "Permissioned": {
                "id": BOB_ECDSA,
                "keys": { "aura": BOB_SR25519, "babe": BOB_SR25519, "beefy": BOB_ECDSA, "grandpa": BOB_ED25519 },
            }}));
        config["sidechain"]["slotsPerEpoch"] = json!(SLOTS_PER_EPOCH);
        let chain_spec_path = dir.path().join("chain-spec.json");
        fs::write(&chain_spec_path, chain_spec.to_string()).context("write chain spec")?;

        let suffix = std::process::id();
        let network = format!("finality-e2e-{suffix}");
        docker(&["network", "create", &network])?;
        let node = |name: &str, node_key: &str, peer_id: &'static str| -> anyhow::Result<Node> {
            let container = format!("finality-e2e-{name}-{suffix}");
            let port = free_port()?;
            docker(&[
                "run",
                "-d",
                "--name",
                &container,
                "--network",
                &network,
                "--network-alias",
                name,
                "-p",
                &format!("{port}:9944"),
                "-e",
                "CFG_PRESET=dev",
                "-e",
                "SHOW_CONFIG=false",
                "-e",
                "CHAIN=/chain-spec.json",
                "-e",
                &format!(
                    "ARGS=--{name} --validator --force-authoring --node-key {node_key} \
                     --reserved-only --rpc-external --rpc-cors=all --rpc-methods unsafe \
                     --state-pruning archive --blocks-pruning archive --base-path /tmp/node"
                ),
                "-e",
                &format!("SIDECHAIN_BLOCK_BENEFICIARY={SIDECHAIN_BLOCK_BENEFICIARY}"),
                "-v",
                &format!("{}:/chain-spec.json", chain_spec_path.display()),
                &image,
            ])?;
            Ok(Node {
                container,
                peer_id,
                address: format!("/dns4/{name}/tcp/30333/p2p/{peer_id}"),
                url: format!("ws://localhost:{port}"),
            })
        };
        let chain = Self {
            authorities: [
                node("alice", ALICE_NODE_KEY, ALICE_PEER_ID)?,
                node("bob", BOB_NODE_KEY, BOB_PEER_ID)?,
            ],
            network,
            _dir: dir,
        };
        for node in &chain.authorities {
            node.wait_until_serving().await?;
        }

        Ok(chain)
    }

    /// Connect the nodes, each as the other's reserved peer.
    async fn peer(&self) -> anyhow::Result<()> {
        let [alice, bob] = &self.authorities;
        for (node, other) in [(alice, bob), (bob, alice)] {
            call::<Value>(&node.url, "system_addReservedPeer", json!([other.address])).await?;
        }
        Ok(())
    }

    /// Disconnect the nodes, each no longer the other's reserved peer.
    async fn partition(&self) -> anyhow::Result<()> {
        let [alice, bob] = &self.authorities;
        for (node, other) in [(alice, bob), (bob, alice)] {
            call::<Value>(
                &node.url,
                "system_removeReservedPeer",
                json!([other.peer_id]),
            )
            .await?;
        }
        Ok(())
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        for node in &self.authorities {
            let _ = docker(&["rm", "-f", &node.container]);
        }
        let _ = docker(&["network", "rm", &self.network]);
    }
}

impl Node {
    /// Stop the node, keeping its database.
    fn stop(&self) -> anyhow::Result<()> {
        docker(&["stop", &self.container]).map(|_| ())
    }

    /// Start the stopped node again, with no reserved peers.
    async fn start(&self) -> anyhow::Result<()> {
        docker(&["start", &self.container])?;
        self.wait_until_serving().await
    }

    async fn wait_until_serving(&self) -> anyhow::Result<()> {
        wait_for(NODE_TIMEOUT, || async {
            Ok(call::<Value>(&self.url, "system_health", json!([]))
                .await
                .is_ok())
        })
        .await
        .with_context(|| format!("{} serving RPC", self.container))
    }

    /// Wait until the node has finalized the height, and return its finalized height.
    async fn wait_until_finalized(&self, height: BlockNumber) -> anyhow::Result<BlockNumber> {
        wait_for(NODE_TIMEOUT, || async {
            Ok(finalized_height(&self.url).await? >= height)
        })
        .await
        .with_context(|| format!("{} finalizing {height}", self.container))?;
        finalized_height(&self.url).await
    }

    async fn wait_until_best(&self, height: BlockNumber) -> anyhow::Result<()> {
        wait_for(NODE_TIMEOUT, || async {
            Ok(best_height(&self.url).await? >= height)
        })
        .await
        .with_context(|| format!("{} reaching {height}", self.container))
    }
}

/// Poll the condition every second until it holds, for at most the timeout.
async fn wait_for<F: Fn() -> Fut, Fut: Future<Output = anyhow::Result<bool>>>(
    timeout: Duration,
    condition: F,
) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        if condition().await.unwrap_or(false) {
            return Ok(());
        }
        if start.elapsed() > timeout {
            bail!("not within {timeout:?}");
        }
        sleep(Duration::from_secs(1)).await;
    }
}

fn docker(args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("docker")
        .args(args)
        .output()
        .with_context(|| format!("run docker {}", args.join(" ")))?;
    ensure!(
        output.status.success(),
        "docker {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn free_port() -> anyhow::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").context("bind ephemeral port")?;
    Ok(listener.local_addr().context("local address")?.port())
}

/// The latest node version in `NODE_VERSIONS`.
fn latest_node_version() -> anyhow::Result<String> {
    let versions = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../NODE_VERSIONS"))
        .context("read NODE_VERSIONS")?;
    versions
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
        .context("NODE_VERSIONS is empty")
}

/// An `indexer-standalone` process against the node, stopped when dropped.
struct Indexer {
    process: Child,
    api_url: String,
    ready_url: String,
    _dir: TempDir,
}

impl Indexer {
    /// Start the release build of `indexer-standalone` in the target directory, with fresh
    /// databases.
    fn start(node_url: &str) -> anyhow::Result<Self> {
        let workspace = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
        let target = env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{workspace}/target"));
        let dir = tempfile::tempdir().context("create indexer directory")?;
        let api_port = free_port()?;

        let process = Command::new(format!("{target}/release/indexer-standalone"))
            .env(
                "RUST_LOG",
                "chain_indexer=info,indexer_standalone=info,error",
            )
            .env(
                "CONFIG_FILE",
                format!("{workspace}/indexer-standalone/config.yaml"),
            )
            .env("APP__INFRA__API__PORT", api_port.to_string())
            .env("APP__INFRA__NODE__URL", node_url)
            .env("APP__INFRA__SPO_NODE__BLOCKFROST_ID", "e2e-test-dummy")
            .env(
                "APP__INFRA__SECRET",
                env::var("APP__INFRA__SECRET").unwrap_or_else(|_| FALLBACK_SECRET.to_owned()),
            )
            .env(
                "APP__INFRA__STORAGE__CNN_URL",
                dir.path().join("indexer.sqlite"),
            )
            .env(
                "APP__INFRA__LEDGER_DB__CNN_URL",
                dir.path().join("ledger-db.sqlite"),
            )
            .spawn()
            .context("spawn indexer-standalone")?;

        Ok(Self {
            process,
            api_url: format!("http://localhost:{api_port}/api/v4/graphql"),
            ready_url: format!("http://localhost:{api_port}/ready"),
            _dir: dir,
        })
    }

    async fn wait_until_ready(&mut self) -> anyhow::Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if let Some(status) = self
                .process
                .try_wait()
                .context("check indexer-standalone")?
            {
                bail!("indexer-standalone exited with {status}");
            }
            if let Ok(response) = reqwest::get(&self.ready_url).await
                && response.status().is_success()
            {
                return Ok(());
            }
            sleep(Duration::from_millis(500)).await;
        }
        bail!("indexer-standalone is not ready within 60 s")
    }

    /// The height of the latest indexed block, if any.
    async fn indexed_height(&self) -> anyhow::Result<Option<BlockNumber>> {
        let data = self.graphql("{ block { height } }", json!({})).await?;
        Ok(data["block"]["height"]
            .as_u64()
            .map(|height| height as BlockNumber))
    }

    /// The hash of the indexed block at the height.
    async fn block_hash(&self, height: BlockNumber) -> anyhow::Result<BlockHash> {
        let data = self
            .graphql(
                "query($height: Int!) { block(offset: { height: $height }) { hash } }",
                json!({ "height": height }),
            )
            .await?;
        let hash = data["block"]["hash"]
            .as_str()
            .with_context(|| format!("indexed block at height {height}"))?;
        BlockHash::from_hex(hash.trim_start_matches("0x")).context("hash is 32 bytes of hex")
    }

    async fn graphql(&self, query: &str, variables: Value) -> anyhow::Result<Value> {
        let response = reqwest::Client::new()
            .post(&self.api_url)
            .json(&json!({ "query": query, "variables": variables }))
            .send()
            .await
            .context("query the API")?
            .json::<Value>()
            .await
            .context("decode the API response")?;
        ensure!(response.get("errors").is_none(), "API errors: {response}");
        Ok(response["data"].clone())
    }
}

impl Drop for Indexer {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// One JSON-RPC call to the node, over HTTP.
async fn call<T: serde::de::DeserializeOwned>(
    url: &str,
    method: &str,
    params: Value,
) -> anyhow::Result<T> {
    let url = url.replacen("ws://", "http://", 1);
    let response = reqwest::Client::new()
        .post(url)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .send()
        .await
        .with_context(|| format!("call {method}"))?
        .json::<Value>()
        .await
        .with_context(|| format!("decode {method} response"))?;
    serde_json::from_value(response["result"].clone())
        .with_context(|| format!("{method} result: {response}"))
}

async fn finalized_height(url: &str) -> anyhow::Result<BlockNumber> {
    call(url, "archive_v1_finalizedHeight", json!([])).await
}

async fn best_height(url: &str) -> anyhow::Result<BlockNumber> {
    let header = call::<Value>(url, "chain_getHeader", json!([])).await?;
    let number = header["number"].as_str().context("header has a number")?;
    BlockNumber::from_str_radix(number.trim_start_matches("0x"), 16).context("number is hex")
}

/// The hash of the node's block at the height on its best chain.
async fn block_hash(url: &str, height: BlockNumber) -> anyhow::Result<BlockHash> {
    let hash = call::<String>(url, "chain_getBlockHash", json!([height])).await?;
    BlockHash::from_hex(hash.trim_start_matches("0x")).context("hash is 32 bytes of hex")
}

/// The parent of the node's block with the hash.
async fn parent_hash(url: &str, hash: BlockHash) -> anyhow::Result<BlockHash> {
    let header = call::<Value>(url, "chain_getHeader", json!([format!("0x{hash}")])).await?;
    let parent = header["parentHash"]
        .as_str()
        .context("header has a parent hash")?;
    BlockHash::from_hex(parent.trim_start_matches("0x")).context("hash is 32 bytes of hex")
}

/// A client of the node, as the indexer's, with the given batch size.
async fn node_rpc(url: &str, batch_size: usize) -> anyhow::Result<NodeRpc<WsTransport>> {
    Ok(NodeRpc::new(
        WsTransport::new(url, HeaderMap::new())
            .await
            .context("connect transport")?,
        NonZeroUsize::new(batch_size).context("batch size is not 0")?,
        NonZeroUsize::new(4).context("batches in flight is not 0")?,
        ReconnectPolicy {
            max_delay: Duration::from_secs(1),
            max_attempts: 3,
        },
    ))
}
