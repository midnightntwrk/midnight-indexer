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

import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { runCoverageChecks } from '../../../coverage/src/check';
import { writeJson } from '../../../coverage/src/io';
import type { CriticalFieldRule, FieldCoverage } from '../../../coverage/src/types';
import { baselineOf, field, reportOf } from './fixtures/report';

const BLOCK_RULE: CriticalFieldRule = {
  rootType: 'Query',
  field: 'block',
  requiredFacets: ['positive', 'negative'],
  minimumProjects: 1,
};
const block = (overrides: Partial<FieldCoverage> = {}) =>
  field('Query.block', { facets: ['positive', 'negative'], ...overrides });

describe('API coverage check', () => {
  let root: string;
  const file = (name: string) => path.join(root, name);

  /** Checks a report against one rule, for `Query.block`. */
  async function check({
    report = reportOf({ fields: [block()] }) as unknown,
    baseline = undefined as unknown,
    rule = {} as Partial<CriticalFieldRule>,
    thresholds = {},
    baselinePath = undefined as string | undefined,
  } = {}) {
    if (report) await writeJson(file('output/coverage.json'), report);
    if (baseline) await writeJson(file('baseline.json'), baseline);
    await writeJson(file('critical.json'), { criticalFields: [{ ...BLOCK_RULE, ...rule }] });
    await writeJson(file('thresholds.json'), {
      enabled: true,
      failOnCriticalRequirements: true,
      baselineFile: 'baseline.json',
      ...thresholds,
    });
    return runCoverageChecks({
      repoRoot: root,
      outputDir: file('output'),
      checkThresholdsPath: file('thresholds.json'),
      criticalOperationsPath: file('critical.json'),
      baselinePath,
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
     * @then the check passes, and the result says that regressions were not checked
     */
    test('should pass when a critical field meets its rule', async () => {
      const { failures, notices, notChecked } = await check();

      expect(failures).toEqual([]);
      expect(notices).toEqual([]);
      expect(notChecked).toBe('regressions were not checked: there is no baseline');
    });

    /**
     * @given a critical field that breaks its rule in one or more ways
     * @when the report is checked
     * @then the check fails and names the field and every reason
     */
    test.each([
      {
        problem: 'only got errors',
        fields: [block({ status: 'partial', facets: ['negative'] })],
        expected: ['critical field Query.block missing required facet: positive'],
      },
      {
        problem: 'got an empty result instead of an error',
        fields: [block({ facets: ['positive', 'empty'] })],
        expected: ['critical field Query.block missing required facet: negative'],
      },
      {
        problem: 'has no facet and too few projects',
        fields: [block({ facets: [], projects: [] })],
        expected: [
          'critical field Query.block missing required facet: positive',
          'critical field Query.block missing required facet: negative',
          'critical field Query.block has 0 project(s), requires 1',
        ],
      },
      {
        problem: 'is not in the schema',
        fields: [],
        expected: ['critical field missing from schema report: Query.block'],
      },
    ])('should fail when a critical field $problem', async ({ fields, expected }) => {
      const { failures } = await check({ report: reportOf({ fields }) });

      expect(failures).toEqual(expected);
    });

    /**
     * @given a broken rule, with the critical requirements or the whole check turned off
     * @when the report is checked
     * @then the check passes
     */
    test.each([{ failOnCriticalRequirements: false }, { enabled: false }])(
      'should pass a critical field that breaks its rule with %o',
      async (thresholds) => {
        const report = reportOf({ fields: [block({ facets: [] })] });

        expect((await check({ report, thresholds })).failures).toEqual([]);
      },
    );
  });

  describe('an exception to a critical field rule', () => {
    const rule = { exceptions: [{ targetEnv: 'undeployed', reason: 'no data there' }] };
    const notChecked = 'critical field Query.block not checked on undeployed: no data there';

    /**
     * @given a rule with an exception for the target env, and a field that breaks it
     * @when the report is checked
     * @then the check passes, and prints the exception with its reason
     */
    test('should report the reason instead of failing on that target env', async () => {
      const report = reportOf({ fields: [block({ status: 'missing', facets: [], projects: [] })] });
      const { failures, notices } = await check({ report, rule });

      expect(failures).toEqual([]);
      expect(notices).toContain(notChecked);
      expect(notices.join()).not.toContain('can go');
    });

    /**
     * @given the same rule and field, on another target env
     * @when the report is checked
     * @then the rule applies
     */
    test('should not apply on another target env', async () => {
      const report = reportOf({ fields: [block({ facets: ['positive'] })], targetEnv: 'preview' });
      const { failures, notices } = await check({ report, rule });

      expect(failures).toEqual(['critical field Query.block missing required facet: negative']);
      expect(notices).not.toContain(notChecked);
    });

    /**
     * @given an excepted field that is covered, with all or only a part of its rule met
     * @when the report is checked
     * @then the check says that the exception can go, and what is still missing
     */
    test('should say when the exception is no longer needed', async () => {
      const covered =
        'critical field Query.block is covered on undeployed now: its exception can go';
      const met = await check({ rule });
      const report = reportOf({ fields: [block({ facets: ['positive'] })] });
      const partlyMet = await check({ report, rule });

      expect(met.notices).toEqual(expect.arrayContaining([notChecked, covered]));
      expect(partlyMet.failures).toEqual([]);
      expect(partlyMet.notices).toContain(
        `${covered}, once the rest of its rule is met (missing required facet: negative)`,
      );
    });

    /**
     * @given an exception with an empty reason
     * @when the report is checked
     * @then the check fails, although the field meets its rule
     */
    test('should fail without a reason', async () => {
      const exceptions = [{ targetEnv: 'undeployed', reason: ' ' }];

      expect((await check({ rule: { exceptions } })).failures).toEqual([
        'critical field Query.block has an exception without a target env or a reason',
      ]);
    });
  });

  describe('the comparison with a baseline', () => {
    /**
     * @given a report with a regression and a broken critical rule
     * @when the report is checked
     * @then both are in the result
     */
    test('should list regressions and broken rules together', async () => {
      const report = reportOf({ fields: [block({ status: 'partial', facets: ['negative'] })] });
      const baseline = baselineOf({ rootFields: { 'Query.block': 'covered' } });

      expect((await check({ report, baseline })).failures).toEqual([
        'root field got worse: Query.block was covered, is now partial',
        'critical field Query.block missing required facet: positive',
      ]);
    });

    /**
     * @given a report with the same coverage as the baseline
     * @when the report is checked
     * @then the check passes with nothing left unchecked
     */
    test('should pass when nothing got worse', async () => {
      const baseline = baselineOf({ rootFields: { 'Query.block': 'covered' } });
      const { failures, notChecked } = await check({ baseline });

      expect(failures).toEqual([]);
      expect(notChecked).toBeUndefined();
    });

    /**
     * @given a baseline file that is not JSON or not a baseline, and a broken critical rule
     * @when the report is checked
     * @then the failure names the file and the command that creates it, next to the other results
     */
    test.each([
      { content: 'text that is not JSON', text: '{ "context": ' },
      { content: 'a coverage report', text: JSON.stringify(reportOf()) },
      {
        content: 'a status that is not known',
        text: JSON.stringify({ ...baselineOf(), rootFields: { 'Query.block': 'toString' } }),
      },
      {
        content: 'an argument that is not a string',
        text: JSON.stringify({ ...baselineOf(), arguments: [1] }),
      },
      {
        content: 'a nested field that is not a string',
        text: JSON.stringify({ ...baselineOf(), nestedFields: [{}] }),
      },
    ])('should fail when the baseline file holds $content', async ({ text }) => {
      await writeFile(file('baseline.json'), text);
      const report = reportOf({ fields: [block({ facets: ['positive'] })] });
      const { failures, headline } = await check({ report });

      expect(headline).toHaveLength(4);
      expect(failures).toEqual([
        `${file('baseline.json')} is not a baseline: create it with coverage:baseline`,
        'critical field Query.block missing required facet: negative',
      ]);
    });

    /**
     * @given a baseline path passed by the caller, where there is no file
     * @when the report is checked
     * @then it fails instead of skipping the comparison
     */
    test('should fail when the requested baseline does not exist', async () => {
      await expect(check({ baselinePath: file('gone.json') })).rejects.toThrow('No baseline at');
    });
  });

  describe('the report to check', () => {
    /**
     * @given a report with totals
     * @when it is checked
     * @then the result has the headline numbers
     */
    test('should return the headline numbers', async () => {
      expect((await check()).headline).toEqual([
        'Root fields exercised: 2 of 4 (50.00%)',
        'Root fields covered: 1 of 4 (25.00%)',
        'Arguments covered: 3 of 4 (75.00%)',
        'Nested fields covered: 1 of 2 (50.00%)',
      ]);
    });

    /**
     * @given an older report, and a `latest-run.json` that points at a newer, failing one
     * @when the check runs
     * @then the newer report is checked
     */
    test('should check the report of the latest run instead of an older one', async () => {
      await writeJson(file('output/new/coverage.json'), reportOf());
      await writeJson(file('output/latest-run.json'), { outputDir: 'output/new' });

      expect((await check()).failures).toEqual([
        'critical field missing from schema report: Query.block',
      ]);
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
