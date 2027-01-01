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

import { IndexerHttpClient } from '@utils/indexer/http-client';
import { startRecording, stopRecording } from '@utils/indexer/operation-recorder';
import type { RecordedOperation } from '@utils/indexer/recorded-operation';
import { recorded } from './recording-harness';

vi.mock('environment/model', () => ({
  env: { getIndexerHttpBaseURL: () => 'http://indexer.test' },
}));
vi.mock('@utils/logging/logger', () => ({
  default: { debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}));

const reply = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });

describe('IndexerHttpClient API coverage recording', () => {
  const fetchMock = vi.fn<() => Promise<Response>>();

  /** Fetches a block by hash and returns what was recorded, whether or not it failed. */
  async function recordBlockQuery(): Promise<RecordedOperation[]> {
    const operations = recorded(() =>
      new IndexerHttpClient().getBlockByOffset({ hash: 's3cret' }).catch(() => {}),
    );
    // Skips the pauses between the client's retries.
    await vi.advanceTimersByTimeAsync(10_000);
    return operations;
  }

  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('fetch', fetchMock);
    startRecording();
  });

  afterEach(() => {
    stopRecording();
    fetchMock.mockReset();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  describe('a request that gets a reply', () => {
    /**
     * @given an indexer that returns a block
     * @when the block is fetched by hash
     * @then one http operation is recorded, with data and without the hash
     */
    test('should record a query with its variable shape and outcome, without values', async () => {
      fetchMock.mockResolvedValue(reply({ data: { block: { hash: 's3cret' } } }));

      const operations = await recordBlockQuery();

      expect(operations).toHaveLength(1);
      expect(operations[0]).toMatchObject({
        transport: 'http',
        phase: 'test',
        variables: { OFFSET: { hash: true } },
        outcomes: { block: ['data'] },
      });
      expect(JSON.stringify(operations)).not.toContain('s3cret');
    });

    /**
     * @given an indexer that rejects the query with HTTP 400 and a GraphQL error
     * @when the block is fetched
     * @then the outcome is an error although the client throws
     */
    test('should record an error when an HTTP 400 reply carries GraphQL errors', async () => {
      fetchMock.mockImplementation(async () => reply({ errors: [{ message: 'bad' }] }, 400));

      const operations = await recordBlockQuery();

      expect(operations.map(({ outcomes }) => outcomes)).toEqual([{ block: ['error'] }]);
    });
  });

  describe('a request that is retried', () => {
    /**
     * @given an indexer that fails once with a transient error and then returns a block
     * @when the block is fetched
     * @then one operation is recorded, with the outcome of the last attempt
     */
    test('should record a retried request once, with the outcome of the last attempt', async () => {
      fetchMock
        .mockResolvedValueOnce(reply({ errors: [{ message: 'Internal Server Error' }] }))
        .mockResolvedValueOnce(reply({ data: { block: { hash: 'x' } } }));

      const operations = await recordBlockQuery();

      expect(fetchMock).toHaveBeenCalledTimes(2);
      expect(operations.map(({ outcomes }) => outcomes)).toEqual([{ block: ['data'] }]);
    });

    /**
     * @given an indexer that cannot be reached
     * @when the block is fetched until the retries run out
     * @then one operation is recorded, with nothing received
     */
    test('should record that nothing came back when the indexer is unreachable', async () => {
      fetchMock.mockRejectedValue(new TypeError('fetch failed'));

      const operations = await recordBlockQuery();

      expect(fetchMock).toHaveBeenCalledTimes(3);
      expect(operations.map(({ outcomes }) => outcomes)).toEqual([{ block: ['none'] }]);
    });
  });
});
