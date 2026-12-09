# Testing & Node Consistency

How the indexer is kept consistent with the node, and what the test layers cover.

## The guarantee is a runtime guard, not a test

The hard guarantee lives in the chain-indexer, not in a suite. For every block the
chain-indexer applies the node's transactions to its **own** `LedgerState`, recomputes the
merkle roots, and **`bail!`s (halts indexing) on any mismatch** rather than persisting a
divergent state - `index_block` in `chain-indexer/src/application.rs`:

- **Full ledger state - every block.** The node stores the tagged arena key of its end-of-block
  ledger as `pallet_midnight::StateKey` in Substrate storage. Block sourcing reads it with every
  block's storage, and the chain-indexer compares it to `ledger_state.state_key()`, the same key computed over its own
  state (`indexer-common/src/domain/ledger/state_key.rs` mirrors the node's ledger wrapper);
  mismatch → `bail!` with "ledger state root mismatch". At genesis the state key additionally
  disambiguates a pre- vs post-block-0 genesis.

Reading `StateKey` from Substrate storage rather than asking the node to load its ledger state
means the guard also works against a node that prunes historical ledger states.

So the model is **fail loud, don't drift**: if the indexer ever computes a root the node
disagrees with, it stops. There is no after-the-fact `assert!(indexer_root == node_root)`
anywhere - the guard is the source of truth.

Per-block **dust roots** are computed, stored and served but not cross-checked against the node
(there is no node dust-root RPC); they are covered transitively by the deterministic re-apply
that the state key match guards each block.

### Rolling out the per-block `StateKey` guard

Older images compared the full ledger state only at genesis and checked later blocks on the zswap
root alone. With the `StateKey` guard, any divergence outside zswap that those images let pass now
halts chain-indexer with "ledger state root mismatch" at the first affected block, and stays halted
across restarts. This applies both to a fresh sync of a live network and to an existing database
resumed after the upgrade: blocks indexed before the upgrade are not re-checked, but a divergence
carried in their persisted ledger state surfaces at the first block indexed afterwards. The only
recovery is a fixed image plus a [reindex from genesis](./reindexing.md).

Before releasing an image with this guard, run the sync suite in `qa/tests/tests/sync` with
`MAX_BLOCKS=0` against that image for each live network, and mention the stricter check in the
deployment notes. With `MAX_BLOCKS=0`, `MAX_DURATION_MS` is the only bound and defaults to
30 minutes, so raise it to cover the whole chain (a multi-day run on a deployed network, see the
suite's [runtime expectations](../qa/tests/tests/sync/README.md#runtime-expectations)).

## How CI exercises the guard

`indexer-tests/tests/native_e2e.rs` (run by `just test`, on every PR via `ci.yaml`):

- Starts a **real Midnight Node container** (version = last line of
  `NODE_VERSIONS`, currently `3.0.0-alpha.1`) whose chain DB is **pre-seeded from fixed data in
  `.node/<version>/`** (bind-mounted, `CFG_PRESET=dev`) so it replays a known, deterministic
  chain, and runs the **actual** `midnight-indexer` binary on SQLite files in a tempdir. It
  SIGTERMs and restarts the indexer once to exercise resuming from its databases.
- `indexer-tests/src/e2e.rs` then runs the assertions. It **collects the blocks subscription
  (heights 0..=45) as the source of truth**, validating structural invariants as it goes: heights
  increment by one, parent-hash linkage, transactions reference their block and share its protocol
  version, segment results match the transaction status, fees parse, a contract call shares its
  deploy's address, unshielded balances have a valid token type + amount, and zswap/dust ledger
  events are present. It then asserts **every query and every other subscription returns
  byte-identical JSON to that collected data** (`to_json_value()` equality, across all offsets plus
  the unknown/error cases). It also round-trips a wallet through **connect → wallet-indexer → the
  shielded-transactions subscription** (expecting the two relevant test-wallet txs with no index
  gaps), and exercises the input guards (invalid viewing key, unknown/short session id, invalid
  index ranges, nullifier-prefix validation).
- There is **no explicit node-root assertion** - but if the indexer's roots disagreed with the
  real node container the chain-indexer would `bail!`, `/ready` would never reach 200, and the
  e2e would fail. That is how the guard is covered in CI.

`indexer-tests/src/main.rs` (the `e2e` bin) can point the same suite at a **deployed** indexer
(`--host/--port/--network-id`), but no workflow wires it up - it is a manual tool.

### CI overrides

#### Node image

Set the `NODE_IMAGE` GitHub Actions repository variable to the image repository without a tag.
The default is `ghcr.io/midnightntwrk/midnight-node`. QA and the Rust end-to-end job append 
`-toolkit` to select the toolkit image. CI falls back to the public repository with the same 
requested tags when the override is missing a node or toolkit image. The Rust hardfork test uses 
its own pinned historical images. For deployed QA, use `node_toolkit_tag` to override `latest-main`.

For a private GHCR override, add the token as the `NODE_IMAGE_TOKEN` GitHub Actions repository
secret and set the `NODE_IMAGE_USERNAME` repository variable to the account that owns it.
The token needs read access to the node and toolkit images. If you use the workflow token,
grant the CI repository read access under **Manage Actions access** in GHCR.

#### Runner overrides

Set these GitHub Actions repository variables to runner labels available to the repository.

| Variable | Jobs |
| --- | --- |
| `IMAGE_BUILD_RUNNER_AMD64` | amd64 image builds |
| `IMAGE_BUILD_RUNNER_ARM64` | arm64 image builds |
| `TEST_RUNNER` | native tests (`ci.yaml`) |

#### Private Cargo dependencies

Private CI uses the `NODE_GIT_TOKEN` GitHub Actions secret by default for
`cargo fetch --locked`, including inside image builds. To override the credential, set the
`FETCH_TOKEN` Actions secret. The token needs read access to the private GitHub repositories
pinned in `Cargo.lock`.

## The QA TypeScript suite (`qa/tests/`)

- **smoke** - `/ready`, schema introspection, schema-change / deprecation detection.
- **integration** - GraphQL correctness via zod schemas + internal consistency.
- **e2e** (`tests/e2e/`) - the closest to node-matching: submits real shielded / unshielded txs
  and a contract deploy/call through the **Midnight Node Toolkit**, then asserts the indexer
  reports them over GraphQL (source of truth = what the toolkit pushed to the node). Env config
  in `qa/tests/environment/model.ts`.

## Against deployed environments

- CI runs against an **ephemeral fresh node**, never a deployed env.
- No workflow in this repository targets a deployed environment; a run against one
  supplies `INDEXER_HOST` and `NODE_HOST` (see `qa/tests/README.md`).

Devnet and qanet are private environments unreachable from public GitHub-hosted
runners. Their test execution is maintained in `shieldedtech/shielded-gitops`
using private Kubernetes ARC runners and prebuilt test images:

- [Private integration tests](https://github.com/shieldedtech/shielded-gitops/blob/main/.github/workflows/private-indexer-integration.yml)
- [Private subscription tests](https://github.com/shieldedtech/shielded-gitops/blob/main/.github/workflows/private-indexer-subscriptions.yml)

The test harness remains reusable with explicit hosts. Removing public-repository
workflows does not establish replacement acceptance; GitOps validation and
schedule activation are tracked separately.

## See also

- [Creating a release](./releasing.md)
