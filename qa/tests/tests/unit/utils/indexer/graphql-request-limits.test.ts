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

// The smoke tests in tests/smoke/graphql-request-limits.test.ts send these
// documents to a live indexer-api and assert which limit answers them. Those
// assertions only mean something if each document has the nesting its name
// claims, so that is pinned down here, with no indexer.

import { parse } from 'graphql';
import {
  MAX_DOCUMENT_DEPTH,
  REQUEST_BODY_LIMIT_BYTES,
  nestedIntrospection,
  nestedList,
  nestedSelection,
  paddedTypenameQuery,
  subscribeMessage,
} from '@utils/indexer/graphql-request-limits';

// The module reads URLs from the environment model, whose constructor demands
// TARGET_ENV. No URL is used here.
vi.mock('environment/model', () => ({ env: {} }));

/** Maximum nesting of `{` and `[`; the documents here hold no strings or comments. */
function bracketDepth(document: string): number {
  let depth = 0;
  let max = 0;
  for (const char of document) {
    if (char === '{' || char === '[') max = Math.max(max, ++depth);
    if (char === '}' || char === ']') depth--;
  }
  return max;
}

/** Maximum nesting of selection sets, as the schema's depth rule counts them. */
function selectionDepth(document: string): number {
  let depth = 0;
  let max = 0;
  for (const char of document.replace(/\([^)]*\)/g, '')) {
    if (char === '{') max = Math.max(max, ++depth);
    if (char === '}') depth--;
  }
  return max;
}

describe('graphql request limit documents', () => {
  /**
   * @given each document builder
   * @when it builds documents at the limit and one level beyond it
   * @then the documents have exactly that nesting and are valid GraphQL syntax
   */
  test.each([
    ['nestedSelection', nestedSelection],
    ['nestedList', nestedList],
    ['nestedIntrospection', nestedIntrospection],
  ])('%s should nest exactly as deep as asked', (_, build) => {
    for (const depth of [MAX_DOCUMENT_DEPTH, MAX_DOCUMENT_DEPTH + 1]) {
      const document = build(depth);
      expect(bracketDepth(document)).toBe(depth);
      expect(() => parse(document)).not.toThrow();
    }
  });

  /**
   * @given a list document at the limit
   * @when its selection sets are counted as the schema's depth rule does
   * @then it is one level deep, so only the pre-parse limit can reject it
   */
  test('nestedList should stay within the schema depth of 15', () => {
    expect(selectionDepth(nestedList(MAX_DOCUMENT_DEPTH))).toBe(1);
  });

  /**
   * @given the request body limit
   * @when a subscribe message is padded to the limit and one byte beyond it
   * @then the message is exactly that long and still carries a valid query
   */
  test('paddedTypenameQuery should pad the subscribe message to the exact size', () => {
    for (const size of [REQUEST_BODY_LIMIT_BYTES, REQUEST_BODY_LIMIT_BYTES + 1]) {
      const query = paddedTypenameQuery(size);
      expect(Buffer.byteLength(subscribeMessage(query))).toBe(size);
      expect(() => parse(query)).not.toThrow();
    }
  });
});
