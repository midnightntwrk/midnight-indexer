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

import { recordAttempt } from '@utils/indexer/operation-recorder';
import type { RecordableSuite, RecordableTest } from '@utils/indexer/operation-recorder';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';

export const newTest = (suite?: RecordableSuite): RecordableTest => ({ meta: {}, suite });

/** The operations stored on a test once `body` has run as its (next) attempt. */
export async function recorded(
  body: () => unknown,
  test: RecordableTest = newTest(),
): Promise<RecordedOperation[]> {
  await recordAttempt(test, async () => {
    await body();
  });
  return test.meta.graphqlOperations ?? [];
}

export const outcomesOf = (operations: RecordedOperation[]) =>
  operations.map(({ outcomes }) => outcomes);
