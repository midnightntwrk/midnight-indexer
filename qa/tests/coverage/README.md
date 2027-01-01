# QA API Feature Coverage

This folder contains an API feature coverage toolchain for `qa/tests`.

The goal is to measure GraphQL API feature coverage against the live schema surface:
- root fields in `Query`, `Mutation`, and `Subscription`
- the arguments of those root fields, and the output fields below them
- scenario facets (positive/negative/empty/streaming/schema validation/edge case)
- project coverage (`smoke`, `integration`, `e2e`, and future additions)

## Canonical Inputs

- Schema: `indexer-api/graphql/schema-v4.graphql`
- GraphQL operation helpers: `qa/tests/utils/indexer/graphql`
- Vitest execution results: `qa/tests/reports/json/test-results.json`

## How Evidence Is Recorded

A field counts as exercised by a test only when that test sent an operation that queries it. Nothing
is guessed from file contents, log files or test names.

- `utils/indexer/operation-recorder.ts` records what the HTTP client, the WebSocket client and the
  WebSocket protocol probe send, and what comes back.
- `setup/record-graphql-operations.ts` turns it on. It is a setup file of the `smoke`, `integration`
  and `e2e` projects. `sync` and `unit` send no GraphQL operation to an indexer, so they do not use it.
- Each test's operations are stored in `task.meta.graphqlOperations`, which reaches the JSON report
  and survives `bun run test:merge-reports`. The format is `RecordedOperation` in
  `utils/indexer/recorded-operation.ts`.
- Operations sent in a `beforeAll` have phase `setup`. They are credited to every test that starts in
  the suite declaring that `beforeAll`, nested suites included. Each test stores the outcomes seen up
  to its own end, so a subscription can show `none` for the first test and `data` for a later one.
- The declaring suite is the one whose `beforeAll` vitest reports as running. When several suites run
  theirs at once (`describe.concurrent`) they cannot be told apart, and the whole file is credited.
  The same goes for operations sent at the top level of a test file.
- Operations sent in an `afterAll` are not evidence for any test and are dropped.
- Replies to a test's own operations are ignored once that test has ended.
- When a test is retried, only its last attempt counts. Its setup operations are kept.
- Introspection is not coverage and is not recorded.

Variable values, inline literals and response bodies are never recorded, because they can hold
viewing keys and seeds. Only variable names and input keys are kept, and literals are blanked. A text
that is not valid GraphQL cannot be blanked, so it is recorded as `<unparsable>`.

A test that calls `fetch` or a raw GraphQL client directly bypasses the recorder. Use the shared
clients, or call `recordOperation` next to the request.

## Which Tests Count

Only a test with status `passed` supports coverage: field status, facets, projects and supporting tests
all ignore the others. A field queried only by failed, skipped or unfinished tests stays `missing`. The
`fieldsWithTestsNotPassed` diagnostic lists it with those tests and their status. It also lists a `partial`
field when such a test received data: the field would be `covered` had that test passed.

A test skipped before it starts, a todo test, or a test stopped by a failed `beforeAll` records nothing,
so the report cannot tell which fields it targets. A field missing from `fieldsWithTestsNotPassed` may
therefore still have a test. The `testsNotRun` diagnostic counts these tests per file: check those files
before you conclude that a missing field has no test.

`coverage.json`, `coverage.md` and `report.html` show the number of tests per status (defined in
[CONTRACTS.md](CONTRACTS.md#metadata)) and whether the run succeeded. Check both: a failed `beforeAll`
marks its tests as skipped, and a test file that fails to load has no tests, so neither adds a failed
test. Vitest's JSON `success` ignores unhandled errors, which do make the run fail. The exit code of the
vitest run is the authority.

## Identity Model

- `testId = <relativeTestFile>#<fullTestName>`
- `externalId` is optional and reserved for future integrations

## Coverage Taxonomy

- Root type: `Query | Mutation | Subscription`
- Coverage status, from passed tests only:
  - `covered`: a test received data. For a subscription, that is at least one event
  - `partial`: tests queried the field, but got only errors, empty results, or no data or event. The reports say which
  - `missing`: no passed test queried the field
- Any delivered event counts for a subscription, progress events included. Nothing in the
  report shows which event types were received. The coverage of nested fields shows only which ones were requested.
- Totals show two percentages: `exercised` (covered and partial, so a passed test queried the field) and
  `covered` (a passed test received data)
- Facets, computed for each test and each field it queried. The words of a test title play no part:

| Facet | Added by |
|---|---|
| `positive` | the outcome `data` |
| `negative` | the outcome `error` |
| `empty` | the outcome `empty`: `null` or an empty list |
| `streaming` | the outcome `data` on a subscription |
| `schemaValidation` | the test label `SchemaValidation` |
| `edgeCase` | the test label `EdgeCase` |

One test can add several facets to a field, and different facets to two fields. A field has the facets
of all its passed tests.

A field that returns `Unit`, such as `Mutation.disconnect`, can only succeed with `null`. Its outcome
`empty` therefore counts as `positive` and `covered`, and adds no `empty` facet.

Labels come from `ctx.task.meta.custom.labels` and must match exactly:

- Only the two labels above add a facet. Others, such as `Negative`, `Schema`, `Genesis`, `FullRange` and
  `Idempotency`, name a topic or an intent and add none. The list is `LABEL_FACETS` in `src/facets.ts`.
- A label applies to every field the test itself queried, but not to those queried only in a `beforeAll`.
- A label never changes the status of a field.

## Arguments And Nested Fields

These are reported next to the root fields and never change their status or percentages. Only passed tests
count, and the operations of a `beforeAll` count for the tests it is credited to. An item is covered or
uncovered: there is no `partial`.

**Root-field arguments**: every argument of every root field, and every member of the input objects below it,
such as `Query.block(offset)`, `Query.block(offset.hash)` and `Query.block(offset.height)`.
- Covered when a test supplied it, inline or through a variable, whatever came back. A `null` counts as supplied.
- An argument whose variable got no value is not covered, unless the document gives the variable a default.
- An input type inside itself is listed once and not expanded again.
- Arguments of nested fields, such as `Contract.actions(limit)`, are not reported.

**Nested output fields**: every field, as `Type.field`, of every type reachable from a root field.
- Covered when a test selected it below a root field that got `data`. Each root field of an operation has its
  own outcome, but two aliases of the same root field share theirs.
- A field inherited from an interface is counted once, on the interface. Selecting it on a concrete type
  credits the interface, so it does not show which concrete types were queried.
- `__typename` is ignored.

A covered nested field was **requested**, which does not prove that it came back. Response bodies are not
recorded, so a field can count although its list was empty or its parent object null. A selection inside
`... on SomeType` counts although no object of that type came back.

The directives `@skip` and `@include` are not evaluated: a field and its arguments count even when the
directive left the field out.

A skipped test records nothing, so an uncovered item may still have a test: check `testsNotRun`.

An argument, input member, nested field or fragment type that the schema does not know is listed in
`testedUnknownArgumentsAndFields`. Tests that expect such an error put it there.

## Required Metadata In Both Reports

The generator writes these metadata fields to both `coverage.json` and `coverage.md`:
- UTC timestamp
- branch name
- commit SHA
- schema fingerprint (sha256 + schema path)
- test run context (results source, detected projects, number of tests per status)

## Output Artifacts

Default output directory: `qa/tests/coverage/output/<unique-id>`

Unique id format:
- `<schemaShortHash>-<commitShortSha>-<utcCompact>`
- `utcCompact` uses `YYYYMMDDHHMMSS`

- `coverage.json`: machine-readable report, read by `coverage:check`
- `coverage.md`: human-readable report for PRs and manual review
- `indexer-schema.md`: snapshot of current schema items used by the run
- `indexer-schema-expanded.md`: expanded baseline call-shape view grouped by operation type (`Query`, `Mutation`, `Subscription`), including argument variants that respect required args and oneOf constraints
- `report.html`: graphical summary and per-field evidence/source view
- `latest-run.json` (in `coverage/output/`): pointer to the most recent unique-id output directory

## Commands

Run from `qa/tests`:

- Generate report:
  - `bun run coverage:generate`
- Generate report with explicit context:
  - `bun run coverage:generate --target-env=preview --indexer-api-version=v4`
  - The defaults are `TARGET_ENV` and the version in the schema file name
- Check the latest report against the baseline and the critical field rules:
  - `bun run coverage:check`
- Write the baseline from one or more result files (see [baseline/README.md](baseline/README.md)):
  - `bun run coverage:baseline --target-env=undeployed --indexer-api-version=v4 <results.json>...`

`--baseline-file=<path>` makes `coverage:check` and `coverage:baseline` use another baseline file.

## Baseline And Check

The baseline is the reviewed list of what must stay covered. `coverage:check` prints the headline numbers,
then compares the latest report with the baseline item by item. It lists all problems together and exits 1 when:
- a root field has a worse status than in the baseline
- an argument or nested field of the baseline is no longer covered
- the report cannot be compared: another target env or API version, or a project of the baseline did not run.
  More projects than in the baseline are fine
- a critical field rule is not met

These are notices, and do not fail the check:
- baseline items that are no longer in the schema, to remove from the baseline
- root fields that are new in the schema and that no passed test queried
- coverage beyond the baseline, with a hint to refresh it
- critical field rules with an exception for the target env, with the reason

Without a baseline file, only the critical field rules are checked, and the last line of the output says so.
A file that is not a valid baseline fails the check.

The CI job runs the check after the report and never fails because of it. A failure is a warning on the
run, and the full output is in the job summary. The baseline comes from the default CI suites, so a CI run with
`run_e2e` reports extra coverage.

## Configuration

- `config/critical-operations.json`: critical API fields and required evidence
  - A rule can have `exceptions`, each with a `targetEnv` that cannot provide the evidence and a `reason`, which is
    mandatory. The check then prints the reason instead of checking the rule, and says when the exception can go.
- `config/check-thresholds.json`: turns the check or its critical field rules off, and sets the baseline file
- `config/field-areas.json`: schema field partitioning (`indexer-core`, `bridge` and `spo-api`)
  - Query fields that are not explicitly assigned are reported under `unclassified` (to avoid accidental inflation of core coverage).

## Notes On Evolution

- Project groups are discovered from test file paths and are not hardcoded to only smoke/integration/e2e.
- If API schema path/version changes, update schema path in command flags or defaults.
- New client methods need no registration: they are recorded as long as they send through the shared clients.

## Coverage Health Checklist

For QA/API PR reviews:
- Does `coverage.json` include current branch/SHA/timestamp metadata?
- Are new schema root fields represented in operation helpers or explicitly documented as out-of-scope?
- Did critical operations retain required facets and project coverage?
- Do new arguments and nested fields appear among the uncovered ones?
- Are fields `partial` because the environment has no data for them, or because no test asks for any?
- Does `fieldsWithTestsNotPassed` list fields whose tests should have passed?
- Do the diagnostics list recorded fields that are not in the schema, or unparsable operations no negative test explains?
- If a deliberate gap is introduced, is it in the PR notes, and is the baseline updated in the same PR?
