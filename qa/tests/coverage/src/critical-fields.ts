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

import type { CheckFindings, CoverageReport, CriticalFieldRule } from './types.ts';
import { fieldKey } from './utils.ts';

const unmetRequirements = (
  rule: CriticalFieldRule,
  { facets, projects }: CoverageReport['fields'][number],
): string[] => {
  const unmet = rule.requiredFacets
    .filter((facet) => !facets.includes(facet))
    .map((facet) => `missing required facet: ${facet}`);
  if (projects.length < rule.minimumProjects) {
    unmet.push(`has ${projects.length} project(s), requires ${rule.minimumProjects}`);
  }
  return unmet;
};

/** Checks the critical field rules, except where a rule has an exception for the target env. */
export const checkCriticalFields = (
  report: CoverageReport,
  rules: CriticalFieldRule[],
): CheckFindings => {
  const { targetEnv } = report.metadata.testRunContext;
  const failures: string[] = [];
  const notices: string[] = [];
  for (const rule of rules) {
    const key = fieldKey(rule);
    for (const exception of rule.exceptions ?? []) {
      if (!exception.targetEnv?.trim() || !exception.reason?.trim()) {
        failures.push(`critical field ${key} has an exception without a target env or a reason`);
      }
    }
    const field = report.fields.find((candidate) => fieldKey(candidate) === key);
    if (!field) {
      failures.push(`critical field missing from schema report: ${key}`);
      continue;
    }
    const unmet = unmetRequirements(rule, field);
    const exception = rule.exceptions?.find((candidate) => candidate.targetEnv === targetEnv);
    if (!exception) {
      failures.push(...unmet.map((problem) => `critical field ${key} ${problem}`));
      continue;
    }
    notices.push(`critical field ${key} not checked on ${targetEnv}: ${exception.reason}`);
    if (field.status === 'covered') {
      const condition =
        unmet.length > 0 ? `, once the rest of its rule is met (${unmet.join('; ')})` : '';
      notices.push(
        `critical field ${key} is covered on ${targetEnv} now: its exception can go${condition}`,
      );
    }
  }
  return { failures, notices };
};
