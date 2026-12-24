# Coverage Baseline

`coverage-baseline.json` lists what must stay covered. `bun run coverage:check` compares the latest report
with it. If the file is missing, the comparison is skipped. The format is in
[CONTRACTS.md](../CONTRACTS.md#baselinecoverage-baselinejson).

## Create Or Refresh

From `qa/tests`, with the merged results of two or more runs against the same target env:

```bash
bun run coverage:baseline --target-env=undeployed --indexer-api-version=v4 \
  <run1>/json/test-results.json <run2>/json/test-results.json
```

- The baseline keeps only what **all** runs cover, with the lowest status of each root field. Some tests pass or
  skip depending on timing, such as SPO tests that need a finished epoch. Use at least one run on a fresh chain.
- Each file must hold a full run: the merged report of the suites that CI runs by default, which are `smoke`,
  `integration` and `subscription-polling`. With the full e2e suite in every file, the default CI run would show false
  regressions.
- Review the diff before you commit it. A removed line is coverage that is given up.

## When To Refresh

- The check reports coverage beyond the baseline, or items that are no longer in the schema.
- A test was removed on purpose. Explain it in the PR.
- The rules for the status of a field, an argument or a nested field changed.
