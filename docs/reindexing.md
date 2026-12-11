# Reindexing from genesis

Some changes cannot be migrated: the data a new version needs was never stored,
and no SQL migration can invent it. The indexer then has to be reindexed from
genesis, which means **wiping both stores together** and letting chain-indexer
rebuild them from the node.

> [!CAUTION]
> **Despite living in `migrations/`, `011_contract_state_keys.sql` converts
> nothing.** It drops the contract-state blob columns and adds empty key columns.
> Your existing contract states are not carried forward and cannot be recovered
> afterwards, by any version. Do not read "migration" here as "upgrade in place".

The schema changes below require a genesis reindex. Other fixes can require
historical replay depending on the data already indexed; see
[SPO identity fixes and historical data](#spo-identity-fixes-and-historical-data).

The indexer refuses to start against a database migrated by a version whose
migrations have changed since, so an accidental in-place upgrade fails safe and
leaves the database readable by the version that wrote it. The check runs on
startup, before the migrations.

## Why both stores, always together

The indexer keeps its data in two places, and they reference each other:

| Store      | File                                                  |
| ---------- | ----------------------------------------------------- |
| Indexer DB | `indexer.sqlite` (`APP__INFRA__STORAGE__CNN_URL`)     |
| Ledger DB  | `ledger-db.sqlite` (`APP__INFRA__LEDGER_DB__CNN_URL`) |

The ledger DB is a content-addressed arena of ledger nodes. Rows in the indexer
DB point into it: `blocks.ledger_state_key`, and — since contract states became
arena keys — `contract_actions.state_key` and `contract_actions.zswap_state_key`.

Wiping only one of them leaves dangling references in whichever survives, and
nothing good follows. On chain-indexer's startup path the missing ledger state is
caught and reported — `no persisted ledger state root found within the retention
window; the ledger DB cannot be resumed` — but a key whose node is gone is only
checked for loadability where the code does so explicitly; elsewhere using the
pointer **panics inside storage-core** rather than reading back empty or
returning an error. The two stores are two files, so it is easy to delete one and
keep the other. Don't.

## When a reindex is required

- **A ledger state root mismatch.** chain-indexer halts with "ledger state root
  mismatch" when its ledger state diverges from the node's `StateKey`. Since the
  per-block `StateKey` guard, this also catches divergences that older images let
  pass; see [Rolling out the per-block `StateKey`
  guard](./testing.md#rolling-out-the-per-block-statekey-guard). Once the cause is
  fixed, reindex from genesis.

- **Contract states stored as arena keys** (the release that introduces
  `011_contract_state_keys.sql`). `contract_actions.state` and
  `contract_actions.zswap_state` held a full serialized state per action, one copy
  per action even when the state had not changed — on preprod 301 GB of a 292 GB
  database, with individual states reported at around 860 KB. Both columns are
  replaced by keys into the ledger arena, which stores the same states
  deduplicated and structurally shared. Measured on stagenet, whose states run
  1.5-18 KB, 14 actions on one contract collapsed from 257,530 bytes of
  byte-identical blobs to 18,956 bytes in 15 shared nodes.

  The old blobs cannot be converted: the arena nodes they would have to point at
  were garbage collected long ago, and a migration cannot replay the chain to
  recreate them. Such a database predates the identifier change below, so it is
  refused with that change's message, before the migrations run.

- **Identifiers derived from chain state** (the release that edits
  `001_initial.sql`, `002_dust_generations_qdo_fields.sql`,
  `007_bridge_events.sql`, `008_contract_events.sql` and
  `010_dust_generation_epoch.sql` in place). Blocks are identified
  by height, and transactions, contract actions, ledger events and bridge events by
  counts of what the chain emitted, with their indices in the block or transaction
  stored alongside; see [Identifiers](./architecture.md#identifiers). Data indexed before has
  database-assigned ids and none of the new columns, so it cannot be converted.
  Block and transaction ids keep their values. Contract action, ledger event and
  bridge event ids change, as they now count what the chain emitted, gaps
  included: clients must discard such ids and cursors stored before the reindex,
  and resume from a block height. The indexer refuses to start against a database
  migrated by an earlier version, before running any migration, naming those of
  the edited migrations the database has applied:

  ```text
  refusing to start: this database was created by an indexer version whose schema
  has since changed (migrations [1, 2, 7, 8, 10]), so it must be rebuilt.
  ```

- **The network and the history of protocol versions** (the release that adds
  `014_protocol_versions.sql`). The history `network.protocolVersions` serves is
  filled as blocks are indexed, and the network is recorded on the first start of
  an empty database. A database holding blocks but no recorded network was indexed
  without either, so the indexer refuses to start against it, before any component
  runs:

  ```text
  the indexer database holds blocks up to height 1234 but no network: indexed by
  a version that recorded neither its network nor the history of protocol versions.
  ```

- **Another network.** The indexer database records the network it was indexed
  for on its first start, and the indexer refuses to start, before any component
  runs, when another network is configured:

  ```text
  the indexer database was indexed for network preview, but network mainnet is
  configured
  ```

  Either the data directory is the wrong one, or the network changed: then wipe
  both stores and reindex from genesis.

## SPO identity fixes and historical data

The SPO identity fix prevents unverified registrations from being attributed to a
pool. It also allows a node-verified registration to replace conflicting
identities that never had VALID history or a performance row. This change adds no
schema migration.

Installing the fix does not repair every previously written SPO row:

- An unsigned registration could previously overwrite a genuine pool's epoch
  status with INVALID. A stored INVALID status cannot distinguish that case from
  a legitimate UnknownStake epoch. Establish affected epochs from authoritative
  node registration data and replay them with the fixed code; do not mass-update
  INVALID rows to VALID.
- Cleanup can remove a genuine pool's earlier identity and INVALID history if it
  rotated keys while its stake was still unknown. This is the same replacement
  rule used to remove squatted identities; it does not preserve those old rows.
- The pre-existing `blocks_produced` calculation counts registrations rather than
  authored blocks. It needs a separate fix and historical-data repair plan.
  Replaying with this version alone will not correct that performance metric.

The registration-decoding fix resumes at the last committed epoch. That recovery
from an indexing halt must not be confused with repairing earlier SPO identity or
history corruption.

Preserve the original database for comparison before data repair or cutover. Until
a targeted SPO replay has been implemented and validated, use a clean secondary
reindex with the procedure below when historical correctness must be restored.
Record which historical data was repaired as part of release validation; the
preventive fix alone must not be presented as a complete historical repair.

## Marking a change that needs a reindex

A `REINDEX:` trailer at the end of a commit message marks a change that needs a
reindex to take effect on data already stored. Typically the change fixes data
that earlier versions stored incorrectly or never stored. Its value names the
affected data:

```text
fix(chain-indexer): read authors from parent state

REINDEX: session-change block authors stay wrong until reindexed
```

Editing an applied migration in place is how a schema change forces the reindex:
the indexer compares each applied migration's checksum with its own, and refuses
the database on any difference, a changed comment included. Edit an applied
migration only when a reindex is intended, and add a new migration otherwise.

The PR carries the `reindex` label. A squash merge joins the PR's commit
messages into one, so whoever merges moves the `REINDEX:` line to the end of the
squash message, where git-cliff reads trailers. The PR template's checklist
includes both. The change also adds an entry to [When a reindex
is required](#when-a-reindex-is-required).

`REINDEX:` is independent of `!` and `BREAKING CHANGE:`, which mark changes to the
API or to client-visible behaviour. A change can carry both.

git-cliff marks each such changelog entry `[**reindex**]` and lists every
`REINDEX:` value under "🚨 Reindex required" in the release's section.

When a migration, a startup repair or a correction at read time can repair the
stored data, a separate commit adds that repair with its tests. That commit
removes the entry and states that the reindex is no longer required.

## Procedure

Reindexing takes as long as indexing the chain from genesis did. Plan for a
window, and note that during a long reindex `gc_bound: "0s"` is **not** a safe
shortcut: retention-window unpersists keep producing garbage, so with gc off the
ledger DB grows without bound.

### Sync a new instance and cut over (preferred)

Run a second complete instance — its own process and its own volume — and cut over
to it once it has caught up (see [Operating the indexer](./operations.md#upgrades-without-downtime)).
Deployed environments already run two instances behind
`indexer.<env>.midnight.network`, and new versions go to the secondary first (see
`qa/tests/environment/model.ts`). The reindex happens on the secondary while the
primary keeps serving, so the downtime is zero and the rollback is "don't
promote".

1. **Start the secondary on an empty volume.** Delete both files and their SQLite
   sidecars (see the in-place procedure below), or give it a fresh volume.

   > [!WARNING]
   > Do **not** copy or restore the primary's files onto the secondary to "get a
   > head start". A copy carries the primary's schema and data, the indexer
   > refuses it, and the sync window is wasted. Empty is the point.

2. Deploy the new version to the secondary with `run_migrations: true`. It creates
   both files and begins at genesis.
3. Watch it converge: `indexer_uncaptured_contract_state_count` flat at zero, gc
   passes keeping up, and the ledger DB's node count settling rather than
   trending.
4. Verify before promoting, ideally against the primary — see
   [Verifying](#verifying).
5. Promote the secondary to primary. Wallet sessions live in each instance's
   database, so clients reconnect their wallets after the switch.

### In place (single instance only)

Only when there is no second instance to sync. This costs a full reindex of
downtime and has no rollback: once the schema is migrated, the previous version
cannot read the database either.

1. Stop the indexer, and back up both files first if the data matters (see
   [Operating the indexer](./operations.md#backup)). The backup is the only way
   back.
2. Delete **both** files, and their SQLite sidecars:

   ```bash
   rm -f /data/indexer.sqlite* /data/ledger-db.sqlite*
   ```

   The glob is not a nicety. On a freshly stopped indexer almost the whole ledger
   DB can still be in the WAL — a 4 KB `ledger-db.sqlite` next to a 2.8 MB
   `ledger-db.sqlite-wal` is normal — so deleting only the main file leaves most
   of the old database behind, not merely part of it.

3. Start the indexer. It creates both files and begins at genesis. Until it reports
   `caught_up`, `/ready` returns 503 by design.

## Verifying

- `contract_actions` has rows and none of them has both keys null:

  ```sql
  SELECT count(*) FROM contract_actions WHERE state_key IS NULL AND zswap_state_key IS NULL;
  ```

  Anything other than `0` means rows from a pre-key version survived — which the
  startup guard should already have refused.

- A `state`-selecting query returns bytes rather than the empty string:

  ```graphql
  query { contractAction(address: "<hex address>") { address state zswapState } }
  ```

- `indexer_uncaptured_contract_state_count` stays flat. It counts contract
  addresses per block for which no state could be captured; a rising rate means
  states are silently not being captured and `state` is reading back empty.

- **The strongest check, and the only one that uses real states: compare what the
  two instances serve.** While the primary still runs the old version, the same
  contract action can be read from both, and the bytes must match exactly — the
  arena round trip is supposed to be lossless, and this is where that claim meets
  production-sized states rather than test ones.

  ```bash
  Q='{"query":"query{ contractAction(address:\"<hex address>\"){ address state zswapState } }"}'
  curl -s -X POST https://indexer.<env>.midnight.network/api/v4/graphql \
      -H 'Content-Type: application/json' -d "$Q" > primary.json
  curl -s -X POST https://indexer-<colour>.<env>.midnight.network/api/v4/graphql \
      -H 'Content-Type: application/json' -d "$Q" > secondary.json
  diff primary.json secondary.json && echo "identical"
  ```

  Run it over a set of addresses, favouring contracts with many actions and large
  states. A difference is a promotion blocker: it means a state does not survive
  the round trip, which no amount of reindexing will fix.

## See also

- [Upgrading the ledger](./upgrading-ledger.md) — a ledger bump does *not*
  normally require a reindex; that guide assumes both stores survive.
- [Creating a release](./releasing.md)
