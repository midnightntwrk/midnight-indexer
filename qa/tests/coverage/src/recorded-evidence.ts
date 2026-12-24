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
import type { RootField } from './types.ts';
import { fieldKey } from './utils.ts';

export interface RecordedEvidence {
  /** Number of operations the test sent, readable or not. */
  operationCount: number;
  /** The distinct root fields those operations queried. */
  rootFields: RootField[];
  /** Number of operations whose text is not valid GraphQL. */
  unparsableCount: number;
}

/** Reads the operations that `utils/indexer/operation-recorder.ts` stored on a test. */
export const readRecordedEvidence = (meta?: Record<string, unknown>): RecordedEvidence => {
  const operations = Array.isArray(meta?.graphqlOperations)
    ? (meta.graphqlOperations as RecordedOperation[])
    : [];
  const rootFields = new Map<string, RootField>();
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
      rootFields.set(fieldKey({ rootType, field }), { rootType, field });
    }
  }
  return {
    operationCount: operations.length,
    rootFields: Array.from(rootFields.values()),
    unparsableCount,
  };
};
