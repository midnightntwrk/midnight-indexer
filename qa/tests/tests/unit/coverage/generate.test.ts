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

  /** Generates a report for one test file whose tests recorded the given operations. */
  async function generate(tests: Record<string, RecordedOperation[] | undefined>) {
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
        success: true,
        testResults: [
          {
            name: file('qa/tests/tests/smoke/block.test.ts'),
            assertionResults: Object.entries(tests).map(([title, graphqlOperations]) => ({
              title,
              fullName: title,
              status: 'passed',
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

  describe('a result file without any recorded operation', () => {
    /**
     * @given a run whose tests recorded nothing
     * @when the report is generated
     * @then generation fails with the reason, instead of reporting 0%
     */
    test('should fail with an explanation when no test recorded an operation', async () => {
      await expect(generate({ 'should return the block': undefined })).rejects.toThrow(
        /No recorded GraphQL operation in .*results\.json/,
      );
    });
  });
});
