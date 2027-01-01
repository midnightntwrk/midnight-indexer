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

import type { CoverageStatus, Facet, FieldSupport, RootFieldOutcome } from './types.ts';
import type { RecordedRootField } from './recorded-evidence.ts';

/** The only test labels that add a facet, matched exactly. The README explains the choice. */
export const LABEL_FACETS: ReadonlyMap<string, Facet> = new Map([
  ['SchemaValidation', 'schemaValidation'],
  ['EdgeCase', 'edgeCase'],
]);

/**
 * The facets one test supports for one root field.
 *
 * @param returnsUnit whether the field returns `Unit`, whose only value is null, so that an
 *   empty reply is its success.
 */
export const toFacets = (
  { rootType, outcomes, sentByTest }: RecordedRootField,
  labels: string[],
  returnsUnit: boolean,
): Facet[] => {
  const facets = new Set<Facet>();
  const hasData = outcomes.includes('data');
  const isEmpty = outcomes.includes('empty');
  if (hasData || (returnsUnit && isEmpty)) facets.add('positive');
  if (outcomes.includes('error')) facets.add('negative');
  if (isEmpty && !returnsUnit) facets.add('empty');
  if (hasData && rootType === 'Subscription') facets.add('streaming');
  // A label describes what the test does, not what the shared setup of its suite queried.
  if (sentByTest) {
    for (const label of labels) {
      const facet = LABEL_FACETS.get(label);
      if (facet) facets.add(facet);
    }
  }
  return [...facets];
};

/** The status of a field, from the passed tests that queried it. */
export const toCoverageStatus = (supportingTests: FieldSupport[]): CoverageStatus => {
  if (supportingTests.length === 0) return 'missing';
  return supportingTests.some(({ facets }) => facets.includes('positive')) ? 'covered' : 'partial';
};

const OUTCOMES_WITHOUT_DATA: Array<[RootFieldOutcome, string]> = [
  ['error', 'errors'],
  ['empty', 'empty results'],
  ['none', 'no data or event'],
];

/** Why a field is `partial`: what its passed tests got instead of data. */
export const toPartialReason = (supportingTests: FieldSupport[]): string => {
  const got = OUTCOMES_WITHOUT_DATA.filter(([outcome]) =>
    supportingTests.some(({ outcomes }) => outcomes.includes(outcome)),
  ).map(([, description]) => description);
  return `no passed test received data, they got: ${got.join(', ')}`;
};
