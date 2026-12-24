# Coverage Data Contracts

This document defines the stable contracts for coverage output artifacts.

## `coverage.json`

Top-level fields:
- `metadata`
- `summary`
- `fields`
- `gaps`
- `partials`
- `gapsByArea`
- `arguments`
- `nestedFields`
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
- `exercisedFields`: covered and partial fields together
- `percentCovered`
- `percentExercised`
- `byRootType`: per `Query`, `Mutation`, `Subscription`
- `byArea`: partitioned stats (e.g. `indexer-core`, `bridge`, `spo-api`)
- `arguments` and `nestedFields`: `total`, `covered`, `uncovered` and `percentCovered`. They are separate from
  the root-field numbers above

Each entry of `byRootType` and `byArea` has `total`, `covered`, `partial`, `missing`, `exercised`,
`percentCovered` and `percentExercised`.

### `fields[]`
- `rootType`
- `field`
- `status` (`covered|partial|missing`), defined with the facets in [README.md](README.md#coverage-taxonomy)
- `projects[]`
- `facets[]` (`positive|negative|empty|streaming|schemaValidation|edgeCase`)
- `supportingTests[]`:
  - `testId`, `testFile`, `fullName`, `status`, `project`
  - `outcomes[]` (`data|empty|error|none`) and `facets[]`: what this test showed about this field. The same
    test can have other values under another field
  - optional: `externalId`
  - each of these tests passed and sent an operation that queries the field
  - `status`, `projects[]` and `facets[]` of the field come from these tests only

### `gaps[]`
The `missing` fields:
- `rootType`
- `field`
- `reason`

### `partials[]`
The `partial` fields:
- `rootType`
- `field`
- `reason`: what the passed tests got instead of data

### `gapsByArea`
- area-keyed missing coverage details (e.g. `indexer-core`, `bridge`, `spo-api`, `unclassified`)
- each entry contains:
  - `rootType`
  - `field`
  - `reason`

### `arguments[]`
One entry per root field that has arguments:
- `name`: the root field, e.g. `Query.block`
- `total`, `covered`, `uncovered`, `percentCovered`
- `coveredItems[]` and `uncoveredItems[]`: argument paths, e.g. `offset` and `offset.hash`

### `nestedFields[]`
One entry per output type or interface reachable from a root field:
- `name`: the type, e.g. `Block`. An inherited field is only under its interface
- `total`, `covered`, `uncovered`, `percentCovered`
- `coveredItems[]` and `uncoveredItems[]`: field names. Covered means requested, not proven to have come back

The rules for both are in [README.md](README.md#arguments-and-nested-fields).

### `diagnostics`
- `orphanOperationFields[]`: helper-backed root fields that no test queried, whatever its status
- `fieldsWithTestsNotPassed[]`: root fields held back by tests that did not pass (`rootType`, `field`, `fieldStatus`, `tests[]` with `testId` and `status`). For a `missing` field, `tests[]` holds every test that queried it. For a `partial` field, it holds only the tests that did not pass and received data
- `testsNotRun[]`: per test file, the number of `skipped` and `todo` tests that recorded no operation (`testFile`, `skipped`, `todo`); files with none are left out
- `testedUnknownSchemaFields[]`: queried root fields that are not in the schema (`rootType`, `field`, `testIds[]`)
- `testedUnknownArgumentsAndFields[]`: names below a root field that are not in the schema (`name`, `testIds[]`), e.g. `Block.nope`, `Query.block(offset.nope)` or `... on Nope`
- `unparsableOperations[]`: tests that sent a text that is not valid GraphQL (`testId`, `count` of distinct recorded operations)
- `schemaFieldsWithoutHelper[]`: schema root fields without any helper operation

`testedUnknownSchemaFields`, `testedUnknownArgumentsAndFields` and `unparsableOperations` list tests of any status.

Generation fails, and writes no report, when the results hold no recorded operation at all. When
operations were recorded but no test passed, the report is written and shows 0 covered fields.

## `coverage.md`

Must include:
- metadata block mirroring required metadata fields
- number of tests per status, and whether the run succeeded
- summary totals, by-root-type and by-area stats, each with the exercised and the covered percentage
- missing field list
- partial field list, with the reasons
- the `testsNotRun` diagnostic, next to the missing fields
- argument and nested field totals, and the uncovered items grouped by root field and by type
- per-field status rows
- the tests behind each non-empty `fieldsWithTestsNotPassed`, `testedUnknownSchemaFields`, `testedUnknownArgumentsAndFields` and `unparsableOperations` diagnostic

The markdown report is human-readable and intentionally denormalized from `coverage.json`.

## `report.html`

Must include:
- number of tests per status, and whether the run succeeded
- summary totals, by-root-type and by-area stats, each with the exercised and the covered percentage
- the `testsNotRun` diagnostic, next to the missing fields
- argument and nested field totals, and the uncovered items grouped by root field and by type
- partial field list, with the reasons
- the `fieldsWithTestsNotPassed` diagnostic with its tests

## Additional Schema Artifacts

- `indexer-schema.md`: compact schema snapshot
- `indexer-schema-expanded.md`: expanded schema call-shape baseline grouped by `Query`/`Mutation`/`Subscription`, listing valid argument variants
  - required arguments are always present in listed variants
  - optional arguments include empty-call variants when allowed
  - oneOf input objects expand into mutually exclusive variants

## `baseline/coverage-baseline.json`

Written by `coverage:baseline` and read by `coverage:check`. It has no path, branch, commit or time. Every list is
sorted and has one item per line.
- `context`: `targetEnv`, `indexerApiVersion` and `projects[]` of the runs it was made from
- `rootFields`: the status of each root field, e.g. `"Query.block": "covered"`, the lowest of all runs.
  `missing` marks a known gap, so that the check can tell it from a field that is new in the schema
- `arguments[]`: the arguments that every run covered, e.g. `Query.block(offset.hash)`
- `nestedFields[]`: the nested fields that every run covered, e.g. `Block.author`

## Run Pointer Artifact

- `coverage/output/latest-run.json` stores:
  - `uniqueId`
  - `outputDir` (repo-relative path to the unique-id directory)
  - `generatedAtUtc`
