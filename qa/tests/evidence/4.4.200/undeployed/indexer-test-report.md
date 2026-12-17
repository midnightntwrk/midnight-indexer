# Indexer Test Execution Report

## Run Details

| Field | Value |
| --- | --- |
| Component Under Test | Indexer / Node |
| Indexer Version | 4.4.200 |
| Node Version | 2.1.300 |
| Test Suites | smoke, integration, e2e |
| Tests | Indexer GraphQL API and integration with Node |
| Environment | undeployed (local Docker stack, cloud profile; IMAGE_REGISTRY=midnightntwrk INDEXER_TAG=4.4.200; toolkit backend) |
| Date | Thursday 17th Dec 2026 |
| QA Contact | Giuseppe Salvatore (giuseppe.salvatore@shielded.io) |

## Summary

| Suite | Test Files | Passed | Failed | Skipped | Total | Duration | Run at |
| --- | --- | ---: | ---: | ---: | ---: | --- | --- |
| smoke | 6 passed, 1 skipped (7) | 45 | 0 | 1 | 46 | 12.71s | 2:53 PM GMT |
| integration | 23 passed, 10 skipped (33) | 243 | 0 | 129 | 392 | 181.78s | 2:53 PM GMT |
| e2e | 11 passed, 2 skipped (13) | 61 | 0 | 15 | 78 | 895.28s | 2:57 PM GMT |
| **Total** | | **349** | **0** | **145** | **516** | | |

> Legend: ✓ passed · ✗ failed · ↓ skipped.

> Total includes tests marked todo, which have no column here: integration 20, e2e 2 (22 in all). No test failed and none needed a retry.

## Smoke results

### Bridge schema

File name: `tests/smoke/bridge-schema.test.ts`

#### Bridge GraphQL Schema

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | types, should expose BridgeEvent interface with flat blockHeight | 4 ms |
| ✓ | types, should expose the five concrete BridgeEvent variants | 7 ms |
| ✓ | types, should expose BridgeSubminimalFlushTransfer without a cardanoTxHash | 1 ms |
| ✓ | types, should expose BridgeClaimTransaction implementing Transaction | 1 ms |
| ✓ | types, should expose BridgeBalance with deposited, claimed, balance | 1 ms |
| ✓ | types, should expose BridgeEventVariant enum with five values | 1 ms |
| ✓ | queries, should expose the bridge query fields on Query | 1 ms |
| ✓ | subscriptions, should expose the bridge subscription fields on Subscription | 1 ms |

### Graphql healthchecks

File name: `tests/smoke/graphql-healthchecks.test.ts`

#### Graphql Health Checks

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | an introspection message sent to the websocket channel, should return the supported graphql schema | 520 ms |
| ✓ | an introspection message sent to the websocket channel, should return an error, given the depth of the query is > 15 | 503 ms |
| ✓ | an introspection request sent to the http channel, should return the supported graphql schema | 15 ms |
| ✓ | an introspection request sent to the http channel, should return an error, given the depth of the query is > 15 | 2 ms |

### Graphql request limits

File name: `tests/smoke/graphql-request-limits.test.ts`

#### Graphql Request Limits Applied Before Parsing

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a document nested beyond the limit sent over http, should be rejected with the document depth error, given selection sets nested 65 deep | 8 ms |
| ✓ | a document nested beyond the limit sent over http, should be rejected with the document depth error, given list values nested 65 deep | 2 ms |
| ✓ | a document nested beyond the limit sent over http, should be rejected with the document depth error, given selection sets nested 100000 deep | 3 ms |
| ✓ | a document nested beyond the limit sent over http, should be rejected with the document depth error, given list values nested 100000 deep | 2 ms |
| ✓ | a document nested beyond the limit sent over http, should be rejected on the /api/v3 alias as well | 3 ms |
| ✓ | a document at the depth limit sent over http, should pass the pre-parse check, given list values nested exactly 64 deep | 2 ms |
| ✓ | a document at the depth limit sent over http, should hit the existing depth-15 rule, given selection sets nested exactly 64 deep | 2 ms |
| ✓ | a document at the depth limit sent over http, should hit the pre-parse limit, given selection sets nested 65 deep | 1 ms |
| ✓ | a document nested beyond the limit sent over websocket, should be answered with the document depth error, given selection sets nested 65 deep | 47 ms |
| ✓ | a document nested beyond the limit sent over websocket, should be answered with the document depth error, given list values nested 65 deep | 42 ms |
| ✓ | a document nested beyond the limit sent over websocket, should be answered with the document depth error, given selection sets nested 100000 deep | 45 ms |
| ✓ | a document nested beyond the limit sent over websocket, should be answered with the document depth error, given list values nested 100000 deep | 44 ms |
| ✓ | a document nested beyond the limit sent over websocket, should be answered with the document depth error when sent as a small compressed frame | 45 ms |
| ✓ | a websocket message beyond the request body limit, should be answered, given a message of exactly the limit | 55 ms |
| ✓ | a websocket message beyond the request body limit, should end the connection, given a plain text message one byte over the limit | 4 ms |
| ✓ | a websocket message beyond the request body limit, should end the connection, given a small compressed frame that inflates past the limit | 7 ms |

### Graphql schema change

File name: `tests/smoke/graphql-schema-change.test.ts`

#### GraphQL Schema Stability Check

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | should not change the schema unexpectedly | — |

### Graphql schema deprecations

File name: `tests/smoke/graphql-schema-deprecations.test.ts`

#### Graphql Schema Deprecations

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | RegularTransaction.merkleTreeRoot, should be marked deprecated with reason "Use zswapMerkleTreeRoot instead" | 26 ms |
| ✓ | RegularTransaction.startIndex, should be marked deprecated with reason "Use zswapStartIndex instead" | 2 ms |
| ✓ | RegularTransaction.endIndex, should be marked deprecated with reason "Use zswapEndIndex instead" | 2 ms |
| ✓ | RelevantTransaction.collapsedMerkleTree, should be marked deprecated with reason "Use zswapCollapsedUpdate instead" | 1 ms |
| ✓ | ShieldedTransactionsProgress.highestEndIndex, should be marked deprecated with reason "Use highestZswapEndIndex instead" | 1 ms |
| ✓ | ShieldedTransactionsProgress.highestCheckedEndIndex, should be marked deprecated with reason "Use highestCheckedZswapEndIndex instead" | 2 ms |
| ✓ | ShieldedTransactionsProgress.highestRelevantEndIndex, should be marked deprecated with reason "Use highestRelevantZswapEndIndex instead" | 1 ms |
| ✓ | RegularTransaction.fees, should be marked deprecated with reason "Use fee instead" | 1 ms |
| ✓ | TransactionFees.estimatedFees, should be marked deprecated with reason "Use paidFees instead" | 1 ms |

### Progress protocol version schema

File name: `tests/smoke/progress-protocol-version-schema.test.ts`

#### Progress Protocol Version Schema

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | UnshieldedTransactionsProgress.protocolVersion, should be served as a non-null Int | 2 ms |
| ✓ | ShieldedTransactionsProgress.protocolVersion, should be served as a non-null Int | 1 ms |
| ✓ | DustGenerationsProgress.protocolVersion, should be served as a non-null Int | 1 ms |

### Service healthchecks

File name: `tests/smoke/service-healthchecks.test.ts`

#### Service Health Checks

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a request to the /ready endpoint, should return a 200 status code OK | 20 ms |
| ✓ | a request to an unrecognised path /api/v3/__regression_unknown_path, should not 308 to a version-double-prefixed Location | 3 ms |
| ✓ | a request to an unrecognised path /api/v3/__regression_unknown_path, should terminate when redirects are followed | 1 ms |
| ✓ | a request to an unrecognised path /api/v4/__regression_unknown_path, should not 308 to a version-double-prefixed Location | 1 ms |
| ✓ | a request to an unrecognised path /api/v4/__regression_unknown_path, should terminate when redirects are followed | 0 ms |

## Integration results

### Block queries

File name: `tests/integration/basic/queries/block-queries.test.ts`

#### Block Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a block query without parameters, should return the latest known block | 29 ms |
| ✓ | a block query without parameters, should respond with a block according to the requested schema | 8 ms |
| ✓ | a block query by hash, should return the block with that hash, given that block exists | 12 ms |
| ✓ | a block query by hash, should return blocks according to the requested schema | 11 ms |
| ✓ | a block query by hash, should return a null block, given a block with that hash doesn't exist | 3 ms |
| ✓ | a block query by hash, should return an error, when the hash is invalid (malformed) | 8 ms |
| ✓ | a block query by height, should return the block with that height, given a valid height | 6 ms |
| ✓ | a block query by height, should return a blocks according to the requested schema | 6 ms |
| ✓ | a block query by height, should return the genesis block, given height=0 is requested | 22 ms |
| ✓ | a block query by height, should return an empty body answer, given that block height requested is the maximum available height | 1 ms |
| ✓ | a block query by height, should return an error, given an invalid height | 4 ms |
| ✓ | a block query by height and hash, should return an error, as only one parameter at a time can be used | 4 ms |
| ✓ | block-level tree end indexes, should return non-negative integers for all three tree end index fields | 3 ms |
| ✓ | block-level tree end indexes, should return non-decreasing tree end indexes from parent to child block | 6 ms |
| ↓ | per-block dust merkle tree roots, should return different dust generation roots for blocks with different tree sizes | 7 ms |
| ✓ | per-block dust merkle tree roots, should return identical dust roots for repeated queries of the same block | 12 ms |
| ✓ | per-block dust merkle tree roots, should return equal dust generation roots for parent and child with equal tree sizes | 7 ms |

#### Genesis Block

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a block query to the genesis block, should contain transactions with pre-fund wallet utxos | 20 ms |
| ✓ | a block query to the genesis block, should contain utxos related to exactly 4 pre-fund wallets | 21 ms |
| ✓ | a block query to the genesis block, should contain utxos with exactly 1 token type | 20 ms |
| ✓ | a block query to the genesis block, should contain utxos sorted by outputIndex in ascending order | 25 ms |
| ✓ | a block query to the genesis block, should contain valid index ranges on regular transactions | 21 ms |
| ✓ | a block query to the genesis block, should return block-level end indexes >= max RegularTransaction end indexes | 20 ms |

### Bridge pool queries

File name: `tests/integration/basic/queries/bridge-pool-queries.test.ts`

#### Bridge Pool Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgePoolSummary, should return zero pool totals when no reserve or treasury events are indexed | — |
| ↓ | bridgePoolSummary, should expose lastEventBlockHeight as a positive integer where bridge events exist | — |
| ↓ | bridgePoolSummary, should return an empty snapshot when atBlock predates all bridge events | — |
| ↓ | bridgePoolSummary, should set reserveTotal to the cumulative sum of ReserveTransfer amounts | — |
| ↓ | bridgePoolSummary, should aggregate treasury inflows separately by INVALID and UNAPPROVED reason | — |
| ↓ | bridgePoolSummary, should accumulate more pool inflow at a later atBlock than an earlier one | — |
| ↓ | bridgePoolSummary, should count SubminimalFlushTransfer.count in subminimumTxCount | — |
| ↓ | bridgePoolSummary, should aggregate UnapprovedTransfer amounts under UNAPPROVED treasury reason | — |
| ↓ | bridgeReserveInflows, should return an empty list when no ReserveTransfer events are indexed | — |
| ↓ | bridgeReserveInflows, should return ReserveTransfer events within the specified block range | — |
| ↓ | bridgeReserveInflows, should return events with correct BridgeReserveTransfer field shape | — |
| ↓ | bridgeReserveInflows, should paginate ReserveTransfer events with offset and limit | — |
| ↓ | bridgeTreasuryInflows, should return an empty list when no treasury-redirected events are indexed | — |
| ↓ | bridgeTreasuryInflows, should return all treasury event types when no reason filter is given | — |
| ↓ | bridgeTreasuryInflows, should return only BridgeInvalidTransfer when reason=INVALID | — |
| ↓ | bridgeTreasuryInflows, should respect blockHeightFrom and blockHeightTo filters for treasury inflows | — |
| ↓ | bridgeTreasuryInflows, should return only BridgeUnapprovedTransfer when reason=UNAPPROVED | — |
| ↓ | bridgeTreasuryInflows, should return only BridgeSubminimalFlushTransfer when reason=SUBMINIMAL_FLUSH | — |

### Bridge queries

File name: `tests/integration/basic/queries/bridge-queries.test.ts`

#### Bridge Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgeEvents, should return an empty list for a recipient address with no bridge activity | — |
| ↓ | bridgeEvents, should return events with the correct shape for BridgeUserTransfer | — |
| ↓ | bridgeEvents, should return only events for the specified recipient address | — |
| ↓ | bridgeEvents, should return events of the known variant types present on chain | — |
| ↓ | bridgeEvents, should paginate results with offset and limit | — |
| ↓ | bridgeEvents, should return only UserTransfer events when filtered by variant USER_TRANSFER | — |
| ↓ | bridgeEvents, should reject a malformed recipient with a GraphQL error | — |
| ↓ | claims via unshieldedTransactions, should surface a BridgeClaimTransaction (recipient, amount) via unshieldedTransactions for a claim recipient | — |
| ↓ | bridgeBalance, should return zero balance for an address with no bridge activity | — |
| ↓ | bridgeBalance, should return zero balance once an address has fully claimed | — |
| ↓ | bridgeBalance, should set deposited to the sum of UserTransfer amounts for the address | — |
| ↓ | bridgeBalance, should reflect a non-zero remaining-claimable balance after a partial claim | — |
| ↓ | bridgeDeposits, should return an empty list for an address with no deposits | — |
| ↓ | bridgeDeposits, should return only UserTransfer events by default (excludes UnapprovedTransfer) | — |
| ↓ | bridgeDeposits, should include UnapprovedTransfer events when includeUnapproved=true | — |

### Contract event queries

File name: `tests/integration/basic/queries/contract-event-queries.test.ts`

#### Contract Event Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the contract event GraphQL schema, should expose ContractEvent as an interface with the common fields | 3 ms |
| ✓ | the contract event GraphQL schema, should expose all eleven concrete contract event types | 2 ms |
| ✓ | the contract event GraphQL schema, should expose the ContractEventType enum with eleven variants | 2 ms |
| ✓ | the contract event GraphQL schema, should expose the ContractEventFilter input fields | 2 ms |
| ✓ | the contract event GraphQL schema, should expose the FieldPrefixFilter input fields | 1 ms |
| ✓ | a contract events query for an address with no emitted events, should return an empty list | 4 ms |
| ✓ | a contract events query for an address with no emitted events, should return an empty list when filtered by event types | 3 ms |
| ✓ | a contract events query for an address with no emitted events, should return an empty list when filtered by a block range | 2 ms |
| ✓ | a contract events query for an address with no emitted events, should return an empty list when filtered by valid field prefixes | 5 ms |
| ✓ | a contract events query with an invalid filter, should return an error when the contract address is empty | 1 ms |
| ✓ | a contract events query with an invalid filter, should return an error for malformed contract addresses | 15 ms |
| ✓ | a contract events query with an invalid filter, should return an error for an unknown field prefix field name | 2 ms |
| ✓ | a contract events query with an invalid filter, should return an error when a field prefix is not hex | 1 ms |
| ↓ | a contract events query for a contract with emitted events, should return events conforming to the contract event schema | 3 ms |
| ↓ | a contract events query for a contract with emitted events, should return only events of the requested type when filtered | 0 ms |
| ↓ | a contract events query for a contract with emitted events, should filter events by a prefix of an indexed field value | 0 ms |
| ↓ | a contract events query for a contract with emitted events, should combine multiple field prefixes with AND semantics | 0 ms |
| ↓ | a contract events query for a contract with emitted events, should return only events carrying the field for an empty prefix | 0 ms |
| ↓ | a contract events query for a contract with emitted events, should reach every event through each of its indexed fields | 0 ms |

### Contract queries

File name: `tests/integration/basic/queries/contract-queries.test.ts`

#### Contract Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a contract query by address, should return success as they are valid contract addresses | 38 ms |
| ✓ | a contract query by address, should return the most recent action for a contract with multiple actions | 13 ms |
| ✓ | a contract query by address, should return null when contract with that address does not exist | 3 ms |
| ✓ | a contract query by address, should return an error for malformed addresses | 20 ms |
| ↓ | a contract query by address, should return non-empty unshieldedBalances for contracts known to hold tokens | 3 ms |
| ✓ | a contract query by address and offset, should return the correct action using exact block hash where it was included | 7 ms |
| ✓ | a contract query by address and offset, should return the latest state using a future block hash | 6 ms |
| ✓ | a contract query by address and offset, should respond with a contract action according to the expected schema | 7 ms |
| ✓ | a contract query by address and offset, should return the correct action using exact block height where it was included | 10 ms |
| ✓ | a contract query by address and offset, should return the latest state using a future block height | 5 ms |
| ✓ | a contract query by address and offset, should return the most recent contract action for that address before the specified block | 9 ms |
| ✓ | a contract query by address and offset, should return null when contract with valid address and valid offset does not exist | 2 ms |
| ✓ | a contract query by address and offset, should return null when contract with valid address and non-existing hash does not exist | 2 ms |
| ✓ | a contract query by address and offset, should return error when contract with invalid address and valid hash | 1 ms |
| ✓ | a contract query by address and offset, should return error when contract with invalid address and non-existing hash | 1 ms |
| ✓ | a contract query by address and offset, should return error when contract with valid address and invalid hash | 1 ms |
| ✓ | a contract query by address and offset, should return error when contract with invalid address and invalid hash | 5 ms |
| ✓ | a contract query by address and offset, should return null when contract with valid address and valid height does not exist | 1 ms |
| ✓ | a contract query by address and offset, should return null when contract with valid address and non-existing height does not exist | 2 ms |
| ✓ | a contract query by address and offset, should return error when contract with invalid address and valid height | 1 ms |
| ✓ | a contract query by address and offset, should return error when contract with invalid address and invalid height | 3 ms |
| ✓ | a contract query by address and offset, should return error for negative height | 1 ms |
| ✓ | a contract query by address and offset, should return error for non-integer height | 1 ms |
| ✓ | a contract query by address and offset, should return error for extremely large height | 1 ms |
| ✓ | a contract query by address and offset, should return null when using a block hash from before the action existed | 20 ms |
| ✓ | the contractEvents field on contract actions, should expose contractEvents on ContractCall | 1 ms |
| ✓ | the contractEvents field on contract actions, should not expose contractEvents on ContractDeploy or ContractUpdate | 2 ms |
| ✓ | the block a contract state is anchored at, should anchor the latest contract action state at the block it was last written | 15 ms |
| ✓ | the block a contract state is anchored at, should anchor the contract state at the block of its latest action | 14 ms |
| ✓ | the block a contract state is anchored at, should anchor every recorded contract action at its own block | 44 ms |

#### Contract Queries Across A Ledger Hard Fork

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a contract untouched since the fork queried without an offset, should serve the contract action state in the post-fork encoding of the node | — |
| ↓ | a contract untouched since the fork queried without an offset, should serve the contract state in the post-fork encoding of the node | — |
| ↓ | a contract untouched since the fork queried without an offset, should anchor the translated state at the fork block | — |
| ↓ | a contract untouched since the fork queried as of the blocks around it, should serve the state in the encoding of the queried block | — |
| ↓ | a contract untouched since the fork queried as of the blocks around it, should anchor the state at the latest action before the fork and at the fork block after | — |
| ↓ | the recorded contract actions of a contract untouched since the fork, should keep every recorded contract action in the pre-fork encoding | — |
| ↓ | the recorded contract actions of a contract untouched since the fork, should list the recorded actions anchored at their own blocks | — |

### Contract type queries

File name: `tests/integration/basic/queries/contract-type-queries.test.ts`

#### Contract Type Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a contract query by address, should return the contract with state, maintenance authority and actions | — |
| ↓ | a contract query by address, should return null for a non-existent contract | — |
| ↓ | a contract query by address, should error for malformed contract addresses | — |
| ↓ | the maintenance authority, should expose a committee of valid verifying keys with threshold and counter | — |
| ↓ | the maintenance authority, should map an ECDSA committee verifying key | — |
| ↓ | the actions sub-query, should bound the actions list by limit | — |
| ↓ | the actions sub-query, should filter actions by type DEPLOY | — |
| ↓ | the actions sub-query, should filter actions by type CALL | — |
| ↓ | the actions sub-query, should filter actions by type UPDATE | — |
| ↓ | point-in-time state via offset, should return state as of a pinned block hash | — |
| ↓ | point-in-time state via offset, should return state as of a pinned block height | — |
| ↓ | point-in-time state via offset, should return null when queried at a block before the contract existed | — |

### Contract zswap state queries

File name: `tests/integration/basic/queries/contract-zswap-state-queries.test.ts`

#### Contract Zswap State Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | block.contractZswapState, should return the contract-filtered zswap state for a known contract | — |
| ↓ | block.contractZswapState, should return null for a non-existent contract | — |
| ↓ | block.contractZswapState, should return identical state for repeated queries pinned to the same block | — |
| ↓ | block.contractZswapState, should error for malformed contract addresses | — |
| ↓ | block.contractZswapState, should error for a malformed block-hash offset | — |
| ↓ | block.contractZswapState, should return the zswap state when the block is pinned by height | — |
| ↓ | the composed execution-inputs query, should resolve zswap state, ledger parameters and contract state anchored to one block | — |
| ↓ | the composed execution-inputs query, should return null zswap state and null contract for a non-existent contract | — |

### Dust commitment update queries

File name: `tests/integration/basic/queries/dust-commitment-update-queries.test.ts`

#### Dust Commitment Merkle Tree Update Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a collapsed update query with valid index range, should return a collapsed update for a valid index range | 27 ms |
| ✓ | a collapsed update query with valid index range, should respond with a collapsed update according to the expected schema | 4 ms |
| ✓ | a collapsed update query with valid index range, should return a collapsed update for the full genesis dust range | 22 ms |
| ✓ | a collapsed update query with equal start and end indices, should return a valid update when startIndex equals endIndex | 2 ms |
| ✓ | a collapsed update query idempotency, should return identical results for the same query parameters | 3 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when startIndex is greater than endIndex | 2 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when indices are negative | 1 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when endIndex is beyond the indexed range | 1 ms |

### Dust generation update queries

File name: `tests/integration/basic/queries/dust-generation-update-queries.test.ts`

#### Dust Generation Merkle Tree Update Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a collapsed update query with valid index range, should return a collapsed update for a valid index range | — |
| ↓ | a collapsed update query with valid index range, should respond with a collapsed update according to the expected schema | — |
| ↓ | a collapsed update query with valid index range, should return a collapsed update for the full genesis dust range | — |
| ↓ | a collapsed update query with equal start and end indices, should return a valid update when startIndex equals endIndex | — |
| ↓ | a collapsed update query idempotency, should return identical results for the same query parameters | — |
| ↓ | a collapsed update query with invalid index range, should return an error when startIndex is greater than endIndex | — |
| ↓ | a collapsed update query with invalid index range, should return an error when indices are negative | — |
| ↓ | a collapsed update query with invalid index range, should return an error when endIndex is beyond the indexed range | — |

### Dust generations queries

File name: `tests/integration/basic/queries/dust-generations-queries.test.ts`

#### Dust Generations Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a dust generations query with a valid Cardano reward address, should return dust generations for a registered address | — |
| ↓ | a dust generations query with a valid Cardano reward address, should respond with dust generations according to the expected schema | — |
| ↓ | a dust generations query with a valid Cardano reward address, should return registrations with valid fields for a registered address | — |
| ↓ | a dust generations query with multiple addresses, should return dust generations for multiple addresses | — |
| ↓ | a dust generations query with non-registered address, should return empty registrations for a non-registered address | — |
| ↓ | a dust generations query with invalid input, should return an empty result for an empty addresses array | — |
| ↓ | a dust generations query with invalid input, should return an error for a malformed address | — |
| ↓ | a dustGenerations query with a multi-UTXO stake key (#926), should aggregate nightBalance across all backing cNIGHT UTXOs | — |
| ↓ | backwards compatibility with dustGenerationStatus, should return consistent data from both endpoints for a registered address | — |

### Dust queries

File name: `tests/integration/basic/queries/dust-queries.test.ts`

#### Dust Generation Status Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a dust generation status query with a valid Cardano reward address, should respond with a dust generation status response according to the requested schema | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should report registered status for a registered Cardano reward address | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should give the DUST destination address for the expected network when Cardano reward address is registered | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should correctly indicate registration status for a non-registered key | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should indicate zero generation for registered address without cNIGHT balance | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should report the correct value of max capacity for registered address with cNIGHT | — |
| ↓ | a dust generation status query with a valid Cardano reward address, should correctly indicate deregistered status for a previously registered Cardano reward address | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses, should return statuses for multiple Cardano reward addresses in order | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses, should respond with dust generation statuses according to the requested schema for multiple addresses | — |
| ↓ | a dust generation status query with multiple valid Cardano reward addresses, should return an error given the number of addresses is greater than 10 | — |
| ↓ | a dust generation status query with malformed reward addresses, should return an error when the address is in plain hex string format | — |
| ↓ | a dust generation status query with empty list of reward addresses, should return an empty list of dust generation statuses | — |
| ↓ | a dust generation status query with a Cardano payment address, should return an error as only Cardano reward addresses are supported | — |
| ↓ | a dust generation status query with a Cardano reward address not meant for this network, should return an error reporting the target network mismatch | — |
| ↓ | a dust generation status query with duplicate reward addresses, should handle duplicate Cardano reward addresses appropriately | — |

### Graphql http compression

File name: `tests/integration/basic/queries/graphql-http-compression.test.ts`

#### Graphql Http Response Compression

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a GraphQL HTTP request with Accept-Encoding: gzip, should return a gzip-compressed response | 26 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: br, should return a brotli-compressed response | 4 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: zstd, should return a zstd-compressed response | 4 ms |
| ✓ | a GraphQL HTTP request with Accept-Encoding: identity, should return an uncompressed response | 3 ms |

### Spo epoch series queries

File name: `tests/integration/basic/queries/spo-epoch-series-queries.test.ts`

#### SPO Epoch Series Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a registered totals series query with an epoch span within the maximum, should accept a range covering a single epoch | 26 ms |
| ✓ | a registered totals series query with an epoch span within the maximum, should accept a range whose span equals the maximum | 3 ms |
| ✓ | a registered totals series query with an epoch span within the maximum, should accept a permitted span that does not start at epoch zero | 3 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum, should reject a range one epoch beyond the maximum span | 1 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum, should reject a reversed range whose span exceeds the maximum | 1 ms |
| ✓ | a registered totals series query with an epoch span exceeding the maximum, should reject a range far beyond the maximum span without returning data | 1 ms |
| ✓ | a registered SPO series query with an epoch span exceeding the maximum, should reject a range beyond the maximum span | 1 ms |
| ✓ | a registered SPO series query with an epoch span exceeding the maximum, should accept a range whose span equals the maximum | 74 ms |
| ✓ | a registered presence query with an epoch span exceeding the maximum, should reject a range beyond the maximum span | 2 ms |
| ✓ | a registered presence query with an epoch span exceeding the maximum, should accept a range whose span equals the maximum | 4 ms |

### Spo queries

File name: `tests/integration/basic/queries/spo-queries.test.ts`

#### SPO Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | dParameterHistory, should return at least one D-parameter change set at genesis | 4 ms |
| ✓ | dParameterHistory, should order D-parameter changes newest first with unique block heights | 3 ms |
| ✓ | dParameterHistory, should agree with the D-parameter in force at the latest block | 10 ms |
| ✓ | dParameterHistory, should reference blocks that resolve by hash to the same parameters | 7 ms |
| ✓ | termsAndConditionsHistory, should return a well-formed history ordered newest first | 3 ms |
| ✓ | termsAndConditionsHistory, should agree with the Terms and Conditions in force at the latest block | 5 ms |
| ↓ | currentEpochInfo, should return well-formed current epoch info where spo-indexer data exists | 0 ms |
| ↓ | currentEpochInfo, should not lag behind the newest committee epoch | 0 ms |
| ↓ | committee, should return committee members for a known past epoch | 0 ms |
| ↓ | committee, should return the same member set on repeated reads | 0 ms |
| ✓ | committee, should return an empty list for a negative epoch | 2 ms |
| ✓ | committee, should return an empty list for a far-future epoch | 2 ms |
| ✓ | committee, should accept an epoch above the 32-bit Int range as an empty list | 2 ms |
| ✓ | committee, should reject a non-integer epoch with a GraphQL error | 2 ms |
| ↓ | registeredSpoSeries, should report the committee size for a known epoch | 0 ms |
| ↓ | registeredSpoSeries, should return one contiguous ascending row per epoch | 0 ms |
| ↓ | registeredPresence, should contain one committee event per member for a known epoch | 0 ms |

### Spo registration queries

File name: `tests/integration/basic/queries/spo-registration-queries.test.ts`

#### SPO Registration Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | spoCount, should return a non-negative integer | 4 ms |
| ✓ | spoList, should return a well-formed list with default pagination | 5 ms |
| ✓ | spoList, should honour explicit limit, offset and search arguments | 4 ms |
| ✓ | spoList, should clamp out-of-range limits | 5 ms |
| ✓ | spoList, should treat a whitespace-only search as unfiltered | 4 ms |
| ✓ | spoIdentities, should return a well-formed list with default pagination | 2 ms |
| ✓ | spoIdentities, should honour an explicit limit and offset | 2 ms |
| ✓ | spoIdentities, should clamp out-of-range limits | 3 ms |
| ✓ | stakePoolOperators, should return a well-formed list of SPO keys with the default limit | 3 ms |
| ✓ | stakePoolOperators, should honour an explicit limit | 2 ms |
| ✓ | stakePoolOperators, should clamp out-of-range limits | 3 ms |
| ✓ | registration surface, should floor a negative offset to zero on spoList | 3 ms |
| ✓ | registration surface, should floor a negative offset to zero on spoIdentities | 2 ms |
| ✓ | registration surface, should floor a negative offset to zero on poolMetadataList | 2 ms |
| ✓ | registration surface, should floor a negative offset to zero on spoPerformanceLatest | 3 ms |
| ✓ | registration surface, should floor a negative offset to zero on stakeDistribution | 2 ms |
| ✓ | registration data, should report no stake-snapshot registrations on permissioned environments | 4 ms |
| ✓ | registration data, should report no epoch performance on permissioned environments | 8 ms |
| ✓ | registration data, should report no SPO identities on permissioned environments | 1 ms |
| ✓ | registration data, should report no pool metadata on permissioned environments | 1 ms |
| ✓ | registration data, should report no registration history on permissioned environments | 2 ms |
| ✓ | poolMetadataList, should return a well-formed list with the default limit | 2 ms |
| ✓ | poolMetadataList, should return only named pools with withNameOnly | 2 ms |
| ✓ | poolMetadataList, should clamp out-of-range limits | 2 ms |
| ✓ | pool-id lookups, should return null for a fabricated well-formed pool id | 3 ms |
| ✓ | pool-id lookups, should return null rather than an error for malformed pool ids | 40 ms |
| ✓ | pool-id lookups, should normalise 0X-prefixed and upper-case pool ids across every lookup | 6 ms |
| ✓ | spoPerformanceLatest, should return a well-formed list ordered newest first | 4 ms |
| ✓ | spoPerformanceLatest, should clamp out-of-range limits | 2 ms |
| ✓ | spoPerformanceBySpoSk, should return an empty list for a fabricated key in every hex spelling | 3 ms |
| ✓ | spoPerformanceBySpoSk, should honour the default limit and clamp out-of-range limits | 3 ms |
| ✓ | epochPerformance, should return a well-formed list for current, negative and far-future epochs | 2 ms |
| ✓ | epochPerformance, should clamp out-of-range limits | 3 ms |
| ✓ | epochUtilization, should return a non-negative number, never null, for any epoch | 3 ms |
| ✓ | epochUtilization, should reject an epoch outside the 32-bit Int range | 2 ms |
| ↓ | registeredTotalsSeries, should be well-formed over a real range | 0 ms |
| ✓ | registeredSpoSeries, should accept the maximum span and return one row per epoch | 85 ms |
| ↓ | range endpoints, should accept reversed bounds | 0 ms |
| ✓ | range endpoints, should accept from == to and negative epochs | 7 ms |
| ✓ | registeredFirstValidEpochs, should return a well-formed list with and without uptoEpoch | 2 ms |
| ✓ | stakeDistribution, should return a well-formed list ordered by live stake descending | 2 ms |
| ✓ | stakeDistribution, should treat a whitespace-only search as unfiltered | 2 ms |
| ✓ | stakeDistribution, should accept search and ascending ordering arguments | 2 ms |
| ✓ | stakeDistribution, should clamp out-of-range limits | 3 ms |

### Transaction queries

File name: `tests/integration/basic/queries/transaction-queries.test.ts`

#### Transaction Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction query by hash, should return the transaction with that hash, given that transaction exists | 173 ms |
| ✓ | a transaction query by hash, should return an empty transaction list, given a transaction with that hash doesn't exist | 2 ms |
| ✓ | a transaction query by hash, should return an error, given a hash is invalid (malformed) | 6 ms |
| ✓ | a transaction query by hash, should return an error when called with an empty offset object | 1 ms |
| ✓ | a transaction query by identifier, should return the transaction with that identifier, given that transaction exists | 98 ms |
| ✓ | a transaction query by identifier, should return an empty list of transactions, given a transaction with that identifier doesn't exist | 1 ms |
| ✓ | a transaction query by identifier, should return an error, given an invalid identifier | 3 ms |
| ✓ | a transaction query by hash and identifier, should return an error, as only one parameter at a time can be used | 1 ms |

#### Genesis Transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | transaction queries to the genesis block transactions, should return utxos related to 4 pre-fund wallets | 107 ms |
| ✓ | transaction queries to the genesis block transactions, should return utxos with 1 token type | 121 ms |
| ✓ | transaction queries to the genesis block transactions, should return utxos sorted by outputIndex in ascending order | 107 ms |
| ✓ | transaction queries to the genesis block transactions, should return system transactions when queried by hash | 109 ms |
| ✓ | transaction queries to the genesis block transactions, should not contain RegularTransaction-specific fields on system transactions | 94 ms |
| ✓ | schema validation, should respond with full transaction data according to the expected schema | 6 ms |
| ✓ | schema validation, should respond with system transactions according to the expected schema | 0 ms |
| ✓ | schema validation, should contain both regular and system transactions | 0 ms |
| ✓ | schema validation, should respond with regular transactions according to the expected schema | 1 ms |
| ✓ | schema validation, should respond with nested ledger events and unshielded outputs according to the expected schema | 1 ms |

### Zswap collapsed update queries

File name: `tests/integration/basic/queries/zswap-collapsed-update-queries.test.ts`

#### Zswap Merkle Tree Collapsed Update Queries

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a collapsed update query with valid index range, should return a collapsed update for a valid index range | 25 ms |
| ✓ | a collapsed update query with valid index range, should respond with a collapsed update according to the expected schema | 3 ms |
| ✓ | a collapsed update query with valid index range, should return a collapsed update for the full genesis zswap range | 25 ms |
| ✓ | a collapsed update query with equal start and end indices, should return a valid update when startIndex equals endIndex | 2 ms |
| ✓ | a collapsed update query idempotency, should return identical results for the same query parameters | 4 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when startIndex is greater than endIndex | 2 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when indices are negative | 2 ms |
| ✓ | a collapsed update query with invalid index range, should return an error when endIndex is beyond the indexed range | 2 ms |

### Block subscriptions

File name: `tests/integration/basic/subscriptions/block-subscriptions.test.ts`

#### Block Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to block updates without parameters, should stream blocks starting from the latest block | 3824 ms |
| ✓ | a subscription to block updates without parameters, should stream blocks adhering to the expected schema | 530 ms |
| ✓ | a subscription to block updates by hash, should stream blocks starting from the block with that hash, given that hash exists | 546 ms |
| ✓ | a subscription to block updates by hash, should return an error message, given that hash doesn't exist | 546 ms |
| ✓ | a subscription to block updates by hash, should return an error message, given that hash is invalid | 545 ms |
| ✓ | a subscription to block updates by height, should stream blocks from the block with that height, given that height exists | 541 ms |
| ✓ | a subscription to block updates by height, should return an error message, given that height is higher than the latest block height | 508 ms |
| ✓ | a subscription to block updates by height, should return an error message, given that height is invalid | 544 ms |
| ✓ | a subscription to block updates by height and hash, should return an error message, as only one parameter at a time can be used | 545 ms |
| ↓ | regular transaction fees, should report ledger paidFees and estimatedFees on regular transactions | — |

### Bridge pool subscriptions

File name: `tests/integration/basic/subscriptions/bridge-pool-subscriptions.test.ts`

#### Bridge Pool Subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgePoolUpdates, should emit current pool summary immediately on subscribe | — |
| ↓ | bridgePoolUpdates, should push an update when a new ReserveTransfer is indexed | — |
| ↓ | bridgePoolUpdates, should push an update when a new InvalidTransfer is indexed | — |
| ↓ | bridgePoolUpdates, should not push a pool update for UserTransfer events (user address, not pool) | — |
| ↓ | bridgePoolUpdates, should carry a running pool total in each frame (cumulative consistency) | — |
| ↓ | bridgePoolUpdates, should push an update when an UnapprovedTransfer is indexed | — |
| ↓ | bridgePoolUpdates, should push an update and increment subminimumTxCount when a flush is indexed | — |

### Bridge subscriptions

File name: `tests/integration/basic/subscriptions/bridge-subscriptions.test.ts`

#### Bridge Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | bridgeEvents, should replay historical events from the given cursor id | — |
| ↓ | bridgeEvents, should only deliver events matching the recipient filter | — |
| ↓ | bridgeEvents, should only deliver events matching the variant filter | — |
| ↓ | bridgeEvents, should resume from cursor without gap or duplication on reconnection | — |
| ↓ | bridgeEvents, should deliver BridgeUnapprovedTransfer events via subscription | — |
| ↓ | claims via unshieldedTransactions, should observe claims as BridgeClaimTransaction via the unshieldedTransactions query | — |
| ↓ | bridgeBalance, should emit zero balance immediately for an address with no bridge activity | — |
| ↓ | bridgeBalance, should push an updated BridgeBalance when a relevant UserTransfer is indexed | — |
| ↓ | bridgeBalance, should push an updated BridgeBalance when a claim reduces the balance | — |

### Contract event subscriptions

File name: `tests/integration/basic/subscriptions/contract-event-subscriptions.test.ts`

#### Contract Event Subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a contract events subscription for an address with no emitted events, should complete via the toBlock terminator without delivering events | 514 ms |
| ✓ | a contract events subscription with an invalid filter, should return an error when the contract address is empty | 502 ms |
| ✓ | a contract events subscription with an invalid filter, should return an error for an unknown field prefix field name | 502 ms |
| ↓ | a contract events subscription for a contract with emitted events, should stream events conforming to the contract event schema | 506 ms |
| ↓ | a contract events subscription for a contract with emitted events, should stream only events carrying the filtered field | 503 ms |

### Contract subscriptions

File name: `tests/integration/basic/subscriptions/contract-subscriptions.test.ts`

#### Contract Action Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to contract action updates without parameters, should not replay existing contract actions | 8543 ms |
| ✓ | a subscription to contract action updates from genesis, should stream contract actions adhering to the expected schema | 514 ms |
| ✓ | a subscription to contract action updates with block hash offset, should stream historical and new contract actions from a specific block hash | 511 ms |
| ✓ | a subscription to contract action updates with the block their state is anchored at, should anchor each streamed contract action at the block its state was written | 9015 ms |
| ↓ | a subscription from before a ledger hard fork to a contract untouched since, should re-emit the latest pre-fork action once at the fork block | — |

### Dust generations subscriptions

File name: `tests/integration/basic/subscriptions/dust-generations-subscriptions.test.ts`

#### Dust Generations Subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a subscription at the latest block hash, should stream a complete generation snapshot for a registered dust address | — |
| ↓ | a subscription pinned to a block hash, should deliver identical events for repeated subscriptions at the same block | — |
| ↓ | a subscription pinned to a block hash, should snapshot the generation tree at the queried block rather than the tip | — |
| ↓ | dtime update delivery relative to the cutoff height, should replay owned dtime updates before generation items when the cutoff is zero | — |
| ↓ | dtime update delivery relative to the cutoff height, should deliver no dtime updates when the cutoff equals the snapshot block height | — |
| ↓ | subscription error handling, should return an error for an invalid dust address | — |
| ↓ | subscription error handling, should return an error for a valid address that is meant for another networkid | — |
| ↓ | subscription error handling, should return an error for a valid dust address passed in hex format | — |
| ↓ | subscription error handling, should return an error for an unknown block hash | — |
| ↓ | subscription error handling, should return an error for a malformed block hash | — |
| ↓ | subscription error handling, should reject a block hash older than the snapshot freshness window | — |
| ↓ | transactionHash on dust generation events, first item transactionHash resolves via transactions(offset) | — |

#### Dust Generations Progress Protocol Version

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription pinned to a block hash, should report the pinned block protocol version in the progress event | 566 ms |

### Dust ledger subscriptions

File name: `tests/integration/basic/subscriptions/dust-ledger-subscriptions.test.ts`

#### Dust Ledger Event Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to dust ledger events without offset (default replay), streams events in ledger order | 523 ms |
| ✓ | subscription with explicit offset, streams events in ledger order starting from the specified ID | 508 ms |
| ✓ | subscription with explicit offset, validates historical dust events against schema | 507 ms |
| ✓ | subscription error handling, should return an error for unknown field | 502 ms |
| ✓ | subscription error handling, rejects negative offset ID with an error | 504 ms |

### Dust nullifier subscriptions

File name: `tests/integration/basic/subscriptions/dust-nullifier-subscriptions.test.ts`

#### Dust Nullifier Transactions Subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | streaming dust nullifier transactions with block range, should stream transactions within a block range and complete | 532 ms |
| ✓ | subscription error handling, should return an error for empty nullifier prefixes | 503 ms |
| ✓ | subscription error handling, should return an error when fromBlock is greater than toBlock | 505 ms |
| ↓ | transactionHash on dust nullifier events (#1114), first event transactionHash resolves via transactions(offset) | 509 ms |
| ↓ | transaction reference on dust nullifier events (#1115), first event transaction.hash matches transactionHash | 509 ms |

### Shielded nullifier subscriptions

File name: `tests/integration/basic/subscriptions/shielded-nullifier-subscriptions.test.ts`

#### Shielded Nullifier Transactions Subscription

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | streaming shielded nullifier transactions with block range, should stream transactions within a block range and complete | 527 ms |
| ✓ | subscription error handling, should return an error for empty nullifier prefixes | 503 ms |
| ✓ | subscription error handling, should return an error for an empty-string nullifier prefix element | 504 ms |
| ✓ | subscription error handling, should return an error when fromBlock is greater than toBlock | 504 ms |
| ↓ | transactionHash on shielded nullifier events (#1114), first event transactionHash resolves via transactions(offset) | 511 ms |
| ↓ | transaction reference on shielded nullifier events (#1115), first event transaction.hash matches transactionHash | 511 ms |

### Shielded transaction subscriptions

File name: `tests/integration/basic/subscriptions/shielded-transaction-subscriptions.test.ts`

#### Shielded Transaction Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | opening a session with viewing key, should return a session ID, given a valid viewing key | 546 ms |
| ✓ | opening a session with viewing key, should return an error, given an unsupported hex format viewing key | 504 ms |
| ✓ | opening a session with viewing key, should return an error, given an invalid viewing key | 503 ms |
| ✓ | opening a session with viewing key, should return an error, given a valid viewing key meant for a different network | 712 ms |
| ✓ | closing a session with session ID, should terminate the session successfully, given a valid session ID | 586 ms |
| ✓ | closing a session with session ID, should return an error, given an invalid session ID | 504 ms |
| ✓ | a subscription to wallet updates providing viewing key only, should stream wallet events starting from the beginning, given there are relevant transactions | 2540 ms |
| ✓ | a subscription to wallet updates providing viewing key only, should stream shielded transaction events adhering to the expected schema | 3542 ms |
| ✓ | a subscription to wallet updates providing viewing key only, should be able to use highestZswapEndIndex from progress event in collapsed update query | 590 ms |
| ✓ | a subscription to wallet updates providing viewing key only, should report the chain tip protocol version in the progress event | 590 ms |
| ✓ | a subscription to wallet updates providing viewing key only, should reject shieldedTransactions subscription when using expired session ID | 625 ms |

### Subscription quotas

File name: `tests/integration/basic/subscriptions/subscription-quotas.test.ts`

#### Subscription Quotas

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | per-connection concurrent subscription cap, should reject a subscription beyond the per-connection cap | 1515 ms |
| ✓ | per-connection concurrent subscription cap, should free a slot when an active subscription is closed | 2510 ms |
| ✓ | per-session subscription creation rate limit, should reject shielded subscription creations beyond the per-session rate limit | 1543 ms |
| ✓ | per-session subscription creation rate limit, should allow a new shielded subscription after the rate limit refills | 9546 ms |
| ✓ | per-session subscription creation rate limit, should keep a live shielded subscription streaming while creations are rate-limited | 29579 ms |

### Unshielded transaction subscriptions

File name: `tests/integration/basic/subscriptions/unshielded-transaction-subscriptions.test.ts`

#### Unshielded Transaction Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to unshielded transaction events by address, should stream unshielded transaction events related to that address, given that address has transactions | 5041 ms |
| ✓ | a subscription to unshielded transaction events by address, should stream unshielded transaction events up to highest transaction id | 93 ms |
| ✓ | a subscription to unshielded transaction events by address, should stream unshielded transaction events that adhere to the expected schema | 48 ms |
| ✓ | a subscription to unshielded transaction events by address, should only return a transaction progress message with highest transaction = 0, given that address does not have transactions | 5029 ms |
| ✓ | a subscription to unshielded transaction events by address, should report the chain tip protocol version in the progress update, given that address does not have transactions | 5040 ms |
| ✓ | a subscription to unshielded transaction events by address, should return an error message, given the address provided is in hex format | 43 ms |
| ✓ | a subscription to unshielded transaction events by address, should return an error message, given the address provided is for another network | 447 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id, should return a stream of transactions containing that address, starting from transaction id = 0 | 93 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id, should return an error message, given the transaction id provided is negative | 74 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id, should only return a transaction progress message without streaming transactions, given that the transaction id provided is bigger number | 5033 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id, should start a transaction stream from the given transaction id | 10037 ms |
| ✓ | a subscription to unshielded transaction events by address and transaction id, should return an error message, given the address is provided in hex format | 42 ms |

### Wallet connect options

File name: `tests/integration/basic/subscriptions/wallet-connect-options.test.ts`

#### Wallet Connect Options (StartIndex)

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | opening a session with startIndex, should accept startIndex = 0 (no-op equivalent of unset options) | — |
| ↓ | opening a session with startIndex, should skip historical scan when startIndex equals the current tip | — |
| ↓ | opening a session with startIndex, should accept startIndex past the current tip (fast-forward) | — |

### Websocket keepalive

File name: `tests/integration/basic/subscriptions/websocket-keepalive.test.ts`

#### Websocket Keepalive

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | an idle socket without the client keepalive, should be closed while idle past the idle limit | — |
| ✓ | an idle socket with the client keepalive, should stay open while idle past the idle limit | 150545 ms |

### Websocket protocol negotiation

File name: `tests/integration/basic/subscriptions/websocket-protocol-negotiation.test.ts`

#### Graphql Websocket Protocol Negotiation

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a handshake offering only graphql-transport-ws+deflate, should be upgraded and answer a large response with a compressed frame | 12 ms |
| ✓ | a handshake offering only graphql-transport-ws+deflate, should understand compressed frames sent by the client | 4 ms |
| ✓ | a handshake offering only graphql-transport-ws+deflate, should stream a block subscription as compressed frames | 6 ms |
| ✓ | a handshake offering deflate next to other protocols, should select deflate for the offer ["graphql-transport-ws+deflate","graphql-transport-ws"] | 3 ms |
| ✓ | a handshake offering deflate next to other protocols, should select deflate for the offer ["graphql-transport-ws","graphql-transport-ws+deflate"] | 2 ms |
| ✓ | a handshake offering deflate next to other protocols, should select deflate for the offer ["graphql-ws","graphql-transport-ws+deflate"] | 3 ms |
| ✓ | a handshake offering deflate next to other protocols, should select deflate for the offer ["unknown","graphql-transport-ws+deflate"] | 2 ms |
| ✓ | a handshake offering only standard protocols, should speak the selected protocol, uncompressed, for the offer ["graphql-transport-ws"] | 2 ms |
| ✓ | a handshake offering only standard protocols, should speak the selected protocol, uncompressed, for the offer ["graphql-ws"] | 2 ms |
| ✓ | a handshake offering only standard protocols, should speak the selected protocol, uncompressed, for the offer ["graphql-transport-ws","graphql-ws"] | 2 ms |
| ✓ | a handshake offering only standard protocols, should speak the selected protocol, uncompressed, for the offer ["graphql-ws","graphql-transport-ws"] | 2 ms |
| ✓ | a handshake offering no known protocol, should refuse the offer [] | 1 ms |
| ✓ | a handshake offering no known protocol, should refuse the offer ["unknown"] | 0 ms |
| ✓ | a handshake offering no known protocol, should refuse the offer ["graphql-transport-ws+deflate2"] | 1 ms |
| ✓ | a handshake offering no known protocol, should refuse the offer ["graphql-transport-ws+"] | 1 ms |
| ✓ | a handshake offering no known protocol, should refuse the offer ["GRAPHQL-TRANSPORT-WS+DEFLATE"] | 1 ms |

### Zswap events subscriptions

File name: `tests/integration/basic/subscriptions/zswap-events-subscriptions.test.ts`

#### Zswap Ledger Event Subscriptions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a subscription to zswap ledger events without offset (default replay), streams events in ledger order | 521 ms |
| ✓ | subscription with explicit offset, streams events starting from the specified ID | 504 ms |
| ✓ | subscription with explicit offset, validates historical zswap events against schema | 507 ms |
| ✓ | subscription error handling, should return an error for unknown field | 504 ms |
| ✓ | subscription error handling, rejects negative offset ID with an error | 503 ms |

## E2e results

### Contract actions partial success

File name: `tests/e2e/contract-actions-partial-success.test.ts`

#### Contract Actions In A Guaranteed/fallible Segment Split

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed, the fixture produces a call with a guaranteed transcript | 1 ms |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed, the fixture produces a partially successful transaction | 0 ms |
| ✓ | a Call whose guaranteed transcript applied but whose fallible segment failed, is still reported by the indexer | 1 ms |
| ✓ | a Call where neither execution phase applied, the fixture produces a call without a guaranteed transcript | 0 ms |
| ✓ | a Call where neither execution phase applied, the fixture still produces a partially successful transaction | 0 ms |
| ✓ | a Call where neither execution phase applied, is not reported by the indexer | 0 ms |

### Contract actions sequential

File name: `tests/e2e/contract-actions-sequential.test.ts`

#### Contract Actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a transaction to deploy a counter smart contract, should be reported by the indexer through a transaction query by hash | 10 ms |
| ✓ | a transaction to deploy a counter smart contract, should be reported by the indexer through a block query by hash | 11 ms |
| ✓ | a transaction to deploy a counter smart contract, should be reported by the indexer through a contract action query by address | 7 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract, should stream only the call to a subscription opened without an offset before it | 5002 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract, should be reported by the indexer through a transaction query by hash | 7 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract, should be reported by the indexer through a block query by hash | 9 ms |
| ✓ | a transaction to call the store circuit on the deployed counter smart contract, should be reported by the indexer through a contract action query by address | 3 ms |
| ✓ | a transaction to update the counter smart contract, should be reported by the indexer through a transaction query by hash | 6 ms |
| ✓ | a transaction to update the counter smart contract, should be reported by the indexer through a block query by hash | 13 ms |
| ✓ | a transaction to update the counter smart contract, should be reported by the indexer through a contract action query by address | 12 ms |

### Contract deploy failed segment

File name: `tests/e2e/contract-deploy-failed-segment.test.ts`

#### A Contract Deploy In A Rolled-back Fallible Segment

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the crafted transaction, should carry two deploys of the same contract | 1 ms |
| ✓ | the crafted transaction, should be included in a block the node serves | 0 ms |
| ✓ | what the node holds afterwards, should report an ordinary deploy as present | 0 ms |
| ✓ | what the node holds afterwards, should hold no contract at the rolled-back address | 0 ms |
| ✓ | what the indexer reports, should keep advancing past that block | 21064 ms |
| ✓ | what the indexer reports, should report no deploy for the rolled-back address | 19 ms |
| ↓ | what the indexer reports, should not increment indexer_uncaptured_contract_state_count | — |

### Contract shielded balance

File name: `tests/e2e/contract-shielded-balance.test.ts`

#### A Contract Whose Balance Map Holds A Shielded Token

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | the holdShielded call should declare a shielded token in its unshielded inputs | 1 ms |
| ✓ | the indexer should index the block that holds the holdShielded call | 22029 ms |
| ✓ | the indexer should keep indexing past that block | 23997 ms |
| ✓ | the holdShielded contract action should report no unshielded balance | 3 ms |
| ✓ | the later ping contract action should also report no unshielded balance | 3 ms |

### Custom unshielded token transactions

File name: `tests/e2e/custom-unshielded-token-transactions.test.ts`

#### Unshielded Custom Token Transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through a block query by hash | 1 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through a transaction query by hash | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through an unshielded transaction event for the source address | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through an unshielded transaction event for the destination address | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should have transferred 1 token from the source to the destination address | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should report the token type under test on every created and spent output | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through a progress update event for the source address | 0 ms |
| ↓ | a successful unshielded transaction transferring 1 token between two addresses, should be reported by the indexer through a progress update event for the destination address | 0 ms |

### Night transactions

File name: `tests/e2e/night-transactions.test.ts`

#### Unshielded NIGHT Transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through a block query by hash | 11 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through a transaction query by hash | 6 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through an unshielded transaction event for the source address | 0 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through an unshielded transaction event for the destination address | 1 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should have transferred 1 STAR from the source to the destination address | 8 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should report the token type under test on every created and spent output | 9 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through a progress update event for the source address | 10003 ms |
| ✓ | a successful unshielded transaction transferring 1 STAR between two addresses, should be reported by the indexer through a progress update event for the destination address | 0 ms |
| ✓ | the genesis block of a chain minted with NIGHT alone, should report the all-zeros NIGHT token type on its outputs | 0 ms |
| ✓ | the dust activity of a confirmed NIGHT transaction, should increase the dust commitment Merkle tree end index | 8 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions, should emit UnshieldedTransaction only for the target wallet (A > B1) | 21605 ms |
| ✓ | a confirmed unshielded transfer streamed to address subscriptions, should emit UnshieldedTransaction only for the target wallet (A > B2) | 17328 ms |
| ✓ | an address with no transaction history, should emit only ProgressUpdate for empty wallet | 2543 ms |

### Segment probe contract actions

File name: `tests/e2e/segment-probe-contract-actions.test.ts`

#### Segment-split Contract Actions

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | a transaction to deploy a segment-split smart contract, should be reported by the indexer through a transaction query by hash | — |
| ↓ | a transaction to deploy a segment-split smart contract, should be reported by the indexer through a block query by hash | — |
| ↓ | a transaction to deploy a segment-split smart contract, should be reported by the indexer through a contract action query by address | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract, should be reported by the indexer through a transaction query by hash | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract, should be reported by the indexer through a block query by hash | — |
| ↓ | a transaction to call the burnWithGuaranteed circuit on the deployed segment-split smart contract, should be reported by the indexer through a contract action query by address | — |

### Shielded transactions

File name: `tests/e2e/shielded-transactions.test.ts`

#### Shielded Transactions

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets, should be reported by the indexer through a block query by hash | 13 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets, should be reported by the indexer through a transaction query by hash | 12 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets, should stream Zswap events followed by DustSpendProcessed after a shielded transaction | 515 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets, should increase the zswap Merkle tree end index | 8 ms |
| ✓ | a successful shielded transaction transferring 1 Shielded Token between two wallets, should increase the dust commitment Merkle tree end index | 7 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key, should stream the transaction to the source viewing key with a matching hash | 2457 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key, should stream the transaction to the destination viewing key with a matching hash | 578 ms |
| ✓ | a confirmed shielded transfer streamed to wallet sessions by viewing key, should not stream the transaction to an unrelated viewing key | 20549 ms |

### Subscription polling

File name: `tests/e2e/subscription-polling.test.ts`

#### Subscription Polling

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | an unshielded transactions subscription for a never-used address, should emit progress immediately and back off while the address is idle | 103907 ms |
| ✓ | an unshielded transactions subscription for a never-used address, should reset the polling interval when the address receives a transaction | 143428 ms |
| ✓ | the keep-alive heartbeat of a shielded transactions subscription, should refresh wallet activity once at subscription start and then throttle | 92259 ms |
| ↓ | the keep-alive heartbeat of a shielded transactions subscription, should keep a subscribed wallet active beyond the wallet-indexer inactivity TTL | — |
| ✓ | a shielded transactions subscription on an idle wallet, should emit progress immediately and keep emitting while idle | 24575 ms |

### Unshielded balance e2e

File name: `tests/e2e/unshielded-balance-e2e.test.ts`

#### Unshielded Balance Indexing (Deploy + Mint + Verify) [#1253 Scaffold]

| Status | Name | Duration |
| :---: | --- | ---: |
| ↓ | reports the contract remainder after mint-to-self then partial send | — |

### Dust balance

File name: `tests/e2e/toolkit/dust-balance.test.ts`

#### Dust Balance Query Using Toolkit

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a dust balance query with a valid wallet seed, should respond with a dust balance according to the requested schema | 584 ms |

### Key material

File name: `tests/e2e/toolkit/key-material.test.ts`

#### Key Material Derivation Validation

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | a midnight shielded address, should show with the expected prefix for the current network ID | 32 ms |
| ✓ | a midnight shielded address, should show with the expected prefix for all network IDs | 207 ms |
| ✓ | a midnight unshielded address, should show with the expected prefix for the current network ID | 29 ms |
| ✓ | a midnight unshielded address, should show with the expected prefix for all network IDs | 201 ms |
| ✓ | a midnight viewing key, should show with the expected prefix for the current network ID | 27 ms |
| ✓ | a midnight viewing key, should show with the expected prefix for all network IDs | 199 ms |

### Show wallet queries

File name: `tests/e2e/toolkit/show-wallet-queries.test.ts`

#### Show Wallet Queries Using Toolkit

| Status | Name | Duration |
| :---: | --- | ---: |
| ✓ | private wallet state query using toolkit, should respond with a private wallet state according to the requested schema | 588 ms |
| ✓ | public wallet state query using toolkit, should respond with a public wallet state according to the requested schema | 800 ms |
