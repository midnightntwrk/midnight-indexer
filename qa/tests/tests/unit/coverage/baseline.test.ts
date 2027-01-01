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

import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';
import { compareWithBaseline, toBaseline } from '../../../coverage/src/baseline';
import { createBaseline } from '../../../coverage/src/create-baseline';
import { writeJson } from '../../../coverage/src/io';
import { baselineOf, field, group, reportOf } from './fixtures/report';

describe('API coverage baseline', () => {
  describe('created from reports', () => {
    /**
     * @given two runs that cover different fields, arguments and nested fields
     * @when a baseline is created from them
     * @then it keeps what both cover, sorted, with the lowest status of each root field
     */
    test('should keep only what every run covers', () => {
      const first = reportOf({
        fields: [field('Query.block'), field('Query.a'), field('Query.spoList')],
        args: [group('Query.block', ['offset.height', 'offset'], ['offset.hash'])],
        nestedFields: [group('Block', ['height', 'hash'], [])],
      });
      const second = reportOf({
        fields: [
          field('Query.block', { status: 'partial' }),
          field('Query.a'),
          field('Query.spoList', { status: 'missing' }),
        ],
        args: [group('Query.block', ['offset', 'offset.hash', 'offset.height'], [])],
        nestedFields: [group('Block', ['hash'], ['height'])],
      });
      const expected = baselineOf({
        rootFields: { 'Query.a': 'covered', 'Query.block': 'partial', 'Query.spoList': 'missing' },
        arguments: ['Query.block(offset)', 'Query.block(offset.height)'],
        nestedFields: ['Block.hash'],
      });

      expect(toBaseline([first, second])).toEqual(expected);
      expect(toBaseline([second, first])).toEqual(expected);
      expect(Object.keys(toBaseline([first, second]).rootFields)).toEqual([
        'Query.a',
        'Query.block',
        'Query.spoList',
      ]);
    });

    /**
     * @given two runs of different projects or target envs, or a run of an unknown target env
     * @when a baseline is created from them
     * @then it fails, because their intersection would say nothing useful
     */
    test('should refuse runs that do not match', () => {
      const run = reportOf();

      expect(() => toBaseline([run, reportOf({ detectedProjects: ['smoke'] })])).toThrow(
        'runs of the same projects, target env and API version',
      );
      expect(() => toBaseline([run, reportOf({ targetEnv: 'preview' })])).toThrow(
        '- target env undeployed, API version v4, projects integration, smoke\n' +
          '- target env preview, API version v4, projects integration, smoke',
      );
      const unknownEnv = reportOf();
      unknownEnv.metadata.testRunContext.targetEnv = undefined;
      expect(() => toBaseline([unknownEnv])).toThrow('--target-env');
    });
  });

  describe('created from result files', () => {
    let root: string;
    const file = (name: string) => path.join(root, name);

    beforeEach(async () => {
      root = await mkdtemp(path.join(tmpdir(), 'api-coverage-baseline-'));
    });
    afterEach(async () => {
      await rm(root, { recursive: true, force: true });
    });

    /** Writes the results of a run in which one passed test sent these operations. */
    async function writeResults(name: string, operations: RecordedOperation[]) {
      await writeJson(file(name), {
        numTotalTestSuites: 1,
        numTotalTests: 1,
        success: true,
        testResults: [
          {
            name: file('qa/tests/tests/smoke/block.test.ts'),
            assertionResults: [
              {
                title: 'a',
                fullName: 'a',
                status: 'passed',
                meta: { graphqlOperations: operations },
              },
            ],
          },
        ],
      });
      return file(name);
    }

    /**
     * @given the result files of two runs, of which one got no data for a field
     * @when the baseline is created
     * @then the file has the intersection, and nothing that names the machine, branch or time
     */
    test('should write the intersection of the runs and no other file', async () => {
      const operation = (
        document: string,
        outcomes: RecordedOperation['outcomes'],
      ): RecordedOperation => ({ transport: 'http', document, phase: 'test', outcomes });
      const block = operation('query { block(height: 0) { hash } }', { block: ['data'] });
      await mkdir(file('helpers'));
      await writeFile(
        file('schema.graphql'),
        'type Query { block(height: Int): Block  count: Int }  type Block { hash: String  id: Int }',
      );
      await writeJson(file('areas.json'), {});

      await createBaseline({
        repoRoot: root,
        schemaPath: file('schema.graphql'),
        operationDirPath: file('helpers'),
        fieldAreasPath: file('areas.json'),
        targetEnv: 'undeployed',
        indexerApiVersion: 'v4',
        testResultsPaths: [
          await writeResults('1.json', [block, operation('query { count }', { count: ['data'] })]),
          await writeResults('2.json', [block, operation('query { count }', { count: ['error'] })]),
        ],
        baselinePath: file('baseline.json'),
      });

      expect(JSON.parse(await readFile(file('baseline.json'), 'utf8'))).toEqual({
        context: { targetEnv: 'undeployed', indexerApiVersion: 'v4', projects: ['smoke'] },
        rootFields: { 'Query.block': 'covered', 'Query.count': 'partial' },
        arguments: ['Query.block(height)'],
        nestedFields: ['Block.hash'],
      });
      expect((await readdir(root)).sort()).toEqual([
        '1.json',
        '2.json',
        'areas.json',
        'baseline.json',
        'helpers',
        'schema.graphql',
      ]);
    });
  });

  describe('compared with a report', () => {
    /**
     * @given a report with the same coverage as the baseline
     * @when they are compared
     * @then there is nothing to report, known gaps included
     */
    test('should pass when nothing changed', () => {
      const report = reportOf({
        fields: [field('Query.block'), field('Query.spoList', { status: 'missing' })],
        args: [group('Query.block', ['offset'], ['offset.hash'])],
        nestedFields: [group('Block', ['hash'], ['height'])],
      });

      expect(compareWithBaseline(report, toBaseline([report]))).toEqual({
        failures: [],
        notices: [],
      });
    });

    /**
     * @given root fields that went down one or two levels, and items that are not covered now
     * @when they are compared
     * @then each one is a failure that names it
     */
    test('should name every regression', () => {
      const report = reportOf({
        fields: [
          field('Query.a', { status: 'partial' }),
          field('Query.b', { status: 'missing' }),
          field('Query.c', { status: 'missing' }),
        ],
        args: [group('Query.a', [], ['offset.hash'])],
        nestedFields: [group('Block', [], ['author'])],
      });
      const baseline = baselineOf({
        rootFields: { 'Query.a': 'covered', 'Query.b': 'covered', 'Query.c': 'partial' },
        arguments: ['Query.a(offset.hash)'],
        nestedFields: ['Block.author'],
      });

      expect(compareWithBaseline(report, baseline)).toEqual({
        failures: [
          'root field got worse: Query.a was covered, is now partial',
          'root field got worse: Query.b was covered, is now missing',
          'root field got worse: Query.c was partial, is now missing',
          'argument no longer covered: Query.a(offset.hash)',
          'nested field no longer covered: Block.author',
        ],
        notices: [],
      });
    });

    /**
     * @given baseline items that the schema no longer has
     * @when they are compared
     * @then they are listed for removal and are not regressions
     */
    test('should not fail on items that left the schema', () => {
      const baseline = baselineOf({
        rootFields: { 'Query.old': 'covered' },
        arguments: ['Query.old(id)'],
        nestedFields: ['Old.id'],
      });

      expect(compareWithBaseline(reportOf(), baseline)).toEqual({
        failures: [],
        notices: [
          'remove from baseline, no longer in the schema: Query.old, Query.old(id), Old.id',
        ],
      });
    });

    /**
     * @given new root fields, of which one is covered, and other extra coverage
     * @when they are compared
     * @then the missing one is a notice, and the rest is a hint to refresh the baseline
     */
    test('should report new fields and extra coverage without failing', () => {
      const report = reportOf({
        fields: [
          field('Query.a'),
          field('Query.new', { status: 'missing' }),
          field('Query.newCovered'),
        ],
        args: [group('Query.a', ['id'])],
        nestedFields: [group('Block', ['hash'])],
      });

      expect(
        compareWithBaseline(report, baselineOf({ rootFields: { 'Query.a': 'partial' } })),
      ).toEqual({
        failures: [],
        notices: [
          'new root fields that no passed test queried: Query.new',
          'better than the baseline, refresh it to keep this: 4 item(s): ' +
            'Query.a (partial -> covered), Query.newCovered (new, covered), Query.a(id), Block.hash',
        ],
      });
    });

    /**
     * @given a report of another target env and API version, without a baseline project
     * @when they are compared
     * @then every difference is a failure, and no item is compared
     */
    test('should refuse to compare another context', () => {
      const report = reportOf({
        targetEnv: 'preview',
        indexerApiVersion: 'v5',
        detectedProjects: ['smoke'],
      });

      const { failures } = compareWithBaseline(
        report,
        baselineOf({ rootFields: { 'Query.a': 'covered' } }),
      );
      expect(failures).toEqual([
        'not comparable with the baseline: its target env is undeployed, the one of this run is preview',
        'not comparable with the baseline: its API version is v4, the one of this run is v5',
        'not comparable with the baseline: the run has no integration tests',
      ]);
    });

    /**
     * @given a report with one project more than the baseline
     * @when they are compared
     * @then the comparison goes ahead
     */
    test('should compare a run that holds more projects', () => {
      const report = reportOf({ detectedProjects: ['e2e', 'integration', 'smoke'] });

      expect(compareWithBaseline(report, baselineOf())).toEqual({ failures: [], notices: [] });
    });
  });
});
