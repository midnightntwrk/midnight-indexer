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

import { EventEmitter } from 'node:events';
import { startRecording, stopRecording } from '@utils/indexer/operation-recorder';
import { GRAPHQL_TRANSPORT_WS, probeGraphQLWs } from '@utils/indexer/ws-protocol-probe';
import { recorded } from './recording-harness';

vi.mock('environment/model', () => ({
  env: { getIndexerGraphqlWsURL: () => 'ws://indexer.test' },
}));

/** Acknowledges the connection and answers any operation with one block. */
class FakeSocket extends EventEmitter {
  protocol = GRAPHQL_TRANSPORT_WS;

  constructor() {
    super();
    process.nextTick(() => this.emit('open'));
  }

  send(raw: string): void {
    const { type } = JSON.parse(raw);
    if (type === 'connection_init') this.reply({ type: 'connection_ack' });
    if (type === 'subscribe') {
      this.reply({ id: '1', type: 'next', payload: { data: { blocks: { height: 1 } } } });
    }
  }

  close(code: number): void {
    this.emit('close', code, Buffer.from(''));
  }

  private reply(message: unknown): void {
    this.emit('message', Buffer.from(JSON.stringify(message)), false);
  }
}
vi.mock('ws', () => ({
  default: function () {
    return new FakeSocket();
  },
}));

describe('WebSocket protocol probe API coverage recording', () => {
  beforeEach(() => startRecording());
  afterEach(() => stopRecording());

  describe('a probe that runs a real subscription', () => {
    /**
     * @given a probe subscribing to blocks
     * @when a block arrives
     * @then the operation is recorded with data
     */
    test('should record the subscription and that it delivered data', async () => {
      const operations = await recorded(() =>
        probeGraphQLWs([GRAPHQL_TRANSPORT_WS], {
          query: 'subscription { blocks { height } }',
          maxResults: 1,
        }),
      );

      expect(operations).toMatchObject([
        { transport: 'ws', phase: 'test', outcomes: { blocks: ['data'] } },
      ]);
    });
  });
});
