# Indexer Test Execution Report — undeployed

## Run Details

| Field | Value |
| --- | --- |
| Component Under Test | Indexer |
| Indexer Version | 4.4.200: image tag `4.4.200-08ce9697`, built from commit `08ce969782ee2dad29db964b0c467152d125efe9`, the head of `release/4.4` ("chore(release): prepare for 4.4.200", #17), workspace version 4.4.200. How it differs from the release candidate builds tested earlier is in the [summary report](../README.md#summary) |
| Indexer images | `ghcr.io/shieldedtech/embargo-2026-11-midnight-indexer/{chain-indexer,wallet-indexer,spo-indexer,indexer-api}:4.4.200-08ce9697` (`IMAGE_REGISTRY`, `INDEXER_TAG`) |
| Node Version | 2.1.300 (shadow node): `ghcr.io/shieldedtech/shadow-midnight-node:2.1.300` (`NODE_IMAGE`, `NODE_TAG`) |
| Node toolkit | `ghcr.io/shieldedtech/shadow-midnight-node-toolkit:2.1.300` (`NODE_IMAGE` with the `-toolkit` suffix, `NODE_TOOLKIT_TAG`). On the moth run it is configured for the calls moth has no equivalent for, and the toolkit cache warm-up is skipped |
| Proof server | `midnightntwrk/proof-server:9.0.0`, started locally on demand by the suite (end-to-end, moth run only); not used on the toolkit backend |
| Test Suites | smoke, integration, end-to-end (run twice, once per transaction backend) |
| Transaction backends | node toolkit (smoke, integration, end-to-end); moth (end-to-end, second run) |
| Environment | undeployed (`TARGET_ENV=undeployed`). Local Docker stack from the repository's `docker-compose.yaml`, provisioned by the suite for each run and torn down after it, indexer API on port 8088. Smoke and integration start from the prepared chain data in the repository (`.node/2.1.300`); both end-to-end runs start from genesis |
| Test commit | `08ce969782ee2dad29db964b0c467152d125efe9` on `release/4.4`, the same commit the images were built from; no uncommitted changes to tracked files (see [Local changes](#local-changes)) |
| Date | Thursday 3 December 2026 |
| Tested by | Oleksandr Romanov (oleksandr.romanov@shielded.io) |

Shared tooling versions (wallet SDK, Midnight.js, ledger client, test runner) are listed in the [summary report](../README.md#component-versions).

## Summary

> Legend: ✓ passed · ✗ failed · ↓ skipped · ☐ todo.

| Suite | Backend | Test Files | Passed | Failed | Skipped | Todo | Total | Duration | Run at (UTC) | Evidence |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | --- |
| Smoke | toolkit | 7 | 45 | 0 | 1 | 0 | 46 | 36 s | 11:05:03 – 11:05:39 | [`smoke/smoke.json`](smoke/smoke.json) |
| Integration | toolkit | 33 | 243 | 0 | 129 | 20 | 392 | 2 min 40 s | 11:05:40 – 11:08:21 | [`integration/integration.json`](integration/integration.json) |
| End-to-end | toolkit | 13 | 61 | 0 | 15 | 2 | 78 | 15 min 25 s | 11:08:22 – 11:23:47 | [`e2e/e2e-toolkit.json`](e2e/e2e-toolkit.json) |
| End-to-end | moth | 13 | 49 | 0 | 27 | 2 | 78 | 13 min 47 s | 11:23:56 – 11:37:43 | [`e2e/e2e-moth.json`](e2e/e2e-moth.json) |
| **Total** | | **66** | **398** | **0** | **172** | **24** | **594** | | | |

The end-to-end suite ran twice, so its 13 files and 78 tests are counted once per backend in the total. Durations are test time; provisioning and teardown of the stack are not included.

Result: **PASS.** No test failed. One end-to-end test on the moth run passed on its second attempt; see [Known issues](#known-issues).

## Local changes

The run used the test commit with no changes to tracked files. Two things outside the commit were needed to run it.

| Item | Detail |
| --- | --- |
| `NODE_IMAGE` | Set to `ghcr.io/shieldedtech/shadow-midnight-node`, so the compose file and the toolkit wrapper use the shadow node and toolkit images |
| `APP__INFRA__*` secrets | Local throwaway values exported in the shell for the run (a random 32-byte `APP__INFRA__SECRET`), because this checkout has no `.envrc.local` |

The chain data `.node/2.1.300` is part of the test commit (added by #15), so nothing had to be generated for this run.

## Known issues

The suites run with `retry: 1`. One test failed its first attempt and passed on the retry, so it counts as passed in the totals above.

| Field | Value |
| --- | --- |
| Run | End-to-end, moth backend ([`e2e/e2e-moth.json`](e2e/e2e-moth.json)) |
| Test | `tests/e2e/night-transactions.test.ts` › unshielded NIGHT transactions › a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B1) |
| Final status | Passed on the second attempt; 45,775 ms for both attempts |
| Toolkit run | The same test passed on its first attempt (18,213 ms) |

First-attempt error, as recorded in `failureMessages`:

```
AssertionError: expected 3n to be -49999999999995n // Object.is equality
    at qa/tests/tests/e2e/night-transactions.test.ts:127:36
    at Array.forEach (<anonymous>)
    at validateCrossWalletTransaction (qa/tests/tests/e2e/night-transactions.test.ts:82:16)
    at qa/tests/tests/e2e/night-transactions.test.ts:324:7
```

Status: open. Ticket - https://github.com/midnightntwrk/midnight-indexer/issues/1865

## Cases

Each case is one test file. "Expected" is what every test in the file asserts. Many cases skip themselves on a fresh local chain because they need chain data that only a deployed network has: DUST generations, bridge data, SPO epochs, contract fixtures and a custom unshielded token. The reasons are grouped in the [summary report](../README.md#skipped-tests).

### Smoke

| Case | Covers | Expected | Result |
| --- | --- | --- | --- |
| `smoke/service-healthchecks.test.ts` | `/ready`, and unknown paths under `/api/v3` and `/api/v4` | `/ready` returns 200; unknown paths do not redirect to a doubled version prefix, and following redirects terminates | PASS 5/5 |
| `smoke/graphql-healthchecks.test.ts` | GraphQL introspection over HTTP and WebSocket, query depth limit | schema returned; queries deeper than 15 rejected | PASS 4/4 |
| `smoke/graphql-request-limits.test.ts` | Request limits applied before parsing: document nesting depth over HTTP (including the `/api/v3` alias) and WebSocket, and the WebSocket message size limit, plain and compressed | a document nested 65 deep or more rejected with the document depth error, 64 deep passes the pre-parse check; a message at the body limit answered, one over it (or a frame that inflates past it) ends the connection | PASS 16/16 |
| `smoke/graphql-schema-deprecations.test.ts` | Nine deprecated fields (`merkleTreeRoot`, `startIndex`, `endIndex`, `fees`, `estimatedFees` and the progress end indexes) | each field still present and marked deprecated | PASS 9/9 |
| `smoke/progress-protocol-version-schema.test.ts` | `protocolVersion` on the unshielded, shielded and DUST progress types | field present with the expected type | PASS 3/3 |
| `smoke/bridge-schema.test.ts` | Bridge types, queries and subscriptions in the schema | five `BridgeEvent` variants, the claim and balance types and the bridge fields exist | PASS 8/8 |
| `smoke/graphql-schema-change.test.ts` | Full schema diff against a reference | no unexpected change | SKIPPED 1 |

### Integration

All integration paths are under `qa/tests/tests/integration/basic/`. The run used the toolkit backend.

| Case | Covers | Expected | Result |
| --- | --- | --- | --- |
| `queries/block-queries.test.ts` | Block by hash, by height, both, latest and genesis; tree end indexes; per-block DUST tree roots | correct block returned with a valid shape; invalid input rejected | PASS 22, SKIPPED 1 |
| `queries/transaction-queries.test.ts` | Transactions by hash, by identifier and both; genesis transactions; schema validation | correct transactions with a valid shape | PASS 18/18 |
| `queries/contract-queries.test.ts` | Contract by address and offset; `contractEvents` on actions; state anchor block; contracts across the hard fork | correct action and state; state anchored at the right block | PASS 29, SKIPPED 8 |
| `queries/contract-type-queries.test.ts` | Contract types: maintenance authority, actions sub-query, point-in-time state | typed fields resolve correctly | SKIPPED 10, TODO 2 |
| `queries/contract-event-queries.test.ts` | Contract-event schema; empty address; invalid filters; contracts that emit events | events returned and filtered correctly; bad filters rejected | PASS 13, SKIPPED 6 |
| `queries/contract-zswap-state-queries.test.ts` | `block.contractZswapState` and the composed execution-inputs query | zswap state for the contract at the block | SKIPPED 8 |
| `queries/zswap-collapsed-update-queries.test.ts` | Collapsed zswap Merkle updates over valid, equal and invalid index ranges; idempotency | valid update for good ranges; error for bad ranges | PASS 8/8 |
| `queries/dust-commitment-update-queries.test.ts` | Collapsed DUST commitment Merkle updates (same matrix) | as above | PASS 8/8 |
| `queries/dust-generation-update-queries.test.ts` | Collapsed DUST generation Merkle updates (same matrix) | as above | SKIPPED 8 |
| `queries/dust-queries.test.ts` | `dustGenerationStatus` for valid, multiple, malformed, empty, duplicate, payment and wrong-network addresses | status for valid addresses; errors for invalid ones | SKIPPED 15 |
| `queries/dust-generations-queries.test.ts` | `dustGenerations` with valid, multiple, unregistered and invalid addresses; multi-UTXO stake key (#926); compatibility with `dustGenerationStatus` | generations returned, consistent with the status query | SKIPPED 9 |
| `queries/spo-epoch-series-queries.test.ts` | SPO epoch series: span within and above the maximum | data within the limit; error above it | PASS 10/10 |
| `queries/spo-queries.test.ts` | `dParameterHistory`, `termsAndConditionsHistory`, `currentEpochInfo`, `committee`, `registeredSpoSeries` and `registeredPresence` | histories ordered newest first and consistent with the latest block; out-of-range committee epochs return an empty list and a non-integer epoch is rejected; checks that need SPO epochs or committee data skip | PASS 10, SKIPPED 7 |
| `queries/spo-registration-queries.test.ts` | SPO registration surface: `spoCount`, `spoList`, `spoIdentities`, `stakePoolOperators`, pool metadata and pool-id lookups, performance, epoch utilization, registered series and `stakeDistribution` | well-formed lists; limits clamped and negative offsets floored to zero; unknown or malformed pool ids return null; no registration data on a permissioned chain | PASS 42, SKIPPED 2 |
| `queries/graphql-http-compression.test.ts` | HTTP response compression: gzip, br, zstd and identity | response encoded as requested | PASS 4/4 |
| `queries/bridge-queries.test.ts` | `bridgeEvents`, `bridgeBalance`, `bridgeDeposits` | events, balances and deposits for bridge addresses | SKIPPED 13, TODO 2 |
| `queries/bridge-pool-queries.test.ts` | `bridgePoolSummary`, reserve and treasury inflows | pool totals and inflows | SKIPPED 9, TODO 9 |
| `subscriptions/block-subscriptions.test.ts` | Block stream: no offset, by hash, by height, both; transaction fees | ordered blocks from the requested offset | PASS 9, SKIPPED 1 |
| `subscriptions/contract-subscriptions.test.ts` | Contract-action stream: no offset, from genesis, from a block hash, anchor block; across the hard fork | ordered actions from the offset | PASS 4, SKIPPED 1 |
| `subscriptions/contract-event-subscriptions.test.ts` | Contract-event stream: empty address, invalid filter, contract that emits events | events streamed and filtered; bad filters rejected | PASS 3, SKIPPED 2 |
| `subscriptions/dust-generations-subscriptions.test.ts` | `dustGenerations` stream at the tip and pinned to a block; dtime updates relative to the cutoff height; errors; `transactionHash`; progress protocol version | snapshot at the pinned block; dtime updates delivered before generation items | PASS 1, SKIPPED 12 |
| `subscriptions/dust-ledger-subscriptions.test.ts` | DUST ledger events: default replay, explicit offset, errors | events from the offset | PASS 5/5 |
| `subscriptions/dust-nullifier-subscriptions.test.ts` | DUST nullifier stream over a block range; errors; `transactionHash` (#1114) and transaction reference (#1115) | nullifiers with their transaction | PASS 3, SKIPPED 2 |
| `subscriptions/shielded-nullifier-subscriptions.test.ts` | Shielded nullifier stream; errors; #1114, #1115 | as above | PASS 4, SKIPPED 2 |
| `subscriptions/zswap-events-subscriptions.test.ts` | Zswap ledger events: default replay, offset, errors | events from the offset | PASS 5/5 |
| `subscriptions/shielded-transaction-subscriptions.test.ts` | Wallet sessions: connect by viewing key, disconnect, wallet updates | session lifecycle; relevant transactions and progress | PASS 11/11 |
| `subscriptions/wallet-connect-options.test.ts` | Connect with `startIndex` | stream starts at the requested index | SKIPPED 3 |
| `subscriptions/unshielded-transaction-subscriptions.test.ts` | Unshielded stream by address, and by address plus transaction id | transactions for the address from the offset | PASS 12/12 |
| `subscriptions/subscription-quotas.test.ts` | Concurrent subscriptions per connection; creation rate per session | subscriptions over the cap rejected and a slot freed on close; creations over the rate rejected, then allowed after refill, while a live subscription keeps streaming | PASS 5/5 |
| `subscriptions/websocket-keepalive.test.ts` | Idle WebSocket with and without the client keepalive | idle socket past the idle limit closed without the keepalive, kept open with it | PASS 1, SKIPPED 1 |
| `subscriptions/websocket-protocol-negotiation.test.ts` | WebSocket subprotocol negotiation: `graphql-transport-ws+deflate` alone, deflate next to other protocols, standard protocols only, and no known protocol | deflate selected whenever it is offered, with compressed frames in both directions; standard protocols served uncompressed; an offer with no known protocol refused | PASS 16/16 |
| `subscriptions/bridge-subscriptions.test.ts` | `bridgeEvents` and `bridgeBalance` streams | bridge events and balance updates | SKIPPED 6, TODO 3 |
| `subscriptions/bridge-pool-subscriptions.test.ts` | `bridgePoolUpdates` stream | a pool update per bridge event | SKIPPED 3, TODO 4 |

### End-to-end

Each test submits real transactions to the local chain and checks what the indexer reports. Paths are under `qa/tests/tests/`. The suite ran twice, each time on a fresh chain started from genesis. On the toolkit run, transactions are built and submitted by the node toolkit container. On the moth run (`TX_BACKEND=moth`), they are built in-process by moth-wallet and proved by the local proof server; the cases that need the toolkit to craft their transactions skip there, and `segment-probe-contract-actions` runs only there.

| Case | Covers | Expected | Result (toolkit) | Result (moth) |
| --- | --- | --- | --- | --- |
| `e2e/contract-actions-sequential.test.ts` | Deploy a counter contract, call its `store` circuit, update it | each action reported through transaction, block and contract-action queries, and through subscriptions | PASS 10/10 | PASS 10/10 |
| `e2e/contract-shielded-balance.test.ts` | Shielded balance held by a contract | the contract's shielded balance reported correctly | PASS 5/5 | PASS 5/5 |
| `e2e/segment-probe-contract-actions.test.ts` | Deploy a segment-split contract; call `burnWithGuaranteed` | deploy and call reported through transaction, block and contract-action queries | SKIPPED 6 | PASS 6/6 |
| `e2e/night-transactions.test.ts` | NIGHT transfer between two addresses; genesis NIGHT; DUST activity of the transfer; address subscriptions; address with no history | transfer reported with correct inputs, outputs and value; only the target wallet notified | PASS 13/13 | PASS 13/13 |
| `e2e/custom-unshielded-token-transactions.test.ts` | Unshielded custom-token transfer | transfer reported with correct token type and value | SKIPPED 8 | SKIPPED 8 |
| `e2e/shielded-transactions.test.ts` | Shielded transfer between two wallets; wallet-session stream by viewing key | transfer visible to both wallets | PASS 8/8 | PASS 8/8 |
| `e2e/toolkit/dust-balance.test.ts` | DUST balance of the funding wallet | balance returned in the expected schema | PASS 1/1 | PASS 1/1 |
| `e2e/toolkit/show-wallet-queries.test.ts` | Private and public wallet state | state returned in the expected schema | PASS 2/2 | PASS 2/2 |
| `e2e/contract-actions-partial-success.test.ts` | Calls that partially succeed, with and without a guaranteed transcript | reported when the guaranteed transcript applied; not reported when neither phase applied | PASS 6/6 | SKIPPED 6 |
| `e2e/contract-deploy-failed-segment.test.ts` | Deploy in a rolled-back fallible segment | no deploy reported for the rolled-back address; the indexer keeps advancing | PASS 6, TODO 1 | SKIPPED 6, TODO 1 |
| `e2e/subscription-polling.test.ts` | Subscription polling, backoff and heartbeat for idle addresses and wallets | progress emitted at once, backs off while idle, resets on a new transaction | PASS 4, TODO 1 | PASS 4, TODO 1 |
| `e2e/toolkit/key-material.test.ts` | Address and viewing-key prefixes through the toolkit | network-specific prefixes | PASS 6/6 | SKIPPED 6 |
| `e2e/unshielded-balance-e2e.test.ts` | Unshielded balance after deploy, mint and send (#1253) | contract remainder reported | SKIPPED 1 | SKIPPED 1 |

## Smoke results (toolkit)

### Bridge schema

File name: `tests/smoke/bridge-schema.test.ts`

#### bridge GraphQL schema

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | types › should expose BridgeEvent interface with flat blockHeight | 5 ms |
| ✓ | types › should expose the five concrete BridgeEvent variants | 13 ms |
| ✓ | types › should expose BridgeSubminimalFlushTransfer without a cardanoTxHash | 3 ms |
| ✓ | types › should expose BridgeClaimTransaction implementing Transaction | 18 ms |
| ✓ | types › should expose BridgeBalance with deposited, claimed, balance | 2 ms |
| ✓ | types › should expose BridgeEventVariant enum with five values | 2 ms |
| ✓ | queries › should expose the bridge query fields on Query | 2 ms |
| ✓ | subscriptions › should expose the bridge subscription fields on Subscription | 2 ms |

### Graphql healthchecks

File name: `tests/smoke/graphql-healthchecks.test.ts`

#### graphql health checks

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | an introspection message sent to the websocket channel › should return the supported graphql schema | 543 ms |
| ✓ | an introspection message sent to the websocket channel › should return an error, given the depth of the query is > 15 | 515 ms |
| ✓ | an introspection request sent to the http channel › should return the supported graphql schema | 36 ms |
| ✓ | an introspection request sent to the http channel › should return an error, given the depth of the query is > 15 | 5 ms |

### Graphql request limits

File name: `tests/smoke/graphql-request-limits.test.ts`

#### graphql request limits applied before parsing

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a document nested beyond the limit sent over http › should be rejected with the document depth error, given selection sets nested 65 deep | 13 ms |
| ✓ | a document nested beyond the limit sent over http › should be rejected with the document depth error, given list values nested 65 deep | 5 ms |
| ✓ | a document nested beyond the limit sent over http › should be rejected with the document depth error, given selection sets nested 100000 deep | 13 ms |
| ✓ | a document nested beyond the limit sent over http › should be rejected with the document depth error, given list values nested 100000 deep | 7 ms |
| ✓ | a document nested beyond the limit sent over http › should be rejected on the /api/v3 alias as well | 8 ms |
| ✓ | a document at the depth limit sent over http › should pass the pre-parse check, given list values nested exactly 64 deep | 2 ms |
| ✓ | a document at the depth limit sent over http › should hit the existing depth-15 rule, given selection sets nested exactly 64 deep | 3 ms |
| ✓ | a document at the depth limit sent over http › should hit the pre-parse limit, given selection sets nested 65 deep | 2 ms |
| ✓ | a document nested beyond the limit sent over websocket › should be answered with the document depth error, given selection sets nested 65 deep | 8 ms |
| ✓ | a document nested beyond the limit sent over websocket › should be answered with the document depth error, given list values nested 65 deep | 4 ms |
| ✓ | a document nested beyond the limit sent over websocket › should be answered with the document depth error, given selection sets nested 100000 deep | 10 ms |
| ✓ | a document nested beyond the limit sent over websocket › should be answered with the document depth error, given list values nested 100000 deep | 6 ms |
| ✓ | a document nested beyond the limit sent over websocket › should be answered with the document depth error when sent as a small compressed frame | 7 ms |
| ✓ | a websocket message beyond the request body limit › should be answered, given a message of exactly the limit | 28 ms |
| ✓ | a websocket message beyond the request body limit › should end the connection, given a plain text message one byte over the limit | 8 ms |
| ✓ | a websocket message beyond the request body limit › should end the connection, given a small compressed frame that inflates past the limit | 14 ms |

### Graphql schema change

File name: `tests/smoke/graphql-schema-change.test.ts`

#### GraphQL Schema Stability Check

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | should not change the schema unexpectedly | — |

### Graphql schema deprecations

File name: `tests/smoke/graphql-schema-deprecations.test.ts`

#### graphql schema deprecations

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | RegularTransaction.merkleTreeRoot › should be marked deprecated with reason "Use zswapMerkleTreeRoot instead" | 37 ms |
| ✓ | RegularTransaction.startIndex › should be marked deprecated with reason "Use zswapStartIndex instead" | 5 ms |
| ✓ | RegularTransaction.endIndex › should be marked deprecated with reason "Use zswapEndIndex instead" | 4 ms |
| ✓ | RelevantTransaction.collapsedMerkleTree › should be marked deprecated with reason "Use zswapCollapsedUpdate instead" | 3 ms |
| ✓ | ShieldedTransactionsProgress.highestEndIndex › should be marked deprecated with reason "Use highestZswapEndIndex instead" | 4 ms |
| ✓ | ShieldedTransactionsProgress.highestCheckedEndIndex › should be marked deprecated with reason "Use highestCheckedZswapEndIndex instead" | 5 ms |
| ✓ | ShieldedTransactionsProgress.highestRelevantEndIndex › should be marked deprecated with reason "Use highestRelevantZswapEndIndex instead" | 4 ms |
| ✓ | RegularTransaction.fees › should be marked deprecated with reason "Use fee instead" | 3 ms |
| ✓ | TransactionFees.estimatedFees › should be marked deprecated with reason "Use paidFees instead" | 7 ms |

### Progress protocol version schema

File name: `tests/smoke/progress-protocol-version-schema.test.ts`

#### progress protocol version schema

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | UnshieldedTransactionsProgress.protocolVersion › should be served as a non-null Int | 6 ms |
| ✓ | ShieldedTransactionsProgress.protocolVersion › should be served as a non-null Int | 3 ms |
| ✓ | DustGenerationsProgress.protocolVersion › should be served as a non-null Int | 4 ms |

### Service healthchecks

File name: `tests/smoke/service-healthchecks.test.ts`

#### service health checks

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a request to the /ready endpoint › should return a 200 status code OK | 36 ms |
| ✓ | a request to an unrecognised path /api/v3/__regression_unknown_path › should not 308 to a version-double-prefixed Location | 5 ms |
| ✓ | a request to an unrecognised path /api/v3/__regression_unknown_path › should terminate when redirects are followed | 2 ms |
| ✓ | a request to an unrecognised path /api/v4/__regression_unknown_path › should not 308 to a version-double-prefixed Location | 2 ms |
| ✓ | a request to an unrecognised path /api/v4/__regression_unknown_path › should terminate when redirects are followed | 2 ms |

## Integration results (toolkit)

### Block queries

File name: `tests/integration/basic/queries/block-queries.test.ts`

#### block queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a block query without parameters › should return the latest known block | 43 ms |
| ✓ | a block query without parameters › should respond with a block according to the requested schema | 24 ms |
| ✓ | a block query by hash › should return the block with that hash, given that block exists | 24 ms |
| ✓ | a block query by hash › should return blocks according to the requested schema | 21 ms |
| ✓ | a block query by hash › should return a null block, given a block with that hash doesn't exist | 7 ms |
| ✓ | a block query by hash › should return an error, when the hash is invalid (malformed) | 21 ms |
| ✓ | a block query by height › should return the block with that height, given a valid height | 15 ms |
| ✓ | a block query by height › should return a blocks according to the requested schema | 22 ms |
| ✓ | a block query by height › should return the genesis block, given height=0 is requested | 32 ms |
| ✓ | a block query by height › should return an empty body answer, given that block height requested is the maximum available height | 3 ms |
| ✓ | a block query by height › should return an error, given an invalid height | 6 ms |
| ✓ | a block query by height and hash › should return an error, as only one parameter at a time can be used | 8 ms |
| ✓ | block-level tree end indexes › should return non-negative integers for all three tree end index fields | 5 ms |
| ✓ | block-level tree end indexes › should return non-decreasing tree end indexes from parent to child block | 10 ms |
| ↓ | per-block dust merkle tree roots › should return different dust generation roots for blocks with different tree sizes | — |
| ✓ | per-block dust merkle tree roots › should return identical dust roots for repeated queries of the same block | 17 ms |
| ✓ | per-block dust merkle tree roots › should return equal dust generation roots for parent and child with equal tree sizes | 18 ms |

#### genesis block

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a block query to the genesis block › should contain transactions with pre-fund wallet utxos | 28 ms |
| ✓ | a block query to the genesis block › should contain utxos related to exactly 4 pre-fund wallets | 38 ms |
| ✓ | a block query to the genesis block › should contain utxos with exactly 1 token type | 38 ms |
| ✓ | a block query to the genesis block › should contain utxos sorted by outputIndex in ascending order | 29 ms |
| ✓ | a block query to the genesis block › should contain valid index ranges on regular transactions | 32 ms |
| ✓ | a block query to the genesis block › should return block-level end indexes >= max RegularTransaction end indexes | 27 ms |

### Bridge pool queries

File name: `tests/integration/basic/queries/bridge-pool-queries.test.ts`

#### bridge pool queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgePoolSummary › should return zero pool totals when no reserve or treasury events are indexed | — |
| ↓ | bridgePoolSummary › should expose lastEventBlockHeight as a positive integer where bridge events exist | — |
| ↓ | bridgePoolSummary › should return an empty snapshot when atBlock predates all bridge events | — |
| ☐ | bridgePoolSummary › should set reserveTotal to the cumulative sum of ReserveTransfer amounts | — |
| ☐ | bridgePoolSummary › should aggregate treasury inflows separately by INVALID and UNAPPROVED reason | — |
| ☐ | bridgePoolSummary › should accumulate more pool inflow at a later atBlock than an earlier one | — |
| ↓ | bridgePoolSummary › should count SubminimalFlushTransfer.count in subminimumTxCount | — |
| ↓ | bridgePoolSummary › should aggregate UnapprovedTransfer amounts under UNAPPROVED treasury reason | — |
| ↓ | bridgeReserveInflows › should return an empty list when no ReserveTransfer events are indexed | — |
| ☐ | bridgeReserveInflows › should return ReserveTransfer events within the specified block range | — |
| ☐ | bridgeReserveInflows › should return events with correct BridgeReserveTransfer field shape | — |
| ☐ | bridgeReserveInflows › should paginate ReserveTransfer events with offset and limit | — |
| ↓ | bridgeTreasuryInflows › should return an empty list when no treasury-redirected events are indexed | — |
| ☐ | bridgeTreasuryInflows › should return all treasury event types when no reason filter is given | — |
| ☐ | bridgeTreasuryInflows › should return only BridgeInvalidTransfer when reason=INVALID | — |
| ☐ | bridgeTreasuryInflows › should respect blockHeightFrom and blockHeightTo filters for treasury inflows | — |
| ↓ | bridgeTreasuryInflows › should return only BridgeUnapprovedTransfer when reason=UNAPPROVED | — |
| ↓ | bridgeTreasuryInflows › should return only BridgeSubminimalFlushTransfer when reason=SUBMINIMAL_FLUSH | — |

### Bridge queries

File name: `tests/integration/basic/queries/bridge-queries.test.ts`

#### bridge queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgeEvents › should return an empty list for a recipient address with no bridge activity | — |
| ↓ | bridgeEvents › should return events with the correct shape for BridgeUserTransfer | — |
| ↓ | bridgeEvents › should return only events for the specified recipient address | — |
| ↓ | bridgeEvents › should return events of the known variant types present on chain | — |
| ↓ | bridgeEvents › should paginate results with offset and limit | — |
| ↓ | bridgeEvents › should return only UserTransfer events when filtered by variant USER_TRANSFER | — |
| ↓ | bridgeEvents › should reject a malformed recipient with a GraphQL error | — |
| ☐ | claims via unshieldedTransactions › should surface a BridgeClaimTransaction (recipient, amount) via unshieldedTransactions for a claim recipient | — |
| ↓ | bridgeBalance › should return zero balance for an address with no bridge activity | — |
| ↓ | bridgeBalance › should return zero balance once an address has fully claimed | — |
| ↓ | bridgeBalance › should set deposited to the sum of UserTransfer amounts for the address | — |
| ☐ | bridgeBalance › should reflect a non-zero remaining-claimable balance after a partial claim | — |
| ↓ | bridgeDeposits › should return an empty list for an address with no deposits | — |
| ↓ | bridgeDeposits › should return only UserTransfer events by default (excludes UnapprovedTransfer) | — |
| ↓ | bridgeDeposits › should include UnapprovedTransfer events when includeUnapproved=true | — |

### Contract event queries

File name: `tests/integration/basic/queries/contract-event-queries.test.ts`

#### contract event queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the contract event GraphQL schema › should expose ContractEvent as an interface with the common fields | 6 ms |
| ✓ | the contract event GraphQL schema › should expose all eleven concrete contract event types | 4 ms |
| ✓ | the contract event GraphQL schema › should expose the ContractEventType enum with eleven variants | 6 ms |
| ✓ | the contract event GraphQL schema › should expose the ContractEventFilter input fields | 4 ms |
| ✓ | the contract event GraphQL schema › should expose the FieldPrefixFilter input fields | 4 ms |
| ✓ | a contract events query for an address with no emitted events › should return an empty list | 6 ms |
| ✓ | a contract events query for an address with no emitted events › should return an empty list when filtered by event types | 5 ms |
| ✓ | a contract events query for an address with no emitted events › should return an empty list when filtered by a block range | 5 ms |
| ✓ | a contract events query for an address with no emitted events › should return an empty list when filtered by valid field prefixes | 12 ms |
| ✓ | a contract events query with an invalid filter › should return an error when the contract address is empty | 2 ms |
| ✓ | a contract events query with an invalid filter › should return an error for malformed contract addresses | 31 ms |
| ✓ | a contract events query with an invalid filter › should return an error for an unknown field prefix field name | 4 ms |
| ✓ | a contract events query with an invalid filter › should return an error when a field prefix is not hex | 2 ms |
| ↓ | a contract events query for a contract with emitted events › should return events conforming to the contract event schema | — |
| ↓ | a contract events query for a contract with emitted events › should return only events of the requested type when filtered | — |
| ↓ | a contract events query for a contract with emitted events › should filter events by a prefix of an indexed field value | — |
| ↓ | a contract events query for a contract with emitted events › should combine multiple field prefixes with AND semantics | — |
| ↓ | a contract events query for a contract with emitted events › should return only events carrying the field for an empty prefix | — |
| ↓ | a contract events query for a contract with emitted events › should reach every event through each of its indexed fields | — |

### Contract queries

File name: `tests/integration/basic/queries/contract-queries.test.ts`

#### contract queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a contract query by address › should return success as they are valid contract addresses | 52 ms |
| ✓ | a contract query by address › should return the most recent action for a contract with multiple actions | 20 ms |
| ✓ | a contract query by address › should return null when contract with that address does not exist | 12 ms |
| ✓ | a contract query by address › should return an error for malformed addresses | 39 ms |
| ↓ | a contract query by address › should return non-empty unshieldedBalances for contracts known to hold tokens | — |
| ✓ | a contract query by address and offset › should return the correct action using exact block hash where it was included | 15 ms |
| ✓ | a contract query by address and offset › should return the latest state using a future block hash | 10 ms |
| ✓ | a contract query by address and offset › should respond with a contract action according to the expected schema | 16 ms |
| ✓ | a contract query by address and offset › should return the correct action using exact block height where it was included | 10 ms |
| ✓ | a contract query by address and offset › should return the latest state using a future block height | 9 ms |
| ✓ | a contract query by address and offset › should return the most recent contract action for that address before the specified block | 20 ms |
| ✓ | a contract query by address and offset › should return null when contract with valid address and valid offset does not exist | 3 ms |
| ✓ | a contract query by address and offset › should return null when contract with valid address and non-existing hash does not exist | 2 ms |
| ✓ | a contract query by address and offset › should return error when contract with invalid address and valid hash | 2 ms |
| ✓ | a contract query by address and offset › should return error when contract with invalid address and non-existing hash | 2 ms |
| ✓ | a contract query by address and offset › should return error when contract with valid address and invalid hash | 2 ms |
| ✓ | a contract query by address and offset › should return error when contract with invalid address and invalid hash | 6 ms |
| ✓ | a contract query by address and offset › should return null when contract with valid address and valid height does not exist | 2 ms |
| ✓ | a contract query by address and offset › should return null when contract with valid address and non-existing height does not exist | 2 ms |
| ✓ | a contract query by address and offset › should return error when contract with invalid address and valid height | 1 ms |
| ✓ | a contract query by address and offset › should return error when contract with invalid address and invalid height | 6 ms |
| ✓ | a contract query by address and offset › should return error for negative height | 2 ms |
| ✓ | a contract query by address and offset › should return error for non-integer height | 3 ms |
| ✓ | a contract query by address and offset › should return error for extremely large height | 2 ms |
| ✓ | a contract query by address and offset › should return null when using a block hash from before the action existed | 32 ms |
| ✓ | the contractEvents field on contract actions › should expose contractEvents on ContractCall | 2 ms |
| ✓ | the contractEvents field on contract actions › should not expose contractEvents on ContractDeploy or ContractUpdate | 3 ms |
| ✓ | the block a contract state is anchored at › should anchor the latest contract action state at the block it was last written | 27 ms |
| ✓ | the block a contract state is anchored at › should anchor the contract state at the block of its latest action | 19 ms |
| ✓ | the block a contract state is anchored at › should anchor every recorded contract action at its own block | 30 ms |

#### contract queries across a ledger hard fork

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a contract untouched since the fork queried without an offset › should serve the contract action state in the post-fork encoding of the node | — |
| ↓ | a contract untouched since the fork queried without an offset › should serve the contract state in the post-fork encoding of the node | — |
| ↓ | a contract untouched since the fork queried without an offset › should anchor the translated state at the fork block | — |
| ↓ | a contract untouched since the fork queried as of the blocks around it › should serve the state in the encoding of the queried block | — |
| ↓ | a contract untouched since the fork queried as of the blocks around it › should anchor the state at the latest action before the fork and at the fork block after | — |
| ↓ | the recorded contract actions of a contract untouched since the fork › should keep every recorded contract action in the pre-fork encoding | — |
| ↓ | the recorded contract actions of a contract untouched since the fork › should list the recorded actions anchored at their own blocks | — |

### Contract type queries

File name: `tests/integration/basic/queries/contract-type-queries.test.ts`

#### contract type queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a contract query by address › should return the contract with state, maintenance authority and actions | — |
| ↓ | a contract query by address › should return null for a non-existent contract | — |
| ↓ | a contract query by address › should error for malformed contract addresses | — |
| ↓ | the maintenance authority › should expose a committee of valid verifying keys with threshold and counter | — |
| ☐ | the maintenance authority › should map an ECDSA committee verifying key | — |
| ↓ | the actions sub-query › should bound the actions list by limit | — |
| ↓ | the actions sub-query › should filter actions by type DEPLOY | — |
| ↓ | the actions sub-query › should filter actions by type CALL | — |
| ☐ | the actions sub-query › should filter actions by type UPDATE | — |
| ↓ | point-in-time state via offset › should return state as of a pinned block hash | — |
| ↓ | point-in-time state via offset › should return state as of a pinned block height | — |
| ↓ | point-in-time state via offset › should return null when queried at a block before the contract existed | — |

### Contract zswap state queries

File name: `tests/integration/basic/queries/contract-zswap-state-queries.test.ts`

#### contract zswap state queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | block.contractZswapState › should return the contract-filtered zswap state for a known contract | — |
| ↓ | block.contractZswapState › should return null for a non-existent contract | — |
| ↓ | block.contractZswapState › should return identical state for repeated queries pinned to the same block | — |
| ↓ | block.contractZswapState › should error for malformed contract addresses | — |
| ↓ | block.contractZswapState › should error for a malformed block-hash offset | — |
| ↓ | block.contractZswapState › should return the zswap state when the block is pinned by height | — |
| ↓ | the composed execution-inputs query › should resolve zswap state, ledger parameters and contract state anchored to one block | — |
| ↓ | the composed execution-inputs query › should return null zswap state and null contract for a non-existent contract | — |

### Dust commitment update queries

File name: `tests/integration/basic/queries/dust-commitment-update-queries.test.ts`

#### dust commitment merkle tree update queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a collapsed update query with valid index range › should return a collapsed update for a valid index range | 47 ms |
| ✓ | a collapsed update query with valid index range › should respond with a collapsed update according to the expected schema | 8 ms |
| ✓ | a collapsed update query with valid index range › should return a collapsed update for the full genesis dust range | 37 ms |
| ✓ | a collapsed update query with equal start and end indices › should return a valid update when startIndex equals endIndex | 4 ms |
| ✓ | a collapsed update query idempotency › should return identical results for the same query parameters | 7 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when startIndex is greater than endIndex | 5 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when indices are negative | 5 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when endIndex is beyond the indexed range | 3 ms |

### Dust generation update queries

File name: `tests/integration/basic/queries/dust-generation-update-queries.test.ts`

#### dust generation merkle tree update queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a collapsed update query with valid index range › should return a collapsed update for a valid index range | — |
| ↓ | a collapsed update query with valid index range › should respond with a collapsed update according to the expected schema | — |
| ↓ | a collapsed update query with valid index range › should return a collapsed update for the full genesis dust range | — |
| ↓ | a collapsed update query with equal start and end indices › should return a valid update when startIndex equals endIndex | — |
| ↓ | a collapsed update query idempotency › should return identical results for the same query parameters | — |
| ↓ | a collapsed update query with invalid index range › should return an error when startIndex is greater than endIndex | — |
| ↓ | a collapsed update query with invalid index range › should return an error when indices are negative | — |
| ↓ | a collapsed update query with invalid index range › should return an error when endIndex is beyond the indexed range | — |

### Dust generations queries

File name: `tests/integration/basic/queries/dust-generations-queries.test.ts`

#### dust generations queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a dust generations query with a valid Cardano reward address › should return dust generations for a registered address | — |
| ↓ | a dust generations query with a valid Cardano reward address › should respond with dust generations according to the expected schema | — |
| ↓ | a dust generations query with a valid Cardano reward address › should return registrations with valid fields for a registered address | — |
| ↓ | a dust generations query with multiple addresses › should return dust generations for multiple addresses | — |
| ↓ | a dust generations query with non-registered address › should return empty registrations for a non-registered address | — |
| ↓ | a dust generations query with invalid input › should return an empty result for an empty addresses array | — |
| ↓ | a dust generations query with invalid input › should return an error for a malformed address | — |
| ↓ | a dustGenerations query with a multi-UTXO stake key (#926) › should aggregate nightBalance across all backing cNIGHT UTXOs | — |
| ↓ | backwards compatibility with dustGenerationStatus › should return consistent data from both endpoints for a registered address | — |

### Dust queries

File name: `tests/integration/basic/queries/dust-queries.test.ts`

#### dust generation status queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a dust generation status query with a valid Cardano reward address › should respond with a dust generation status response according to the requested schema | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should report registered status for a registered Cardano reward address | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should give the DUST destination address for the expected network when Cardano reward address is registered | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should correctly indicate registration status for a non-registered key | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should indicate zero generation for registered address without cNIGHT balance | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should report the correct value of max capacity for registered address with cNIGHT | — |
| ↓ | a dust generation status query with a valid Cardano reward address › should correctly indicate deregistered status for a previously registered Cardano reward address | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses › should return statuses for multiple Cardano reward addresses in order | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses › should respond with dust generation statuses according to the requested schema for multiple addresses | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses › should return an error given the number of addresses is greater than 10 | — |
| ↓ | a dust generation status query with malformed reward addresses › should return an error when the address is in plain hex string format | — |
| ↓ | a dust generation status query with empty list of reward addresses › should return an empty list of dust generation statuses | — |
| ↓ | a dust generation status query with a Cardano payment address › should return an error as only Cardano reward addresses are supported | — |
| ↓ | a dust generation status query with a Cardano reward address not meant for this network › should return an error reporting the target network mismatch | — |
| ↓ | a dust generation status query with duplicate reward addresses › should handle duplicate Cardano reward addresses appropriately | — |

### Graphql http compression

File name: `tests/integration/basic/queries/graphql-http-compression.test.ts`

#### graphql http response compression

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a GraphQL HTTP request with Accept-Encoding: gzip › should return a gzip-compressed response | 34 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: br › should return a brotli-compressed response | 11 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: zstd › should return a zstd-compressed response | 8 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: identity › should return an uncompressed response | 7 ms |

### Spo epoch series queries

File name: `tests/integration/basic/queries/spo-epoch-series-queries.test.ts`

#### SPO epoch series queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a registered totals series query with an epoch span within the maximum › should accept a range covering a single epoch | 37 ms |
| ✓ | a registered totals series query with an epoch span within the maximum › should accept a range whose span equals the maximum | 13 ms |
| ✓ | a registered totals series query with an epoch span within the maximum › should accept a permitted span that does not start at epoch zero | 6 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum › should reject a range one epoch beyond the maximum span | 3 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum › should reject a reversed range whose span exceeds the maximum | 3 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum › should reject a range far beyond the maximum span without returning data | 2 ms |
| ✓ | a registered SPO series query with an epoch span exceeding the maximum › should reject a range beyond the maximum span | 3 ms |
| ✓ | a registered SPO series query with an epoch span exceeding the maximum › should accept a range whose span equals the maximum | 127 ms |
| ✓ | a registered presence query with an epoch span exceeding the maximum › should reject a range beyond the maximum span | 5 ms |
| ✓ | a registered presence query with an epoch span exceeding the maximum › should accept a range whose span equals the maximum | 10 ms |

### Spo queries

File name: `tests/integration/basic/queries/spo-queries.test.ts`

#### SPO queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | dParameterHistory › should return at least one D-parameter change set at genesis | 11 ms |
| ✓ | dParameterHistory › should order D-parameter changes newest first with unique block heights | 5 ms |
| ✓ | dParameterHistory › should agree with the D-parameter in force at the latest block | 13 ms |
| ✓ | dParameterHistory › should reference blocks that resolve by hash to the same parameters | 11 ms |
| ✓ | termsAndConditionsHistory › should return a well-formed history ordered newest first | 6 ms |
| ✓ | termsAndConditionsHistory › should agree with the Terms and Conditions in force at the latest block | 10 ms |
| ↓ | currentEpochInfo › should return well-formed current epoch info where spo-indexer data exists | — |
| ↓ | currentEpochInfo › should not lag behind the newest committee epoch | — |
| ↓ | committee › should return committee members for a known past epoch | — |
| ↓ | committee › should return the same member set on repeated reads | — |
| ✓ | committee › should return an empty list for a negative epoch | 3 ms |
| ✓ | committee › should return an empty list for a far-future epoch | 5 ms |
| ✓ | committee › should accept an epoch above the 32-bit Int range as an empty list | 3 ms |
| ✓ | committee › should reject a non-integer epoch with a GraphQL error | 4 ms |
| ↓ | registeredSpoSeries › should report the committee size for a known epoch | — |
| ↓ | registeredSpoSeries › should return one contiguous ascending row per epoch | — |
| ↓ | registeredPresence › should contain one committee event per member for a known epoch | — |

### Spo registration queries

File name: `tests/integration/basic/queries/spo-registration-queries.test.ts`

#### SPO registration queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | spoCount › should return a non-negative integer | 6 ms |
| ✓ | spoList › should return a well-formed list with default pagination | 10 ms |
| ✓ | spoList › should honour explicit limit, offset and search arguments | 7 ms |
| ✓ | spoList › should clamp out-of-range limits | 11 ms |
| ✓ | spoList › should treat a whitespace-only search as unfiltered | 9 ms |
| ✓ | spoIdentities › should return a well-formed list with default pagination | 4 ms |
| ✓ | spoIdentities › should honour an explicit limit and offset | 4 ms |
| ✓ | spoIdentities › should clamp out-of-range limits | 4 ms |
| ✓ | stakePoolOperators › should return a well-formed list of SPO keys with the default limit | 5 ms |
| ✓ | stakePoolOperators › should honour an explicit limit | 3 ms |
| ✓ | stakePoolOperators › should clamp out-of-range limits | 5 ms |
| ✓ | registration surface › should floor a negative offset to zero on spoList | 5 ms |
| ✓ | registration surface › should floor a negative offset to zero on spoIdentities | 3 ms |
| ✓ | registration surface › should floor a negative offset to zero on poolMetadataList | 4 ms |
| ✓ | registration surface › should floor a negative offset to zero on spoPerformanceLatest | 5 ms |
| ✓ | registration surface › should floor a negative offset to zero on stakeDistribution | 6 ms |
| ✓ | registration data › should report no stake-snapshot registrations on permissioned environments | 11 ms |
| ✓ | registration data › should report no epoch performance on permissioned environments | 7 ms |
| ✓ | registration data › should report no SPO identities on permissioned environments | 2 ms |
| ✓ | registration data › should report no pool metadata on permissioned environments | 4 ms |
| ✓ | registration data › should report no registration history on permissioned environments | 6 ms |
| ✓ | poolMetadataList › should return a well-formed list with the default limit | 5 ms |
| ✓ | poolMetadataList › should return only named pools with withNameOnly | 3 ms |
| ✓ | poolMetadataList › should clamp out-of-range limits | 4 ms |
| ✓ | pool-id lookups › should return null for a fabricated well-formed pool id | 5 ms |
| ✓ | pool-id lookups › should return null rather than an error for malformed pool ids | 27 ms |
| ✓ | pool-id lookups › should normalise 0X-prefixed and upper-case pool ids across every lookup | 11 ms |
| ✓ | spoPerformanceLatest › should return a well-formed list ordered newest first | 4 ms |
| ✓ | spoPerformanceLatest › should clamp out-of-range limits | 3 ms |
| ✓ | spoPerformanceBySpoSk › should return an empty list for a fabricated key in every hex spelling | 5 ms |
| ✓ | spoPerformanceBySpoSk › should honour the default limit and clamp out-of-range limits | 8 ms |
| ✓ | epochPerformance › should return a well-formed list for current, negative and far-future epochs | 4 ms |
| ✓ | epochPerformance › should clamp out-of-range limits | 4 ms |
| ✓ | epochUtilization › should return a non-negative number, never null, for any epoch | 6 ms |
| ✓ | epochUtilization › should reject an epoch outside the 32-bit Int range | 3 ms |
| ↓ | registeredTotalsSeries › should be well-formed over a real range | — |
| ✓ | registeredSpoSeries › should accept the maximum span and return one row per epoch | 107 ms |
| ↓ | range endpoints › should accept reversed bounds | — |
| ✓ | range endpoints › should accept from == to and negative epochs | 31 ms |
| ✓ | registeredFirstValidEpochs › should return a well-formed list with and without uptoEpoch | 4 ms |
| ✓ | stakeDistribution › should return a well-formed list ordered by live stake descending | 3 ms |
| ✓ | stakeDistribution › should treat a whitespace-only search as unfiltered | 5 ms |
| ✓ | stakeDistribution › should accept search and ascending ordering arguments | 4 ms |
| ✓ | stakeDistribution › should clamp out-of-range limits | 6 ms |

### Transaction queries

File name: `tests/integration/basic/queries/transaction-queries.test.ts`

#### transaction queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction query by hash › should return the transaction with that hash, given that transaction exists | 321 ms |
| ✓ | a transaction query by hash › should return an empty transaction list, given a transaction with that hash doesn't exist | 3 ms |
| ✓ | a transaction query by hash › should return an error, given a hash is invalid (malformed) | 11 ms |
| ✓ | a transaction query by hash › should return an error when called with an empty offset object | 2 ms |
| ✓ | a transaction query by identifier › should return the transaction with that identifier, given that transaction exists | 299 ms |
| ✓ | a transaction query by identifier › should return an empty list of transactions, given a transaction with that identifier doesn't exist | 4 ms |
| ✓ | a transaction query by identifier › should return an error, given an invalid identifier | 7 ms |
| ✓ | a transaction query by hash and identifier › should return an error, as only one parameter at a time can be used | 2 ms |

#### genesis transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | transaction queries to the genesis block transactions › should return utxos related to 4 pre-fund wallets | 292 ms |
| ✓ | transaction queries to the genesis block transactions › should return utxos with 1 token type | 417 ms |
| ✓ | transaction queries to the genesis block transactions › should return utxos sorted by outputIndex in ascending order | 277 ms |
| ✓ | transaction queries to the genesis block transactions › should return system transactions when queried by hash | 354 ms |
| ✓ | transaction queries to the genesis block transactions › should not contain RegularTransaction-specific fields on system transactions | 293 ms |
| ✓ | schema validation › should respond with full transaction data according to the expected schema | 9 ms |
| ✓ | schema validation › should respond with system transactions according to the expected schema | 0 ms |
| ✓ | schema validation › should contain both regular and system transactions | 0 ms |
| ✓ | schema validation › should respond with regular transactions according to the expected schema | 2 ms |
| ✓ | schema validation › should respond with nested ledger events and unshielded outputs according to the expected schema | 1 ms |

### Zswap collapsed update queries

File name: `tests/integration/basic/queries/zswap-collapsed-update-queries.test.ts`

#### zswap merkle tree collapsed update queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a collapsed update query with valid index range › should return a collapsed update for a valid index range | 40 ms |
| ✓ | a collapsed update query with valid index range › should respond with a collapsed update according to the expected schema | 7 ms |
| ✓ | a collapsed update query with valid index range › should return a collapsed update for the full genesis zswap range | 36 ms |
| ✓ | a collapsed update query with equal start and end indices › should return a valid update when startIndex equals endIndex | 3 ms |
| ✓ | a collapsed update query idempotency › should return identical results for the same query parameters | 5 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when startIndex is greater than endIndex | 3 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when indices are negative | 4 ms |
| ✓ | a collapsed update query with invalid index range › should return an error when endIndex is beyond the indexed range | 3 ms |

### Block subscriptions

File name: `tests/integration/basic/subscriptions/block-subscriptions.test.ts`

#### block subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to block updates without parameters › should stream blocks starting from the latest block | 4,737 ms |
| ✓ | a subscription to block updates without parameters › should stream blocks adhering to the expected schema | 576 ms |
| ✓ | a subscription to block updates by hash › should stream blocks starting from the block with that hash, given that hash exists | 593 ms |
| ✓ | a subscription to block updates by hash › should return an error message, given that hash doesn't exist | 510 ms |
| ✓ | a subscription to block updates by hash › should return an error message, given that hash is invalid | 606 ms |
| ✓ | a subscription to block updates by height › should stream blocks from the block with that height, given that height exists | 604 ms |
| ✓ | a subscription to block updates by height › should return an error message, given that height is higher than the latest block height | 512 ms |
| ✓ | a subscription to block updates by height › should return an error message, given that height is invalid | 505 ms |
| ✓ | a subscription to block updates by height and hash › should return an error message, as only one parameter at a time can be used | 505 ms |
| ↓ | regular transaction fees › should report ledger paidFees and estimatedFees on regular transactions | — |

### Bridge pool subscriptions

File name: `tests/integration/basic/subscriptions/bridge-pool-subscriptions.test.ts`

#### bridge pool subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgePoolUpdates › should emit current pool summary immediately on subscribe | — |
| ☐ | bridgePoolUpdates › should push an update when a new ReserveTransfer is indexed | — |
| ☐ | bridgePoolUpdates › should push an update when a new InvalidTransfer is indexed | — |
| ☐ | bridgePoolUpdates › should not push a pool update for UserTransfer events (user address, not pool) | — |
| ☐ | bridgePoolUpdates › should carry a running pool total in each frame (cumulative consistency) | — |
| ↓ | bridgePoolUpdates › should push an update when an UnapprovedTransfer is indexed | — |
| ↓ | bridgePoolUpdates › should push an update and increment subminimumTxCount when a flush is indexed | — |

### Bridge subscriptions

File name: `tests/integration/basic/subscriptions/bridge-subscriptions.test.ts`

#### bridge subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgeEvents › should replay historical events from the given cursor id | — |
| ↓ | bridgeEvents › should only deliver events matching the recipient filter | — |
| ↓ | bridgeEvents › should only deliver events matching the variant filter | — |
| ↓ | bridgeEvents › should resume from cursor without gap or duplication on reconnection | — |
| ↓ | bridgeEvents › should deliver BridgeUnapprovedTransfer events via subscription | — |
| ☐ | claims via unshieldedTransactions › should observe claims as BridgeClaimTransaction via the unshieldedTransactions query | — |
| ↓ | bridgeBalance › should emit zero balance immediately for an address with no bridge activity | — |
| ☐ | bridgeBalance › should push an updated BridgeBalance when a relevant UserTransfer is indexed | — |
| ☐ | bridgeBalance › should push an updated BridgeBalance when a claim reduces the balance | — |

### Contract event subscriptions

File name: `tests/integration/basic/subscriptions/contract-event-subscriptions.test.ts`

#### contract event subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a contract events subscription for an address with no emitted events › should complete via the toBlock terminator without delivering events | 527 ms |
| ✓ | a contract events subscription with an invalid filter › should return an error when the contract address is empty | 518 ms |
| ✓ | a contract events subscription with an invalid filter › should return an error for an unknown field prefix field name | 504 ms |
| ↓ | a contract events subscription for a contract with emitted events › should stream events conforming to the contract event schema | — |
| ↓ | a contract events subscription for a contract with emitted events › should stream only events carrying the filtered field | — |

### Contract subscriptions

File name: `tests/integration/basic/subscriptions/contract-subscriptions.test.ts`

#### contract action subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to contract action updates without parameters › should not replay existing contract actions | 8,591 ms |
| ✓ | a subscription to contract action updates from genesis › should stream contract actions adhering to the expected schema | 530 ms |
| ✓ | a subscription to contract action updates with block hash offset › should stream historical and new contract actions from a specific block hash | 523 ms |
| ✓ | a subscription to contract action updates with the block their state is anchored at › should anchor each streamed contract action at the block its state was written | 9,037 ms |
| ↓ | a subscription from before a ledger hard fork to a contract untouched since › should re-emit the latest pre-fork action once at the fork block | — |

### Dust generations subscriptions

File name: `tests/integration/basic/subscriptions/dust-generations-subscriptions.test.ts`

#### dust generations subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a subscription at the latest block hash › should stream a complete generation snapshot for a registered dust address | — |
| ↓ | a subscription pinned to a block hash › should deliver identical events for repeated subscriptions at the same block | — |
| ↓ | a subscription pinned to a block hash › should snapshot the generation tree at the queried block rather than the tip | — |
| ↓ | dtime update delivery relative to the cutoff height › should replay owned dtime updates before generation items when the cutoff is zero | — |
| ↓ | dtime update delivery relative to the cutoff height › should deliver no dtime updates when the cutoff equals the snapshot block height | — |
| ↓ | subscription error handling › should return an error for an invalid dust address | — |
| ↓ | subscription error handling › should return an error for a valid address that is meant for another networkid | — |
| ↓ | subscription error handling › should return an error for a valid dust address passed in hex format | — |
| ↓ | subscription error handling › should return an error for an unknown block hash | — |
| ↓ | subscription error handling › should return an error for a malformed block hash | — |
| ↓ | subscription error handling › should reject a block hash older than the snapshot freshness window | — |
| ↓ | transactionHash on dust generation events › first item transactionHash resolves via transactions(offset) | — |

#### dust generations progress protocol version

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription pinned to a block hash › should report the pinned block protocol version in the progress event | 535 ms |

### Dust ledger subscriptions

File name: `tests/integration/basic/subscriptions/dust-ledger-subscriptions.test.ts`

#### dust ledger event subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to dust ledger events without offset (default replay) › streams events in ledger order | 537 ms |
| ✓ | subscription with explicit offset › streams events in ledger order starting from the specified ID | 510 ms |
| ✓ | subscription with explicit offset › validates historical dust events against schema | 512 ms |
| ✓ | subscription error handling › should return an error for unknown field | 503 ms |
| ✓ | subscription error handling › rejects negative offset ID with an error | 504 ms |

### Dust nullifier subscriptions

File name: `tests/integration/basic/subscriptions/dust-nullifier-subscriptions.test.ts`

#### dust nullifier transactions subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | streaming dust nullifier transactions with block range › should stream transactions within a block range and complete | 578 ms |
| ✓ | subscription error handling › should return an error for empty nullifier prefixes | 513 ms |
| ✓ | subscription error handling › should return an error when fromBlock is greater than toBlock | 510 ms |
| ↓ | transactionHash on dust nullifier events (#1114) › first event transactionHash resolves via transactions(offset) | — |
| ↓ | transaction reference on dust nullifier events (#1115) › first event transaction.hash matches transactionHash | — |

### Shielded nullifier subscriptions

File name: `tests/integration/basic/subscriptions/shielded-nullifier-subscriptions.test.ts`

#### shielded nullifier transactions subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | streaming shielded nullifier transactions with block range › should stream transactions within a block range and complete | 564 ms |
| ✓ | subscription error handling › should return an error for empty nullifier prefixes | 510 ms |
| ✓ | subscription error handling › should return an error for an empty-string nullifier prefix element | 510 ms |
| ✓ | subscription error handling › should return an error when fromBlock is greater than toBlock | 507 ms |
| ↓ | transactionHash on shielded nullifier events (#1114) › first event transactionHash resolves via transactions(offset) | — |
| ↓ | transaction reference on shielded nullifier events (#1115) › first event transaction.hash matches transactionHash | — |

### Shielded transaction subscriptions

File name: `tests/integration/basic/subscriptions/shielded-transaction-subscriptions.test.ts`

#### shielded transaction subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | opening a session with viewing key › should return a session ID, given a valid viewing key | 583 ms |
| ✓ | opening a session with viewing key › should return an error, given an unsupported hex format viewing key | 519 ms |
| ✓ | opening a session with viewing key › should return an error, given an invalid viewing key | 532 ms |
| ✓ | opening a session with viewing key › should return an error, given a valid viewing key meant for a different network | 904 ms |
| ✓ | closing a session with session ID › should terminate the session successfully, given a valid session ID | 578 ms |
| ✓ | closing a session with session ID › should return an error, given an invalid session ID | 504 ms |
| ✓ | a subscription to wallet updates providing viewing key only › should stream wallet events starting from the beginning, given there are relevant transactions | 2,572 ms |
| ✓ | a subscription to wallet updates providing viewing key only › should stream shielded transaction events adhering to the expected schema | 3,571 ms |
| ✓ | a subscription to wallet updates providing viewing key only › should be able to use highestZswapEndIndex from progress event in collapsed update query | 593 ms |
| ✓ | a subscription to wallet updates providing viewing key only › should report the chain tip protocol version in the progress event | 574 ms |
| ✓ | a subscription to wallet updates providing viewing key only › should reject shieldedTransactions subscription when using expired session ID | 566 ms |

### Subscription quotas

File name: `tests/integration/basic/subscriptions/subscription-quotas.test.ts`

#### subscription quotas

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | per-connection concurrent subscription cap › should reject a subscription beyond the per-connection cap | 1,530 ms |
| ✓ | per-connection concurrent subscription cap › should free a slot when an active subscription is closed | 2,516 ms |
| ✓ | per-session subscription creation rate limit › should reject shielded subscription creations beyond the per-session rate limit | 1,589 ms |
| ✓ | per-session subscription creation rate limit › should allow a new shielded subscription after the rate limit refills | 9,577 ms |
| ✓ | per-session subscription creation rate limit › should keep a live shielded subscription streaming while creations are rate-limited | 33,643 ms |

### Unshielded transaction subscriptions

File name: `tests/integration/basic/subscriptions/unshielded-transaction-subscriptions.test.ts`

#### unshielded transaction subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to unshielded transaction events by address › should stream unshielded transaction events related to that address, given that address has transactions | 5,060 ms |
| ✓ | a subscription to unshielded transaction events by address › should stream unshielded transaction events up to highest transaction id | 95 ms |
| ✓ | a subscription to unshielded transaction events by address › should stream unshielded transaction events that adhere to the expected schema | 90 ms |
| ✓ | a subscription to unshielded transaction events by address › should only return a transaction progress message with highest transaction = 0, given that address does not have transactions | 5,048 ms |
| ✓ | a subscription to unshielded transaction events by address › should report the chain tip protocol version in the progress update, given that address does not have transactions | 5,086 ms |
| ✓ | a subscription to unshielded transaction events by address › should return an error message, given the address provided is in hex format | 5 ms |
| ✓ | a subscription to unshielded transaction events by address › should return an error message, given the address provided is for another network | 336 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id › should return a stream of transactions containing that address, starting from transaction id = 0 | 87 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id › should return an error message, given the transaction id provided is negative | 50 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id › should only return a transaction progress message without streaming transactions, given that the transaction id provided is bigger number | 5,063 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id › should start a transaction stream from the given transaction id | 10,064 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id › should return an error message, given the address is provided in hex format | 4 ms |

### Wallet connect options

File name: `tests/integration/basic/subscriptions/wallet-connect-options.test.ts`

#### wallet connect options (startIndex)

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | opening a session with startIndex › should accept startIndex = 0 (no-op equivalent of unset options) | — |
| ↓ | opening a session with startIndex › should skip historical scan when startIndex equals the current tip | — |
| ↓ | opening a session with startIndex › should accept startIndex past the current tip (fast-forward) | — |

### Websocket keepalive

File name: `tests/integration/basic/subscriptions/websocket-keepalive.test.ts`

#### websocket keepalive

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | an idle socket without the client keepalive › should be closed while idle past the idle limit | — |
| ✓ | an idle socket with the client keepalive › should stay open while idle past the idle limit | 150,541 ms |

### Websocket protocol negotiation

File name: `tests/integration/basic/subscriptions/websocket-protocol-negotiation.test.ts`

#### graphql websocket protocol negotiation

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a handshake offering only graphql-transport-ws+deflate › should be upgraded and answer a large response with a compressed frame | 30 ms |
| ✓ | a handshake offering only graphql-transport-ws+deflate › should understand compressed frames sent by the client | 7 ms |
| ✓ | a handshake offering only graphql-transport-ws+deflate › should stream a block subscription as compressed frames | 16 ms |
| ✓ | a handshake offering deflate next to other protocols › should select deflate for the offer ["graphql-transport-ws+deflate","graphql-transport-ws"] | 10 ms |
| ✓ | a handshake offering deflate next to other protocols › should select deflate for the offer ["graphql-transport-ws","graphql-transport-ws+deflate"] | 7 ms |
| ✓ | a handshake offering deflate next to other protocols › should select deflate for the offer ["graphql-ws","graphql-transport-ws+deflate"] | 10 ms |
| ✓ | a handshake offering deflate next to other protocols › should select deflate for the offer ["unknown","graphql-transport-ws+deflate"] | 6 ms |
| ✓ | a handshake offering only standard protocols › should speak the selected protocol, uncompressed, for the offer ["graphql-transport-ws"] | 10 ms |
| ✓ | a handshake offering only standard protocols › should speak the selected protocol, uncompressed, for the offer ["graphql-ws"] | 7 ms |
| ✓ | a handshake offering only standard protocols › should speak the selected protocol, uncompressed, for the offer ["graphql-transport-ws","graphql-ws"] | 6 ms |
| ✓ | a handshake offering only standard protocols › should speak the selected protocol, uncompressed, for the offer ["graphql-ws","graphql-transport-ws"] | 9 ms |
| ✓ | a handshake offering no known protocol › should refuse the offer [] | 2 ms |
| ✓ | a handshake offering no known protocol › should refuse the offer ["unknown"] | 3 ms |
| ✓ | a handshake offering no known protocol › should refuse the offer ["graphql-transport-ws+deflate2"] | 2 ms |
| ✓ | a handshake offering no known protocol › should refuse the offer ["graphql-transport-ws+"] | 3 ms |
| ✓ | a handshake offering no known protocol › should refuse the offer ["GRAPHQL-TRANSPORT-WS+DEFLATE"] | 4 ms |

### Zswap events subscriptions

File name: `tests/integration/basic/subscriptions/zswap-events-subscriptions.test.ts`

#### zswap ledger event subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to zswap ledger events without offset (default replay) › streams events in ledger order | 544 ms |
| ✓ | subscription with explicit offset › streams events starting from the specified ID | 514 ms |
| ✓ | subscription with explicit offset › validates historical zswap events against schema | 521 ms |
| ✓ | subscription error handling › should return an error for unknown field | 503 ms |
| ✓ | subscription error handling › rejects negative offset ID with an error | 503 ms |

## End-to-end results (toolkit)

### Contract actions partial success

File name: `tests/e2e/contract-actions-partial-success.test.ts`

#### contract actions in a guaranteed/fallible segment split

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed › the fixture produces a call with a guaranteed transcript | 6 ms |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed › the fixture produces a partially successful transaction | 1 ms |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed › is still reported by the indexer | 1 ms |
| ✓ | a Call where neither execution phase applied › the fixture produces a call without a guaranteed transcript | 1 ms |
| ✓ | a Call where neither execution phase applied › the fixture still produces a partially successful transaction | 0 ms |
| ✓ | a Call where neither execution phase applied › is not reported by the indexer | 1 ms |

### Contract actions sequential

File name: `tests/e2e/contract-actions-sequential.test.ts`

#### contract actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a transaction query by hash | 15 ms |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a block query by hash | 15 ms |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a contract action query by address | 19 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should stream only the call to a subscription opened without an offset before it | 5,004 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a transaction query by hash | 26 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a block query by hash | 19 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a contract action query by address | 15 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a transaction query by hash | 30 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a block query by hash | 26 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a contract action query by address | 26 ms |

### Contract deploy failed segment

File name: `tests/e2e/contract-deploy-failed-segment.test.ts`

#### a contract deploy in a rolled-back fallible segment

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the crafted transaction › should carry two deploys of the same contract | 6 ms |
| ✓ | the crafted transaction › should be included in a block the node serves | 1 ms |
| ✓ | what the node holds afterwards › should report an ordinary deploy as present | 1 ms |
| ✓ | what the node holds afterwards › should hold no contract at the rolled-back address | 1 ms |
| ✓ | what the indexer reports › should keep advancing past that block | 21,155 ms |
| ✓ | what the indexer reports › should report no deploy for the rolled-back address | 35 ms |
| ☐ | what the indexer reports › should not increment indexer_uncaptured_contract_state_count | — |

### Contract shielded balance

File name: `tests/e2e/contract-shielded-balance.test.ts`

#### a contract whose balance map holds a shielded token

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the holdShielded call should declare a shielded token in its unshielded inputs | 8 ms |
| ✓ | the indexer should index the block that holds the holdShielded call | 18,709 ms |
| ✓ | the indexer should keep indexing past that block | 24,093 ms |
| ✓ | the holdShielded contract action should report no unshielded balance | 19 ms |
| ✓ | the later ping contract action should also report no unshielded balance | 16 ms |

### Custom unshielded token transactions

File name: `tests/e2e/custom-unshielded-token-transactions.test.ts`

#### unshielded custom token transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a block query by hash | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a transaction query by hash | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through an unshielded transaction event for the source address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through an unshielded transaction event for the destination address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should have transferred 1 token from the source to the destination address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should report the token type under test on every created and spent output | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a progress update event for the source address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a progress update event for the destination address | — |

### Night transactions

File name: `tests/e2e/night-transactions.test.ts`

#### unshielded NIGHT transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a block query by hash | 41 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a transaction query by hash | 22 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through an unshielded transaction event for the source address | 1 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through an unshielded transaction event for the destination address | 2 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should have transferred 1 STAR from the source to the destination address | 31 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should report the token type under test on every created and spent output | 23 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a progress update event for the source address | 5 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a progress update event for the destination address | 3 ms |
| ✓ | the genesis block of a chain minted with NIGHT alone › should report the all-zeros NIGHT token type on its outputs | 2 ms |
| ✓ | the dust activity of a confirmed NIGHT transaction › should increase the dust commitment Merkle tree end index | 24 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B1) | 18,213 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B2) | 18,765 ms |
| ✓ | an address with no transaction history › should emit only ProgressUpdate for empty wallet | 2,605 ms |

### Segment probe contract actions

File name: `tests/e2e/segment-probe-contract-actions.test.ts`

#### segment-split contract actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a transaction query by hash | — |
| ↓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a block query by hash | — |
| ↓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a contract action query by address | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a transaction query by hash | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a block query by hash | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a contract action query by address | — |

### Shielded transactions

File name: `tests/e2e/shielded-transactions.test.ts`

#### shielded transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should be reported by the indexer through a block query by hash | 17 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should be reported by the indexer through a transaction query by hash | 48 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should stream Zswap events followed by DustSpendProcessed after a shielded transaction | 537 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should increase the zswap Merkle tree end index | 25 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should increase the dust commitment Merkle tree end index | 18 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should stream the transaction to the source viewing key with a matching hash | 1,511 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should stream the transaction to the destination viewing key with a matching hash | 570 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should not stream the transaction to an unrelated viewing key | 20,565 ms |

### Subscription polling

File name: `tests/e2e/subscription-polling.test.ts`

#### subscription polling

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | an unshielded transactions subscription for a never-used address › should emit progress immediately and back off while the address is idle | 83,856 ms |
| ✓ | an unshielded transactions subscription for a never-used address › should reset the polling interval when the address receives a transaction | 166,868 ms |
| ✓ | the keep-alive heartbeat of a shielded transactions subscription › should refresh wallet activity once at subscription start and then throttle | 93,097 ms |
| ☐ | the keep-alive heartbeat of a shielded transactions subscription › should keep a subscribed wallet active beyond the wallet-indexer inactivity TTL | — |
| ✓ | a shielded transactions subscription on an idle wallet › should emit progress immediately and keep emitting while idle | 26,658 ms |

### Unshielded balance e2e

File name: `tests/e2e/unshielded-balance-e2e.test.ts`

#### unshielded balance indexing (deploy + mint + verify) [#1253 scaffold]

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | reports the contract remainder after mint-to-self then partial send | — |

### Dust balance

File name: `tests/e2e/toolkit/dust-balance.test.ts`

#### dust balance query using toolkit

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a dust balance query with a valid wallet seed › should respond with a dust balance according to the requested schema | 669 ms |

### Key material

File name: `tests/e2e/toolkit/key-material.test.ts`

#### key material derivation validation

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a midnight shielded address › should show with the expected prefix for the current network ID | 65 ms |
| ✓ | a midnight shielded address › should show with the expected prefix for all network IDs | 412 ms |
| ✓ | a midnight unshielded address › should show with the expected prefix for the current network ID | 78 ms |
| ✓ | a midnight unshielded address › should show with the expected prefix for all network IDs | 450 ms |
| ✓ | a midnight viewing key › should show with the expected prefix for the current network ID | 71 ms |
| ✓ | a midnight viewing key › should show with the expected prefix for all network IDs | 428 ms |

### Show wallet queries

File name: `tests/e2e/toolkit/show-wallet-queries.test.ts`

#### show wallet queries using toolkit

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | private wallet state query using toolkit › should respond with a private wallet state according to the requested schema | 748 ms |
| ✓ | public wallet state query using toolkit › should respond with a public wallet state according to the requested schema | 1,168 ms |

## End-to-end results (moth)

### Contract actions partial success

File name: `tests/e2e/contract-actions-partial-success.test.ts`

#### contract actions in a guaranteed/fallible segment split

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a Call whose guaranteed transcript applied but whose fallible segment failed › the fixture produces a call with a guaranteed transcript | — |
| ↓ | a Call whose guaranteed transcript applied but whose fallible segment failed › the fixture produces a partially successful transaction | — |
| ↓ | a Call whose guaranteed transcript applied but whose fallible segment failed › is still reported by the indexer | — |
| ↓ | a Call where neither execution phase applied › the fixture produces a call without a guaranteed transcript | — |
| ↓ | a Call where neither execution phase applied › the fixture still produces a partially successful transaction | — |
| ↓ | a Call where neither execution phase applied › is not reported by the indexer | — |

### Contract actions sequential

File name: `tests/e2e/contract-actions-sequential.test.ts`

#### contract actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a transaction query by hash | 26 ms |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a block query by hash | 21 ms |
| ✓ | a transaction to deploy a counter smart contract › should be reported by the indexer through a contract action query by address | 12 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should stream only the call to a subscription opened without an offset before it | 5,003 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a transaction query by hash | 14 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a block query by hash | 15 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract › should be reported by the indexer through a contract action query by address | 8 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a transaction query by hash | 11 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a block query by hash | 19 ms |
| ✓ | a transaction to update the counter smart contract › should be reported by the indexer through a contract action query by address | 16 ms |

### Contract deploy failed segment

File name: `tests/e2e/contract-deploy-failed-segment.test.ts`

#### a contract deploy in a rolled-back fallible segment

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | the crafted transaction › should carry two deploys of the same contract | — |
| ↓ | the crafted transaction › should be included in a block the node serves | — |
| ↓ | what the node holds afterwards › should report an ordinary deploy as present | — |
| ↓ | what the node holds afterwards › should hold no contract at the rolled-back address | — |
| ↓ | what the indexer reports › should keep advancing past that block | — |
| ↓ | what the indexer reports › should report no deploy for the rolled-back address | — |
| ☐ | what the indexer reports › should not increment indexer_uncaptured_contract_state_count | — |

### Contract shielded balance

File name: `tests/e2e/contract-shielded-balance.test.ts`

#### a contract whose balance map holds a shielded token

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the holdShielded call should declare a shielded token in its unshielded inputs | 1 ms |
| ✓ | the indexer should index the block that holds the holdShielded call | 17,650 ms |
| ✓ | the indexer should keep indexing past that block | 24,195 ms |
| ✓ | the holdShielded contract action should report no unshielded balance | 10 ms |
| ✓ | the later ping contract action should also report no unshielded balance | 14 ms |

### Custom unshielded token transactions

File name: `tests/e2e/custom-unshielded-token-transactions.test.ts`

#### unshielded custom token transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a block query by hash | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a transaction query by hash | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through an unshielded transaction event for the source address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through an unshielded transaction event for the destination address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should have transferred 1 token from the source to the destination address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should report the token type under test on every created and spent output | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a progress update event for the source address | — |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses › should be reported by the indexer through a progress update event for the destination address | — |

### Night transactions

File name: `tests/e2e/night-transactions.test.ts`

#### unshielded NIGHT transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a block query by hash | 36 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a transaction query by hash | 13 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through an unshielded transaction event for the source address | 2 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through an unshielded transaction event for the destination address | 2 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should have transferred 1 STAR from the source to the destination address | 25 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should report the token type under test on every created and spent output | 33 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a progress update event for the source address | 10,008 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses › should be reported by the indexer through a progress update event for the destination address | 1 ms |
| ✓ | the genesis block of a chain minted with NIGHT alone › should report the all-zeros NIGHT token type on its outputs | 3 ms |
| ✓ | the dust activity of a confirmed NIGHT transaction › should increase the dust commitment Merkle tree end index | 113 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B1) (passed on retry, see [Known issues](#known-issues)) | 45,775 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions › should emit UnshieldedTransaction only for the target wallet (A > B2) | 15,647 ms |
| ✓ | an address with no transaction history › should emit only ProgressUpdate for empty wallet | 2,562 ms |

### Segment probe contract actions

File name: `tests/e2e/segment-probe-contract-actions.test.ts`

#### segment-split contract actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a transaction query by hash | 16 ms |
| ✓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a block query by hash | 16 ms |
| ✓ | a transaction to deploy a segment-split smart contract › should be reported by the indexer through a contract action query by address | 20 ms |
| ✓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a transaction query by hash | 123 ms |
| ✓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a block query by hash | 19 ms |
| ✓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract › should be reported by the indexer through a contract action query by address | 6 ms |

### Shielded transactions

File name: `tests/e2e/shielded-transactions.test.ts`

#### shielded transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should be reported by the indexer through a block query by hash | 27 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should be reported by the indexer through a transaction query by hash | 24 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should stream Zswap events followed by DustSpendProcessed after a shielded transaction | 531 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should increase the zswap Merkle tree end index | 12 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets › should increase the dust commitment Merkle tree end index | 10 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should stream the transaction to the source viewing key with a matching hash | 2,408 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should stream the transaction to the destination viewing key with a matching hash | 554 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key › should not stream the transaction to an unrelated viewing key | 20,532 ms |

### Subscription polling

File name: `tests/e2e/subscription-polling.test.ts`

#### subscription polling

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | an unshielded transactions subscription for a never-used address › should emit progress immediately and back off while the address is idle | 90,998 ms |
| ✓ | an unshielded transactions subscription for a never-used address › should reset the polling interval when the address receives a transaction | 134,759 ms |
| ✓ | the keep-alive heartbeat of a shielded transactions subscription › should refresh wallet activity once at subscription start and then throttle | 92,922 ms |
| ☐ | the keep-alive heartbeat of a shielded transactions subscription › should keep a subscribed wallet active beyond the wallet-indexer inactivity TTL | — |
| ✓ | a shielded transactions subscription on an idle wallet › should emit progress immediately and keep emitting while idle | 35,021 ms |

### Unshielded balance e2e

File name: `tests/e2e/unshielded-balance-e2e.test.ts`

#### unshielded balance indexing (deploy + mint + verify) [#1253 scaffold]

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | reports the contract remainder after mint-to-self then partial send | — |

### Dust balance

File name: `tests/e2e/toolkit/dust-balance.test.ts`

#### dust balance query using moth

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a dust balance query with a valid wallet seed › should respond with a dust balance according to the requested schema | 5,510 ms |

### Key material

File name: `tests/e2e/toolkit/key-material.test.ts`

#### key material derivation validation

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a midnight shielded address › should show with the expected prefix for the current network ID | — |
| ↓ | a midnight shielded address › should show with the expected prefix for all network IDs | — |
| ↓ | a midnight unshielded address › should show with the expected prefix for the current network ID | — |
| ↓ | a midnight unshielded address › should show with the expected prefix for all network IDs | — |
| ↓ | a midnight viewing key › should show with the expected prefix for the current network ID | — |
| ↓ | a midnight viewing key › should show with the expected prefix for all network IDs | — |

### Show wallet queries

File name: `tests/e2e/toolkit/show-wallet-queries.test.ts`

#### show wallet queries using moth

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | private wallet state query using moth › should respond with a private wallet state according to the requested schema | 5,531 ms |
| ✓ | public wallet state query using moth › should respond with a public wallet state according to the requested schema | 35 ms |
