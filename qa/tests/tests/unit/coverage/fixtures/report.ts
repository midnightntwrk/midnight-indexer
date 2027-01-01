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

import type { CoverageBaseline } from '../../../../coverage/src/baseline';
import type {
  CoverageReport,
  DetailGroup,
  FieldCoverage,
  RootType,
} from '../../../../coverage/src/types';

/** A covered root field, from a key such as `Query.block`. */
export const field = (key: string, overrides: Partial<FieldCoverage> = {}): FieldCoverage => {
  const [rootType, name] = key.split('.');
  return {
    rootType: rootType as RootType,
    field: name,
    status: 'covered',
    projects: ['integration'],
    facets: ['positive'],
    supportingTests: [],
    ...overrides,
  };
};

/** The arguments of one root field, or the fields of one type. */
export const group = (name: string, coveredItems: string[], uncoveredItems: string[] = []) =>
  ({ name, coveredItems, uncoveredItems }) as DetailGroup;

/** The parts of a coverage report that the check and the baseline read. */
export const reportOf = ({
  fields = [] as FieldCoverage[],
  args = [] as DetailGroup[],
  nestedFields = [] as DetailGroup[],
  targetEnv = 'undeployed' as string | undefined,
  indexerApiVersion = 'v4',
  detectedProjects = ['smoke', 'integration'],
} = {}): CoverageReport =>
  ({
    metadata: { testRunContext: { targetEnv, indexerApiVersion, detectedProjects } },
    summary: {
      totalFields: 4,
      exercisedFields: 2,
      percentExercised: 50,
      coveredFields: 1,
      percentCovered: 25,
      arguments: { total: 4, covered: 3, uncovered: 1, percentCovered: 75 },
      nestedFields: { total: 2, covered: 1, uncovered: 1, percentCovered: 50 },
    },
    fields,
    arguments: args,
    nestedFields,
  }) as unknown as CoverageReport;

export const baselineOf = (overrides: Partial<CoverageBaseline> = {}): CoverageBaseline => ({
  context: {
    targetEnv: 'undeployed',
    indexerApiVersion: 'v4',
    projects: ['integration', 'smoke'],
  },
  rootFields: {},
  arguments: [],
  nestedFields: [],
  ...overrides,
});
