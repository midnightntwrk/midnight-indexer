# Coverage Data Contracts

This document defines the stable contracts for coverage output artifacts.

## `coverage.json`

Top-level fields:
- `metadata`
- `summary`
- `fields`
- `gaps`
- `gapsByArea`
- `diagnostics`

### `metadata`
- `generatedAtUtc`: ISO-8601 timestamp in UTC
- `branch`: active git branch
- `commitSha`: git commit SHA
- `schemaFingerprint`:
  - `path`: schema path relative to repository root
  - `sha256`: SHA-256 hash of schema contents
- `testRunContext`:
  - `sourceResultsPath`
  - `targetEnv` (optional)
  - `indexerApiVersion` (optional)
  - `totalSuites`
  - `totalTests`
  - `testsByStatus`: number of tests per status, `passed`, `failed`, `skipped`, `todo` and `unknown`.
    `unknown` is `pending`, or any status the generator does not know. Vitest writes `pending` for a
    test that had not finished when the run ended
  - `detectedProjects` (dynamic list)
  - `runSuccess`: false also when a hook or a test file failed, which adds no `failed` test.
    It copies vitest's `success`, which ignores unhandled errors: the exit code of the vitest run is the authority
- `output`:
  - `uniqueId`
  - `outputDir`

### `summary`
- `totalFields`
- `coveredFields`
- `partialFields`
- `missingFields`
- `percentCovered`
- `byRootType`: per `Query`, `Mutation`, `Subscription`
- `byArea`: partitioned stats (e.g. `indexer-core`, `spo-api`)

### `fields[]`
- `rootType`
- `field`
- `status` (`covered|partial|missing`)
- `projects[]`
- `facets[]`
- `supportingTests[]`:
  - `testId`, `testFile`, `fullName`, `status`, `project`, `facets[]`
  - optional: `externalId`
  - each of these tests passed and sent an operation that queries the field
  - `status`, `projects[]` and `facets[]` of the field come from these tests only

### `gaps[]`
- `rootType`
- `field`
- `reason`

### `gapsByArea`
- area-keyed missing coverage details (e.g. `indexer-core`, `spo-api`, `unclassified`)
- each entry contains:
  - `rootType`
  - `field`
  - `reason`

### `diagnostics`
- `orphanOperationFields[]`: helper-backed root fields that no test queried, whatever its status
- `fieldsWithoutPassedTest[]`: `missing` root fields that were queried, but only by tests that did not pass (`rootType`, `field`, `tests[]` with `testId` and `status`)
- `testsNotRun[]`: per test file, the number of `skipped` and `todo` tests that recorded no operation (`testFile`, `skipped`, `todo`); files with none are left out
- `testedUnknownSchemaFields[]`: queried root fields that are not in the schema (`rootType`, `field`, `testIds[]`)
- `unparsableOperations[]`: tests that sent a text that is not valid GraphQL (`testId`, `count` of distinct recorded operations)
- `schemaFieldsWithoutHelper[]`: schema root fields without any helper operation

`testedUnknownSchemaFields` and `unparsableOperations` list tests of any status.

Generation fails, and writes no report, when the results hold no recorded operation at all. When
operations were recorded but no test passed, the report is written and shows 0 covered fields.

## `coverage.md`

Must include:
- metadata block mirroring required metadata fields
- number of tests per status, and whether the run succeeded
- summary totals and by-root-type stats
- missing field list
- the `testsNotRun` diagnostic, next to the missing fields
- per-field status rows
- the tests behind each non-empty `fieldsWithoutPassedTest`, `testedUnknownSchemaFields` and `unparsableOperations` diagnostic

The markdown report is human-readable and intentionally denormalized from `coverage.json`.

## `report.html`

Must include:
- number of tests per status, and whether the run succeeded
- the `testsNotRun` diagnostic, next to the missing fields
- the `fieldsWithoutPassedTest` diagnostic with its tests

## Additional Schema Artifacts

- `indexer-schema.md`: compact schema snapshot
- `indexer-schema-expanded.md`: expanded schema call-shape baseline grouped by `Query`/`Mutation`/`Subscription`, listing valid argument variants
  - required arguments are always present in listed variants
  - optional arguments include empty-call variants when allowed
  - oneOf input objects expand into mutually exclusive variants

## Run Pointer Artifact

- `coverage/output/latest-run.json` stores:
  - `uniqueId`
  - `outputDir` (repo-relative path to the unique-id directory)
  - `generatedAtUtc`
