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

// Limits indexer-api applies to a GraphQL request BEFORE it parses it.
//
// A build without these limits parses any document it is given, and a deeply
// nested one overflows the parser stack and aborts the whole indexer-api
// process, over HTTP and over WebSocket alike. A fixed build:
//
//   - rejects a document nested deeper than 64 (`{` and `[` combined) with
//     `document depth exceeds the limit of 64`, without parsing it;
//   - applies the HTTP request body limit (`request_body_limit`, 1 MiB by
//     default) to WebSocket messages, frames and inflated deflate messages,
//     and ends the connection when one exceeds it;
//   - keeps serving: `/live` answers 200 after every case.
//
// SAFETY: on a build WITHOUT the fix these tests KILL indexer-api. They
// therefore run only when one of these holds:
//
//   - TARGET_ENV=undeployed (a local stack this run owns), or
//   - RUN_GRAPHQL_LIMIT_TESTS=1 is set explicitly.
//
// Against any hosted environment (qanet, devnet, preview, preprod, mainnet)
// they are skipped unless RUN_GRAPHQL_LIMIT_TESTS=1 is set. Set it only for an
// environment whose indexer is known to include the fix and whose owners have
// agreed to the run. Run on undeployed with:
//
//   TARGET_ENV=undeployed INDEXER_TAG=<tag> NODE_TAG=<tag> \
//     bun run test:smoke tests/smoke/graphql-request-limits.test.ts
//
// None of the cases needs chain data, so they live in the smoke suite.

import '@utils/logging/test-logging-hooks';
import log from '@utils/logging/logger';
import { deflateSync } from 'node:zlib';
import { env } from 'environment/model';
import {
  GRAPHQL_TRANSPORT_WS,
  GRAPHQL_TRANSPORT_WS_DEFLATE,
  probeGraphQLWs,
  type WsProbeResult,
} from '@utils/indexer/ws-protocol-probe';
import {
  DOCUMENT_DEPTH_ERROR,
  MAX_DOCUMENT_DEPTH,
  PARSER_CRASH_DEPTH,
  QUERY_DEPTH_ERROR,
  REQUEST_BODY_LIMIT_BYTES,
  liveStatus,
  nestedIntrospection,
  nestedList,
  nestedSelection,
  paddedTypenameQuery,
  postGraphQL,
  subscribeMessage,
} from '@utils/indexer/graphql-request-limits';

const optedIn = process.env.RUN_GRAPHQL_LIMIT_TESTS === '1';
const runLimitTests = env.isUndeployedEnv() || optedIn;

if (!runLimitTests) {
  log.info(
    `Skipping GraphQL request limit tests on ${env.getCurrentEnvironmentName()}: ` +
      'they abort indexer-api builds without the fix. Set RUN_GRAPHQL_LIMIT_TESTS=1 to opt in.',
  );
}

// Each case either stays well inside the smoke timeout or fails fast; a retry
// would only send a crashing document a second time.
const LIMIT_TEST_OPTIONS = { timeout: 45_000, retry: 0 };

/** Documents nested one level beyond the limit and far beyond it, in both shapes. */
const OVER_LIMIT_DOCUMENTS: [string, string][] = [
  [`selection sets nested ${MAX_DOCUMENT_DEPTH + 1} deep`, nestedSelection(MAX_DOCUMENT_DEPTH + 1)],
  [`list values nested ${MAX_DOCUMENT_DEPTH + 1} deep`, nestedList(MAX_DOCUMENT_DEPTH + 1)],
  [`selection sets nested ${PARSER_CRASH_DEPTH} deep`, nestedSelection(PARSER_CRASH_DEPTH)],
  [`list values nested ${PARSER_CRASH_DEPTH} deep`, nestedList(PARSER_CRASH_DEPTH)],
];

/** indexer-api still answers `/live` with 200. */
async function expectApiLive(after: string): Promise<void> {
  expect(await liveStatus(), `/live after ${after}`).toBe(200);
}

/** Every message (`next`, `data`, `error`) the server sent for the operation. */
function operationMessages(result: WsProbeResult) {
  return result.frames
    .map(({ message }) => message)
    .filter(({ type }) => ['next', 'data', 'error'].includes(type));
}

/** The error messages the server sent for the operation, in either message shape. */
function operationErrors(result: WsProbeResult): string[] {
  return operationMessages(result).flatMap(({ payload }) => {
    const errors = Array.isArray(payload)
      ? payload
      : ((payload as { errors?: unknown[] } | undefined)?.errors ?? []);
    return errors.map((error) => (error as { message?: string }).message ?? JSON.stringify(error));
  });
}

function describeClose(result: WsProbeResult): string {
  return (
    `close code ${result.closeCode}, reason "${result.closeReason}", ` +
    `frames ${JSON.stringify(result.frames.map(({ message }) => message.type))}`
  );
}

/**
 * Runs a probe that is expected to have its connection ended by the server.
 * A reset or other socket error is one way of ending it, so it counts as a
 * close rather than failing the probe.
 */
async function probeExpectingClose(
  offers: string[],
  query: string,
  compressClientFrames = false,
): Promise<WsProbeResult> {
  try {
    return await probeGraphQLWs(offers, { query, compressClientFrames, timeoutMs: 20_000 });
  } catch (error) {
    if (error instanceof Error && error.message.startsWith('ws probe timed out')) throw error;
    log.debug(`ws probe ended with a socket error: ${String(error)}`);
    return {
      upgraded: true,
      status: 101,
      selectedProtocol: null,
      frames: [],
      closeCode: null,
      closeReason: `socket error: ${String(error)}`,
    };
  }
}

describe.skipIf(!runLimitTests).sequential('graphql request limits applied before parsing', () => {
  beforeAll(async () => {
    // A failure here means indexer-api was already down, so nothing below
    // tells anything about the limits.
    await expectApiLive('nothing (precondition)');
  });

  describe('a document nested beyond the limit sent over http', () => {
    /**
     * Regression for the parser stack overflow: the deepest documents here
     * abort indexer-api on a build without the pre-parse depth check.
     *
     * @Given a running indexer-api
     * @When a document whose `{`/`[` nesting exceeds 64 is POSTed to the GraphQL endpoint
     * @Then the response is HTTP 200 with the error "document depth exceeds the limit of 64"
     * @And /live still returns 200
     */
    test.each(OVER_LIMIT_DOCUMENTS)(
      'should be rejected with the document depth error, given %s',
      LIMIT_TEST_OPTIONS,
      async (name, document) => {
        const response = await postGraphQL(document);

        log.debug(`${name}: ${response.status} ${JSON.stringify(response.body)}`);
        expect(response.status).toBe(200);
        expect(response.body.errors?.[0]?.message).toBe(DOCUMENT_DEPTH_ERROR);
        expect(response.body.data ?? null).toBeNull();
        await expectApiLive(name);
      },
    );

    /**
     * The /api/v3 alias routes to the same schema and must be bounded too.
     *
     * @Given a running indexer-api
     * @When the deepest selection document is POSTed to /api/v3/graphql
     * @Then the response carries the document depth error and /live still returns 200
     */
    test('should be rejected on the /api/v3 alias as well', LIMIT_TEST_OPTIONS, async () => {
      const response = await postGraphQL(nestedSelection(PARSER_CRASH_DEPTH), 'v3');

      expect(response.status).toBe(200);
      expect(response.body.errors?.[0]?.message).toBe(DOCUMENT_DEPTH_ERROR);
      await expectApiLive('the v3 request');
    });
  });

  describe('a document at the depth limit sent over http', () => {
    /**
     * List values count towards the pre-parse limit but not towards the
     * schema's selection depth, so a list document at exactly 64 isolates the
     * new check: it must pass it and run.
     *
     * @Given a running indexer-api
     * @When `query { __typename(x: [[…1…]]) }` nested exactly 64 deep is POSTed
     * @Then the query runs and returns `{ __typename: "Query" }` with no errors
     */
    test(
      `should pass the pre-parse check, given list values nested exactly ${MAX_DOCUMENT_DEPTH} deep`,
      LIMIT_TEST_OPTIONS,
      async () => {
        const response = await postGraphQL(nestedList(MAX_DOCUMENT_DEPTH));

        expect(response.status).toBe(200);
        expect(response.body.errors).toBeUndefined();
        expect(response.body.data).toEqual({ __typename: 'Query' });
      },
    );

    /**
     * A valid query with exactly 64 nested selection sets passes the
     * pre-parse check, is parsed, and is then rejected by the schema's
     * existing selection-depth rule (15), not by the new limit.
     *
     * @Given a running indexer-api
     * @When an introspection query nested exactly 64 selection sets deep is POSTed
     * @Then the error is the existing depth-15 error, not the document depth error
     */
    test(
      `should hit the existing depth-15 rule, given selection sets nested exactly ${MAX_DOCUMENT_DEPTH} deep`,
      LIMIT_TEST_OPTIONS,
      async () => {
        const response = await postGraphQL(nestedIntrospection(MAX_DOCUMENT_DEPTH));

        expect(response.status).toBe(200);
        const messages = (response.body.errors ?? []).map(({ message }) => message);
        expect(messages).toContain(QUERY_DEPTH_ERROR);
        expect(messages).not.toContain(DOCUMENT_DEPTH_ERROR);
      },
    );

    /**
     * The same valid query one level deeper crosses the pre-parse limit,
     * which now answers before the depth-15 rule gets to run.
     *
     * @Given a running indexer-api
     * @When the introspection query nested 65 selection sets deep is POSTed
     * @Then the error is the document depth error
     */
    test(
      `should hit the pre-parse limit, given selection sets nested ${MAX_DOCUMENT_DEPTH + 1} deep`,
      LIMIT_TEST_OPTIONS,
      async () => {
        const response = await postGraphQL(nestedIntrospection(MAX_DOCUMENT_DEPTH + 1));

        expect(response.status).toBe(200);
        expect(response.body.errors?.[0]?.message).toBe(DOCUMENT_DEPTH_ERROR);
      },
    );
  });

  describe('a document nested beyond the limit sent over websocket', () => {
    /**
     * @Given a graphql-transport-ws connection that has been acknowledged
     * @When a subscribe message carries a document nested beyond 64
     * @Then the server answers the operation with the document depth error
     * @And /live still returns 200
     */
    test.each(OVER_LIMIT_DOCUMENTS)(
      'should be answered with the document depth error, given %s',
      LIMIT_TEST_OPTIONS,
      async (name, document) => {
        const result = await probeGraphQLWs([GRAPHQL_TRANSPORT_WS], {
          query: document,
          timeoutMs: 20_000,
        });

        expect(result.selectedProtocol).toBe(GRAPHQL_TRANSPORT_WS);
        expect(operationErrors(result), describeClose(result)).toEqual([DOCUMENT_DEPTH_ERROR]);
        await expectApiLive(name);
      },
    );

    /**
     * Over deflate the deepest document travels as a compressed binary frame
     * of a few hundred bytes, far below any size limit, so only the depth
     * check stands between it and the parser.
     *
     * @Given a graphql-transport-ws+deflate connection whose client sends compressed frames
     * @When a small compressed frame inflates to a document nested 100,000 deep
     * @Then the server answers the operation with the document depth error
     * @And /live still returns 200
     */
    test(
      'should be answered with the document depth error when sent as a small compressed frame',
      LIMIT_TEST_OPTIONS,
      async () => {
        const document = nestedList(PARSER_CRASH_DEPTH);
        const compressedBytes = deflateSync(subscribeMessage(document)).length;
        log.debug(`compressed subscribe frame: ${compressedBytes} bytes`);
        expect(compressedBytes).toBeLessThan(4096);

        const result = await probeGraphQLWs([GRAPHQL_TRANSPORT_WS_DEFLATE], {
          query: document,
          compressClientFrames: true,
          timeoutMs: 20_000,
        });

        expect(result.selectedProtocol).toBe(GRAPHQL_TRANSPORT_WS_DEFLATE);
        expect(operationErrors(result), describeClose(result)).toEqual([DOCUMENT_DEPTH_ERROR]);
        await expectApiLive('the compressed deep document');
      },
    );
  });

  describe('a websocket message beyond the request body limit', () => {
    /**
     * Guards the limit from the other side: a message of exactly the limit is
     * still accepted, so the close below is caused by the size and not by
     * anything else about the message.
     *
     * @Given a graphql-transport-ws connection that has been acknowledged
     * @When a valid subscribe message of exactly request_body_limit bytes is sent
     * @Then the server runs the operation
     */
    test(
      'should be answered, given a message of exactly the limit',
      LIMIT_TEST_OPTIONS,
      async () => {
        const result = await probeGraphQLWs([GRAPHQL_TRANSPORT_WS], {
          query: paddedTypenameQuery(REQUEST_BODY_LIMIT_BYTES),
          timeoutMs: 20_000,
        });

        const results = operationMessages(result);
        expect(results, describeClose(result)).toHaveLength(1);
        expect(results[0].payload).toEqual({ data: { __typename: 'Query' } });
      },
    );

    /**
     * @Given a graphql-transport-ws connection that has been acknowledged
     * @When a valid subscribe message one byte over request_body_limit is sent as one text frame
     * @Then the server ends the connection without running the operation
     * @And /live still returns 200
     */
    test(
      'should end the connection, given a plain text message one byte over the limit',
      LIMIT_TEST_OPTIONS,
      async () => {
        const result = await probeExpectingClose(
          [GRAPHQL_TRANSPORT_WS],
          paddedTypenameQuery(REQUEST_BODY_LIMIT_BYTES + 1),
        );

        log.debug(describeClose(result));
        expect(operationMessages(result), describeClose(result)).toEqual([]);
        expect(result.closeCode, describeClose(result)).not.toBe(1000);
        await expectApiLive('the oversized message');
      },
    );

    /**
     * A decompression bomb: the frame on the wire is a few kilobytes, the
     * message it inflates to is over the limit.
     *
     * @Given a graphql-transport-ws+deflate connection whose client sends compressed frames
     * @When a small compressed frame inflates to one byte over request_body_limit
     * @Then the server ends the connection without running the operation
     * @And /live still returns 200
     */
    test(
      'should end the connection, given a small compressed frame that inflates past the limit',
      LIMIT_TEST_OPTIONS,
      async () => {
        const query = paddedTypenameQuery(REQUEST_BODY_LIMIT_BYTES + 1);
        const compressedBytes = deflateSync(subscribeMessage(query)).length;
        log.debug(`compressed bomb frame: ${compressedBytes} bytes`);
        expect(compressedBytes).toBeLessThan(16 * 1024);

        const result = await probeExpectingClose([GRAPHQL_TRANSPORT_WS_DEFLATE], query, true);

        log.debug(describeClose(result));
        expect(operationMessages(result), describeClose(result)).toEqual([]);
        expect(result.closeCode, describeClose(result)).not.toBe(1000);
        await expectApiLive('the decompression bomb');
      },
    );
  });
});
