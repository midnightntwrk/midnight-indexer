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
  type Mutation { connect: String  disconnect: Unit! }
  type Subscription { blocks(from: Int, limit: Int): Block! }
  type Block { hash: String  height: Int }
  scalar Unit
`;
const HELPERS = `
export const GET_BLOCK = \`query { block }\`;
export const GET_SPO_COUNT = \`query { spoCount }\`;
`;

const operation = (
  document: string,
  outcomes: RecordedOperation['outcomes'] = {},
  phase: RecordedOperation['phase'] = 'test',
): RecordedOperation => ({ transport: 'http', document, phase, outcomes });

describe('API coverage generator', () => {
  let root: string;

  /**
   * Generates a report for one test file whose tests recorded the given operations. As in
   * vitest, the run succeeds unless a test failed; pass `success` for a failed hook or file.
   */
  async function generate(
    tests: Record<string, RecordedOperation[] | undefined>,
    {
      statuses = {},
      success = !Object.values(statuses).includes('failed'),
      labels = {},
    }: {
      statuses?: Record<string, string>;
      success?: boolean;
      labels?: Record<string, string[]>;
    } = {},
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
              meta: { graphqlOperations, custom: { labels: labels[title] } },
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
        'Mutation.disconnect': [],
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

  describe('a result file with different outcomes per field', () => {
    /** The status and facets of each field that a passed test queried. */
    const exercised = ({ report }: Awaited<ReturnType<typeof generate>>) =>
      Object.fromEntries(
        report.fields
          .filter(({ status }) => status !== 'missing')
          .map(({ rootType, field, status, facets }) => [
            `${rootType}.${field}`,
            { status, facets },
          ]),
      );

    /**
     * @given one test that got data for `block`, and an error for `spoCount`
     * @when the report is generated
     * @then each field has its own facet and status
     */
    test('should compute the facets of a test separately for each field', async () => {
      const result = await generate({
        'should return the block': [
          operation('{ block spoCount }', { block: ['data'], spoCount: ['error'] }),
        ],
      });

      expect(exercised(result)).toEqual({
        'Query.block': { status: 'covered', facets: ['positive'] },
        'Query.spoCount': { status: 'partial', facets: ['negative'] },
      });
    });

    /**
     * @given a test titled "invalid" that received data, and no error
     * @when the report is generated
     * @then the field is positive and covered, whatever the title says
     */
    test('should ignore the words of the test title', async () => {
      const result = await generate({
        'should reject an invalid schema on an empty stream': [
          operation('{ block }', { block: ['data'] }),
        ],
      });

      expect(exercised(result)).toEqual({
        'Query.block': { status: 'covered', facets: ['positive'] },
      });
    });

    /**
     * @given a test that sent several operations for one field, with data, an error and an empty reply
     * @when the report is generated
     * @then the field has the facet of each outcome
     */
    test('should combine the outcomes of every operation of a test', async () => {
      const result = await generate({
        a: [
          operation('{ block }', { block: ['data'] }),
          operation('{ b: block }', { block: ['error'] }),
          operation('{ c: block }', { block: ['empty'] }),
        ],
      });

      expect(exercised(result)).toEqual({
        'Query.block': { status: 'covered', facets: ['positive', 'negative', 'empty'] },
      });
    });

    /**
     * @given a subscription that delivered an event, or nothing
     * @when the report is generated
     * @then only the one that delivered an event is streaming and covered
     */
    test.each([
      { outcome: 'data', status: 'covered', facets: ['positive', 'streaming'] },
      { outcome: 'none', status: 'partial', facets: [] },
    ] as const)(
      'should report a subscription as $status when its outcome is $outcome',
      async ({ outcome, status, facets }) => {
        const result = await generate({
          'should stream blocks': [operation('subscription { blocks }', { blocks: [outcome] })],
        });

        expect(exercised(result)).toEqual({ 'Subscription.blocks': { status, facets } });
      },
    );

    /**
     * @given a `disconnect` that succeeded, so its `Unit` reply is null, or that failed
     * @when the report is generated
     * @then the success covers the field, and the failure does not
     */
    test.each([
      { outcome: 'empty', status: 'covered', facets: ['positive'] },
      { outcome: 'error', status: 'partial', facets: ['negative'] },
    ] as const)(
      'should report disconnect as $status when its outcome is $outcome',
      async ({ outcome, status, facets }) => {
        const result = await generate({
          a: [operation('mutation { disconnect }', { disconnect: [outcome] })],
        });

        expect(exercised(result)).toEqual({ 'Mutation.disconnect': { status, facets } });
      },
    );

    /**
     * @given a labelled test that queried `block`, whose suite queried `spoCount` in a beforeAll
     * @when the report is generated
     * @then the label adds its facet to `block` only
     */
    test('should apply a label to the fields the test itself queried', async () => {
      const result = await generate(
        {
          a: [
            operation('{ spoCount }', { spoCount: ['data'] }, 'setup'),
            operation('{ block }', { block: ['data'] }),
          ],
        },
        { labels: { a: ['Query', 'SchemaValidation'] } },
      );

      expect(exercised(result)).toEqual({
        'Query.block': { status: 'covered', facets: ['positive', 'schemaValidation'] },
        'Query.spoCount': { status: 'covered', facets: ['positive'] },
      });
    });

    /**
     * @given a field for which one passed test got an error, and another an empty reply
     * @when the report is generated
     * @then every report lists it as partial, with what the tests got instead of data
     */
    test('should say in every report why a field is partial', async () => {
      const { report, outputDir } = await generate({
        a: [operation('{ block }', { block: ['error'] })],
        b: [operation('{ block }', { block: ['empty'] })],
        c: [operation('{ spoCount }', { spoCount: ['data'] })],
      });

      const reason = 'no passed test received data, they got: errors, empty results';
      expect(report.partials).toEqual([{ rootType: 'Query', field: 'block', reason }]);
      expect(report.gaps).not.toContainEqual(expect.objectContaining({ field: 'block' }));
      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      expect(await read('coverage.md')).toContain(`- Query.block (${reason})`);
      expect(await read('report.html')).toContain(`<tr><td>Query.block</td><td>${reason}</td></tr>`);
    });
  });

  describe('the totals of a report', () => {
    /**
     * @given a schema with 6 root fields, of which one is covered and one is partial
     * @when the report is generated
     * @then every report shows 2 exercised and 1 covered, in total, per root type and per area
     */
    test('should show both the exercised and the covered fields', async () => {
      const { report, outputDir } = await generate({
        a: [operation('{ block spoCount }', { block: ['data'], spoCount: ['empty'] })],
      });

      expect(report.summary).toMatchObject({
        totalFields: 6,
        exercisedFields: 2,
        coveredFields: 1,
        percentExercised: (2 / 6) * 100,
        percentCovered: (1 / 6) * 100,
      });
      const queries = { total: 3, covered: 1, partial: 1, missing: 1, exercised: 2 };
      expect(report.summary.byRootType.Query).toMatchObject(queries);
      expect(report.summary.byArea.unclassified).toMatchObject(queries);

      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      const markdown = await read('coverage.md');
      const text =
        'total=3, exercised=2, covered=1, partial=1, missing=1, exercised_percent=66.67, covered_percent=33.33';
      expect(markdown).toContain(
        '- fields: total=6, exercised=2, covered=1, partial=1, missing=4, exercised_percent=33.33, covered_percent=16.67',
      );
      expect(markdown).toContain(`- Query: ${text}`);
      expect(markdown).toContain(`  - unclassified: ${text}`);
      const html = await read('report.html');
      const cells =
        '<td>3</td><td>2</td><td>1</td><td>1</td><td>1</td><td>66.67</td><td>33.33</td></tr>';
      expect(html).toContain('<strong>Exercised %</strong><div>33.33</div>');
      expect(html).toContain(`<tr><td>Query</td>${cells}`);
      expect(html).toContain(`<tr><td>unclassified</td>${cells}`);
    });
  });

  describe('the arguments and nested fields of a report', () => {
    /**
     * @given a passed test that supplied one of two arguments and selected one of two fields, and
     *   a failed test that used the others and an unknown field
     * @when the report is generated
     * @then every report shows the totals and the uncovered names, apart from the root fields
     */
    test('should show what is covered and list what is not', async () => {
      const data: RecordedOperation['outcomes'] = { blocks: ['data'] };
      const { report, outputDir } = await generate(
        {
          passed: [operation('subscription { blocks(from: 0) { hash } }', data)],
          failed: [operation('subscription { blocks(limit: 0) { height nope } }', data)],
        },
        { statuses: { failed: 'failed' } },
      );

      const stats = { total: 2, covered: 1, uncovered: 1, percentCovered: 50 };
      expect(report.summary).toMatchObject({
        totalFields: 6,
        coveredFields: 1,
        arguments: stats,
        nestedFields: stats,
      });
      expect(report.arguments).toEqual([
        { name: 'Subscription.blocks', ...stats, coveredItems: ['from'], uncoveredItems: ['limit'] },
      ]);
      expect(report.nestedFields).toEqual([
        { name: 'Block', ...stats, coveredItems: ['hash'], uncoveredItems: ['height'] },
      ]);
      const testIds = ['qa/tests/tests/smoke/block.test.ts#failed'];
      expect(report.diagnostics.testedUnknownArgumentsAndFields).toEqual([
        { name: 'Block.nope', testIds },
      ]);

      const read = (name: string) => readFile(path.join(outputDir, name), 'utf8');
      const markdown = await read('coverage.md');
      const totals = 'total=2, covered=1, uncovered=1, covered_percent=50.00';
      expect(markdown).toContain(`- Root-field arguments: ${totals}`);
      expect(markdown).toContain(`- Nested output fields: ${totals}`);
      expect(markdown.split('\n').filter((line) => line === 'Fully covered: none')).toHaveLength(2);
      expect(markdown).toContain('| Subscription.blocks | 1/2 | limit |');
      expect(markdown).toContain('| Block | 1/2 | height |');
      expect(markdown).toContain(`- Block.nope\n  - ${testIds[0]}`);
      const html = await read('report.html');
      const cells = '<td>2</td><td>1</td><td>1</td><td>50.00</td></tr>';
      expect(html).toContain(`<tr><td>Root-field arguments</td>${cells}`);
      expect(html).toContain(`<tr><td>Nested output fields</td>${cells}`);
      expect(html).toContain('<tr><td>Subscription.blocks</td><td>1/2</td><td>limit</td></tr>');
      expect(html).toContain('<tr><td>Block</td><td>1/2</td><td>height</td></tr>');
    });

    /**
     * @given a passed test that used every argument and nested field
     * @when the report is generated
     * @then the Markdown and HTML reports name the fully covered root field and type
     */
    test('should name the groups that are fully covered', async () => {
      const { outputDir } = await generate({
        passed: [
          operation('subscription { blocks(from: 0, limit: 0) { hash height } }', {
            blocks: ['data'],
          }),
        ],
      });

      for (const name of ['coverage.md', 'report.html']) {
        const text = await readFile(path.join(outputDir, name), 'utf8');
        expect(text).toContain('Fully covered: Subscription.blocks');
        expect(text).toContain('Fully covered: Block');
      }
    });
  });

  describe('a result file with tests that did not pass', () => {
    const query = [operation('{ block }', { block: ['data'] })];
    const idOf = (title: string) => `qa/tests/tests/smoke/block.test.ts#${title}`;

    /**
     * @given a field queried by a passed test that got data and by a failed test that got an error
     * @when the report is generated
     * @then the support and the facets of the field come from the passed test only
     */
    test('should ignore a failed test when another test of the field passed', async () => {
      const { report } = await generate(
        {
          'should return the block': query,
          'should reject an invalid block': [operation('{ block }', { block: ['error'] })],
        },
        { statuses: { 'should reject an invalid block': 'failed' } },
      );

      const block = report.fields.find(({ field }) => field === 'block');
      expect(block?.supportingTests.map(({ testId }) => testId)).toEqual([
        idOf('should return the block'),
      ]);
      expect(block?.facets).toEqual(['positive']);
      expect(block?.projects).toEqual(['smoke']);
      expect(report.diagnostics.fieldsWithTestsNotPassed).toEqual([]);
    });

    /**
     * @given a run where no test passed, and `block` was queried by one test of each other status
     * @when the report is generated
     * @then nothing is covered, and `block` is listed with each test and its status
     */
    test('should report a field as missing when none of its tests passed', async () => {
      const { report, outputDir } = await generate(
        { 'a <b> & c': query, skipped: query, todo: query, unfinished: query },
        { statuses: { 'a <b> & c': 'failed', skipped: 'skipped', todo: 'todo', unfinished: 'pending' } },
      );

      expect(report.summary).toMatchObject({ coveredFields: 0, partialFields: 0, missingFields: 6 });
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
      expect(report.diagnostics.fieldsWithTestsNotPassed).toEqual([
        {
          rootType: 'Query',
          field: 'block',
          fieldStatus: 'missing',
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
      expect(markdown).toContain(`- Query.block (missing)\n  - failed: ${idOf('a <b> & c')}`);
      const html = await readFile(path.join(outputDir, 'report.html'), 'utf8');
      expect(html).toContain(
        `<tr><td>Query.block</td><td>missing</td><td>failed</td><td>${idOf('a &lt;b&gt; &amp; c')}</td></tr>`,
      );
    });

    /**
     * @given fields whose passed test got no data, and failed tests that got data or did not
     * @when the report is generated
     * @then each partial field is listed with the failed test that would have covered it only
     */
    test('should name the failed tests that would have covered a partial field', async () => {
      const { report, outputDir } = await generate(
        {
          passed: [
            operation('{ block }', { block: ['error'] }),
            operation('mutation { disconnect }', { disconnect: ['error'] }),
          ],
          'failed with data': query,
          'failed with an error': [operation('{ block }', { block: ['error'] })],
          'failed after disconnect': [
            operation('mutation { disconnect }', { disconnect: ['empty'] }),
          ],
        },
        {
          statuses: {
            'failed with data': 'failed',
            'failed with an error': 'failed',
            'failed after disconnect': 'failed',
          },
        },
      );

      expect(report.diagnostics.fieldsWithTestsNotPassed).toEqual([
        {
          rootType: 'Mutation',
          field: 'disconnect',
          fieldStatus: 'partial',
          tests: [{ testId: idOf('failed after disconnect'), status: 'failed' }],
        },
        {
          rootType: 'Query',
          field: 'block',
          fieldStatus: 'partial',
          tests: [{ testId: idOf('failed with data'), status: 'failed' }],
        },
      ]);
      expect(await readFile(path.join(outputDir, 'coverage.md'), 'utf8')).toContain(
        `- Query.block (partial)\n  - failed: ${idOf('failed with data')}`,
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
        { statuses: Object.fromEntries(titles.map((title, index) => [title, statuses[index]])) },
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
        { statuses: { stopped: 'skipped' }, success },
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
        { statuses: { 'skipped late': 'skipped', 'spoCount a': 'skipped', 'spoCount b': 'skipped', c: 'todo' } },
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
        { statuses: { failed: 'failed' } },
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
        generate({ a: undefined, b: undefined }, { statuses: statuses as Record<string, string>, success }),
      ).rejects.toThrow(/failed hook/);
    });
  });
});
