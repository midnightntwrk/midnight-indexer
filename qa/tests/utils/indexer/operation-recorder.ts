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

import { AsyncLocalStorage } from 'node:async_hooks';
import { Kind, parse, print, visit } from 'graphql';
import type { DocumentNode } from 'graphql';
import { collectRootFields, UNPARSABLE_DOCUMENT } from './recorded-operation';
import type {
  RecordedOperation,
  RootFieldOutcome,
  RootFieldSelection,
  VariableShape,
} from './recorded-operation';

/**
 * Records which GraphQL operations each test sends and what came back, for the
 * API coverage report. `setup/record-graphql-operations.ts` turns it on; until
 * then every call here does nothing.
 *
 * Variable values, inline literals and response bodies are never kept, because
 * they can hold viewing keys and seeds.
 */

/** A GraphQL execution result, or the part of one that a transport delivered. */
export interface GraphQLReply {
  data?: unknown;
  errors?: unknown;
}

/** Tells the recorder what came back for one operation. */
export interface OperationHandle {
  /** Call once per reply; replies to a test's own operation are ignored once it has ended. */
  receive(reply: GraphQLReply): void;
}

/** The part of a vitest suite or file that the recorder reads. */
export interface RecordableSuite {
  type: 'suite';
  /** The enclosing suite; undefined at the top level, not the file. */
  suite?: RecordableSuite;
  tasks: (RecordableSuite | { type: 'test' })[];
  result?: { state: string; hooks?: { beforeAll?: string; afterAll?: string } };
}

/** The part of a vitest test that the recorder reads and writes. */
export interface RecordableTest {
  meta: { graphqlOperations?: RecordedOperation[] };
  suite?: RecordableSuite;
}

/** One run of a test. A retried test has several, and only the last one counts. */
interface Attempt {
  open: boolean;
  operations: RecordedOperation[];
}

interface SetupOperation {
  operation: RecordedOperation;
  /** The suite whose `beforeAll` sent it; undefined when the whole file shares it. */
  suite?: RecordableSuite;
}

const IGNORED: OperationHandle = { receive: () => {} };

/** Async context, not a global, so that concurrent tests keep their own operations. */
const currentAttempt = new AsyncLocalStorage<Attempt>();
const openAttempts = new Set<Attempt>();
let setupOperations: SetupOperation[] = [];
let currentFile: RecordableSuite | undefined;
let recording = false;

/** Turns recording on for a test file, forgetting what an earlier file left behind. */
export function startRecording(): void {
  recording = true;
  setupOperations = [];
  currentFile = undefined;
}

/** Turns recording off again. */
export function stopRecording(): void {
  startRecording();
  recording = false;
}

/** Tells the recorder which file runs, so that it can see whose `beforeAll` is running. */
export function enterFile(file: RecordableSuite): void {
  currentFile = file;
}

/**
 * Runs one attempt of a test, hooks included, and stores the operations sent
 * meanwhile on its `meta`, after those that the `beforeAll` hooks of its suites
 * sent. The latter carry every outcome seen up to the end of this attempt.
 */
export async function recordAttempt(test: RecordableTest, run: () => Promise<void>): Promise<void> {
  const attempt: Attempt = { open: true, operations: [] };
  openAttempts.add(attempt);
  try {
    await currentAttempt.run(attempt, run);
  } finally {
    attempt.open = false;
    openAttempts.delete(attempt);

    const suites = new Set<RecordableSuite | undefined>([undefined]);
    for (let suite = test.suite; suite; suite = suite.suite) suites.add(suite);
    const setup = setupOperations.filter(({ suite }) => suites.has(suite));
    const operations = [...setup.map(({ operation }) => operation), ...attempt.operations];
    // Polling repeats an operation many times over; one copy per result is enough.
    const distinct = new Set(operations.map((operation) => JSON.stringify(operation)));
    if (distinct.size > 0) {
      test.meta.graphqlOperations = [...distinct].map((text) => JSON.parse(text));
    } else {
      delete test.meta.graphqlOperations;
    }
  }
}

/**
 * Records an operation that is about to be sent. Never throws: a recording
 * problem must not fail the test.
 */
export function recordOperation(sent: {
  transport: RecordedOperation['transport'];
  query: string;
  variables?: Record<string, unknown>;
}): OperationHandle {
  if (!recording) return IGNORED;
  try {
    const sender = findSender();
    if (sender === undefined || sender.attempt?.open === false) return IGNORED;
    const { attempt, setupOf } = sender;

    const document = tryParse(sent.query);
    const rootFields = document ? collectRootFields(document) : [];
    if (document && rootFields.length === 0) return IGNORED;

    const variables = shapeOf(sent.variables);
    const operation: RecordedOperation = {
      transport: sent.transport,
      document: document ? print(blankLiterals(document)) : UNPARSABLE_DOCUMENT,
      ...(variables !== true && Object.keys(variables).length > 0 && { variables }),
      phase: attempt ? 'test' : 'setup',
      outcomes: Object.fromEntries(rootFields.map(({ field }) => [field, ['none']])),
    };
    if (attempt) attempt.operations.push(operation);
    else setupOperations.push({ operation, suite: setupOf });
    return {
      receive: (reply) => {
        if (attempt === undefined || attempt.open) addOutcomes(operation, rootFields, reply);
      },
    };
  } catch {
    return IGNORED;
  }
}

interface Sender {
  attempt?: Attempt;
  setupOf?: RecordableSuite;
}

/**
 * Who is sending an operation: a test attempt, or the setup of a suite.
 * Undefined for an `afterAll`, whose operations are evidence for no test.
 */
function findSender(): Sender | undefined {
  const attempt = currentAttempt.getStore();
  if (attempt) return { attempt };

  // Code at the top level of a test file runs before the file's first hook.
  if (currentFile === undefined && openAttempts.size === 0) return {};

  const settingUp = currentFile ? suitesInBeforeAll(currentFile) : [];
  // Concurrent suites cannot be told apart, so the whole file shares the operation.
  if (settingUp.length > 1 || (currentFile && settingUp[0] === currentFile)) return {};
  if (settingUp.length === 1) return { setupOf: settingUp[0] };

  // A callback of something created in `beforeAll` carries no async context. It
  // belongs to the running test, provided there is only one.
  return openAttempts.size === 1 ? { attempt: [...openAttempts][0] } : undefined;
}

/**
 * The suites whose `beforeAll` hooks are running. Vitest leaves the hook state at
 * `run` when a hook throws, but the suite itself has failed by then.
 */
function suitesInBeforeAll(suite: RecordableSuite): RecordableSuite[] {
  const { state, hooks } = suite.result ?? {};
  const found = suite.tasks.flatMap((task) =>
    task.type === 'suite' ? suitesInBeforeAll(task) : [],
  );
  if (state === 'run' && hooks?.beforeAll === 'run' && !hooks.afterAll) found.push(suite);
  return found;
}

function addOutcomes(
  { outcomes }: RecordedOperation,
  rootFields: RootFieldSelection[],
  reply: GraphQLReply,
): void {
  try {
    for (const rootField of rootFields) {
      const known = outcomes[rootField.field].filter((outcome) => outcome !== 'none');
      const merged = new Set([...known, ...outcomesOf(rootField, rootFields, reply)]);
      outcomes[rootField.field] = merged.size > 0 ? [...merged].sort() : ['none'];
    }
  } catch {
    // An unreadable reply leaves the outcomes as they were.
  }
}

function outcomesOf(
  { responseKey }: RootFieldSelection,
  rootFields: RootFieldSelection[],
  reply: GraphQLReply,
): RootFieldOutcome[] {
  const errors = Array.isArray(reply.errors) ? reply.errors : [];
  // An error that names no root field, such as a validation error, concerns them all.
  const failed = errors.some((error: { path?: unknown[] } | null | undefined) => {
    const failedKey = error?.path?.[0];
    const located = rootFields.some((rootField) => rootField.responseKey === failedKey);
    return !located || failedKey === responseKey;
  });

  const value = (reply.data as Record<string, unknown> | null | undefined)?.[responseKey];
  const isEmpty = value === null || (Array.isArray(value) && value.length === 0);
  const outcomes: RootFieldOutcome[] = failed ? ['error'] : [];
  if (value !== undefined && !isEmpty) outcomes.push('data');
  // A failed nullable field comes back as null, which is the error and not an empty result.
  if (isEmpty && !failed) outcomes.push('empty');
  return outcomes;
}

function tryParse(query: string): DocumentNode | undefined {
  try {
    return parse(query, { noLocation: true });
  } catch {
    return undefined;
  }
}

function blankLiterals(document: DocumentNode): DocumentNode {
  return visit(document, {
    StringValue: () => ({ kind: Kind.STRING, value: '' }),
    IntValue: () => ({ kind: Kind.INT, value: '0' }),
    FloatValue: () => ({ kind: Kind.FLOAT, value: '0.0' }),
    BooleanValue: () => ({ kind: Kind.BOOLEAN, value: false }),
    // An unquoted value parses as an enum, so an enum name is not safe to keep either.
    EnumValue: () => ({ kind: Kind.ENUM, value: 'BLANK' }),
  });
}

function shapeOf(value: unknown): VariableShape {
  if (Array.isArray(value)) {
    const shapes = value.map(shapeOf).filter((shape) => shape !== true);
    return shapes.length > 0 ? shapes.reduce<VariableShape>(mergeShapes, true) : true;
  }
  if (value === null || typeof value !== 'object') return true;
  return Object.fromEntries(
    Object.entries(value)
      .filter(([, member]) => member !== undefined)
      .map(([key, member]) => [key, shapeOf(member)]),
  );
}

function mergeShapes(left: VariableShape, right: VariableShape): VariableShape {
  if (left === true) return right;
  if (right === true) return left;
  const merged = { ...left };
  for (const [key, shape] of Object.entries(right)) {
    merged[key] = key in merged ? mergeShapes(merged[key], shape) : shape;
  }
  return merged;
}
