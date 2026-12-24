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

import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';
import { generateCoverageReport } from '../../../coverage/src/generate';

const SCHEMA = `
  type Query { block: String  spoCount: Int  spoList: [String!]! }
  type Mutation { connect: String }
  type Subscription { blocks: String }
`;
const HELPERS = `
export const GET_BLOCK = \`query { block }\`;
export const GET_SPO_COUNT = \`query { spoCount }\`;
`;

const operation = (
  document: string,
  outcomes: RecordedOperation['outcomes'] = {},
): RecordedOperation => ({ transport: 'http', document, phase: 'test', outcomes });

describe('API coverage generator', () => {
  let root: string;

  /**
   * Generates a report for one test file whose tests recorded the given operations. As in
   * vitest, the run succeeds unless a test failed; pass `success` for a failed hook or file.
   */
  async function generate(
    tests: Record<string, RecordedOperation[] | undefined>,
    statuses: Record<string, string> = {},
    success = !Object.values(statuses).includes('failed'),
  ) {
    const file = (name: string) => path.join(root, name);
    await mkdir(file('helpers'), { recursive: true });
    await writeFile(file('schema.graphql'), SCHEMA);
    await writeFile(file('helpers/queries.ts'), HELPERS);
    await writeFile(file('areas.json'), '{}');
    await writeFile(
      file('results.json'),
      JSON.stringify({
        numTotalTestSuites: 1,
        numTotalTests: Object.keys(tests).length,
        success,
        testResults: [
          {
            name: file('qa/tests/tests/smoke/block.test.ts'),
            assertionResults: Object.entries(tests).map(([title, graphqlOperations]) => ({
              title,
              fullName: title,
              status: statuses[title] ?? 'passed',
              meta: { graphqlOperations },
            })),
          },
        ],
      }),
    );
    return generateCoverageReport({
      repoRoot: root,
      schemaPath: file('schema.graphql'),
      operationDirPath: file('helpers'),
      testResultsPath: file('results.json'),
      outputDir: file('output'),
      facetKeywordsPath: path.resolve('coverage/config/facet-keywords.json'),
      fieldAreasPath: file('areas.json'),
    });
  }

  beforeEach(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'api-coverage-'));
  });
  afterEach(async () => {
    await rm(root, { recursive: true, force: true });
  });

  describe('a result file with recorded operations', () => {
    /**
     * @given a test that queried `b: block`, and one named after `spoCount` that queried nothing
     * @when the report is generated
     * @then only `block` is supported, by the test that queried it
     */
    test('should credit a field only to the tests that queried it', async () => {
      const { report } = await generate({
        'should return the latest one': [
          operation('{ b: block }', { block: ['data'] }),
          operation('{ block }', { block: ['empty'] }),
        ],
        'should return the spoCount': undefined,
      });

      const support = Object.fromEntries(
        report.fields.map(({ rootType, field, supportingTests }) => [
          `${rootType}.${field}`,
          supportingTests.map(({ fullName, project }) => `${project}: ${fullName}`),
        ]),
      );
      expect(support).toEqual({
        'Mutation.connect': [],
        'Query.block': ['smoke: should return the latest one'],
        'Query.spoCount': [],
        'Query.spoList': [],
        'Subscription.blocks': [],
      });
      expect(report.diagnostics.orphanOperationFields).toEqual([
        { rootType: 'Query', field: 'spoCount' },
      ]);
    });

    /**
     * @given a test that sent an unknown field and a text that is not GraphQL
     * @when the report is generated
     * @then both are listed in the diagnostics with the test that sent them
     */
    test('should report unknown fields and unparsable operations', async () => {
      const { report, outputDir } = await generate({
        'should fail': [operation('{ nope }', { nope: ['error'] }), operation('<unparsable>')],
      });

      const testId = 'qa/tests/tests/smoke/block.test.ts#should fail';
      expect(report.diagnostics.testedUnknownSchemaFields).toEqual([
        { rootType: 'Query', field: 'nope', testIds: [testId] },
      ]);
      expect(report.diagnostics.unparsableOperations).toEqual([{ testId, count: 1 }]);
      const markdown = await readFile(path.join(outputDir, 'coverage.md'), 'utf8');
      expect(markdown).toContain(`- Query.nope\n  - ${testId}`);
    });
  });

  describe('a result file with tests that did not pass', () => {
    const query = [operation('{ block }', { block: ['data'] })];
    const idOf = (title: string) => `qa/tests/tests/smoke/block.test.ts#${title}`;

    /**
     * @given a field queried by a passed and by a failed test, whose names imply different facets
     * @when the report is generated
     * @then the support and the facets of the field come from the passed test only
     */
    test('should ignore a failed test when another test of the field passed', async () => {
      const { report } = await generate(
        { 'should return the block': query, 'should reject an invalid block': query },
        { 'should reject an invalid block': 'failed' },
      );

      const block = report.fields.find(({ field }) => field === 'block');
      expect(block?.supportingTests.map(({ testId }) => testId)).toEqual([
        idOf('should return the block'),
      ]);
      expect(block?.facets).toEqual(['positive']);
      expect(block?.projects).toEqual(['smoke']);
      expect(report.diagnostics.fieldsWithoutPassedTest).toEqual([]);
    });

    /**
     * @given a run where no test passed, and `block` was queried by one test of each other status
     * @when the report is generated
     * @then nothing is covered, and `block` is listed with each test and its status
     */
    test('should report a field as missing when none of its tests passed', async () => {
      const { report, outputDir } = await generate(
        { 'a <b> & c': query, skipped: query, todo: query, unfinished: query },
        { 'a <b> & c': 'failed', skipped: 'skipped', todo: 'todo', unfinished: 'pending' },
      );

      expect(report.summary).toMatchObject({ coveredFields: 0, partialFields: 0, missingFields: 5 });
      expect(report.fields.find(({ field }) => field === 'block')).toMatchObject({
        status: 'missing',
        projects: [],
        facets: [],
        supportingTests: [],
      });
      expect(report.gaps).toContainEqual({
        rootType: 'Query',
        field: 'block',
        reason: 'only tests that did not pass queried it',
      });
      expect(report.diagnostics.fieldsWithoutPassedTest).toEqual([
        {
          rootType: 'Query',
          field: 'block',
          tests: [
            { testId: idOf('a <b> & c'), status: 'failed' },
            { testId: idOf('skipped'), status: 'skipped' },
            { testId: idOf('todo'), status: 'todo' },
            { testId: idOf('unfinished'), status: 'unknown' },
          ],
        },
      ]);
      expect(report.diagnostics.orphanOperationFields).toEqual([
        { rootType: 'Query', field: 'spoCount' },
      ]);

      const markdown = await readFile(path.join(outputDir, 'coverage.md'), 'utf8');
      expect(markdown).toContain(`- Query.block\n  - failed: ${idOf('a <b> & c')}`);
      const html = await readFile(path.join(outputDir, 'report.html'), 'utf8');
      expect(html).toContain(
        `<tr><td>Query.block</td><td>failed</td><td>${idOf('a &lt;b&gt; &amp; c')}</td></tr>`,
      );
    });

    /**
     * @given a run with a different number of tests for each status
     * @when the report is generated
     * @then the JSON, Markdown and HTML reports show the same totals
     */
    test('should show the number of tests per status in every report', async () => {
      const statuses = ['failed', 'skipped', 'skipped', 'todo', 'todo', 'todo'];
      const titles = statuses.map((status, index) => `${status} ${index}`);
      const { outputDir } = await generate(
        { passed: query, ...Object.fromEntries(titles.map((title) => [title, undefined])) },
        Object.fromEntries(titles.map((title, index) => [title, statuses[index]])),
      );

      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      const json = JSON.parse(await read('coverage.json'));
      expect(json.metadata.testRunContext).toMatchObject({
        totalTests: 7,
        testsByStatus: { passed: 1, failed: 1, skipped: 2, todo: 3, unknown: 0 },
      });
      expect(await read('coverage.md')).toContain(
        '- tests: total=7, passed=1, failed=1, skipped=2, todo=3, unknown=0, run_success=false',
      );
      expect(await read('report.html')).toContain(
        '<tr><td>7</td><td>1</td><td>1</td><td>2</td><td>3</td><td>0</td><td>no</td></tr>',
      );
    });

    /**
     * @given a run without a failed test, which either succeeded or had a failed hook
     * @when the report is generated
     * @then the Markdown and HTML reports show whether the run succeeded
     */
    test.each([
      { success: true, html: 'yes' },
      { success: false, html: 'no' },
    ])('should show run success as $success when no test failed', async ({ success, html }) => {
      const { outputDir } = await generate(
        { passed: query, stopped: undefined },
        { stopped: 'skipped' },
        success,
      );

      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      expect(await read('coverage.md')).toContain(
        `passed=1, failed=0, skipped=1, todo=0, unknown=0, run_success=${success}`,
      );
      expect(await read('report.html')).toContain(
        `<tr><td>2</td><td>1</td><td>0</td><td>1</td><td>0</td><td>0</td><td>${html}</td></tr>`,
      );
    });

    /**
     * @given skipped and todo tests that recorded nothing, and a skipped one that sent a query
     * @when the report is generated
     * @then every report counts those that recorded nothing, and claims no field for them
     */
    test('should count the skipped and todo tests that recorded nothing', async () => {
      const { report, outputDir } = await generate(
        { passed: query, 'skipped late': query, 'spoCount a': undefined, 'spoCount b': [], c: undefined },
        { 'skipped late': 'skipped', 'spoCount a': 'skipped', 'spoCount b': 'skipped', c: 'todo' },
      );

      const testFile = 'qa/tests/tests/smoke/block.test.ts';
      expect(report.diagnostics.testsNotRun).toEqual([{ testFile, skipped: 2, todo: 1 }]);
      expect(report.gaps).toContainEqual({
        rootType: 'Query',
        field: 'spoCount',
        reason: 'no test that ran queried it',
      });
      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      expect(await read('coverage.md')).toContain(`- ${testFile}: skipped=2, todo=1`);
      expect(await read('report.html')).toContain(
        `<tr><td>${testFile}</td><td>2</td><td>1</td></tr>`,
      );
    });

    /**
     * @given a run where every test passed or failed
     * @when the report is generated
     * @then no file is listed as having tests that did not run
     */
    test('should leave out files without a skipped or todo test', async () => {
      const { report } = await generate(
        { passed: query, failed: undefined },
        { failed: 'failed' },
      );

      expect(report.diagnostics.testsNotRun).toEqual([]);
    });
  });

  describe('a result file without any recorded operation', () => {
    /**
     * @given a run whose tests recorded nothing
     * @when the report is generated
     * @then generation fails with the reason, instead of reporting 0%
     */
    test('should fail with an explanation when no test recorded an operation', async () => {
      await expect(generate({ 'should return the block': undefined })).rejects.toThrow(
        /No recorded GraphQL operation in .*results\.json.*generate again\.$/,
      );
    });

    /**
     * @given a run that recorded nothing, and that did not succeed or where no test passed
     * @when the report is generated
     * @then the reason also mentions failed hooks
     */
    test.each([
      { run: 'the run did not succeed', statuses: { b: 'skipped' }, success: false },
      { run: 'no test passed', statuses: { a: 'skipped', b: 'skipped' }, success: true },
    ])('should mention failed hooks when $run', async ({ statuses, success }) => {
      await expect(
        generate({ a: undefined, b: undefined }, statuses as Record<string, string>, success),
      ).rejects.toThrow(/failed hook/);
    });
  });
});
