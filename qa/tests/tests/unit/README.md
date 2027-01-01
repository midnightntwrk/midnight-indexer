# Unit Tests

## Overview

Unit tests exercise the pure parts of the test harness itself, under `utils/` and `coverage/`, with no
indexer, no Docker and no `TARGET_ENV`. They are the only project that runs on every pull
request touching `qa/`, so anything the other projects rely on and that can be checked
in isolation belongs here.

## Test Scope

- **Retry helper** (`utils/retry-helper.ts`): the retry budget, and the `NonRetryableError`
  bypass that makes a poll fail after one attempt instead of running out its budget
- **WebSocket liveness** (`utils/indexer/websocket-client.ts`): `assertSocketAlive()` on a
  closed socket, on 90s of silence with the keepalive running, and the deliberate absence of
  the silence check when the keepalive is off (`INDEXER_WS_KEEPALIVE=off`)
- **Operation recorder** (`utils/indexer/operation-recorder.ts`): what is recorded for a test, that
  no value leaks into it, and how the HTTP client, WebSocket client and protocol probe feed it.
  `fixtures/operation-recorder/` is run by a real, separate vitest process, to prove that the setup
  file credits hooks, retries and skipped tests correctly in the JSON report
- **API coverage generator** (`coverage/src/generate.ts`, `coverage/src/facets.ts`, `coverage/src/detail-coverage.ts`):
  the report built from a small result file, the facet and status rules, and the coverage of arguments and nested fields
- **API coverage check** (`coverage/src/check.ts`, `coverage/src/critical-fields.ts`): the critical field rules and their exceptions
- **API coverage baseline** (`coverage/src/baseline.ts`, `coverage/src/create-baseline.ts`): what several runs have in common,
  and the comparison of a report with it

The slow counterpart of the liveness tests, which proves against a real deployed indexer that an idle socket is
dropped without the keepalive and survives with it, lives in the integration project:
`tests/integration/basic/subscriptions/websocket-keepalive.test.ts`.

## Conventions

- Modules that touch the environment at import time (`environment/model`) and the logger
  (which creates a log directory on import) are replaced with `vi.mock` in the test file.
- The global `WebSocket` is replaced with `vi.stubGlobal`; the clock with `vi.setSystemTime`
  on real timers, since the code under test reads `Date.now()` rather than waiting on timers.
- A test that needs the environment is in the wrong project.

## Execution

```bash
bun run test:unit
```

The whole project runs in a few seconds. It writes no report file, so the results of the other projects in `reports/` are kept.
