# Creating a Release

How a versioned release of the indexer is cut and published.

## Versioning

The workspace shares one [SemVer](https://semver.org/) version, set once in the
root `Cargo.toml` (`[workspace.package] version`); crates inherit it via
`version.workspace = true`.

Between releases `main` carries the next version as a pre-release, e.g.
`4.5.0-alpha.1`, so that the images built from `main` (tagged
`<cargo-version>-<short-sha>`) sort before the release they lead up to. Bump
`-alpha.N` / `-rc.N` through the usual `chore(release)` PR.

## Changelog

`CHANGELOG.md` is grown by [git-cliff](https://git-cliff.org/) from
conventional-commit messages, per `cliff.toml` (which also skips `chore(release)`,
`chore(deps*)`, and `test`). **Commit messages must be conventional** (`feat:`,
`fix:`, `chore(...):`, ...) or they are dropped.

The file is **append-only**: each release *prepends one section* for the
unreleased range rather than regenerating (early entries predate the current
`cliff.toml` and won't reproduce). The command:

```bash
git cliff --unreleased --tag vX.Y.Z --prepend CHANGELOG.md
```

Review the prepended section before committing. Its "🚨 Reindex required" list must
cover every merged PR labelled `reindex` in the range. A labelled PR missing from
the list lost its `REINDEX:` trailer in the squash merge, so add its entry by hand.
See [Reindexing from genesis](reindexing.md#marking-a-change-that-needs-a-reindex).

## Cutting a release

1. **Prepare PR**, titled `chore(release): prepare for X.Y.Z`: bump `version` in
   the root `Cargo.toml` (let `Cargo.lock` follow) and prepend the changelog
   section (above). The diff is a `version` bump plus a *pure addition* atop
   `CHANGELOG.md` - copy the last `chore(release)` PR as the template. Review,
   merge.

2. **Tag** the merge commit with an **annotated, GPG-signed** tag and push (releases are
   signed; a lightweight `git tag vX.Y.Z` is not enough):

   ```bash
   git tag -s -a vX.Y.Z -m "Release X.Y.Z"   # on the merge commit
   git verify-tag vX.Y.Z                       # confirm the signature
   git push origin vX.Y.Z
   ```

   Confirm the tag sits on the merge commit that is the remote branch tip before pushing.

3. **Images publish automatically.** A `v*` tag triggers
   `.github/workflows/build-indexer-images.yaml`, which builds the one image, `midnight-indexer`,
   with the `release` profile and publishes SemVer-tagged images. The canonical public
   repository publishes to `ghcr.io/midnight-ntwrk/midnight-indexer` and
   `ghcr.io/midnightntwrk/midnight-indexer` on every build, plus
   `docker.io/midnightntwrk/midnight-indexer` on tag builds only (the Docker Hub repository must
   exist before the first tag).
   `midnight-ntwrk` is the legacy GitHub org, published alongside the current `midnightntwrk`
   org until the legacy org is sunset. The same workflow also runs on **main pushes** and
   **manual dispatch**, tagging those images `<cargo-version>-<short-sha>` with the `dev`
   profile (GHCR only) - a pre-merge or feature image is identifiable by its `-<sha>` suffix.

   Forks use standard GitHub-hosted runners by default and can
   [override the build runners](./testing.md#runner-overrides).
   They publish images and build caches to `ghcr.io/<owner>/<repository>/midnight-indexer`
   using their own workflow token.
   Compose validation and undeployed QA pull the indexer images from the same
   namespace.

## Scheduling & sign-off

There is no fixed cadence - releases are on-demand and gated: **QA signs off the release
candidate** and the **maintainers make the release call**, with prod / mainnet timing gated by the
wider release schedule. Feature-integration (pre-alpha) images are cut whenever a meaningful chunk
lands on the integration branch.

## Maintenance branches

Fixes for a shipped line live on `release/*` branches (e.g. `release/4.3.1`); CI
runs on them as on `main`.

## Pre-release / dev tags

**Release candidates** `vX.Y.Z-rc.N` are cut on a `chore/release-X-Y-Z` branch and shipped to QA
ahead of the final `vX.Y.Z`; they build with the `release` profile like a real release.

Feature-integration builds use non-semver tags encoding the ledger/node RCs they were
built against:

```text
v4.4.0-pre-alpha.14-l91r3-n2r3-bridge-and-events-epics-ca3e554
                    ^^^^^ ^^^^                        ^^^^^^^
                  ledger  node                        commit
```

These never reach Docker Hub. Only semver-pattern tag builds get the
`docker.io/midnightntwrk/*` images. `latest` is narrower still: `latest=auto` skips
pre-releases, so only a final `vX.Y.Z` carries it.

## See also

- [Testing & node consistency](./testing.md)
- [Upgrading the node version](./updating-node-version.md)
- [Upgrading the ledger](./upgrading-ledger.md)
