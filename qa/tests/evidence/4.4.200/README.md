---
title: Midnight Indexer 4.4.200-08ce9697 — QA test evidence (undeployed)
type: qa-test-report
status: published
summary: >-
  Smoke, integration and end-to-end results for indexer image 4.4.200-08ce9697 on a local undeployed stack (toolkit and moth backends) against shadow node 2.1.300.
---

## Summary

Result: **PASS**, with one retry. No test failed its final attempt, but one moth end-to-end test failed its first attempt and passed on the automatic retry (`retry: 1`); see [Failures and known issues](#failures-and-known-issues).

> **Image tag.** The undeployed stack ran the indexer image tag `4.4.200-08ce9697` which is equivalent of [4.4.200](https://github.com/shieldedtech/embargo-2026-11-midnight-indexer/releases/tag/v4.4.200). 

| Field | Value |
| --- | --- |
| Item | Midnight Indexer 4.4.200 (image tag `4.4.200-08ce9697`) |
| Date | 3 December 2026 |
| Targets | undeployed (local Docker stack, shadow node 2.1.300) |
| Kinds of test | smoke, integration, end-to-end |
| Transaction backends | node toolkit (smoke, integration, end-to-end); moth (end-to-end, second run) |
| Tested by | Oleksandr Romanov (oleksandr.romanov@shielded.io) |

### Undeployed

| Test kind | Backend | Cases (test files) | Tests | Passed | Failed | Skipped | Todo | Status |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Smoke |  | 7 | 46 | 45 | 0 | 1 | 0 | PASS |
| Integration | toolkit | 33 | 392 | 243 | 0 | 129 | 20 | PASS |
| End-to-end | toolkit | 13 | 78 | 61 | 0 | 15 | 2 | PASS |
| End-to-end | moth | 13 | 78 | 49 | 0 | 27 | 2 | PASS |
| **Total** | | **66** | **594** | **398** | **0** | **172** | **24** | **PASS** |

The end-to-end suite ran twice, once per transaction backend, so its 13 files and 78 tests are counted twice in the total.

> Note: Unit tests are not part of this report. They run in the indexer's own CI (`just test`), not against a deployed environment.

## Environment

| Field | Value |
| --- | --- |
| Test repository | `https://github.com/shieldedtech/embargo-2026-11-midnight-indexer`, suite in `qa/tests` |
| Commit SHA | `08ce969782ee2dad29db964b0c467152d125efe9`, no changes to tracked files. This is the commit the tested images were built from |
| Branch | `release/4.4` |
| Undeployed target | `TARGET_ENV=undeployed`. Local Docker stack from the repository's `docker-compose.yaml`, provisioned by the suite, indexer API on port 8088. Smoke and integration start from prepared chain data (`.node/2.1.300`), both end-to-end runs from genesis |

### Component versions

| Component | Undeployed | Source |
| --- | --- | --- |
| Indexer (system under test) | `ghcr.io/shieldedtech/embargo-2026-11-midnight-indexer/{chain-indexer,wallet-indexer,spo-indexer,indexer-api}:4.4.200-08ce9697` | `IMAGE_REGISTRY`, `INDEXER_TAG` |
| Node | `ghcr.io/shieldedtech/shadow-midnight-node:2.1.300` (shadow node) | `NODE_IMAGE`, `NODE_TAG` |
| Node toolkit | `ghcr.io/shieldedtech/shadow-midnight-node-toolkit:2.1.300` | `NODE_IMAGE` with the `-toolkit` suffix, `NODE_TOOLKIT_TAG`, the same tag as the node |
| Proof server | `midnightntwrk/proof-server:9.0.0`, started locally by the suite (moth run only) | suite default for a ledger-9 chain |
| moth wallet | `@shieldedtech/moth-wallet` 0.15.0-next.20261104215904-5ce169b (moth run only) | `qa/tests/package.json` |
| Wallet SDK | `@midnightntwrk/wallet-sdk` 2.0.0 | `qa/tests/package.json` |
| Midnight.js (contract path) | 5.0.0 | `qa/tests/package.json` |
| Ledger client | `@midnightntwrk/ledger-v9` 1.0.0 | `qa/tests/package.json` |
| Compact runtime | 0.21.0 | `qa/tests/package.json` |
| Test runner | vitest 4.1.10 on Bun 1.3.5, Node.js 24.0.0 | local |

## Detailed reports

The environment has its own report with run details, run times, the per-case results and every individual test result, generated from the evidence files in that folder.

| Report | Runs | Evidence files |
| --- | --- | --- |
| [undeployed](undeployed/indexer-test-report.md) | smoke, integration and end-to-end (toolkit), end-to-end (moth) | `undeployed/smoke/smoke.json`, `undeployed/integration/integration.json`, `undeployed/e2e/e2e-toolkit.json`, `undeployed/e2e/e2e-moth.json` (vitest JSON) |

## How to rerun it

These steps reproduce the four runs above.

### 1. Prerequisites

- Docker, Bun 1.3.x and Node.js 22 or later (the runs used Bun 1.3.5 and Node.js 24.0.0).
- Logged in to GHCR (`docker login ghcr.io`) with read access to `ghcr.io/shieldedtech`, for the indexer, shadow node and toolkit images.
- Port 8088 free for the indexer API.
- The three `APP__INFRA__*` secrets exported (`.envrc.local` or `~/.midnight-indexer.envrc`).
- Nothing to start by hand for the toolkit fetch cache: the test harness starts the `toolkit-postgres` container itself (`qa/tests/utils/toolkit/toolkit-cache.ts`) and keeps its data in `qa/tests/.tmp/toolkit-postgres-data/`.

### 2. Check out the tested code

```
git checkout 08ce969782ee2dad29db964b0c467152d125efe9
cd qa/tests
bun install --frozen-lockfile
```

The chain data for node 2.1.300 (`.node/2.1.300`) is in the repository at this commit, so there is nothing to generate.

### 3. Undeployed runs

Run these from `qa/tests`, where step 2 left you.

```bash
export TARGET_ENV=undeployed
export IMAGE_REGISTRY=ghcr.io/shieldedtech/embargo-2026-11-midnight-indexer
export INDEXER_TAG=4.4.200-08ce9697
export NODE_IMAGE=ghcr.io/shieldedtech/shadow-midnight-node
export NODE_TAG=2.1.300
export NODE_TOOLKIT_TAG=2.1.300
EV=evidence/4.4.200/undeployed
mkdir -p $EV/smoke $EV/integration $EV/e2e

# toolkit backend (default; TX_BACKEND unset)
bun run test:smoke       && cp reports/json/test-results.json $EV/smoke/smoke.json
bun run test:integration && cp reports/json/test-results.json $EV/integration/integration.json
bun run test:e2e         && cp reports/json/test-results.json $EV/e2e/e2e-toolkit.json

# moth backend
TX_BACKEND=moth bun run test:e2e && cp reports/json/test-results.json $EV/e2e/e2e-moth.json
```

## Skipped tests

No skip points at the indexer. The 172 skipped tests fall into three groups; the two end-to-end runs are counted separately.

| Group | Tests | Why |
| --- | ---: | --- |
| Not applicable to this run | 129 | Guarded by environment or backend. The files that need deployed-network data skip on undeployed (integration, 97): `bridge-queries` 13, `bridge-pool-queries` 9, `contract-type-queries` 10, `contract-zswap-state-queries` 8, `dust-generation-update-queries` 8, `dust-generations-queries` 9, `dust-queries` 15, `bridge-subscriptions` 6, `bridge-pool-subscriptions` 3, `dust-generations-subscriptions` 12, `wallet-connect-options` 3 and `websocket-keepalive` 1. The eight hard-fork cases in `contract-queries` and `contract-subscriptions` run on devnet only (integration, 8). `segment-probe-contract-actions` runs only on the moth backend (end-to-end toolkit, 6). `contract-actions-partial-success`, `contract-deploy-failed-segment` and `toolkit/key-material` need the toolkit and skip on the moth backend (end-to-end moth, 18). |
| Chain data missing | 39 | The test skips itself when the local chain has nothing to check. Integration (23): no event-emitting contract data (`contract-event-queries` 6, `contract-event-subscriptions` 2) and no token-holding contracts file (`contract-queries` 1) in the undeployed test data; no spo-indexer epochs and no committee data (`spo-queries` 7, `spo-registration-queries` 2); no dust or shielded nullifier transactions matched (`dust-nullifier-subscriptions` 2, `shielded-nullifier-subscriptions` 2); the dust generation tree did not grow between blocks 21 and 43 (`block-queries` 1). End-to-end (8 on each backend, 16): `custom-unshielded-token-transactions`, because the funding wallet holds no custom unshielded token on a chain started from genesis. |
| Skipped in source | 4 | Skipped on every environment: `smoke/graphql-schema-change.test.ts` (1), one fee test in `subscriptions/block-subscriptions.test.ts` and `e2e/unshielded-balance-e2e.test.ts` (1 on each backend). |

The 24 todo entries are placeholders declared with `test.todo` in source (integration 20, end-to-end 2 on each backend).

Between the two backends every end-to-end case ran at least once, except `custom-unshielded-token-transactions` and `unshielded-balance-e2e`.

## Failures and known issues

No test failed its final attempt. The suites run with `retry: 1`, and one test needed the retry:

| Run | Test | First attempt | Second attempt |
| --- | --- | --- | --- |
| End-to-end, moth | `tests/e2e/night-transactions.test.ts` › a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B1) | Failed: `AssertionError: expected 3n to be -49999999999995n` at `night-transactions.test.ts:127:36` | Passed (45,775 ms for both attempts) |

The same test passed on its first attempt in the toolkit run. Details are in the [undeployed report](undeployed/indexer-test-report.md#known-issues).

Ticket to investigate was raised - https://github.com/midnightntwrk/midnight-indexer/issues/1865
