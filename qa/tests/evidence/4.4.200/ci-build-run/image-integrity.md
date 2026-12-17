# Midnight Indexer 4.4.200 — image integrity

This file shows that the five images published as `4.4.200` were built by one CI run from the
tagged commit, and that Docker Hub and GHCR serve the same images. Checked on 17 December 2026.

## Release, commit and build run

| Field | Value |
| --- | --- |
| Tag | [`v4.4.200`](https://github.com/midnightntwrk/midnight-indexer/tree/v4.4.200) (annotated tag object `dc6ad5258e2ad2eaef1ebd069f05660b0c6feddb`) |
| Commit | [`185d33a5ea787df1a24d54094e38e6c24fd10358`](https://github.com/midnightntwrk/midnight-indexer/commit/185d33a5ea787df1a24d54094e38e6c24fd10358) (tip of `release/4.4`) |
| Workspace version at the tag | `4.4.200` (`Cargo.toml`, `[workspace.package]`) |
| Build run | [`build-indexer-images` run 49602680402](https://github.com/midnightntwrk/midnight-indexer/actions/runs/49602680402), event `push` of tag `v4.4.200`, attempt 1, conclusion `success` |
| Run started / finished | 15 Dec 2026 17:28:04 UTC / 17:43:21 UTC (17:28 / 17:43 GMT) |
| Build profile | `PROFILE=release` (from the image provenance) |
| Release published | 16 Dec 2026 07:44:42 UTC (07:44 GMT) |
| QA suites in the run | none: the job `QA smoke + integration (undeployed)` was skipped. The run proves the images, it is not test evidence. |

## Method used

The strongest check, method 1, plus method 2 as a second, independent check:

1. **Build job log digest = registry digest.** Each `Merge multi-arch manifest (<image>)` job
   prints the digest it pushed for `<image>:4.4.200` to GHCR and to Docker Hub
   (`pushing sha256:… to ghcr.io/***/<image>:4.4.200` and `… to docker.io/***/<image>:4.4.200`;
   GitHub masks the organisation name as `***`). Those digests equal the registry digests
   below. The raw job logs are kept unedited in the release tarball
   `test-evidence-4.4.200.tar.gz`, under `ci-build-run/job-logs/` (see "Kept job logs" below).
2. **BuildKit provenance** (unsigned) of every image records
   `vcs:revision = 185d33a5ea787df1a24d54094e38e6c24fd10358`,
   `vcs:source = https://github.com/midnightntwrk/midnight-indexer`,
   `build-arg:PROFILE = release` and the run URL
   `https://github.com/midnightntwrk/midnight-indexer/actions/runs/49602680402`.

## Images

Multi-arch image index digests (`linux/amd64`, `linux/arm64`).

| Image | Tag | Docker Hub digest | GHCR digest (`ghcr.io/midnightntwrk`) | Digest pushed in the build log | Provenance (commit, run, profile) | Docker Hub last pushed (UTC) | Result |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `midnightntwrk/chain-indexer` | `4.4.200` | `sha256:b8024562e664b426f6e43521b247f86536d143026bba77aa0d9d7d31b185ce63` | same | same (job 152760439732) | ✓ | 2026-12-15 17:42:34 | ✓ |
| `midnightntwrk/wallet-indexer` | `4.4.200` | `sha256:7901b6ae010a994aad8c9d6e39590c294f9f4891848bb345256e8fe114a6a734` | same | same (job 152760439825) | ✓ | 2026-12-15 17:42:20 | ✓ |
| `midnightntwrk/spo-indexer` | `4.4.200` | `sha256:6ae6f8e018c93894e37e3c41a05a93b9d1980945baf5ec593124df0b58c62f13` | same | same (job 152760439752) | ✓ | 2026-12-15 17:42:17 | ✓ |
| `midnightntwrk/indexer-api` | `4.4.200` | `sha256:1f00639d78c96b3ab96032ea7d47c2f4e296dafd66c207185fb445a3153cc0d6` | same | same (job 152760439794) | ✓ | 2026-12-15 17:42:28 | ✓ |
| `midnightntwrk/indexer-standalone` | `4.4.200` | `sha256:430aaa0b5533b85862ebe89f68afdeec561a7d10b05320bab714905cf2e316df` | same | same (job 152760439823) | ✓ | 2026-12-15 17:42:21 | ✓ |

These are also the digests listed in the release note's **Artifacts** section.

## Digests the test stack ran

After each suite run, the digests of the running containers were recorded with `docker inspect`
(in the tarball: `undeployed/<suite>/container-digests.txt`). In all three runs (smoke, integration,
end-to-end) the four cloud images (`chain-indexer`, `wallet-indexer`, `spo-indexer`,
`indexer-api`) ran at exactly the digests above. `indexer-standalone` was not started by the
framework (it starts the cloud profile only); see Gaps in the README.

## Commands to re-check

```bash
# 1. Tag -> commit, and the workspace version at the tag
git ls-remote https://github.com/midnightntwrk/midnight-indexer refs/tags/v4.4.200 'refs/tags/v4.4.200^{}'
git show v4.4.200:Cargo.toml | grep -A2 '\[workspace.package\]'

# 2. Registry digests (Docker Hub and GHCR must print the same value)
for i in chain-indexer wallet-indexer spo-indexer indexer-api indexer-standalone; do
  echo "$i"
  docker buildx imagetools inspect midnightntwrk/$i:4.4.200 --format '{{json .Manifest}}' | jq -r .digest
  docker buildx imagetools inspect ghcr.io/midnightntwrk/$i:4.4.200 --format '{{json .Manifest}}' | jq -r .digest
done

# 3. Provenance: commit, run and build profile
for i in chain-indexer wallet-indexer spo-indexer indexer-api indexer-standalone; do
  p=$(docker buildx imagetools inspect midnightntwrk/$i:4.4.200 --format '{{json .Provenance}}')
  echo "$i"
  grep -o '"vcs:revision":"[0-9a-f]*"' <<<"$p" | sort -u
  grep -o '"build-arg:PROFILE":"[a-z]*"' <<<"$p" | sort -u
  grep -o 'actions/runs/[0-9]*' <<<"$p" | sort -u
done

# 4. Digests pushed by the build run (while GitHub keeps its logs; the kept copies are in job-logs/)
gh run view 49602680402 -R midnightntwrk/midnight-indexer --json jobs --jq '.jobs[] | "\(.databaseId) \(.name)"'
gh api --allow-escape-sequences repos/midnightntwrk/midnight-indexer/actions/jobs/<merge-job-id>/logs \
  | grep -E 'pushing sha256:[0-9a-f]+ to (ghcr|docker)\.io/.*:4\.4\.200'
# or, from the kept copy in the tarball:
zcat job-logs/merge-<image>.<job-id>.raw.log.gz | grep -E 'pushing sha256:[0-9a-f]+ to (ghcr|docker)\.io/.*:4\.4\.200'

# 5. Digests a running stack uses
docker inspect -f '{{.Name}} {{.Config.Image}} {{.Image}}' $(docker ps -q)
```

## Kept job logs

Raw logs as GitHub served them (`gh api --allow-escape-sequences repos/midnightntwrk/midnight-indexer/actions/jobs/<id>/logs`), compressed with `gzip -9n`, in the tarball under `ci-build-run/job-logs/`. SHA-256 is of the uncompressed log (`zcat <file> | sha256sum`).

| File | Job | SHA-256 (uncompressed) |
| --- | --- | --- |
| `job-logs/build-chain-indexer-amd64.152750087880.raw.log.gz` | Build and push (chain-indexer, amd64) (152750087880) | `45cec48ca292d3d91c4a526b1aadd0a8ecb9154c32e78066fec615bc35f7f5b4` |
| `job-logs/build-chain-indexer-arm64.152750087921.raw.log.gz` | Build and push (chain-indexer, arm64) (152750087921) | `3673bbf1364d13ee22811a802fb7ab15150db27c6ae3a7dee92e0efa2c902f9a` |
| `job-logs/build-indexer-api-amd64.152750087760.raw.log.gz` | Build and push (indexer-api, amd64) (152750087760) | `b6907120f36fea7929b66f983924f7705d78868c914ca962f395be896360621c` |
| `job-logs/build-indexer-api-arm64.152750087719.raw.log.gz` | Build and push (indexer-api, arm64) (152750087719) | `3c0dd272d96e6cb4e5ecbc8ff07dae86e8dddc74c7e7c88ce0c03594bbba0a39` |
| `job-logs/build-indexer-standalone-amd64.152750087867.raw.log.gz` | Build and push (indexer-standalone, amd64) (152750087867) | `748699c4bda394482f732569225251ccce79e95f5a774ee61ec364c56228c759` |
| `job-logs/build-indexer-standalone-arm64.152750087798.raw.log.gz` | Build and push (indexer-standalone, arm64) (152750087798) | `2a4e2b74600a137a7561b34ef1a4404716e17e4627baf3308ffa5ab1b9fdc05b` |
| `job-logs/build-spo-indexer-amd64.152750087865.raw.log.gz` | Build and push (spo-indexer, amd64) (152750087865) | `d7dfd21964b9d928534989d86c3793ef2c56a2b83fd088b391e6dfa3c4d78674` |
| `job-logs/build-spo-indexer-arm64.152750087902.raw.log.gz` | Build and push (spo-indexer, arm64) (152750087902) | `e28fc7852cef7181781831f8d94fb9a9208e40fdda53727ed59520c95dd33d10` |
| `job-logs/build-wallet-indexer-amd64.152750087703.raw.log.gz` | Build and push (wallet-indexer, amd64) (152750087703) | `02c4db093de52794437bfb7190e8de25b4cc4f2dce6630a427f902adae0b4ee8` |
| `job-logs/build-wallet-indexer-arm64.152750087858.raw.log.gz` | Build and push (wallet-indexer, arm64) (152750087858) | `2783a56462a3bd8c87996dd5a823ff554ef5134868740c82dbe56a47a5ea320e` |
| `job-logs/merge-chain-indexer.152760439732.raw.log.gz` | Merge multi-arch manifest (chain-indexer) (152760439732) | `d9b10d55dace90db3446f98af86422cc26aaccb109d5b8b236e47a29da4077fd` |
| `job-logs/merge-indexer-api.152760439794.raw.log.gz` | Merge multi-arch manifest (indexer-api) (152760439794) | `4011c13d234397dabf9b21fa3ab7481878c8119b858b1845e4dc7728f041bb06` |
| `job-logs/merge-indexer-standalone.152760439823.raw.log.gz` | Merge multi-arch manifest (indexer-standalone) (152760439823) | `e759e8c3666436443ca477d9d1404feb658f788116b4d5ef1c435fce028ebf58` |
| `job-logs/merge-spo-indexer.152760439752.raw.log.gz` | Merge multi-arch manifest (spo-indexer) (152760439752) | `747cb9bcd027ca5f376ec6156dac09c389491b9ee86ae6f1331efec54e8ca4b3` |
| `job-logs/merge-wallet-indexer.152760439825.raw.log.gz` | Merge multi-arch manifest (wallet-indexer) (152760439825) | `b6530771db613db6e1145ce2f17a320f40af4abaf529d49c4006579b8d04a897` |
