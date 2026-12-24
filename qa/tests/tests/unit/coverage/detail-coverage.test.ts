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

import { buildSchema, parse } from 'graphql';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';
import { readRecordedEvidence } from '../../../coverage/src/recorded-evidence';
import { DetailCoverageCollector } from '../../../coverage/src/detail-coverage';
import type { DetailGroup, RootField } from '../../../coverage/src/types';

const SCHEMA = `
  type Query {
    block(offset: Offset, limit: Int): Block
    node: Node
    search(filter: Filter): [Result!]!
  }
  type Subscription { blocks(from: Int): Block! }
  input Offset @oneOf { hash: String  height: Int }
  input Filter { name: String  range: Range  tags: [Tag!]  and: [Filter!] }
  input Range { from: Int  to: Int }
  input Tag { key: String }
  interface Node { id: Int }
  type Block implements Node { id: Int  height: Int  parent: Block  at(height: Int): Block }
  type Account implements Node { id: Int  balance: Int }
  type Tip { height: Int }
  union Result = Account | Tip
  type Unreachable { id: Int }
`;
const ROOT_FIELDS: RootField[] = [
  { rootType: 'Query', field: 'block' },
  { rootType: 'Query', field: 'node' },
  { rootType: 'Query', field: 'search' },
  { rootType: 'Subscription', field: 'blocks' },
];

type Sent = Partial<Pick<RecordedOperation, 'variables' | 'outcomes'>> & { document: string };

const covered = (groups: DetailGroup[]) =>
  Object.fromEntries(
    groups
      .filter(({ coveredItems }) => coveredItems.length > 0)
      .map(({ name, coveredItems }) => [name, coveredItems]),
  );

function collect(...operations: Array<Sent & { passed?: boolean }>) {
  const collector = new DetailCoverageCollector(buildSchema(SCHEMA), ROOT_FIELDS);
  operations.forEach(({ document, variables = {}, outcomes = {}, passed = true }, index) =>
    collector.add(
      { document: parse(document), variables, outcomes },
      { testId: `test ${index + 1}`, passed },
    ),
  );
  const result = collector.result();
  return {
    result,
    arguments: covered(result.arguments),
    nestedFields: covered(result.nestedFields),
    unknown: result.unknownItems,
  };
}

describe('argument and nested field coverage', () => {
  describe('the items of a schema', () => {
    const { result } = collect();

    /**
     * @given a schema with a oneOf input, nested inputs, and an input type that contains itself
     * @when the arguments are listed
     * @then the members of input objects are listed, and the recursive one is not expanded again
     */
    test('should list the arguments and the members of their input objects', () => {
      expect(Object.fromEntries(result.arguments.map((g) => [g.name, g.uncoveredItems]))).toEqual({
        'Query.block': ['limit', 'offset', 'offset.hash', 'offset.height'],
        'Query.search': [
          'filter',
          'filter.and',
          'filter.name',
          'filter.range',
          'filter.range.from',
          'filter.range.to',
          'filter.tags',
          'filter.tags.key',
        ],
        'Subscription.blocks': ['from'],
      });
      expect(result.totals.arguments).toEqual({
        total: 13,
        covered: 0,
        uncovered: 13,
        percentCovered: 0,
      });
    });

    /**
     * @given types that contain themselves, inherited fields, and a type no root field reaches
     * @when the nested fields are listed
     * @then each reachable field appears once, an inherited one on its interface
     */
    test('should list each reachable field once', () => {
      expect(Object.fromEntries(result.nestedFields.map((g) => [g.name, g.uncoveredItems]))).toEqual(
        {
          Account: ['balance'],
          Block: ['at', 'height', 'parent'],
          Node: ['id'],
          Tip: ['height'],
        },
      );
    });
  });

  describe('the arguments of an operation', () => {
    /**
     * @given arguments given inline, through a variable, or through a variable without a value
     * @when the operation is added
     * @then only the supplied arguments, and the supplied members of input objects, are covered
     */
    test.each<Sent & { title: string; expected: string[] }>([
      {
        title: 'an inline oneOf member',
        document: '{ block(offset: { hash: "" }) { id } }',
        expected: ['offset', 'offset.hash'],
      },
      {
        title: 'a oneOf member in the shape of a variable',
        document: 'query ($o: Offset) { block(offset: $o) { id } }',
        variables: { o: { height: true } },
        expected: ['offset', 'offset.height'],
      },
      {
        title: 'a variable that was not supplied',
        document: 'query ($o: Offset, $l: Int) { block(offset: $o, limit: $l) { id } }',
        variables: { l: true },
        expected: ['limit'],
      },
      {
        title: 'a variable inside an inline object that was not supplied',
        document: 'query ($h: Int) { block(offset: { height: $h }) { id } }',
        expected: ['offset'],
      },
      {
        title: 'a variable with a default value in the document',
        document: 'query ($o: Offset = { height: 0 }) { block(offset: $o) { id } }',
        expected: ['offset', 'offset.height'],
      },
    ])('should count $title', ({ document, variables, expected }) => {
      expect(collect({ document, variables }).arguments).toEqual({ 'Query.block': expected });
    });

    /**
     * @given a variable that holds objects inside objects and lists, one level deeper than listed
     * @when the operation is added
     * @then every listed member it supplied is covered, and the deeper one is ignored
     */
    test('should follow nested input objects through the shape of a variable', () => {
      const { arguments: args, unknown } = collect({
        document: 'query ($f: Filter) { search(filter: $f) { __typename } }',
        variables: { f: { range: { to: true }, tags: { key: true }, and: { name: true } } },
      });

      expect(args).toEqual({
        'Query.search': [
          'filter',
          'filter.and',
          'filter.range',
          'filter.range.to',
          'filter.tags',
          'filter.tags.key',
        ],
      });
      expect(unknown).toEqual([]);
    });

    /**
     * @given an operation that got only an error
     * @when it is added
     * @then its arguments are covered, and its nested fields are not
     */
    test('should count arguments but no nested field when only an error came back', () => {
      const result = collect({
        document: '{ block(limit: 0) { height } }',
        outcomes: { block: ['error'] },
      });

      expect(result.arguments).toEqual({ 'Query.block': ['limit'] });
      expect(result.nestedFields).toEqual({});
    });
  });

  describe('the nested fields of an operation', () => {
    /**
     * @given selections through interfaces, unions, fragments and aliases
     * @when an operation that received data is added
     * @then each selected field is covered on the type that counts it
     */
    test.each<{ title: string; document: string; expected: Record<string, string[]> }>([
      {
        title: 'an inherited field selected on a concrete type',
        document: '{ node { ... on Account { id balance } } }',
        expected: { Account: ['balance'], Node: ['id'] },
      },
      {
        title: 'the members of a union',
        document: '{ search { __typename ... on Tip { height } ... on Account { balance } } }',
        expected: { Account: ['balance'], Tip: ['height'] },
      },
      {
        title: 'named fragments, one of which spreads itself',
        document: `query { ...Root }
          fragment Root on Query { b: block { ...Fields } }
          fragment Fields on Block { h: height parent { ...Fields } }`,
        expected: { Block: ['height', 'parent'] },
      },
      {
        title: 'an inline fragment without a type',
        document: '{ block { ... { height } } }',
        expected: { Block: ['height'] },
      },
    ])('should credit $title', ({ document, expected }) => {
      const outcomes: Sent['outcomes'] = { block: ['data'], node: ['data'], search: ['data'] };
      const { nestedFields, unknown } = collect({ document, outcomes });

      expect(nestedFields).toEqual(expected);
      expect(unknown).toEqual([]);
    });

    /**
     * @given 25 fragments, each of which spreads the next one twice
     * @when the operation is added
     * @then the last fragment is reached without following every one of the 2^25 paths to it
     */
    test('should expand a fragment once, however often it is spread', () => {
      const levels = Array.from(
        { length: 25 },
        (_, i) => `fragment F${i} on Block { a: parent { ...F${i + 1} } b: parent { ...F${i + 1} } }`,
      );
      const { nestedFields } = collect({
        document: `{ block { ...F0 } } ${levels.join(' ')} fragment F25 on Block { height }`,
        outcomes: { block: ['data'] },
      });

      expect(nestedFields).toEqual({ Block: ['height', 'parent'] });
    });

    /**
     * @given a fragment spread below two root fields, of which only the second received data
     * @when the operation is added
     * @then the fragment is covered below the second one
     */
    test('should expand a fragment again below another root field', () => {
      const { nestedFields } = collect({
        document: `{ block { ...F } node { ...F } } fragment F on Node { id }`,
        outcomes: { block: ['error'], node: ['data'] },
      });

      expect(nestedFields).toEqual({ Node: ['id'] });
    });

    /**
     * @given one operation with two root fields, of which only one received data
     * @when it is added
     * @then only the fields below that one are covered
     */
    test('should use the outcome of each root field separately', () => {
      const { nestedFields } = collect({
        document: '{ block { height } node { id } }',
        outcomes: { block: ['empty'], node: ['data', 'error'] },
      });

      expect(nestedFields).toEqual({ Node: ['id'] });
    });
  });

  describe('a malformed record', () => {
    /**
     * @given a record whose variables are not an object, or hold something else than keys
     * @when it is read and added
     * @then a variable without keys counts as supplied, and no variables at all as none
     */
    test.each([
      { variables: null, expected: {} },
      { variables: undefined, expected: {} },
      { variables: ['o'], expected: {} },
      { variables: { o: null }, expected: { 'Query.block': ['offset'] } },
      { variables: { o: ['hash'] }, expected: { 'Query.block': ['offset'] } },
      { variables: { o: { hash: null } }, expected: { 'Query.block': ['offset', 'offset.hash'] } },
    ])('should read the variables $variables', ({ variables, expected }) => {
      const document = 'query ($o: Offset) { block(offset: $o) { id } }';
      const { operations } = readRecordedEvidence({
        graphqlOperations: [{ document, variables, phase: 'test', outcomes: { block: ['data'] } }],
      });
      const collector = new DetailCoverageCollector(buildSchema(SCHEMA), ROOT_FIELDS);
      collector.add(operations[0], { testId: 'test', passed: true });

      expect(covered(collector.result().arguments)).toEqual(expected);
    });

    /**
     * @given a record whose outcomes are missing or malformed
     * @when it is read
     * @then its root field counts as queried, with nothing that came back
     */
    test.each([
      { outcomes: undefined },
      { outcomes: null },
      { outcomes: {} },
      { outcomes: { block: null } },
      { outcomes: { block: 'data' } },
      { outcomes: { block: ['other'] } },
    ])('should read the outcomes $outcomes as none', ({ outcomes }) => {
      const { rootFields, operations } = readRecordedEvidence({
        graphqlOperations: [{ document: '{ block { id } }', phase: 'test', outcomes }],
      });

      expect(rootFields).toEqual([
        { rootType: 'Query', field: 'block', outcomes: ['none'], sentByTest: true },
      ]);
      expect(operations[0].outcomes).toEqual({ block: ['none'] });
    });
  });

  describe('a test that did not pass', () => {
    /**
     * @given a failed test that supplied an argument, received data and selected an unknown field
     * @when its operation is added
     * @then nothing is covered, and the unknown field is still listed
     */
    test('should cover nothing but still list unknown names', () => {
      const result = collect({
        document: '{ block(limit: 0) { height nope } }',
        outcomes: { block: ['data'] },
        passed: false,
      });

      expect(result.arguments).toEqual({});
      expect(result.nestedFields).toEqual({});
      expect(result.unknown).toEqual([{ name: 'Block.nope', testIds: ['test 1'] }]);
    });
  });

  describe('names that the schema does not know', () => {
    /**
     * @given unknown arguments, input members, fields and types, sent by two tests
     * @when the operations are added
     * @then each name is listed once with its tests, and the known ones still count
     */
    test('should list them with the tests that sent them', () => {
      const document = `query ($o: Offset) {
        block(offset: $o, nope: 1) { height nope at(nope: 1) { id } ... on Nope { id } }
        search(filter: { nope: 1 }) { height ...Missing }
        nope { id }
      }`;
      const sent = { document, variables: { o: { nope: true } }, outcomes: { block: ['data'] } };
      const { nestedFields, arguments: args, unknown } = collect(
        sent as Sent,
        { document: '{ block { nope } }' },
      );

      expect(unknown).toEqual([
        { name: '... on Nope', testIds: ['test 1'] },
        { name: 'Block.at(nope)', testIds: ['test 1'] },
        { name: 'Block.nope', testIds: ['test 1', 'test 2'] },
        { name: 'Query.block(nope)', testIds: ['test 1'] },
        { name: 'Query.block(offset.nope)', testIds: ['test 1'] },
        { name: 'Query.search(filter.nope)', testIds: ['test 1'] },
        { name: 'Result.height', testIds: ['test 1'] },
      ]);
      expect(nestedFields).toEqual({ Block: ['at', 'height'], Node: ['id'] });
      expect(args).toEqual({ 'Query.block': ['offset'], 'Query.search': ['filter'] });
    });
  });
});
