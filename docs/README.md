# Indexer Docs

Maintainer and contributor guides. For local setup see the top-level
[`README.md`](../README.md) and [`CLAUDE.md`](../CLAUDE.md).

## Architecture & testing

- [Architecture](./architecture.md) - the data flow, the in-process channels, and supervision.
- [Testing & node consistency](./testing.md) - the runtime root-match guard and the
  test layers.

## Operations

- [Operating the indexer](./operations.md) - the two database files, volumes, backup and
  restore, signals and exit codes, ports, running the bare binary.

## Releasing & version upgrades

- [Creating a release](./releasing.md) - versioning, changelog, tagging, image
  publish.
- [Ledger 8 → 9 devnet rehearsal](./hardfork-devnet-rehearsal-8to9.md) - release-gate
  procedure for validating the hard-fork crossing.
- [Upgrading the node version](./updating-node-version.md) - `NODE_VERSIONS`,
  metadata, per-runtime decode modules.
- [Upgrading the ledger](./upgrading-ledger.md) - the `v8`/`v9` coexistence and
  the node-matched pins.
- [Reindexing from genesis](./reindexing.md) - which changes require it, and
  why both stores must be wiped together.

## Other

- [Indexer API guide (v4)](./api/v4/api-documentation.md) - the indexer's
  GraphQL queries, mutations, and subscriptions.
- [Telemetry](./telemetry.md) - logging, tracing and metrics, and how to turn tracing on.
- [Memory: allocator metrics and heap profiling](./heap-profiling.md) - reading the jemalloc
  metrics and taking heap profiles.
- [actionlint guide](./actionlint-guide.md)
