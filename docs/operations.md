# Operating the indexer

The indexer is a single process, `midnight-indexer`. It runs the chain-indexer, the wallet-indexer,
the SPO indexer and the GraphQL API side by side and keeps everything in two SQLite files. This
guide covers what an operator has to get right: the files and their volume, backup and restore,
signals and exit codes, ports, and running without Docker.

The node it indexes must be an archive node (`--state-pruning archive`): the chain-indexer reads
past blocks' state through RPC methods only an archive node serves, and without them the indexer
fails its startup check and exits `1`.

The indexer is a reference implementation. It is not hardened, public-facing infrastructure: put
it behind your own gateway (TLS, rate limits, authentication where needed) before exposing it.

## The two database files are one unit

| File                | Config key                                        | Holds                                       |
| ------------------- | ------------------------------------------------- | ------------------------------------------- |
| `indexer.sqlite`    | `infra.storage.cnn_url` (`APP__INFRA__STORAGE__CNN_URL`)     | blocks, transactions, wallets, sessions     |
| `ledger-db.sqlite`  | `infra.ledger_db.cnn_url` (`APP__INFRA__LEDGER_DB__CNN_URL`) | the ledger state arena (Merkle trees, contract states) |

The indexer DB stores keys into the ledger DB, so the two files only make sense together: never
back up, restore, move or delete one without the other. In the image both live in `/data`
(`/data/indexer.sqlite`, `/data/ledger-db.sqlite`); mount one volume there.

Each file has WAL companions, `-wal` and `-shm`, next to it while the indexer runs. They are part of
the database: copy or delete them together with their file, never on their own.

Both files are created if they do not exist. A mistyped path therefore does not fail: the indexer
starts a fresh index from genesis at the new path.

## Volumes

Use **block storage**: a local disk, or a cloud block volume (EBS, Persistent Disk, Azure Disk) or
a Kubernetes `ReadWriteOnce` volume backed by one.

Do **not** use a network filesystem — NFS, EFS, CephFS, Azure Files or similar. SQLite in WAL mode
coordinates its readers and its writer through the memory-mapped `-shm` file, which needs shared
memory on one host; network filesystems do not provide that, and locking over them is unreliable.
The result is corruption, not an error.

Only one indexer process may use a volume at a time.

## Backup

**Primary: an atomic volume snapshot.** Snapshot the whole volume holding both files in one
operation (an EBS or Persistent Disk snapshot, an LVM or ZFS snapshot). An atomic snapshot captures
both files and their WAL at the same instant, which SQLite treats like a power loss: on start it
recovers to the last committed transaction. The indexer can keep running while you take it.

**Fallback: an ordered pair of copies**, where an atomic snapshot is not available:

1. Copy the indexer DB first: `sqlite3 /data/indexer.sqlite "VACUUM INTO '/backup/indexer.sqlite'"`.
2. Then the ledger DB: `sqlite3 /data/ledger-db.sqlite "VACUUM INTO '/backup/ledger-db.sqlite'"`.

The order matters. The ledger DB keeps the states of the newest `ledger_state_retention` blocks
(default 1000) and garbage-collects older ones; the indexer DB copy references the state of the
block it was taken at. Copying the ledger DB second, and finishing it within
`ledger_state_retention` blocks of the first copy, guarantees that state is still in it. `VACUUM
INTO` takes a consistent read snapshot, so both copies can be made while the indexer runs.

Budget space for a live copy. The destination needs about the size of the database. And while a
copy runs, its read snapshot keeps SQLite from checkpointing the WAL past it, so the database's
`-wal` file grows by everything indexed meanwhile. The file keeps that size afterwards: SQLite
reuses it rather than truncating it.

**Protect backups like the live volume.** A copy holds the wallet session IDs, and a session ID
grants access to its wallet's shielded transactions for as long as the session is active. It also
holds the wallets' viewing keys, encrypted with `APP__INFRA__SECRET`. Restrict who can read the
backups. Keep the secret too, since a restore needs it, but store it apart from the copies.

## Restore

1. Stop the indexer.
2. Put back **both** databases:
   - From a volume snapshot, restore the whole volume as it was taken, its `-wal` and `-shm` files
     included. The `-wal` files hold committed transactions not yet checkpointed into the database
     files; deleting them loses those transactions, and can leave the indexer DB referencing
     ledger state that its ledger DB no longer has.
   - From a pair of `VACUUM INTO` copies, replace both files with the copies and delete any `-wal`
     and `-shm` files left next to them. Those belong to the replaced databases, and SQLite would
     apply them to the copies.
3. Run the restored databases with the `APP__INFRA__SECRET` they were written with, also on a
   replacement host. The wallets' viewing keys are stored encrypted with it: under another secret
   they cannot be decrypted, and reconnecting a wallet keeps its stored key rather than replacing
   it.
4. Start the indexer. It continues indexing from the block the backup was taken at.

## Signals and exit codes

| Event                                                     | Exit code |
| --------------------------------------------------------- | --------- |
| `SIGTERM`: graceful shutdown                              | `0`       |
| The chain-indexer fails, or any component panics          | `1`       |
| Invalid configuration, or a startup check fails           | `1`       |

On `SIGTERM` every component finishes on its own; the API waits for open connections to close. What
is still running 60 seconds after the signal — in practice an API with open WebSocket
subscriptions — is aborted, and the process exits `0`. Give the indexer at least 65 seconds
between `SIGTERM` and `SIGKILL` (Docker's `stop_grace_period`, Kubernetes'
`terminationGracePeriodSeconds`).

The chain-indexer is the only component whose failure ends the process. The API, the
wallet-indexer and the SPO indexer are restarted on error, after a backoff starting at 1 second and
doubling up to 60 seconds; each restart is logged at ERROR and counted in the
`component_restarts_total{component}` metric. A panic is never recovered from: it exits `1`, so
let your supervisor (Docker's restart policy, Kubernetes, `systemd`) restart the process.

## Ports and health

| Port   | Serves                                       | When                                       |
| ------ | -------------------------------------------- | ------------------------------------------ |
| `8088` | GraphQL API (`/api/v4/graphql`, `/api/v4/graphql/ws`), `/live`, `/ready` | always (`infra.api.port`)                  |
| `9000` | Prometheus metrics                           | only with `telemetry.metrics.enabled: true` |

The metrics listener binds `0.0.0.0` by default (`telemetry.metrics.address`); restrict it if the
host is reachable from outside.

`/live` returns 200 while the process serves HTTP. `/ready` returns 200 once the indexer has caught
up with the node and 503 before; it gates nothing inside the indexer, which serves queries
throughout.

## Running the bare binary

The image is the supported way to run the indexer, but the binary runs on its own:

```bash
cargo build --release -p midnight-indexer
CONFIG_FILE=midnight-indexer/config.yaml \
APP__INFRA__SECRET_FILE=/etc/midnight-indexer/secret \
APP__INFRA__NODE__URL=ws://localhost:9944 \
APP__INFRA__SPO_NODE__BLOCKFROST_ID=... \
APP__INFRA__STORAGE__CNN_URL=/var/lib/midnight-indexer/indexer.sqlite \
APP__INFRA__LEDGER_DB__CNN_URL=/var/lib/midnight-indexer/ledger-db.sqlite \
  target/release/midnight-indexer
```

Every config key can be overridden by an `APP__`-prefixed environment variable, with `__` between
levels. `APP__X_FILE=/path` reads the value of `APP__X` from a file; use it for the secret rather
than putting it into the environment.

A `systemd` unit:

```ini
[Unit]
Description=Midnight indexer
After=network-online.target
Wants=network-online.target

[Service]
User=midnight-indexer
Environment=CONFIG_FILE=/etc/midnight-indexer/config.yaml
Environment=APP__INFRA__SECRET_FILE=/etc/midnight-indexer/secret
Environment=APP__INFRA__STORAGE__CNN_URL=/var/lib/midnight-indexer/indexer.sqlite
Environment=APP__INFRA__LEDGER_DB__CNN_URL=/var/lib/midnight-indexer/ledger-db.sqlite
ExecStart=/usr/local/bin/midnight-indexer
Restart=on-failure
RestartSec=5
TimeoutStopSec=65
KillSignal=SIGTERM

[Install]
WantedBy=multi-user.target
```

`Restart=on-failure` restarts the process after exit code `1` but not after a graceful `SIGTERM`.
`TimeoutStopSec=65` covers the 60-second shutdown grace before systemd sends `SIGKILL`.

## Logs

Logs are JSON lines on stdout, one object per record, with `timestamp`, `level`, `target`, `file`,
`line`, `message` and the record's fields under `kvs`; `LOG_FORMAT=text` writes readable lines
instead. `RUST_LOG` sets the levels, e.g. `RUST_LOG=wallet_indexer=debug,info`.

`RUST_LOG` matches a record's target, the module that logged it, whose crate names the component:

| Target prefix      | Component                                                                                                |
| ------------------ | -------------------------------------------------------------------------------------------------------- |
| `chain_indexer`    | chain-indexer                                                                                            |
| `wallet_indexer`   | wallet-indexer                                                                                           |
| `spo_indexer`      | SPO indexer                                                                                              |
| `indexer_api`      | GraphQL API                                                                                              |
| `midnight_indexer` | startup, the supervisor and shutdown                                                                     |
| `indexer_common`   | code shared by the components, such as the databases; logged with the running component's crate prefixed |

In the output, code a component runs from another crate, shared code or a dependency, has the
component's crate prefixed to its target: `chain_indexer::indexer_common::infra::pool::sqlite` is
the SQLite pool, run by the chain-indexer. `RUST_LOG` ignores the prefix, so
`chain_indexer::indexer_common=debug` enables nothing. Every record a component logs, and the
supervisor's records about it (restarts, exits), carry its name as `kvs.component`. To see the
pool's debug records, set `indexer_common=debug`, which enables them for every component; follow
one component's with the `kvs.component` filter:

```bash
docker compose logs -f --no-log-prefix indexer | jq -c 'select(.kvs.component == "wallet-indexer")'
```

Startup and shutdown records carry no component, nor do sqlx's own query records, which sqlx logs
from threads of its own.

## Upgrades without downtime

For a release that needs a reindex (see [Reindexing from genesis](./reindexing.md)), or to
replace an instance without downtime, run a **second complete instance** — its own process and its
own volume — let it sync from genesis until `/ready` returns 200, then switch traffic to it and stop
the old one.

Wallet sessions are instance-affine: a session ID lives in the database of the instance that issued
it. After the switch, clients reconnect their wallets (`connect`) against the new instance.
