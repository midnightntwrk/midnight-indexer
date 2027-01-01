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

import {
  enterFile,
  recordOperation,
  startRecording,
  stopRecording,
  type OperationHandle,
  type RecordableSuite,
} from '@utils/indexer/operation-recorder';
import { UNPARSABLE_DOCUMENT, type RecordedOperation } from '@utils/indexer/recorded-operation';
import { newTest, outcomesOf, recorded } from './recording-harness';

const send = (query: string, variables?: Record<string, unknown>): OperationHandle =>
  recordOperation({ transport: 'http', query, variables });

const fieldsOf = (operations: RecordedOperation[]) =>
  operations.flatMap(({ outcomes }) => Object.keys(outcomes));

/** Runs a hook of a suite, leaving the same trace on the suite as vitest does. */
function runHook(suite: RecordableSuite, name: 'beforeAll' | 'afterAll', hook: () => void): void {
  suite.result ??= { state: 'run' };
  suite.result.hooks = { ...suite.result.hooks, [name]: 'run' };
  hook();
  suite.result.hooks[name] = 'pass';
}

describe('operation recorder', () => {
  beforeEach(() => startRecording());
  afterEach(() => stopRecording());

  describe('the content of a recorded operation', () => {
    /**
     * @given an operation with a secret as a string, an unquoted word and a variable
     * @when it is recorded
     * @then the argument names and variable keys are kept, and no value is
     */
    test('should never contain a literal or a variable value', async () => {
      const [operation] = await recorded(() =>
        send(
          `query Q($O: BlockOffset = { hash: "s3cret" }) {
            block(offset: $O) { hash }
            contractAction(address: "s3cret", offset: { blockOffset: { height: 777 } }) { address }
            spoList(search: s3cret, limit: 77.7, all: [true]) { name }
          } # s3cret`,
          { O: { hash: 's3cret', height: undefined }, LIST: ['s3cret'], NOTHING: undefined },
        ).receive({ data: { block: { hash: 's3cret' } }, errors: [{ message: 's3cret' }] }),
      );

      expect(JSON.stringify(operation)).not.toMatch(/s3cret|777|77\.7|true\]/);
      expect(operation.document).toContain(
        'contractAction(address: "", offset: {blockOffset: {height: 0}})',
      );
      expect(operation.variables).toEqual({ O: { hash: true }, LIST: true });
    });

    /**
     * @given a variable that is a list of objects with different keys
     * @when the operation is recorded
     * @then the keys of all its members are kept
     */
    test('should keep the merged variable keys of a list of objects', async () => {
      const [operation] = await recorded(() =>
        send('query ($F: F) { block(f: $F) { hash } }', {
          F: { prefixes: [{ name: 'a' }, { value: 'b', name: null }] },
        }),
      );

      expect(operation.variables).toEqual({ F: { prefixes: { name: true, value: true } } });
    });

    /**
     * @given a text that is not valid GraphQL and holds a secret
     * @when it is recorded
     * @then a fixed marker replaces the text
     */
    test('should replace a text that is not valid GraphQL with a marker', async () => {
      const [operation] = await recorded(() => send('mutation { connect(viewingKey: "s3cret) }'));

      expect(operation).toEqual({
        transport: 'http',
        document: UNPARSABLE_DOCUMENT,
        phase: 'test',
        outcomes: {},
      });
    });

    /**
     * @given operations that only introspect the schema
     * @when they are sent
     * @then nothing is recorded
     */
    test('should not record introspection operations', async () => {
      const operations = await recorded(() => {
        send('{ __schema { types { name } } }');
        send('{ __typename __type(name: "Block") { name } }');
      });

      expect(operations).toEqual([]);
    });
  });

  describe('the outcome of a root field', () => {
    const outcomesFor = async (
      query: string,
      ...replies: Parameters<OperationHandle['receive']>[0][]
    ) =>
      (
        await recorded(() => {
          const operation = send(query);
          replies.forEach((reply) => operation.receive(reply));
        })
      )[0].outcomes;

    /**
     * @given a query for four root fields through aliases and fragments
     * @when the reply holds a value, null, an empty list and nothing
     * @then each outcome is stored under the schema name of its field
     */
    test('should store each outcome under the schema name of its field', async () => {
      const outcomes = await outcomesFor(
        `query { b: block { hash } ... { contractAction { address } } ...F spoCount }
         fragment F on Query { t: transactions { hash } }`,
        { data: { b: { hash: 'x' }, contractAction: null, t: [] } },
      );

      expect(outcomes).toEqual({
        block: ['data'],
        contractAction: ['empty'],
        transactions: ['empty'],
        spoCount: ['none'],
      });
    });

    /**
     * @given a query for two root fields
     * @when the reply has an error located in one of them
     * @then only that field has the error outcome
     */
    test('should record an error only for the field that failed', async () => {
      const outcomes = await outcomesFor('{ b: block { hash } spoCount }', {
        data: { b: null, spoCount: 0 },
        errors: [{ message: 'x', path: ['b', 'hash'] }],
      });

      expect(outcomes).toEqual({ block: ['error'], spoCount: ['data'] });
    });

    /**
     * @given a query for two root fields
     * @when the reply has an error without a path and no data
     * @then both fields have the error outcome
     */
    test('should record an error for every field when the error has no path', async () => {
      const outcomes = await outcomesFor('{ block { hash } spoCount }', {
        errors: [{ message: 'x' }],
      });

      expect(outcomes).toEqual({ block: ['error'], spoCount: ['error'] });
    });

    /**
     * @given a subscription
     * @when it delivers two events and then an error
     * @then both distinct outcomes are kept
     */
    test('should keep each distinct outcome of a subscription', async () => {
      const event = { data: { blocks: { hash: 'x' } } };
      const outcomes = await outcomesFor('subscription { blocks { hash } }', event, event, {
        errors: [{ message: 'x' }],
      });

      expect(outcomes).toEqual({ blocks: ['data', 'error'] });
    });
  });

  describe('the test an operation belongs to', () => {
    /**
     * @given a test that is retried after sending an operation
     * @when the second attempt sends another one
     * @then only the second attempt's operation remains
     */
    test('should keep only the operations of the last attempt of a retried test', async () => {
      const retried = newTest();
      await recorded(() => send('{ spoCount }'), retried);

      const operations = await recorded(() => send('{ spoList { name } }'), retried);

      expect(fieldsOf(operations)).toEqual(['spoList']);
    });

    /**
     * @given a test that has ended
     * @when its operation is answered, and its code sends another, while the next test runs
     * @then neither test records the late reply or the late operation
     */
    test('should not credit any test with what happens after its test ended', async () => {
      const ended = newTest();
      let lateReply = () => {};
      let release = () => {};
      let leftover: Promise<unknown> = Promise.resolve();
      await recorded(() => {
        const operation = send('{ block { hash } }');
        lateReply = () => operation.receive({ data: { block: {} } });
        leftover = new Promise<void>((resolve) => (release = resolve)).then(() =>
          send('{ spoCount }'),
        );
      }, ended);

      const next = await recorded(async () => {
        lateReply();
        release();
        await leftover;
      });

      expect(next).toEqual([]);
      expect(outcomesOf(ended.meta.graphqlOperations ?? [])).toEqual([{ block: ['none'] }]);
    });

    /**
     * @given two tests that run at the same time
     * @when each sends operations around an await
     * @then each records its own
     */
    test('should keep the operations of concurrent tests apart', async () => {
      const body = (field: string) => async () => {
        send(`{ ${field}Before }`);
        await new Promise((resolve) => setTimeout(resolve, 5));
        send(`{ ${field}After }`);
      };

      const [one, two] = await Promise.all([recorded(body('one')), recorded(body('two'))]);

      expect(fieldsOf(one)).toEqual(['oneBefore', 'oneAfter']);
      expect(fieldsOf(two)).toEqual(['twoBefore', 'twoAfter']);
    });
  });

  describe('an operation sent by a suite hook', () => {
    let file: RecordableSuite;
    let outer: RecordableSuite;
    let inner: RecordableSuite;

    beforeEach(() => {
      file = { type: 'suite', tasks: [] };
      outer = { type: 'suite', tasks: [] };
      inner = { type: 'suite', suite: outer, tasks: [] };
      file.tasks.push(outer);
      outer.tasks.push(inner);
      enterFile(file);
    });

    /**
     * @given a suite whose `beforeAll` sent an operation
     * @when tests run in it, in a suite nested in it, and in the file around it
     * @then the first two hold the operation, with phase setup
     */
    test('should credit a beforeAll operation to every test of its suite', async () => {
      runHook(outer, 'beforeAll', () => send('{ block { hash } }'));

      const own = await recorded(() => {}, newTest(outer));
      const nested = await recorded(() => {}, newTest(inner));
      const outside = await recorded(() => {}, newTest());

      expect(own).toMatchObject([{ phase: 'setup', outcomes: { block: ['none'] } }]);
      expect(nested).toEqual(own);
      expect(outside).toEqual([]);
    });

    /**
     * @given a subscription opened in a `beforeAll`
     * @when its first event arrives between two tests
     * @then the first test holds nothing received and the second holds data
     */
    test('should store the setup outcomes seen up to the end of each test', async () => {
      let subscription!: OperationHandle;
      runHook(outer, 'beforeAll', () => {
        subscription = send('subscription { blocks { hash } }');
      });

      const first = await recorded(() => {}, newTest(outer));
      subscription.receive({ data: { blocks: {} } });
      const second = await recorded(() => {}, newTest(outer));

      expect(outcomesOf(first)).toEqual([{ blocks: ['none'] }]);
      expect(outcomesOf(second)).toEqual([{ blocks: ['data'] }]);
    });

    /**
     * @given a file whose top-level `beforeAll` sent an operation
     * @when a test runs in one of its suites
     * @then it holds the operation
     */
    test('should credit a file-level beforeAll operation to every test of the file', async () => {
      runHook(file, 'beforeAll', () => send('{ block { hash } }'));

      expect(fieldsOf(await recorded(() => {}, newTest(inner)))).toEqual(['block']);
    });

    /**
     * @given a suite whose `afterAll` sends an operation
     * @when another test of the file runs afterwards
     * @then it does not hold the operation
     */
    test('should not credit an afterAll operation to any test', async () => {
      runHook(outer, 'afterAll', () => send('{ block { hash } }'));

      expect(await recorded(() => {}, newTest(outer))).toEqual([]);
      expect(await recorded(() => {}, newTest())).toEqual([]);
    });

    /**
     * @given two suites whose `beforeAll` hooks run at the same time
     * @when one of them sends an operation
     * @then every test of the file holds it
     */
    test('should credit the whole file when concurrent suites cannot be told apart', async () => {
      const other: RecordableSuite = { type: 'suite', tasks: [] };
      file.tasks.push(other);
      runHook(other, 'beforeAll', () =>
        runHook(outer, 'beforeAll', () => send('{ block { hash } }')),
      );

      expect(fieldsOf(await recorded(() => {}, newTest()))).toEqual(['block']);
    });
  });

  describe('a recorder at its limits', () => {
    /**
     * @given a test that polls until its query returns something
     * @when the test ends
     * @then one operation per distinct outcome remains
     */
    test('should store repeated identical operations once per outcome', async () => {
      const operations = await recorded(() => {
        for (const block of [null, null, null, {}]) {
          send('{ block { hash } }').receive({ data: { block } });
        }
      });

      expect(operations.map(({ outcomes }) => outcomes.block)).toEqual([['empty'], ['data']]);
    });

    /**
     * @given variables that cannot be walked and a reply that cannot be read
     * @when they reach the recorder
     * @then it does not throw
     */
    test('should not throw on variables or replies it cannot read', async () => {
      const cyclic: Record<string, unknown> = {};
      cyclic.self = cyclic;
      const unreadable = {
        get data(): unknown {
          throw new Error('unreadable');
        },
      };

      await expect(
        recorded(() => {
          send('{ block { hash } }', cyclic);
          send('{ block { hash } }').receive(unreadable);
        }),
      ).resolves.toHaveLength(1);
    });

    /**
     * @given a process where recording was never turned on
     * @when an operation is sent and answered
     * @then nothing is recorded
     */
    test('should record nothing when recording was never turned on', async () => {
      stopRecording();

      const operations = await recorded(() => send('{ block { hash } }').receive({ data: {} }));

      expect(operations).toEqual([]);
    });
  });
});
