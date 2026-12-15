# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

```bash
just check          # cargo check all packages
just fmt            # format with rustfmt
just fmt-check      # check formatting (CI)
just lint           # clippy with -D warnings across all packages
just lint-fix       # clippy --fix
just test           # build executables, run nextest, verify GraphQL schema
just doc            # build docs with -D warnings
just bench          # run criterion benchmarks (indexer-common, chain-indexer)
just all            # license-headers + check + fmt + lint + test + doc
```

Run a single test (use `--` to pass nextest filters):
```bash
cargo nextest run -p indexer-common <test_name>
cargo nextest run -p chain-indexer --test-threads 1
```

Run the indexer locally against a node (e.g. `docker compose up -d node`), with its databases under
`target/data`:
```bash
just run-midnight-indexer
```

Regenerate the committed GraphQL schema after API changes:
```bash
just generate-indexer-api-schema
```

## Environment Setup

Copy required secrets into `~/.midnight-indexer.envrc` or `.envrc.local` (sourced by `.envrc`):
```bash
export APP__INFRA__SECRET=...
export APP__INFRA__SPO_NODE__BLOCKFROST_ID=...   # any non-empty value unless testing SPO features
```

All commits must be GPG-signed (`commit.gpgsign = true` is enforced by `.envrc`).

## Architecture

### One Process

The `midnight-indexer` binary runs the chain-indexer, wallet-indexer, spo-indexer and indexer-api in
one Tokio runtime, under a supervisor (`midnight-indexer/src/supervisor.rs`): the chain-indexer
failing ends the process with exit 1; the other three are restarted with backoff on error; a panic
anywhere exits 1; SIGTERM shuts down gracefully with exit 0. Storage is two SQLite files, the
indexer DB and the ledger DB; components talk over in-process broadcast channels. There are no
Cargo features selecting a topology.

### Domain / Application / Infra Layers

Each crate is structured in three layers:

- **`domain/`** — Pure Rust types and traits, no I/O. Pub/sub message types, storage traits, and business logic live here.
- **`application.rs`** — Orchestrates the indexing loop using domain traits; no direct infra dependencies.
- **`infra/`** — Implementations of domain traits (e.g. `InMemPublisher`, `SqlitePool`-backed storages).

The `indexer-common` crate owns all shared domain types, DB pool abstractions, migrations, pub/sub traits, and crypto utilities used by the other crates.

### Pub/Sub Messaging

Components communicate via strongly-typed messages (`BlockIndexed`, `WalletIndexed`, `UnshieldedUtxoIndexed`) defined in `indexer-common/src/domain/pub_sub.rs`. Each message type carries a `const TOPIC: Topic`. They travel over `tokio::sync::broadcast` channels (capacity 65,536 per topic, set in `infra/pub_sub/in_mem.rs`), with background drain tasks to prevent lag errors.

### Database Migrations

SQL migrations live in `indexer-common/migrations/{sqlite,sqlite-ledger-db}/`, for the indexer DB and the ledger DB. They are embedded at compile time via `sqlx::migrate!()` macros and validated against a live DB in integration tests. Schema uses `BLOB` columns with version tagging for serialized Midnight ledger types (SCALE-encoded).

Editing an applied migration, even a comment, changes its checksum, and the indexer then refuses every existing database and requires a reindex from genesis (`docs/reindexing.md`). Add a new migration instead, unless a reindex is intended.

### GraphQL API

`indexer-api` exposes three operation types via async-graphql + axum:
- **Queries** — point-in-time reads (blocks, transactions, contract actions, wallets)
- **Mutations** — wallet session management (connect, extend, remove)
- **Subscriptions** — real-time WebSocket streams for new blocks, contract actions, and wallet events

The committed schema file `indexer-api/graphql/schema-v4.graphql` is checked by `just test` and must be updated via `just generate-indexer-api-schema` after any API change.

### Testing

- **Unit tests**: `#[tokio::test]` inline in modules
- **Integration tests**: run against SQLite files in a tempdir; live in the relevant crate's `src/` alongside the code under test
- **E2E tests**: `indexer-tests/` crate — starts the `midnight-indexer` binary as a child process against a node in a testcontainer, exercises GraphQL queries and subscriptions end-to-end

`just test` builds the `midnight-indexer` binary first, as the e2e tests run it; `nextest` runs its unit tests (the supervisor's) with the rest of the workspace.

## Coding Conventions

- **`just all`** — run after completing a meaningful chunk of work, not after every small edit.
- **Type annotations** — omit when the compiler can infer. Use turbofish (e.g. `.collect::<Vec<_>>()`) rather than annotating the binding if a hint is needed.
- **Functional style** — prefer iterator combinators (`.map()`, `.fold()`, `.collect()`, etc.) over imperative loops with mutation.
- **Multiline SQL** — always use `indoc!{ "..." }`. Never use `\` line continuations inside string literals.
