// This file is part of midnightntwrk/midnight-indexer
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

import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';
import type { VitestJsonResult } from '../../../coverage/src/types';

const CONFIG = 'tests/unit/fixtures/operation-recorder/vitest.config.ts';

/**
 * Runs the fixture in its own vitest process and lists, for each test, what the
 * JSON report holds as `<phase> <field>=<outcomes>`.
 */
async function runFixture(): Promise<Record<string, string[]>> {
  const directory = await mkdtemp(path.join(tmpdir(), 'operation-recorder-'));
  const report = path.join(directory, 'report.json');
  try {
    // The exit code is ignored: one suite of the fixture fails on purpose.
    const output = await new Promise<string>((resolve) => {
      execFile(
        process.execPath,
        [
          'node_modules/vitest/vitest.mjs',
          'run',
          `--config=${CONFIG}`,
          '--reporter=json',
          `--outputFile=${report}`,
        ],
        (_error, stdout, stderr) => resolve(stdout + stderr),
      );
    });
    const text = await readFile(report, 'utf8').catch(() => {
      throw new Error(`The fixture run wrote no report:\n${output}`);
    });
    const { testResults } = JSON.parse(text) as VitestJsonResult;
    return Object.fromEntries(
      testResults[0].assertionResults.map(({ title, status, meta }) => [
        `${title} (${status})`,
        ((meta?.graphqlOperations ?? []) as RecordedOperation[]).flatMap(({ phase, outcomes }) =>
          Object.entries(outcomes).map(([field, seen]) => `${phase} ${field}=${seen.join()}`),
        ),
      ]),
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

describe('the setup file that records GraphQL operations', () => {
  describe('a test file with suite hooks, a retry and a skipped test', () => {
    /**
     * @given a fixture whose hooks and tests each send an operation of their own
     * @when a real vitest process runs it
     * @then setup operations reach every test of their suite, even after a skipped
     *       first test, and teardown and failed attempts reach none
     */
    test('should credit each operation to the right tests in the JSON report', async () => {
      const file = ['setup topLevel=none', 'setup fileSetup=none'];

      expect(await runFixture()).toEqual({
        'skipped (skipped)': [...file, 'setup outerSetup=none', 'test eachHook=none'],
        'retried (passed)': [
          ...file,
          'setup outerSetup=data',
          'test eachHook=none',
          'test attempt2=none',
        ],
        'nested (passed)': [
          ...file,
          'setup outerSetup=data',
          'setup innerSetup=none',
          'test eachHook=none',
        ],
        'never started (skipped)': [],
        'after broken setup (passed)': [...file, 'setup siblingSetup=none'],
        'last (passed)': file,
      });
    }, 30_000);
  });
});
