# Architecture

How the pieces fit together and talk. For *what each component is* see the
[top-level README](../README.md#components) and the per-component READMEs; this is the data flow
and the parts that aren't obvious from the component list.

## Data flow

```
node ──archive JSON-RPC──▶ chain-indexer ──writes──▶ DB ◀─reads/writes─▶ indexer-api ──GraphQL──▶ clients / wallets
                              │                    ▲
                              └──event (IDs)──▶ channels ──▶ wallet-indexer ──writes relevant txs──┘
```

All four components run in the one `midnight-indexer` process; "DB" is its two SQLite files, the
indexer DB and the ledger DB, and "channels" are in-process broadcast channels.

- **chain-indexer** is the **single writer**. It sources finalized blocks from the node through
  the new JSON-RPC spec (see [Block sourcing](#block-sourcing)), applies each block to its **own**
  `LedgerState` - recomputing and
  [guarding the merkle roots](./testing.md) - and writes blocks, transactions and ledger state to
  the DB. Only one process may use a given pair of database files. It publishes small indexing
  events (`BlockIndexed`, `UnshieldedUtxoIndexed`).
- **wallet-indexer** does the per-wallet work **asynchronously in the background** - the
  least-obvious component. It subscribes to `BlockIndexed` (the new-data signal) and polls the
  active wallet set (`active_wallet_ids`), trial-decrypts each new transaction against each active
  wallet's viewing key, materialises the relevant transactions into the DB, and emits
  `WalletIndexed`.
- **indexer-api** serves GraphQL queries and subscriptions (reads) **and owns the wallet-lifecycle
  writes** - it is read-heavy, not read-only. `connect` upserts the wallet into the `wallets` table
  (the encrypted viewing key, a fresh `session_id`, and the scan start index) and returns the
  session ID; `disconnect` nulls the session; and the shielded subscription periodically writes a
  `keep_wallet_active` heartbeat. A newly connected wallet is picked up by wallet-indexer **polling
  the active wallet set**, not via a connect event; subscriptions then stream that wallet's
  relevant transactions.
- **spo-indexer** indexes stake-pool data via Blockfrost.

## Block sourcing

chain-indexer gets its blocks from a pipeline that runs ahead of indexing:

```
Finalized ─▶ Chunk ─▶ Resolve ─▶ Source ─▶ Verify ─▶ Emit ─▶ Decode (CPU pool) ─▶ indexing
```

- **Finalized** follows the node's finalized blocks with one `chainHead_v1_follow` subscription.
- **Chunk** splits the heights still to index into chunks of up to `source_chunk_size` blocks;
  **Resolve** maps their heights to hashes with `archive_v1_hashByHeight`. Each request also asks
  for the node's finalized height, and a height the node has not finalized, or with no block or
  several, is retried.
- **Source** fetches each block's header, body and storage (events, `StateKey`, the D-Parameter,
  authority-set and terms-and-conditions hashes) with batched `archive_v1_*` calls, up to
  `source_chunks_ahead` chunks at once, and checks that each header hashes to its block's hash.
  Values that rarely change (authority sets, terms and conditions, runtime metadata) are fetched
  only where their storage hash or the runtime changes.
- **Verify** checks that every block links to its parent, and that a chunk ending at the finalized
  height ends with the finalized block. A chunk's last block is held back until the next chunk
  links to it, unless it is the finalized block. A chunk that does not link is retried.
- **Emit** hands verified chunks on in height order; **Decode** turns them into blocks on a
  dedicated pool of `decode_cpu_threads` threads, chunks in parallel, blocks in order. It hashes
  each transaction from its bytes, and deserializes each regular transaction in the decoding
  thread's own in-memory storage for its identifiers and contract actions, so indexing only applies
  transactions to the ledger state.
- Indexing then applies blocks one at a time.

A node outage does not end the indexer: lost connections are replaced, retrying until the node is
reachable again, and sourcing resumes after the last block emitted. After every
`reconnect_max_attempts` failed tries the node counts as unreachable and an error is logged;
`indexer_node_connected` and `indexer_node_unreachable_seconds` show the outage.

The node must run with **`--state-pruning archive`**: the `archive_v1_*` methods exist only on
archive nodes, and chain-indexer refuses to start without them, naming the missing methods. All
calls go over one WebSocket connection, batched up to `rpc_batch_size` calls with up to
`rpc_batches_in_flight` batches in flight.

**Memory** is bounded in blocks: at most `source_chunks_ahead` chunks being sourced, as many
waiting for decode, the one the sourcing holds while waiting to hand it on, the chunks decoding
at once (two when `source_chunk_size` is at least the number of decode threads) and the one chunk
being indexed, each of at most `source_chunk_size` blocks, plus one block held back until the
next chunk confirms it: (8 + 8 + 1 + 2 + 1) × 64 + 1 ≈ 1,300 blocks with the defaults.

How fast blocks can be sourced depends mostly on the node. `just source-throughput <url>` measures
the pipeline alone against a node, with per-interval rates and per-block sizes.

## The channels carry signals, not data

The channels carry **small event messages - IDs only** (block ID, transaction ID, wallet); the
data itself stays in the DB, so they stay light regardless of chain size. The ledger state lives
in the ledger DB.

The messaging seam is `indexer-common`'s `pub_sub` (in-memory broadcast channels); the SQL
migrations also live in `indexer-common/migrations`.

## One process, supervised

`midnight-indexer` runs the four components in one Tokio runtime under a supervisor
(`midnight-indexer/src/supervisor.rs`):

- **chain-indexer** is fatal: an error ends the process with exit code 1.
- **indexer-api**, **wallet-indexer** and **spo-indexer** are restarted on error, with backoff
  from 1 s doubling to 60 s, each restart logged and counted in `component_restarts_total`. They
  share no in-memory state with indexing beyond pools and caches, so a restart is safe.
- A **panic** in any component exits 1: an unwind does not reset storage-core's in-memory state,
  so continuing could run on a bad state.
- **SIGTERM** shuts every component down gracefully and exits 0; what still runs 60 s later is
  aborted.

The API reads through `query_only` pools of its own and a read-only ledger storage, so its queries
cannot write, nor hold the connections the indexers write through. See
[Operating the indexer](./operations.md) for what this means for deployment.

## What the chain-indexer follows: the outcome on chain

The chain-indexer does not decide what happened in a block; the runtime does, and records it in
the block's events. The chain-indexer reads the block body and `System.Events` together
(`transactions` in `chain-indexer/src/infra/subxt_node/runtimes.rs`, over each runtime's calls
and events) and applies only what was applied on chain.

**Inclusion rule.** Every call in the body is matched by pallet and call, exhaustively (a runtime
that adds a pallet or a call does not compile until it is handled). Two calls carry
transactions; every other call is ignored whatever its outcome:

| Call | What the indexer does |
|---|---|
| `Midnight::send_mn_transaction` | A regular transaction. Applied if it was applied on chain, recorded as `FAILURE` (zero fees, no effects, ledger state untouched) if it failed at dispatch |
| `MidnightSystem::send_mn_system_transaction` (top level) | Never a transaction after genesis: it is `Root`-only, so in an executed block it can only have failed, and is ignored like any other failed call. One that applied would be taken from its `SystemTransactionApplied` event |

**Outcomes come from events that only the extrinsic's own dispatch emits**, under its phase
`ApplyExtrinsic(i)`: `Midnight::TxApplied` (applied), `Midnight::TxPartialSuccess` (partially
applied) and `System::ExtrinsicFailed` (failed, for example `CallFiltered` in safe mode). Each
`Midnight` extrinsic gets exactly one. The hash in the `TxApplied` and `TxPartialSuccess` events,
and the result the indexer's own ledger computes, must agree with the outcome on chain. A
disagreement, a missing or repeated outcome, or an outcome for an extrinsic that is not a
`Midnight` call is a *divergence* and is logged at error level, naming the block.

FRAME ends every extrinsic's dispatch with `System::ExtrinsicSuccess` or `System::ExtrinsicFailed`.
A `Midnight` extrinsic that ends with `ExtrinsicSuccess` but emitted neither `TxApplied` nor
`TxPartialSuccess` is a divergence too; it is still indexed as applied, so that it is not dropped.

**System transactions** are built by the runtime inside other extrinsics, so no extrinsic carries
their bytes. The indexer takes them from `MidnightSystem::SystemTransactionApplied`, which is
emitted only on success and carries the exact bytes applied.

### Block execution model

How a block is executed, and the phase stamped on the events of each step:

| Step | Runs | Phase of its events | System transactions |
|---|---|---|---|
| 1 Initialize | `on_runtime_upgrade`, `on_initialize` | `Initialization` | none today |
| 2 Inherents | extrinsics `0 … k-1` (timestamp, cNight `process_tokens`, bridge `handle_transfers`, …) | `ApplyExtrinsic(i)` | cNight, bridge |
| 3 Post-inherents | post-inherents hook, then one multi-block-migration step or `on_poll` | `ApplyExtrinsic(k)`: FRAME has no phase for this step and stamps the *next* index, which may not exist | cNight migration step |
| 4 Extrinsics | user and signed extrinsics `k … n-1` | `ApplyExtrinsic(i)` | governance, inside `FederatedAuthority::motion_close` |
| 5 Finalize | `on_idle`, `on_finalize` | `Finalization` | none today |

The genesis block is not executed: it has no events, and its extrinsics only record how the genesis
state was built. At height 0 every `Midnight` and `MidnightSystem` extrinsic in the body is taken
as applied, in body order, with the hash the ledger computes: SHA-256 over the transaction's tagged
serialization, which is the bytes on chain. The genesis cNight registrations are read from
storage; they are part of the genesis state, so they are recorded under `Initialization`, with
their position in the storage read, which is ordered by hashed key.

**Attribution.**

- Every item carries the phase the chain records it under, as the indexer's own `Phase`, declared
  in execution order. A regular transaction is `ApplyExtrinsic(i)` with its body index; a system
  transaction, a registration or a bridge event takes the phase of its event, including the
  step-3 `k` and `Initialization`/`Finalization`. Registrations and bridge events also carry
  their index in `System.Events`.
- The events are in execution order, so the block's transactions are applied, stored and inserted
  in that order. A governance system transaction therefore stays among the user transactions it
  ran between, instead of being moved to the front.
- A phase says *where* on chain something happened, not always *who* caused it: step 3's events
  carry the next extrinsic's index. Phases are therefore never validated against the body, and an
  outcome is only ever taken from the dispatch-only events above, so the phase of a post-inherents
  event never changes the outcome of the extrinsic that shares its index.
- Phase is not persisted. A bridge event's index in `System.Events` is stored
  (`protocol_bridge_events.event_index`), and so is each transaction's index in the block, in
  execution order (`transactions.transaction_index`); registrations keep only their order.

## Identifiers

The identifiers of chain data are derived from the chain, never assigned by the database. The rule:
an id the API exposes is chain-derived, and an identifier another row references is computed
before the first insert; only leaf tables that nothing references (unshielded UTXOs, nullifiers,
`transaction_identifiers`, indexed contract event fields, contract balances, DUST generations,
cNight registrations, bridge claims, system parameters) keep database-assigned rowids.

| Kind | Identifier | Index stored with the item |
|---|---|---|
| Block | its height | |
| Transaction | count of the chain's transactions before it | `transaction_index`, in the block |
| Contract action | count of the contract actions of those transactions, applied or not | |
| Ledger event | count of the ledger events those transactions emitted, of every variant | `event_index`, in the transaction's event vector |
| Bridge event | count of the Substrate events in `System.Events` before it | `event_index`, in the block |

Identifiers count from zero. Each block row stores, per kind, the running total through that block
(`transaction_total`, `contract_action_total`, `block_event_total`, `ledger_event_total`), so an
item's identifier is the previous block's total plus its index, and the indexer continues the count
at startup from the highest block. The totals count what the chain emitted, not what is stored, so
the number of items of a kind in a range of blocks is the difference of two totals, without
counting rows. `id::assign` in `chain-indexer/src/domain/id.rs` assigns a block's identifiers in
memory before anything is written, so `save_block` writes each table with multi-row statements and
reads nothing back.

What counts as a transaction is the inclusion rule above: a `send_mn_transaction` extrinsic, applied
or failed, or a `MidnightSystem::SystemTransactionApplied` event, and at genesis every `Midnight` and
`MidnightSystem` extrinsic in the body. Other calls are not transactions,
including the `Root`-only `Midnight` configuration calls (`set_tx_size_weight`,
`set_max_transaction_nodes`), which emit no event; to index them, give them a table of their own.
Storing anything else in `transactions`, or a new kind of ledger transaction that carries contract
actions or ledger events, renumbers every later identifier of those kinds, needs a reindex, and
needs `id::VERSION` in `indexer-common` bumped so clients served it by `network` discard
identifiers they stored.

**Gaps.** Identifiers and indices count what the chain emitted, not what is stored, so they have
gaps:

- ledger event variants the indexer does not store (`ContractDeploy`, and `ContractLog` on ledger
  8);
- Substrate events that are not indexed (every event that is not a bridge event);
- contract actions that did not apply (segments that failed, transactions that failed at
  dispatch);
- items a filtered query or stream does not match.

Gaps carry no meaning: nothing may assume identifiers are contiguous, only ordered. Because
identifiers count what was emitted, storing more of the chain later fills gaps rather than
renumbering, and completeness is checked by recomputing from the chain, not by looking for holes.
Transaction identifiers have no gaps today, which the wallet-indexer relies on.

The ids the API has always exposed, and those it accepts, are identifier + 1 (`LegacyId` in
`indexer-api`), so they stay one-based and `0` still means "from the start". Block and transaction
ids keep their values, as neither has gaps. Contract action, ledger event and bridge event ids
change with the gaps above, so an id or cursor stored before the reindex names another item after
it; clients tell the numberings apart by `network { identifierVersion }`. Inside the indexer,
identifiers are used as they are, with "none" as `NULL` (`None`), never `0`: the wallet-indexer's
cursors are nullable identifiers. Code that pages with `>` from `0`, or takes `0` for "none", would
skip the first item of a kind; page inclusively from an identifier instead.

## See also

- [Testing & node consistency](./testing.md) - the runtime root-match guard.
- Per-component detail: [chain-indexer](../chain-indexer/README.md),
  [wallet-indexer](../wallet-indexer/README.md), [indexer-api](../indexer-api/README.md).
