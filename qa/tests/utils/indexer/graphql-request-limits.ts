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

// Documents and probes for the limits indexer-api applies to a GraphQL request
// before it parses it. The document builders mirror the ones in the Rust tests
// of indexer-api/src/infra/api/v4/extensions.rs, so a failure here and there
// talk about the same documents.

import { env } from 'environment/model';
import type { GraphQLResponse } from '@utils/indexer/indexer-types';

/** Maximum combined nesting of `{` and `[` that indexer-api parses. */
export const MAX_DOCUMENT_DEPTH = 64;

/** The error indexer-api returns for a document nested beyond MAX_DOCUMENT_DEPTH. */
export const DOCUMENT_DEPTH_ERROR = `document depth exceeds the limit of ${MAX_DOCUMENT_DEPTH}`;

/** The schema's own selection-depth error (`max_depth: 15`), checked after parsing. */
export const QUERY_DEPTH_ERROR = 'The recursion depth of the query cannot be greater than `15`';

/**
 * `infra.api.request_body_limit` in indexer-api/config.yaml ("1MiB"). It bounds
 * HTTP bodies, and also WebSocket messages, frames and inflated deflate
 * messages. A deployment that overrides it needs this value changed to match.
 */
export const REQUEST_BODY_LIMIT_BYTES = 1024 * 1024;

/**
 * Nesting deep enough to overflow the parser stack of a build without the
 * pre-parse depth check. Those builds abort at about 50,000 levels of nested
 * lists and about 60,000 of nested selections, so 100,000 leaves a margin
 * while both documents stay well under REQUEST_BODY_LIMIT_BYTES.
 */
export const PARSER_CRASH_DEPTH = 100_000;

/** `query { a { a { … } } }` with `n` nested selection sets. */
export function nestedSelection(n: number): string {
  return `query ${'{ a '.repeat(n)}${'}'.repeat(n)}`;
}

/**
 * `query { __typename(x: [[…1…]]) }` nested `n` deep, counting the selection
 * set. `__typename` ignores its arguments, so the document runs when it is
 * within the limit, and list values do not count towards the schema's
 * selection depth.
 */
export function nestedList(n: number): string {
  return `query { __typename(x: ${'['.repeat(n - 1)}1${']'.repeat(n - 1)}) }`;
}

/**
 * A query valid against the schema with `n` nested selection sets:
 * `query { __schema { types { fields { type { ofType { … { name } } } } } } }`.
 * Any `n` above 15 breaks the schema's selection-depth rule.
 */
export function nestedIntrospection(n: number): string {
  if (n < 5) throw new Error(`nestedIntrospection needs n >= 5, got ${n}`);
  const fields = ['__schema', 'types', 'fields', 'type', ...Array(n - 5).fill('ofType')];
  return `query { ${fields.map((field) => `${field} { `).join('')}name ${'} '.repeat(n)}`.trimEnd();
}

/**
 * A `query { __typename }` padded with spaces so that the graphql-transport-ws
 * `subscribe` message carrying it, as `probeGraphQLWs` sends it, is exactly
 * `messageBytes` long.
 */
export function paddedTypenameQuery(messageBytes: number): string {
  const query = 'query { __typename }';
  const envelope = subscribeMessage('').length;
  const padding = messageBytes - envelope - query.length;
  if (padding < 0)
    throw new Error(`a subscribe message cannot be shorter than ${envelope + query.length} bytes`);
  return `query { __typename${' '.repeat(padding)} }`;
}

/** The `subscribe` message `probeGraphQLWs` sends for `query`. */
export function subscribeMessage(query: string): string {
  return JSON.stringify({ id: '1', type: 'subscribe', payload: { query } });
}

export interface GraphQLHttpResult {
  status: number;
  body: GraphQLResponse<unknown>;
}

/**
 * POSTs `query` to the GraphQL endpoint of the given API version and returns
 * the HTTP status and the JSON body. A dropped connection, which is how a
 * crashing indexer-api answers, is rethrown with a message saying so.
 */
export async function postGraphQL(query: string, apiVersion = 'v4'): Promise<GraphQLHttpResult> {
  const url = `${env.getIndexerHttpBaseURL()}/api/${apiVersion}/graphql`;
  let response: Awaited<ReturnType<typeof fetch>>;
  try {
    response = await fetch(url, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ query }),
      signal: AbortSignal.timeout(20_000),
    });
  } catch (error) {
    throw new Error(
      `POST ${url} got no HTTP response (connection dropped, did indexer-api die?): ${describeError(error)}`,
    );
  }
  return { status: response.status, body: (await response.json()) as GraphQLResponse<unknown> };
}

/**
 * The HTTP status of indexer-api's `/live` endpoint, or a description of why
 * there was no response at all.
 */
export async function liveStatus(): Promise<number | string> {
  try {
    const response = await fetch(`${env.getIndexerHttpBaseURL()}/live`, {
      signal: AbortSignal.timeout(5_000),
    });
    return response.status;
  } catch (error) {
    return `no response: ${describeError(error)}`;
  }
}

function describeError(error: unknown): string {
  if (!(error instanceof Error)) return String(error);
  const cause = (error as Error & { cause?: { code?: string; message?: string } }).cause;
  return cause ? `${error.message} (${cause.code ?? cause.message})` : error.message;
}
