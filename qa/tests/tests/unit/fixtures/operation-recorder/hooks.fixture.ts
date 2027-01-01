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

import { recordOperation, type OperationHandle } from '@utils/indexer/operation-recorder';

const send = (field: string): OperationHandle =>
  recordOperation({ transport: 'http', query: `{ ${field} }` });

send('topLevel');
beforeAll(() => {
  send('fileSetup');
});

describe('outer', () => {
  let outerSetup: OperationHandle;
  let attempts = 0;

  beforeAll(async () => {
    // Past an await, the sender is only known from the state vitest keeps on the suite.
    await new Promise((resolve) => setTimeout(resolve, 1));
    outerSetup = send('outerSetup');
    return () => {
      send('outerCleanup');
    };
  });
  beforeEach(() => {
    send('eachHook');
  });
  afterAll(() => {
    send('outerTeardown');
  });

  test('skipped', (ctx) => ctx.skip());

  test('retried', { retry: 1 }, () => {
    attempts += 1;
    send(`attempt${attempts}`);
    expect(attempts).toBe(2);
    outerSetup.receive({ data: { outerSetup: 1 } });
  });

  describe('inner', () => {
    beforeAll(() => {
      send('innerSetup');
    });
    test('nested', () => {});
  });
});

describe('broken setup', () => {
  beforeAll(() => {
    send('brokenSetup');
    throw new Error('expected by the test that runs this fixture');
  });
  test('never started', () => {});
});

describe('sibling', () => {
  beforeAll(() => {
    send('siblingSetup');
  });
  test('after broken setup', () => {});
});

describe('bystander', () => {
  test('last', () => {});
});
