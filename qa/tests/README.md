# Midnight Indexer QA tests

## Table of Contents

- [⚡ Quick Start](#-quick-start)
- [📦 Prerequisites](#-prerequisites)
- [🧰 Install Dependencies](#-install-dependencies)
- [🔐 Environment Setup](#-environment-setup)
- [🧪 Test Framework Organization](#-test-framework-organization)
- [🚀 Getting Started](#-getting-started)
- [🌐 Running Against Deployed Environments](#-running-against-deployed-environments)
- [🔧 Environment Variables Reference](#-environment-variables-reference)
- [✨ Features](#-features)
- [🛠️ Future Developments & Test Ideas](#-future-developments-improvements--test-ideas)

A test suite for validating and experimenting with the Midnight Indexer component through its GraphQL API.
This project provides a structured environment for running smoke and integration tests, covering both GraphQL queries and subscriptions, against various target environments (including local/undeployed), supporting rapid development and testing for the Midnight Indexer component.

---

## ⚡ Quick Start

> First time here? Complete the one-time [Environment Setup](#-environment-setup) below before your first run.

```bash
# 1) Install dependencies
cd qa/tests
bun install --frozen-lockfile

# 2) Load shared env from the repo root
cd ../.. && source .envrc

# 3a) Run against a LOCAL/undeployed stack (Docker auto-provisioned & torn down)
#     NODE_TAG and INDEXER_TAG are REQUIRED for undeployed — there is no auto-derivation.
#     NODE_TAG must be one of the values listed in NODE_VERSIONS (repo root);
#     INDEXER_TAG must be an indexer version compatible with that node version.
cd qa/tests
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 TARGET_ENV=undeployed bun run test:smoke

# 3b) Or run against a DEPLOYED environment (versions are fixed by the env — do NOT set NODE_TAG/INDEXER_TAG).
#     Deployed environments have no built-in hosts: supply them.
TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> bun run test:integration
```

See [Test Framework Organization](#-test-framework-organization) for the difference between `test:smoke`, `test:integration`, and `test:e2e`, and the [Environment Variables](#-environment-variables-reference) reference table for every supported variable.

---

## 📦 Prerequisites

- **Node.js**: v22 or higher (vitest runs under Node; Bun is the package manager/launcher). The HTTP compression probe's `zstd` decompression path additionally requires Node >= 22.15.0 (where `node:zlib.zstdDecompressSync` was added); the gzip/brotli/identity paths work on any v22.
- **Bun**: v1.3.x
- **Midnight Indexer**: 3.x and above
- **Docker**: latest stable (required for local/undeployed runs)

---

## 🧰 Install Dependencies

From the **QA tests folder**, install all required dependencies:

```bash
cd qa/tests
bun install --frozen-lockfile
```

---

## 🔐 Environment Setup

### Organization Access

> Your GitHub account must be a member of the midnight-ntwrk organization to read private repositories and pull images: https://github.com/midnight-ntwrk/

Before running the QA tests, make sure your local environment is configured according to the setup steps described in the main project README. The steps are summarized below — follow the links for full details.

#### Step 1 — [Environment Variables](../../README.md#environment-variables)

Define the build/runtime secrets (sourced via `~/.midnight-indexer.envrc` or `./.envrc.local`):

```bash
export APP__INFRA__STORAGE__PASSWORD=postgres
export APP__INFRA__PUB_SUB__PASSWORD=nats
export APP__INFRA__SECRET=303132333435363738393031323334353637383930313233343536373839303132  # hex-encoded 32-byte value
```

#### Step 2 — [Required Configuration for Private Repositories](../../README.md#required-configuration-for-private-repositories)

You need access to private Midnight repos and the GHCR container registry (steps 3–5 cover the credentials).

#### Step 3 — [GitHub Personal Access Token (PAT)](../../README.md#github-personal-access-token-pat)

Create a **classic** PAT with scopes: `repo` (all), `read:packages`, `read:org`.

#### Step 4 — [Docker Authentication](../../README.md#docker-authentication)

```bash
echo $GITHUB_TOKEN | docker login ghcr.io -u <YOUR_GITHUB_ID> --password-stdin
```

#### Step 5 — [GPG Setup (Signed Git Commits)](../../README.md#gpg-setup-signed-git-commits)

Generate an ed25519 key and configure Git to sign commits/tags (`commit.gpgsign = true`); add `export GPG_TTY=$(tty)` to your shell config so the passphrase prompt works.

> This is required to push signed commits to Midnight repositories.

---

## 🧪 Test Framework Organization

The test suite is organized using **Vitest projects**, which allows running different test types independently:

- **[Smoke Tests](tests/smoke/README.md)** - Quick health checks and API validation (~1 second runtime)
- **[Integration Tests](tests/integration/README.md)** - Comprehensive GraphQL API testing with pre-seeded data
- **[E2E Tests](tests/e2e/README.md)** - End-to-end validation using the Node Toolkit (includes cache warmup)
- **[Unit Tests](tests/unit/README.md)** - Pure checks of the harness's own helpers (retry, websocket liveness); no environment, no Docker
- **[Sync Tests](tests/sync/README.md)** - Runs a chosen indexer version against a deployed chain and watches it index from genesis, to prove that version can sync that chain

Each project can be run independently or together. E2E tests include a cache warmup phase for the Node Toolkit, while smoke and integration tests start immediately. Sync tests are deliberately excluded from the aggregate `test`, `test:coverage` and `test:ui` scripts, each of which names its projects explicitly: a sync run takes minutes at best, and days if its block budget is lifted.

## 🚀 Getting Started

### 1) From **qa/tests**, ensure dependencies are installed:

```bash
cd qa/tests
bun install --frozen-lockfile
```

### 2) Move to the **repo root**:

```bash
cd ../..   # move up to the repo root
```

### 3) Load env

```bash
source .envrc
```

### 4) Set versions

When the `qa/scripts/startup-localenv-*.sh` scripts bring a local stack up, they derive
the versions they were not given: `NODE_TAG` from the stable entry of
[`NODE_VERSIONS`](../../NODE_VERSIONS) (the same entry the test framework picks, so node
and toolkit agree), `NODE_TOOLKIT_TAG` paired with that node, and `INDEXER_TAG` from the
newest published main build at or below the branch's base — main tags every push as
`<version>-<sha8>`, and those per-commit tags live on GHCR, so `IMAGE_REGISTRY` is set to
match the registry the image was found in.
Alternatively, you can override versions before running tests, depending on the target environment.

### 4a) Toolkit fetch cache (Postgres)

E2E and integration tests that use the Node Toolkit fetch a Postgres-backed
cache (`MN_FETCH_CACHE`). The test harness brings the `toolkit-postgres`
container up automatically on a dynamically chosen host port — no manual
step is required. Cache data persists between runs under
`qa/tests/.tmp/toolkit-postgres-data/`.

The cache is **shared across every target environment**: each chain lives in
the same Postgres keyed by its `chain_id`, so a single volume can hold the
multi-million-block `qanet` and `preview` chains alongside ephemeral
`undeployed` chains. Because `undeployed` provisions a fresh genesis (a new
`chain_id`) on every run, the warmup reporter auto-prunes superseded
`undeployed` chains per-`chain_id` — it never deletes another env's data.

> **Do not** `docker rm -f toolkit-postgres` / delete `.tmp/toolkit-postgres-data`
> to clear "stale" chains: that wipes **all** environments' caches, forcing a
> multi-hour re-sync of `qanet`/`preview`. To reclaim a single chain, prune just
> its rows (the reporter prints the exact command when it flags an unexpected
> chain):
>
> ```bash
> docker exec toolkit-postgres psql -U toolkit -d toolkit \
>   -c "DELETE FROM raw_block_data_v2 WHERE chain_id = decode('<chain_id_hex>','hex'); \
>       DELETE FROM highest_verified  WHERE chain_id = decode('<chain_id_hex>','hex'); \
>       DELETE FROM chain_names       WHERE chain_id = decode('<chain_id_hex>','hex');"
> ```

#### Undeployed / local environment

When running against undeployed (local) environments, you may override Node, Indexer, and Toolkit versions before running the startup scripts:

```bash
# Set desired versions of Indexer + Node + Toolkit (must be done BEFORE running the startup scripts)
export NODE_TAG=2.1.101
export INDEXER_TAG=4.4.101
export NODE_TOOLKIT_TAG=2.1.101
```

> ⚠️ **`NODE_TAG` must be one of the versions listed in [`NODE_VERSIONS`](../../NODE_VERSIONS)** (in the repo root) — only those node versions have published images and prepared chain data. The chosen **`INDEXER_TAG` must be an indexer version compatible with the selected node version**; an incompatible pair will fail to index.

Note: if you need to match a particular toolkit version:

```bash
export NODE_TOOLKIT_TAG=1.0.0
```

#### Deployed environment

When running against deployed environments, the Node and Indexer versions are fixed by the target environment and must not be overridden.

In this case, you may only override the Toolkit version used by the tests:

```bash
export NODE_TOOLKIT_TAG=latest-main
```

Note: if you need to match a particular toolkit version:

```bash
export NODE_TOOLKIT_TAG=1.0.0
```

#### Indexer API Version

The GraphQL API version used by the HTTP and WebSocket clients defaults to `v4`. If the target environment uses a different API version, you can override it with the `INDEXER_API_VERSION` environment variable:

```bash
export INDEXER_API_VERSION=v3
```

This controls the version segment in the API endpoint paths (e.g. `/api/v3/graphql` and `/api/v3/graphql/ws`). If not set, the clients will use `/api/v4/graphql` and `/api/v4/graphql/ws`.

#### Indexer Blue/Green Instance

For a deployment with blue/green instances, set `INDEXER_HOST` to its primary `indexer.<domain>` host. In normal conditions that URL points at whichever instance is currently primary; a new indexer version is rolled out to the secondary instance first, so QA can validate it before it is promoted. To target a specific instance, set the `INDEXER_INSTANCE` environment variable:

```bash
# Target the blue instance
INDEXER_INSTANCE=blue TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> bun run test:smoke

# Target the green instance
INDEXER_INSTANCE=green TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> bun run test:smoke
```

This rewrites the indexer host to `indexer-blue.<domain>` / `indexer-green.<domain>` for both the HTTP and WebSocket clients. If not set, the clients use the primary `indexer.<domain>` URL. The value is case-insensitive and accepts only `blue` or `green`; any other value fails fast.

**Supported environments:** `INDEXER_INSTANCE` is only meaningful on the blue/green environments, such as `preview`. It is ignored on `undeployed` (localhost has no blue/green split) and has no usable target on a single-instance environment — see the preflight behaviour below. It rewrites a leading `indexer.` label, so with an `INDEXER_HOST` that does not start with `indexer.` it fails fast: put the instance's own host in `INDEXER_HOST` and unset `INDEXER_INSTANCE` instead.

When `INDEXER_INSTANCE` is set, a preflight check hits the resolved host's `/ready` endpoint before any tests run and fails fast with a clear message if the target isn't usable:

- **HTTP 200** — routed and ready; tests proceed.
- **HTTP 503** — routed but the instance hasn't caught up yet; wait for it to finish syncing.
- **HTTP 404 / anything else** — no ingress for that colour. Only the *secondary* instance gets a colour-suffixed host; the *primary* is served at the bare `indexer.<domain>` URL and flips colour on promotion. A 404 therefore means the chosen colour is currently the primary — target the other colour, or unset `INDEXER_INSTANCE`. (This also covers single-instance environments.)

#### Vitest Worker Pool Cap

By default Vitest sizes its worker pool to all available parallelism (≈ `os.cpus().length`), so on a typical CI runner each test run drives 4–8 forked workers concurrently against the indexer. To cap that — for example when characterising load-induced flakiness against a shared environment — set the `VITEST_MAX_WORKERS` environment variable:

```bash
# Cap to a single worker (serial file execution)
VITEST_MAX_WORKERS=1 TARGET_ENV=undeployed bun run test:integration

# Or a percentage of available CPUs
VITEST_MAX_WORKERS=50% TARGET_ENV=undeployed bun run test:integration
```

Accepted values: a positive integer (`1`, `2`, …) or a `"<n>%"` percentage. Invalid values fail fast at config load with a clear error rather than crashing inside the worker pool. When the variable is unset, Vitest falls back to its default (all available parallelism), so local and unconstrained CI runs are unaffected.

For full instructions on updating the Node version, see the [Updating Node Version Guide](../../docs/updating-node-version.md)

## Running Test Projects on undeployed/local environment

When `TARGET_ENV=undeployed`, the test framework provisions the local Docker
stack automatically as a vitest `globalSetup` step and tears it down when the
suite finishes. **No manual script invocation is required.**

> ⚠️ **Required env vars**
>
> `NODE_TAG` and `INDEXER_TAG` must be set explicitly when
> `TARGET_ENV=undeployed`. There is no auto-derivation. `NODE_TAG` must be one
> of the versions listed in [`NODE_VERSIONS`](../../NODE_VERSIONS) (repo root),
> and `INDEXER_TAG` must be an indexer version compatible with that node
> version. `NODE_TOOLKIT_TAG` defaults to `latest-main` if unset.

Chain state by suite:

| Suite         | Provisioning script invoked                   | Chain state                                |
| ------------- | --------------------------------------------- | ------------------------------------------ |
| `smoke`       | `qa/scripts/startup-localenv-with-data.sh`    | pre-seeded from `.node/<NODE_TAG>/`        |
| `integration` | `qa/scripts/startup-localenv-with-data.sh`    | pre-seeded from `.node/<NODE_TAG>/`        |
| `e2e`         | `qa/scripts/startup-localenv-from-genesis.sh` | fresh (toolkit generates data dynamically) |

> ℹ️ **`.node/<NODE_TAG>/` must exist** for the with-data stack. Generate it
> via `./generate_node_data.sh <NODE_TAG>` from the repo root if it isn't there.
> The script needs `docker` and the `compact` CLI. For compactc versions with no
> final release (e.g. `0.33.0-rc.2`, used for node `2.1.*`), it also needs an
> authenticated `gh` and `unzip`. `COMPACTC_VERSION` overrides the compactc
> version it picks. See
> [Upgrading the node version](../../docs/updating-node-version.md#2-generate-data--metadata)
> for details.

### Stack flavour: cloud or standalone

`FLAVOUR` picks the shape of the indexer the stack runs. It names the docker
compose profile of the root [`docker-compose.yaml`](../../docker-compose.yaml):

| `FLAVOUR`              | Containers                                                                          | Storage and pub/sub       |
| ---------------------- | ----------------------------------------------------------------------------------- | ------------------------- |
| `standalone` (default) | `indexer-standalone`                                                                | SQLite, in-memory pub/sub |
| `cloud`                | `chain-indexer`, `wallet-indexer`, `spo-indexer`, `indexer-api`, `postgres`, `nats` | PostgreSQL, NATS          |

The node runs in both, and the API is served on port 8088 in both, so the same
suites run unchanged against either flavour. A run that does not set `FLAVOUR`
tests standalone; set `FLAVOUR=cloud` to test the microservices:

```bash
cd qa/tests
FLAVOUR=cloud NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 NODE_TOOLKIT_TAG=2.1.101 \
  TARGET_ENV=undeployed bun run test:smoke
```

`FLAVOUR` applies to the smoke, integration and e2e suites, and to the
provisioning scripts when they are run by hand. Things to know:

- **Undeployed only.** The variable is ignored for deployed environments.
- **Unknown values fail fast.** Anything other than `cloud` or `standalone`
  stops the run before the stack starts; unset or empty means `standalone`.
- **Image.** `INDEXER_TAG` must exist for the image the flavour runs:
  `indexer-standalone` for standalone, the four component images for cloud.
- **Readiness budget.** The scripts wait for `/ready` for up to 120s on cloud
  and 600s on standalone, because `/ready` only answers once the indexer has
  caught up and SQLite indexes more slowly. Override with
  `INDEXER_READY_TIMEOUT_SECONDS`.
- **Tests that do not run on standalone.** The keep-alive heartbeat test in
  `tests/e2e/subscription-polling.test.ts` reads `wallets.last_active` from the
  indexer's Postgres to check that subscribing refreshes it once and then
  leaves it unchanged for 90 seconds. Standalone has no Postgres, so the test
  is skipped there and only runs with `FLAVOUR=cloud`. `env.isStandalone()` is
  the guard for any test with the same need.
- **Tests that only run on standalone.** The SPO queries that skip on cloud for
  lack of epoch data (`currentEpochInfo` is null) run on standalone.
- **The sync suite is separate.** It has its own stack and its own variable,
  `SYNC_TOPOLOGY`; `FLAVOUR` does not affect it.

### Smoke and integration

```bash
cd qa/tests
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 TARGET_ENV=undeployed bun run test:smoke
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 TARGET_ENV=undeployed bun run test:integration
```

Smoke uses the same with-data stack as integration, so a smoke pass is a
meaningful precursor to integration.

### E2E

E2E still requires the Toolkit Postgres container (used for the toolkit fetch
cache). Start it once before running:

```bash
bash qa/scripts/start-toolkit-postgres.sh

cd qa/tests
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 TARGET_ENV=undeployed bun run test:e2e
```

#### Transaction backend: toolkit or moth

`TX_BACKEND` picks what builds and submits the e2e transactions. The default,
`toolkit`, replays the chain inside a `midnight-node-toolkit` container on every
call, which grows with the chain. `TX_BACKEND=moth` builds them in-process with
moth-wallet's sync engine, which restores a wallet's own state from
`~/.moth/sync/<network>/` and catches up in seconds:

```bash
TX_BACKEND=moth NODE_TAG=2.1.101 INDEXER_TAG=<tag> NODE_TOOLKIT_TAG=2.1.101 \
  TARGET_ENV=undeployed bun run test:e2e
```

Two things to know before picking it:

- **Indexer.** moth's DUST sync reads the `dustGenerations`,
  `dustNullifierTransactions` and `dustCommitmentMerkleTreeUpdate` queries, which
  the indexer serves from 4.1.0, and on a ledger-9 chain the indexer must itself
  be a release that indexes ledger 9. Nothing in `utils/moth` checks
  `INDEXER_TAG`, so an older indexer fails inside the wallet sync with nothing
  pointing at the indexer.
- **Ledger 8.** moth builds contract deploys, calls and updates through
  midnight-js 5, whose current era is ledger 9. On a ledger-8 chain those go
  through the toolkit container instead (the harness starts it on first use and
  compiles fixtures with the node line's compactc), and the suites that need
  moth to author the contract transaction skip. Transfers go through moth on
  either ledger.

### Clash safety

If the indexer is already reachable on `http://localhost:8088/ready` when the
framework starts, it treats this as a manually-managed stack: it **skips
provisioning** and **skips teardown**. You can keep a stack running between
runs by spinning it up yourself first.

A reused stack must be of the requested flavour. If the running stack is
`cloud` while the run asks for `standalone` (the default when `FLAVOUR` is
unset), or the other way round, the framework stops with an error instead of
testing the wrong indexer.

The flavour is read from the container that publishes port 8088, whichever
compose project or checkout started it. An indexer that is not a local
container (for example `just run-indexer-standalone`) cannot be identified, and
the run stops for it as well. Set `ALLOW_UNVERIFIED_FLAVOUR=true` to reuse such
an indexer and trust `FLAVOUR`.

### Manual stack management (optional)

The provisioning scripts remain available for direct invocation if you prefer
to manage the stack yourself (e.g. to keep it up across many `bun run test:*`
runs, or for debugging):

```bash
# pre-seeded chain
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 bash qa/scripts/startup-localenv-with-data.sh

# fresh from genesis
NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 bash qa/scripts/startup-localenv-from-genesis.sh

# the same, on the cloud flavour
FLAVOUR=cloud NODE_TAG=2.1.101 INDEXER_TAG=4.4.101 bash qa/scripts/startup-localenv-with-data.sh

# teardown (both profiles, so it works whichever flavour is up)
docker compose --profile cloud --profile standalone down
```

Each script tears down a stack left over from either flavour before it starts.

See the individual project README files for detailed information about each test suite.

### Runtime Upgrade Test

Tests indexer behaviour during a node runtime upgrade (e.g. 0.21 → 0.22). Uses the same approach as the node CI hardfork test: starts the newer node binary with an older chain-spec (embedding the old runtime), then applies the new runtime via governance.

#### Prerequisites

- All standard prerequisites above
- The `FROM_NODE_TAG` node image must be available (e.g. `midnightntwrk/midnight-node:0.21.0`)
- The `TO_NODE_TAG` node image must be available (e.g. `midnightntwrk/midnight-node:0.22.2`)
- The runtime WASM must differ between the two versions (patch versions like 0.22.1 → 0.22.2 may have identical runtimes)

#### How it works

1. Generates a chain-spec from the old node — this embeds the old runtime
2. Extracts the new runtime WASM from the new node image
3. Starts the new node binary with the old chain-spec (the node executes the old runtime via WASM)
4. Starts the indexer and waits for it to be ready
5. Pauses for pre-upgrade test execution
6. Performs a runtime upgrade via federated governance using the node-toolkit
7. Verifies the `specVersion` changed
8. Pauses for post-upgrade test execution

#### Running the test

```bash
# From the repo root
source .envrc

FROM_NODE_TAG=0.22.2 \
  TO_NODE_TAG=1.0.0-rc.1 \
  INDEXER_TAG=4.1.0-ff417ad1 \
  IMAGE_REGISTRY=ghcr.io/midnight-ntwrk \
  bash qa/scripts/test-runtime-upgrade.sh
```

The script pauses after environment startup so you can run pre-upgrade tests:

```bash
cd qa/tests
TARGET_ENV=undeployed bun run test:integration
```

You can verify the node version before and after the upgrade on https://polkadot.js.org/apps/?rpc=ws%3A%2F%2F127.0.0.1%3A9944#/explorer — the runtime version should change after the upgrade.

Press Enter in the script to trigger the runtime upgrade. After the upgrade completes, run post-upgrade tests:

```bash
TARGET_ENV=undeployed bun run test:integration
```

#### Environment variables

| Variable           | Required | Default         | Description                                                          |
| ------------------ | -------- | --------------- | -------------------------------------------------------------------- |
| `FROM_NODE_TAG`    | Yes      | —               | Old node version (e.g. `0.21.0`)                                     |
| `TO_NODE_TAG`      | Yes      | —               | New node version (e.g. `0.22.2`)                                     |
| `INDEXER_TAG`      | Yes      | —               | Indexer image tag to test                                            |
| `NODE_TOOLKIT_TAG` | No       | `latest-main`   | Node toolkit version for the governance upgrade                      |
| `IMAGE_REGISTRY`   | No       | `midnightntwrk` | Docker image registry (use `ghcr.io/midnight-ntwrk` for GHCR images) |

#### Notes

- A direct node binary swap (stopping the old node, starting the new one on existing chain data) does **not** work for hard forks — the new binary panics on state produced by the old runtime. The chain-spec approach avoids this.
- The council URIs (`//Eve`, `//Ferdie`) and technical committee URIs (`//Alice`, `//Bob`) are hardcoded for the `dev` preset. If your chain-spec uses different well-known accounts, update them in the script.
- The compose override file `docker-compose.runtime-upgrade.yaml` is used to mount the chain-spec into the node container.

---

## 🌐 Running Against Deployed Environments

This repository carries hosts only for the local `undeployed` stack. (`testnet` is a Cardano network type, not a `TARGET_ENV` value.)

### Environments without built-in hosts

`preview`, `preprod`, `mainnet`, `devnet`, `qanet` and `stagenet` are valid `TARGET_ENV` values, but this repository does not carry their hosts. The name still selects the network ID, the Cardano network and the per-environment test behaviour, so keep it set and supply the rest:

```bash
TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> bun run test:integration
```

- `INDEXER_HOST` and `NODE_HOST` are bare hosts with an optional port, without a scheme or path. Without them the run stops before any test starts and names the missing variable.
- Test data is read from `data/static/<env>/`, as for every other environment.
- Both variables also override the built-in host of `undeployed`.

When running **E2E tests** against deployed environments,
the test harness auto-starts the toolkit fetch cache (Postgres) container locally (see “Toolkit
fetch cache (Postgres)” above) — unlike the **undeployed** e2e flow, which currently requires you to start it manually with `bash qa/scripts/start-toolkit-postgres.sh`. Set `TARGET_ENV` and the hosts accordingly
(NOTE: use lower case for environment names):

```bash
TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> bun run test
```

If the target environment uses a different indexer API version than the default (`v4`), set `INDEXER_API_VERSION` accordingly:

```bash
TARGET_ENV=<env> INDEXER_HOST=<indexer host> NODE_HOST=<node host> INDEXER_API_VERSION=v3 bun run test:integration
```

---

## 🔧 Environment Variables Reference

| Variable              | Required                          | Default                | Description                                                                                          |
| --------------------- | --------------------------------- | ---------------------- | ---------------------------------------------------------------------------------------------------- |
| `TARGET_ENV`          | Yes                               | —                      | Target environment: `undeployed`, or one without built-in hosts (`preview`, `preprod`, `mainnet`, `devnet`, `qanet`, `stagenet`) together with `INDEXER_HOST` and `NODE_HOST` (lower case). Required; unset or invalid throws. |
| `INDEXER_HOST`        | Only without built-in hosts       | by `TARGET_ENV`        | Indexer host with optional port, no scheme or path. Overrides the built-in host. |
| `NODE_HOST`           | Only without built-in hosts       | by `TARGET_ENV`        | Node RPC host with optional port, no scheme or path. Overrides the built-in host. |
| `NODE_TAG`            | Yes (undeployed only)             | —                      | Node image tag. **Must be a value listed in [`NODE_VERSIONS`](../../NODE_VERSIONS) (repo root).** No auto-derivation. Must NOT be set for deployed envs (fixed by the env). |
| `INDEXER_TAG`         | Yes (undeployed only)             | —                      | Indexer image tag. **Must be compatible with the selected `NODE_TAG`.** Must NOT be set for deployed envs (fixed by the env). |
| `NODE_TOOLKIT_TAG`    | No                                | `latest-main`          | Node Toolkit version used by e2e/integration tests.                                                  |
| `INDEXER_API_VERSION` | No                                | `v4`                   | GraphQL API version segment, e.g. `v3` → `/api/v3/graphql`.                                            |
| `VITEST_MAX_WORKERS`  | No                                | all available CPUs     | Cap the Vitest worker pool. Accepts a positive integer (`1`, `2`, …) or a percentage (`"50%"`).       |
| `MN_FETCH_CACHE`      | No (managed by harness)           | auto                   | Postgres-backed toolkit fetch cache. The `toolkit-postgres` container is started automatically.       |
| `INDEXER_INSTANCE`    | No                                | (primary)              | Blue/green indexer instance to target: `blue` / `green`. Unset → primary (bare `indexer.<env>`). Only meaningful on blue/green environments such as `preview`; ignored for `undeployed`. A `/ready` preflight fails fast if the colour isn't routed. |
| `FLAVOUR`             | No                                | `standalone`           | Shape of the undeployed stack: `standalone` (single container, SQLite) or `cloud` (microservices, PostgreSQL, NATS). Ignored for deployed envs. See [Stack flavour](#stack-flavour-cloud-or-standalone). |
| `ALLOW_UNVERIFIED_FLAVOUR` | No                           | unset                  | Set to `true` to reuse an already running undeployed indexer whose flavour cannot be read from a local container, trusting `FLAVOUR`. See [Clash safety](#clash-safety). |
| `INDEXER_READY_TIMEOUT_SECONDS` | No                      | `120` cloud / `600` standalone | How long the provisioning scripts wait for the indexer's `/ready` on an undeployed stack. |
| `TX_BACKEND`          | No                                | `toolkit`              | What builds e2e transactions: `toolkit` (container) or `moth` (in-process moth-wallet). See [Transaction backend](#transaction-backend-toolkit-or-moth). |
| `TX_BACKEND_MOTH_WALLET` | No                                | `qa-<seed fingerprint>` | Name of moth's on-disk wallet cache under `~/.moth/sync/<network>/`, to keep a dedicated light wallet warm. |
| `FUNDING_SEED_<ENV>_LIGHT` | No                                | `FUNDING_SEED_<ENV>`   | Under `TX_BACKEND=moth`, a funded wallet with little history for transfers; its restore cost tracks the wallet's state, not the chain. |
| `PROOF_SERVER_TAG`    | No                                | by ledger: `8.1.0` / `9.0.0` | `midnightntwrk/proof-server` image tag for the on-demand proof server (moth backend only). |
| `PROOF_SERVER_URL`    | No                                | (started on demand)    | A proof server you run yourself; nothing is started when set (moth backend only). |
| `MOTH_REGISTER_DUST`  | No                                | unset                  | Under `TX_BACKEND=moth`, `1` lets the harness register a spending wallet's NIGHT for DUST generation when it holds NIGHT but no DUST (after a hard fork); otherwise it fails with that diagnosis. |
| `MN_SYNC_TIMEOUT_MS`  | No                                | `21600000` (6 h)       | Bound on a moth wallet sync that makes no progress. Lower it on CI; a warm wallet syncs in seconds. |

**Sync test project only** (`bun run test:sync`, see [tests/sync/README.md](tests/sync/README.md)):

| Variable              | Required | Default         | Description                                                                                              |
| --------------------- | -------- | --------------- | -------------------------------------------------------------------------------------------------------- |
| `SYNC_INDEXER_TAG`    | Yes      | —               | Indexer image tag under test. Separate from `INDEXER_TAG`, which must not be set for deployed envs.       |
| `SYNC_TOPOLOGY`       | No       | `cloud`         | `cloud` (the deployed shape) or `standalone` (single container; markedly slower, see the suite README).   |
| `SYNC_IMAGE_REGISTRY` | No       | `midnightntwrk` | Image registry for the indexer images.                                                                   |
| `MAX_BLOCKS`          | No       | `2000`          | Blocks to index before the run passes. **`0` means unbounded — sync to the chain tip**, not zero blocks.  |
| `MAX_DURATION_MS`     | No       | `1800000`       | Wall-clock bound on a run; the only bound when `MAX_BLOCKS=0`.                                            |
| `SYNC_PROGRESS`       | No       | auto            | Progress output mode: `live` or `plain`. Auto-detected from `CI` and whether stdout is a terminal.        |
| `SYNC_API_PORT`       | No       | `8188`          | Host port for the local indexer API.                                                                     |
| `SYNC_METRICS_PORT`   | No       | `9100`          | Host port for the Prometheus endpoint progress is read from.                                              |
| `SYNC_POSTGRES_PORT`  | No       | `5433`          | Host port for the cloud profile's Postgres.                                                               |
| `SYNC_NATS_PORT`      | No       | `4422`          | Host port for the cloud profile's NATS.                                                                   |

**Runtime-upgrade test only** (`qa/scripts/test-runtime-upgrade.sh`):

| Variable           | Required | Default         | Description                                                          |
| ------------------ | -------- | --------------- | -------------------------------------------------------------------- |
| `FROM_NODE_TAG`    | Yes      | —               | Old node version (e.g. `0.21.0`).                                    |
| `TO_NODE_TAG`      | Yes      | —               | New node version (e.g. `0.22.2`).                                    |
| `INDEXER_TAG`      | Yes      | —               | Indexer image tag to test.                                           |
| `NODE_TOOLKIT_TAG` | No       | `latest-main`   | Node toolkit version for the governance upgrade.                     |
| `IMAGE_REGISTRY`   | No       | `midnightntwrk` | Docker image registry (use `ghcr.io/midnight-ntwrk` for GHCR images).|

---

## ✨ Features

- **Based on Vitest**: Uses Vitest as a modern, TypeScript-based test framework with project organization

- **Project-Based Organization**: Tests are organized into three independent projects (smoke, integration, e2e) that can run separately or together

- **[Smoke Tests](tests/smoke/README.md)**: Health checks and schema validation for GraphQL endpoints

- **[Integration Tests](tests/integration/README.md)**: Fine-grained GraphQL query and subscription tests for blocks, transactions, and contract actions

- **[E2E Tests](tests/e2e/README.md)**: Tests that use the Node Toolkit to perform actions on the blockchain and validate indexer results
- **[Unit Tests](tests/unit/README.md)**: Hermetic checks of the harness's own helpers, run in CI on every change to `qa/`

- **Smart Cache Management**: E2E tests include toolkit cache warmup; integration and smoke tests start immediately

- **Custom Reporters**: JUnit-compatible output for CI integration

- **Improved Logging**: Configurable logging for debugging and test traceability

---

## 🛠️ Future Developments, Improvements & Test Ideas

- **Contract actions**: Expand test coverage to include missing contract actions.

- **Advanced Integration tests**: Expand test coverage with the usage of Node Toolkit.

- **Test containers support**: Add support for Test Container to add better fine-grained control over the indexer sub-components

- **Add Tooling for Test Data Scraping**: Tools for generating synthetic blocks, transactions, and keys.

- **GraphQL Schema Fuzzing**: Randomized query/subscription request schema with corresponding validation

- **Dynamic Data Fetching**: Use the block scraper to fetch recent block data to execute the test against (potentially) different test data every run

- **Log file per test**: Right now the test execution is per test file, having log files per test will allow concurrent test execution.
