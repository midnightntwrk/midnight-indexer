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

import { parse } from 'graphql';
import type { DocumentNode } from 'graphql';
import type { RecordedOperation, VariableShape } from '../../utils/indexer/recorded-operation.ts';
import { collectRootFields } from '../../utils/indexer/recorded-operation.ts';
import type { RootField, RootFieldOutcome } from './types.ts';
import { fieldKey, isPlainObject, unique } from './utils.ts';

export interface RecordedRootField extends RootField {
  /** The distinct outcomes, over every operation that queried the field. */
  outcomes: RootFieldOutcome[];
  /** False when only a `beforeAll` queried the field. */
  sentByTest: boolean;
}

/** A recorded operation whose text is parsed, and whose other parts are safe to read. */
export interface ParsedOperation {
  document: DocumentNode;
  variables: Record<string, VariableShape>;
  /** The outcomes of each root field the document selects. */
  outcomes: Record<string, RootFieldOutcome[]>;
}

export interface RecordedEvidence {
  /** Number of operations the test sent, readable or not. */
  operationCount: number;
  /** The distinct root fields those operations queried. */
  rootFields: RecordedRootField[];
  /** The operations whose text is valid GraphQL. */
  operations: ParsedOperation[];
  /** Number of operations whose text is not valid GraphQL. */
  unparsableCount: number;
}

const OUTCOMES: ReadonlySet<unknown> = new Set<RootFieldOutcome>([
  'data',
  'empty',
  'error',
  'none',
]);

/** The recorded outcomes of a field: `none` when the record is missing or malformed. */
const readOutcomes = (outcomes: unknown, field: string): RootFieldOutcome[] => {
  const recorded = isPlainObject(outcomes) ? outcomes[field] : undefined;
  const known = Array.isArray(recorded) ? recorded.filter((outcome) => OUTCOMES.has(outcome)) : [];
  return known.length > 0 ? known : ['none'];
};

/** Reads the operations that `utils/indexer/operation-recorder.ts` stored on a test. */
export const readRecordedEvidence = (meta?: Record<string, unknown>): RecordedEvidence => {
  const operations = Array.isArray(meta?.graphqlOperations)
    ? (meta.graphqlOperations as RecordedOperation[])
    : [];
  const rootFields = new Map<string, RecordedRootField>();
  const parsed: ParsedOperation[] = [];
  let unparsableCount = 0;
  for (const operation of operations) {
    let document;
    try {
      document = parse(operation.document);
    } catch {
      unparsableCount += 1;
      continue;
    }
    const selected = collectRootFields(document);
    const outcomes = Object.fromEntries(
      selected.map(({ field }) => [field, readOutcomes(operation.outcomes, field)]),
    );
    const variables = isPlainObject(operation.variables) ? operation.variables : {};
    parsed.push({ document, variables, outcomes });
    for (const { rootType, field } of selected) {
      const key = fieldKey({ rootType, field });
      const known = rootFields.get(key);
      rootFields.set(key, {
        rootType,
        field,
        outcomes: unique([...(known?.outcomes ?? []), ...outcomes[field]]),
        sentByTest: known?.sentByTest || operation.phase === 'test',
      });
    }
  }
  return {
    operationCount: operations.length,
    rootFields: Array.from(rootFields.values()),
    operations: parsed,
    unparsableCount,
  };
};
