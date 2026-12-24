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
import type { RecordedOperation } from '../../utils/indexer/recorded-operation.ts';
import { collectRootFields } from '../../utils/indexer/recorded-operation.ts';
import type { RootField, RootFieldOutcome } from './types.ts';
import { fieldKey, unique } from './utils.ts';

export interface RecordedRootField extends RootField {
  /** The distinct outcomes, over every operation that queried the field. */
  outcomes: RootFieldOutcome[];
  /** False when only a `beforeAll` queried the field. */
  sentByTest: boolean;
}

export interface RecordedEvidence {
  /** Number of operations the test sent, readable or not. */
  operationCount: number;
  /** The distinct root fields those operations queried. */
  rootFields: RecordedRootField[];
  /** Number of operations whose text is not valid GraphQL. */
  unparsableCount: number;
}

/** Reads the operations that `utils/indexer/operation-recorder.ts` stored on a test. */
export const readRecordedEvidence = (meta?: Record<string, unknown>): RecordedEvidence => {
  const operations = Array.isArray(meta?.graphqlOperations)
    ? (meta.graphqlOperations as RecordedOperation[])
    : [];
  const rootFields = new Map<string, RecordedRootField>();
  let unparsableCount = 0;
  for (const operation of operations) {
    let document;
    try {
      document = parse(operation.document);
    } catch {
      unparsableCount += 1;
      continue;
    }
    for (const { rootType, field } of collectRootFields(document)) {
      const key = fieldKey({ rootType, field });
      const known = rootFields.get(key);
      rootFields.set(key, {
        rootType,
        field,
        outcomes: unique([...(known?.outcomes ?? []), ...(operation.outcomes[field] ?? ['none'])]),
        sentByTest: known?.sentByTest || operation.phase === 'test',
      });
    }
  }
  return {
    operationCount: operations.length,
    rootFields: Array.from(rootFields.values()),
    unparsableCount,
  };
};
