---
title: Midnight Indexer 4.4.200 — QA test evidence
type: qa-test-report
status: published
summary: >-
  Smoke, integration and end-to-end results for the published indexer 4.4.200 images on a local undeployed stack (node 2.1.300, toolkit backend), with proof that the tested images are the published ones.
---

## Summary

Result: **PASS.**

QA sign-off: **✅ Approved.** All three suites ran with 0 failures, and the indexer images the test stack ran have exactly the digests published for `4.4.200` on Docker Hub and GHCR, which the build run pushed from the tagged commit.

| Field | Value |
| --- | --- |
| Item | Midnight Indexer 4.4.200, the public images `midnightntwrk/{chain-indexer,wallet-indexer,spo-indexer,indexer-api}:4.4.200` |
| Release | [`v4.4.200`](https://github.com/midnightntwrk/midnight-indexer/releases/tag/v4.4.200), published 16 Dec 2026 07:44 GMT |
| Commit | [`185d33a5ea787df1a24d54094e38e6c24fd10358`](https://github.com/midnightntwrk/midnight-indexer/commit/185d33a5ea787df1a24d54094e38e6c24fd10358) (tag `v4.4.200`, tip of `release/4.4`) |
| Build run | [`build-indexer-images` 49602680402](https://github.com/midnightntwrk/midnight-indexer/actions/runs/49602680402), 15 Dec 2026 17:28–17:43 GMT. It builds and pushes the images; it runs no QA suite. |
| Date of test runs | 17 December 2026, 14:53–15:12 GMT |
| Target | undeployed: local Docker stack (cloud profile) started by the suite, node `2.1.300` |
| Kinds of test | smoke, integration, end-to-end |
| Transaction backend | node toolkit (`TX_BACKEND=toolkit`) |
| Tested by | Giuseppe Salvatore (giuseppe.salvatore@shielded.io) |

### Undeployed

| Test kind | Cases (test files) | Tests | Passed | Failed | Skipped | Todo | Status |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Smoke | 7 | 46 | 45 | 0 | 1 | 0 | PASS |
| Integration | 33 | 392 | 243 | 0 | 129 | 20 | PASS |
| End-to-end | 13 | 78 | 61 | 0 | 15 | 2 | PASS |
| **Total** | **53** | **516** | **349** | **0** | **145** | **22** | **PASS** |

Counts come from each run's vitest JSON (`numPassedTests`, `numFailedTests`, `numPendingTests`, `numTodoTests`, `numTotalTests`). No test needed a retry. End-to-end files ran one at a time: no two files overlapped in time.

Skipped tests are skipped by the suite's own conditions, not by hand: tests that need chain data a fresh local chain does not have (bridge, DUST generation, SPO and contract fixtures), tests that run only on the moth backend, and one smoke test that is `it.skip` in the code (`graphql-schema-change.test.ts`).

Note: Unit tests are not part of this report. They run in the indexer's own CI (`just test`), not against a deployed environment.

## Image integrity

The full check, with commands, is in [`ci-build-run/image-integrity.md`](ci-build-run/image-integrity.md). In short:

| Image | Published digest (Docker Hub = GHCR) | Pushed by build run | Provenance | Ran in smoke / integration / e2e |
| --- | --- | --- | --- | --- |
| `chain-indexer:4.4.200` | `sha256:b8024562e664b426f6e43521b247f86536d143026bba77aa0d9d7d31b185ce63` | ✓ | ✓ | ✓ / ✓ / ✓ |
| `wallet-indexer:4.4.200` | `sha256:7901b6ae010a994aad8c9d6e39590c294f9f4891848bb345256e8fe114a6a734` | ✓ | ✓ | ✓ / ✓ / ✓ |
| `spo-indexer:4.4.200` | `sha256:6ae6f8e018c93894e37e3c41a05a93b9d1980945baf5ec593124df0b58c62f13` | ✓ | ✓ | ✓ / ✓ / ✓ |
| `indexer-api:4.4.200` | `sha256:1f00639d78c96b3ab96032ea7d47c2f4e296dafd66c207185fb445a3153cc0d6` | ✓ | ✓ | ✓ / ✓ / ✓ |
| `indexer-standalone:4.4.200` | `sha256:430aaa0b5533b85862ebe89f68afdeec561a7d10b05320bab714905cf2e316df` | ✓ | ✓ | not run (see Gaps) |

- **Pushed by build run**: the `Merge multi-arch manifest` job log of run 49602680402 prints this digest being pushed to GHCR and Docker Hub.
- **Provenance**: the image's BuildKit provenance (unsigned) names commit `185d33a5`, `PROFILE=release` and run 49602680402.
- **Ran**: while each suite ran, the digests of the running containers were recorded with `docker inspect` and compared with the published digest. All 12 checks match.

## Environment

| Field | Value |
| --- | --- |
| Test repository | `https://github.com/midnightntwrk/midnight-indexer`, suite in `qa/tests` |
| Test code | tag `v4.4.200`, commit `185d33a5ea787df1a24d54094e38e6c24fd10358`, no changes to tracked files |
| Undeployed target | `TARGET_ENV=undeployed`. Local Docker stack from the repository's `docker-compose.yaml` (profile `cloud`: node, Postgres, NATS, chain-indexer, wallet-indexer, spo-indexer, indexer-api), started and stopped by the suite, indexer API on port 8088. Smoke and integration start it from the `.node/2.1.300` chain snapshot; end-to-end starts it from genesis. |
| Vitest workers | smoke and integration: `VITEST_MAX_WORKERS=4`; end-to-end: `VITEST_MAX_WORKERS=1` with `--no-file-parallelism` |

### Component versions

| Component | Version | Source |
| --- | --- | --- |
| Indexer (system under test) | `midnightntwrk/{chain-indexer,wallet-indexer,spo-indexer,indexer-api}:4.4.200`, digests above | `IMAGE_REGISTRY=midnightntwrk`, `INDEXER_TAG=4.4.200` |
| Node | `midnightntwrk/midnight-node:2.1.300` (`sha256:7d9c59e647034e7ccca254327d06275a0ec587ab6e74d27f9e4a0e8d56803aad`) | `NODE_TAG`; the release note's tested-with node version |
| Node toolkit | `ghcr.io/midnightntwrk/midnight-node-toolkit:2.1.300` (`sha256:d7f52d90a33e914b788b9bfc1059924da3078ddf0a1eef5b36cd65c2cd30d859`) | `NODE_TOOLKIT_TAG`, the same tag as the node; the suite pulls it from GHCR |
| Postgres / NATS (stack) | `postgres:17.12-alpine`, `nats:2.12.3` | `docker-compose.yaml` at the tag |
| Wallet SDK | `@midnightntwrk/wallet-sdk` 2.0.0 | `qa/tests/package.json` |
| Midnight.js (contract path) | 5.0.0 | `qa/tests/package.json` |
| Compact runtime | 0.21.0 | `qa/tests/package.json` |
| Test runner | vitest 4.1.10 on Bun 1.3.14, Node.js 24.13.0, Docker 29.10.2 | local |

The exact digests every container ran with are in each suite's `container-digests.txt` (in the tarball).

## Detailed reports and files

The readable report is in this repository. The raw files are in one tarball attached to the GitHub release.

| Item | Where |
| --- | --- |
| Undeployed report (run details, per-file and per-test results) | [`undeployed/indexer-test-report.md`](undeployed/indexer-test-report.md) |
| Image integrity (digests, provenance, commands) | [`ci-build-run/image-integrity.md`](ci-build-run/image-integrity.md) |
| Vitest JSON (source of the counts) | in the tarball: `undeployed/{smoke,integration,e2e}/json-test-results.json` |
| JUnit | in the tarball: `undeployed/{smoke,integration,e2e}/junit-test-results.xml` |
| Console output | in the tarball: `undeployed/{smoke,integration,e2e}/console.log` |
| Container digests per run | in the tarball: `undeployed/{smoke,integration,e2e}/container-digests.txt` |
| Build run job list | in the tarball: `ci-build-run/run-jobs.json` |
| Build and merge job logs, raw and unedited (gzip) | in the tarball: `ci-build-run/job-logs/<job>.<job-id>.raw.log.gz` (15 files) |
| Image provenance (BuildKit, as served by Docker Hub) | in the tarball: `ci-build-run/provenance/<image>.json` |

### Tarball

- **File**: [`test-evidence-4.4.200.tar.gz`](https://github.com/midnightntwrk/midnight-indexer/releases/download/v4.4.200/test-evidence-4.4.200.tar.gz) (release asset of `v4.4.200`)
- **SHA-256**: `2746ea15d73aa0d82e77dffbc646b603b53cbd19958521c31d31786fedd3381b`
- **Layout**: one top folder `test-evidence-4.4.200/` holding this whole evidence folder, including this README. Paths above are relative to that folder.
- **Check**:

```bash
curl -fsSLO https://github.com/midnightntwrk/midnight-indexer/releases/download/v4.4.200/test-evidence-4.4.200.tar.gz && sha256sum test-evidence-4.4.200.tar.gz
```

The tarball's own copy of this README cannot hold the tarball's hash; its SHA-256 line points back here. Otherwise the two copies are the same.

### What was edited

- The job logs in `ci-build-run/job-logs/` are unedited, as GitHub served them. Their SHA-256 (uncompressed) is listed in [`ci-build-run/image-integrity.md`](ci-build-run/image-integrity.md#kept-job-logs).
- In the local run files (JSON, JUnit, console logs) only two things were replaced: the local checkout path, with `/midnight-indexer`, and the test machine's host name in the JUnit `hostname` attribute, with `localhost`. Nothing that carries a result was changed.
- The build run's artifacts expire on 15 Mar 2027 and GitHub deletes its logs after its retention period. The tarball's job logs, job list and provenance are the lasting copies.

## Gaps

- **Standalone image not run.** On 4.4.x the framework starts the cloud profile only (`FLAVOUR=standalone` is refused by the provisioner at this tag). `indexer-standalone:4.4.200` is proven to be the published, CI-built image (digest, provenance), but no QA suite ran against it.
- **No QA suite in the build run.** The run's `QA smoke + integration (undeployed)` job was skipped, so CI kept no test results for these images. The local runs in this folder are the test evidence.
- **Custom JUnit and Xray JSON not produced.** The Xray reporter writes only in CI (needs Xray keys); the custom JUnit reporter wrote no file at this tag. The vitest JSON and standard JUnit hold every result.
- **Earlier evidence at the tag.** `qa/tests/evidence/4.4.200/` at tag `v4.4.200` tested a different build of 4.4.200 (image tag `4.4.200-08ce9697`, commit `08ce9697`, 3 Dec 2026), not the public images released on 16 Dec. This folder is the evidence for the public images.
- **Node and toolkit registries.** For `2.1.300`, the node and toolkit image digests differ between Docker Hub and GHCR. The stack ran the node from Docker Hub and the toolkit from GHCR, as recorded above. These are test dependencies, not the system under test.
- **Known issue, not hit.** With 12 or more vitest workers, the 4.4.x cloud `indexer-api` can freeze under load. These runs used 4 workers (1 for end-to-end) and did not hit it.

## How to rerun it

Run all commands from the repository root of a clean checkout of tag `v4.4.200`, unless a step says otherwise.

### 1. Prerequisites

- Docker, Bun 1.3.x and Node.js 22 or later (the runs used Bun 1.3.14 and Node.js 24.13.0).
- Ports 8088, 9944, 5432 and 4222 free.
- The images are public: `midnightntwrk/*` on Docker Hub and `ghcr.io/midnightntwrk/midnight-node-toolkit` on GHCR.

### 2. Check out the tested code

```bash
git clone https://github.com/midnightntwrk/midnight-indexer && cd midnight-indexer
git checkout v4.4.200
cd qa/tests
bun install --frozen-lockfile
```

### 3. Undeployed runs

All commands below run from `qa/tests`. Each suite starts and stops its own stack. No funding seed is needed on undeployed: the test wallets' seeds are known. Run the suites one after another, and copy `reports/` after each run, because the next run overwrites it.

```bash
# undeployed — smoke
export TARGET_ENV=undeployed
export IMAGE_REGISTRY=midnightntwrk
export INDEXER_TAG=4.4.200
export NODE_TAG=2.1.300
export NODE_TOOLKIT_TAG=2.1.300
export TX_BACKEND=toolkit
export XRAY_COMPONENT=indexer
export VITEST_MAX_WORKERS=4          # higher counts can freeze the 4.4.x cloud indexer-api
bun run test:smoke

# undeployed — integration
export VITEST_MAX_WORKERS=4
bun run test:integration

# undeployed — e2e
export VITEST_MAX_WORKERS=1          # one file at a time, always (shared funding wallet)
bun run test:e2e --no-file-parallelism
```

Results: `reports/json/test-results.json` (counts) and `reports/junit/test-results.xml`. To record the digests the stack runs, while a suite runs:

```bash
docker inspect -f '{{.Name}} {{.Config.Image}} {{.Image}}' $(docker ps -q)
```

## Failures and known issues

No test failed in any run, and no test passed only on retry.
