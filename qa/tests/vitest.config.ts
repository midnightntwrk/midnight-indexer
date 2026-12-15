// This file is part of midnightntwrk/midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// You may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

import { defineConfig } from 'vitest/config';
import RunLastSequencer from './setup/run-last-sequencer';

// Optional cap on Vitest's worker pool. When `VITEST_MAX_WORKERS` is set,
// the value is enforced (positive integer, or "<n>%" percentage); when
// unset, Vitest falls back to its default (all available parallelism).
// Lever for diagnosing load-induced indexer flakiness against shared
// envs (#1135).
function parseMaxWorkers(raw: string | undefined): number | string | undefined {
  if (!raw) return undefined;
  if (raw.endsWith('%')) {
    const n = Number(raw.slice(0, -1));
    if (!Number.isInteger(n) || n < 1) {
      throw new Error(
        `VITEST_MAX_WORKERS must be a positive integer or "<n>%" percentage, got: ${JSON.stringify(raw)}`,
      );
    }
    return raw;
  }
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 1) {
    throw new Error(
      `VITEST_MAX_WORKERS must be a positive integer or "<n>%" percentage, got: ${JSON.stringify(raw)}`,
    );
  }
  return n;
}
const maxWorkers = parseMaxWorkers(process.env.VITEST_MAX_WORKERS);

// Where this invocation writes its reports. Every invocation writes the same
// files by default, so a second one overwrites the first. `REPORT_NAME` gives
// an invocation its own directory, `reports/<name>/`, and a blob in
// `reports/blob/`; `bun run test:merge-reports` then combines the blobs into
// the default files, which `coverage:generate` reads, and deletes the blobs.
// The merge adds the blobs up without de-duplicating, so the named runs must
// cover different test files.
// Upper-case letters are rejected: on a case-insensitive filesystem `Smoke`
// and `smoke` are one directory and one blob, and the second run would
// silently replace the first.
function parseReportName(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  if (!/^[a-z0-9][a-z0-9._-]*$/.test(raw) || ['blob', 'junit', 'json'].includes(raw)) {
    throw new Error(
      `REPORT_NAME must be a lower-case directory name (a-z, 0-9, ".", "_", "-") other than "blob", "junit" or "json", got: ${JSON.stringify(raw)}`,
    );
  }
  return raw;
}
const reportName = parseReportName(process.env.REPORT_NAME);
const reportDir = reportName ? `./reports/${reportName}` : './reports';

// Main Vitest configuration - common settings and projects
// - smoke tests: quick health checks, no cache warmup
// - e2e tests: includes global setup for toolkit cache warmup
// - integration tests: runs without cache warmup
// - unit tests: pure helpers, no environment, no Docker
// Note: slowTestThreshold is set globally (3000ms) as per-project thresholds don't work in Vitest 3.2.4
export default defineConfig({
  test: {
    ...(maxWorkers !== undefined ? { maxWorkers } : {}),
    // Root-level reporters for all projects
    reporters: [
      'tree',
      [
        'junit',
        { outputFile: `${reportDir}/${reportName ? 'junit.xml' : 'junit/test-results.xml'}` },
      ],
      [
        'json',
        { outputFile: `${reportDir}/${reportName ? 'results.json' : 'json/test-results.json'}` },
      ],
      ...(reportName
        ? [
            ['blob', { outputFile: `./reports/blob/${reportName}.json` }] as [
              'blob',
              { outputFile: string },
            ],
          ]
        : []),
      ...(process.env.GITHUB_ACTIONS === 'true' ? ['github-actions' as const] : []),
    ],
    // Note: slowTestThreshold per-project doesn't work in Vitest 3.2.4
    // Setting a single threshold for all projects
    slowTestThreshold: 3000,
    // Default file order, except for the files that need the rest of the run's chain history
    // (see setup/run-last-sequencer.ts).
    sequence: { sequencer: RunLastSequencer },
    // Projects reference individual config files
    projects: [
      './vitest.config.smoke.ts',
      './vitest.config.e2e.ts',
      './vitest.config.integration.ts',
      './vitest.config.sync.ts',
      './vitest.config.unit.ts',
    ],
  },
});
