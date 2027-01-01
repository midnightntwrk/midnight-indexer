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

import type { RecordedRootField } from '../../../coverage/src/recorded-evidence';
import { toFacets } from '../../../coverage/src/facets';

const evidence = (overrides: Partial<RecordedRootField> = {}): RecordedRootField => ({
  rootType: 'Query',
  field: 'block',
  outcomes: ['none'],
  sentByTest: true,
  ...overrides,
});

describe('API coverage facets', () => {
  describe('the outcomes of a field', () => {
    /**
     * @given a field with the given outcomes, whose return type is or is not `Unit`
     * @when its facets are computed
     * @then they follow from the outcomes and the root type
     */
    test.each([
      { rootType: 'Query', outcomes: ['data'], returnsUnit: false, facets: ['positive'] },
      { rootType: 'Query', outcomes: ['error'], returnsUnit: false, facets: ['negative'] },
      { rootType: 'Query', outcomes: ['empty'], returnsUnit: false, facets: ['empty'] },
      { rootType: 'Query', outcomes: ['none'], returnsUnit: false, facets: [] },
      {
        rootType: 'Subscription',
        outcomes: ['data', 'error'],
        returnsUnit: false,
        facets: ['positive', 'negative', 'streaming'],
      },
      { rootType: 'Subscription', outcomes: ['error'], returnsUnit: false, facets: ['negative'] },
      { rootType: 'Mutation', outcomes: ['empty'], returnsUnit: true, facets: ['positive'] },
      { rootType: 'Mutation', outcomes: ['error'], returnsUnit: true, facets: ['negative'] },
      { rootType: 'Mutation', outcomes: ['none'], returnsUnit: true, facets: [] },
    ] as const)(
      'should give $facets to a $rootType with $outcomes, Unit: $returnsUnit',
      ({ rootType, outcomes, returnsUnit, facets }) => {
        const recorded = evidence({ rootType, outcomes: [...outcomes] });

        expect(toFacets(recorded, [], returnsUnit)).toEqual(facets);
      },
    );
  });

  describe('the labels of a test', () => {
    /**
     * @given a test with labels that match the vocabulary exactly, or only look like it
     * @when the facets of a field it queried are computed
     * @then only the exact labels add a facet, and none adds positive or negative
     */
    test.each([
      { labels: ['Query', 'SchemaValidation'], facets: ['schemaValidation'] },
      { labels: ['EdgeCase'], facets: ['edgeCase'] },
      { labels: ['schemavalidation', 'Schema', 'EdgeCases', 'Edge'], facets: [] },
      { labels: ['Negative', 'Positive', 'positive', 'streaming'], facets: [] },
    ])('should give $facets to a test labelled $labels', ({ labels, facets }) => {
      expect(toFacets(evidence(), labels, false)).toEqual(facets);
    });

    /**
     * @given a labelled test whose suite queried the field in a beforeAll
     * @when the facets of that field are computed
     * @then the label adds nothing
     */
    test('should not apply a test label to a field that only the setup queried', () => {
      const recorded = evidence({ outcomes: ['data'], sentByTest: false });

      expect(toFacets(recorded, ['EdgeCase'], false)).toEqual(['positive']);
    });
  });
});
