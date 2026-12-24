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

import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { runCoverageChecks } from '../../../coverage/src/check';
import { writeJson } from '../../../coverage/src/io';
import type { CriticalFieldRule, FieldCoverage } from '../../../coverage/src/types';

const BLOCK_RULE: CriticalFieldRule = {
  rootType: 'Query',
  field: 'block',
  requiredFacets: ['positive', 'negative'],
  minimumProjects: 1,
};
const block = (overrides: Partial<FieldCoverage> = {}) => ({
  rootType: 'Query',
  field: 'block',
  status: 'covered',
  projects: ['integration'],
  facets: ['positive', 'negative'],
  ...overrides,
});
const reportOf = (fields: unknown[], percentCovered = 50) => ({
  summary: { percentCovered },
  fields,
});

describe('API coverage check', () => {
  let root: string;
  const file = (name: string) => path.join(root, name);

  /** Checks a report against one rule, for `Query.block`. */
  async function check({
    report = reportOf([block()]) as unknown,
    baseline = undefined as unknown,
    thresholds = {},
  } = {}) {
    if (report) await writeJson(file('output/coverage.json'), report);
    if (baseline) await writeJson(file('baseline.json'), baseline);
    await writeJson(file('critical.json'), { criticalFields: [BLOCK_RULE] });
    await writeJson(file('thresholds.json'), {
      enabled: true,
      maxOverallCoverageDropPercent: 1,
      failOnNewMissingCritical: true,
      failOnCriticalRequirements: true,
      baselineFile: 'baseline.json',
      ...thresholds,
    });
    return runCoverageChecks({
      repoRoot: root,
      outputDir: file('output'),
      checkThresholdsPath: file('thresholds.json'),
      criticalOperationsPath: file('critical.json'),
    });
  }

  beforeEach(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'api-coverage-check-'));
  });
  afterEach(async () => {
    await rm(root, { recursive: true, force: true });
  });

  describe('the critical field rules', () => {
    /**
     * @given a critical field with every required facet and project, and no baseline
     * @when the report is checked
     * @then the check passes
     */
    test('should pass when a critical field meets its rule', async () => {
      await expect(check()).resolves.toBeUndefined();
    });

    /**
     * @given a critical field that breaks its rule in one way
     * @when the report is checked
     * @then the check fails and names the field and the reason
     */
    test.each([
      {
        problem: 'only got errors',
        fields: [block({ status: 'partial', facets: ['negative'] })],
        message: 'critical field Query.block missing required facet: positive',
      },
      {
        problem: 'got an empty result instead of an error',
        fields: [block({ facets: ['positive', 'empty'] })],
        message: 'critical field Query.block missing required facet: negative',
      },
      {
        problem: 'has too few projects',
        fields: [block({ projects: [] })],
        message: 'critical field Query.block has 0 project(s), requires 1',
      },
      {
        problem: 'is not in the schema',
        fields: [],
        message: 'critical field missing from schema report: Query.block',
      },
    ])('should fail when a critical field $problem', async ({ fields, message }) => {
      await expect(check({ report: reportOf(fields) })).rejects.toThrow(message);
    });

    /**
     * @given a critical field that breaks two parts of its rule
     * @when the report is checked
     * @then both failures are listed
     */
    test('should list every failure', async () => {
      await expect(check({ report: reportOf([block({ facets: [] })]) })).rejects.toThrow(
        /facet: positive\n- .*facet: negative$/,
      );
    });

    /**
     * @given a broken rule, with the critical requirements or the whole check turned off
     * @when the report is checked
     * @then the check passes
     */
    test.each([{ failOnCriticalRequirements: false }, { enabled: false }])(
      'should pass a critical field that breaks its rule with %o',
      async (thresholds) => {
        const report = reportOf([block({ facets: [] })]);

        await expect(check({ report, thresholds })).resolves.toBeUndefined();
      },
    );
  });

  describe('the comparison with a baseline', () => {
    /**
     * @given a baseline 1% above the report, which is the allowed drop, or 2% above it
     * @when the report is checked
     * @then only the larger drop fails
     */
    test('should fail only when coverage drops more than allowed', async () => {
      await expect(check({ baseline: reportOf([block()], 51) })).resolves.toBeUndefined();
      await expect(check({ baseline: reportOf([block()], 52) })).rejects.toThrow(
        'overall coverage dropped by 2.00% (allowed 1.00%)',
      );
    });

    /**
     * @given a critical field that is missing now, and was partial or missing in the baseline
     * @when the report is checked
     * @then only the field that was exercised before is a regression
     */
    test('should fail when a critical field becomes missing', async () => {
      const report = reportOf([block({ status: 'missing' })]);
      const baselineOf = (status: FieldCoverage['status']) => reportOf([block({ status })]);

      await expect(check({ report, baseline: baselineOf('partial') })).rejects.toThrow(
        'critical field regressed to missing: Query.block',
      );
      await expect(check({ report, baseline: baselineOf('missing') })).resolves.toBeUndefined();
    });
  });

  describe('the report to check', () => {
    /**
     * @given an older report, and a `latest-run.json` that points at a newer, failing one
     * @when the check runs
     * @then the newer report is checked
     */
    test('should check the report of the latest run instead of an older one', async () => {
      await writeJson(file('output/new/coverage.json'), reportOf([]));
      await writeJson(file('output/latest-run.json'), { outputDir: 'output/new' });

      await expect(check()).rejects.toThrow('critical field missing from schema report');
    });

    /**
     * @given no report, or a `latest-run.json` that points at a deleted one
     * @when the check runs
     * @then it fails and says to generate the report
     */
    test('should fail with an explanation when there is no report to check', async () => {
      await expect(check({ report: null })).rejects.toThrow('Run coverage generation first');

      await writeJson(file('output/latest-run.json'), { outputDir: 'output/gone' });
      await expect(check()).rejects.toThrow('re-run coverage:generate');
    });
  });
});
