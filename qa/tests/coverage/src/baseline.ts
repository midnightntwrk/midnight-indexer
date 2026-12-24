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

import type { CheckFindings, CoverageReport, CoverageStatus } from './types.ts';
import { fieldKey, isPlainObject } from './utils.ts';

/** What must stay covered. Items are sorted, one per line in the file, so that a change is easy to review. */
export interface CoverageBaseline {
  context: BaselineContext;
  /** The status of each root field. A `missing` field is kept to tell a new one from a known gap. */
  rootFields: Record<string, CoverageStatus>;
  /** Such as `Query.block(offset.hash)`. */
  arguments: string[];
  /** Such as `Block.author`. */
  nestedFields: string[];
}

export interface BaselineContext {
  targetEnv: string;
  indexerApiVersion: string;
  projects: string[];
}

/** The context of a report, which may not name its target env or API version. */
type RunContext = Partial<BaselineContext> & Pick<BaselineContext, 'projects'>;

const STATUS_RANK: Record<CoverageStatus, number> = { missing: 0, partial: 1, covered: 2 };
const MAX_NAMES = 20;
const NOT_SET = 'not set';

/** What the report lists below the root fields, and how the baseline names it. */
const DETAIL_KINDS = {
  arguments: {
    label: 'argument',
    toName: (rootField: string, path: string): string => `${rootField}(${path})`,
  },
  nestedFields: {
    label: 'nested field',
    toName: (type: string, field: string): string => `${type}.${field}`,
  },
};
type DetailKind = keyof typeof DETAIL_KINDS;
const DETAIL_KIND_NAMES = Object.keys(DETAIL_KINDS) as DetailKind[];

const nameList = (names: string[]): string => {
  const more = names.length - MAX_NAMES;
  return names.slice(0, MAX_NAMES).join(', ') + (more > 0 ? ` and ${more} more` : '');
};

/** The covered items of one kind, and every item that the schema has. */
interface DetailItems {
  covered: Set<string>;
  known: Set<string>;
}

const detailItems = (report: CoverageReport, kind: DetailKind): DetailItems => {
  const { toName } = DETAIL_KINDS[kind];
  const namesOf = (list: 'coveredItems' | 'uncoveredItems'): string[] =>
    report[kind].flatMap((group) => group[list].map((item) => toName(group.name, item)));
  const covered = namesOf('coveredItems');
  return { covered: new Set(covered), known: new Set([...covered, ...namesOf('uncoveredItems')]) };
};

const statusByField = (report: CoverageReport): Map<string, CoverageStatus> =>
  new Map(report.fields.map((field) => [fieldKey(field), field.status]));

const contextOf = (report: CoverageReport): RunContext => {
  const { targetEnv, indexerApiVersion, detectedProjects } = report.metadata.testRunContext;
  return { targetEnv, indexerApiVersion, projects: [...detectedProjects].sort() };
};

const isSameContext = (a: RunContext, b: RunContext): boolean =>
  a.targetEnv === b.targetEnv &&
  a.indexerApiVersion === b.indexerApiVersion &&
  a.projects.join() === b.projects.join();

const describeContext = ({ targetEnv, indexerApiVersion, projects }: RunContext): string =>
  `target env ${targetEnv ?? NOT_SET}, API version ${indexerApiVersion ?? NOT_SET}, projects ${projects.join(', ')}`;

/**
 * Keeps only what every report covers, with the lowest status of each root field. A test that
 * passes or skips depending on timing is then not in the baseline, and raises no false alarm.
 */
export const toBaseline = (reports: CoverageReport[]): CoverageBaseline => {
  if (reports.length === 0) throw new Error('A baseline needs at least one run.');
  const contexts = reports.map(contextOf);
  const [{ targetEnv, indexerApiVersion, projects }] = contexts;
  if (!contexts.every((context) => isSameContext(context, contexts[0]))) {
    throw new Error(
      `A baseline needs runs of the same projects, target env and API version, got:\n- ${contexts.map(describeContext).join('\n- ')}`,
    );
  }
  if (!targetEnv || !indexerApiVersion) {
    throw new Error('A baseline needs --target-env and --indexer-api-version.');
  }

  const statuses = reports.map(statusByField);
  const lowest = (key: string): CoverageStatus =>
    statuses
      .map((status) => status.get(key) ?? 'missing')
      .reduce((a, b) => (STATUS_RANK[b] < STATUS_RANK[a] ? b : a));
  const coveredByAll = (kind: DetailKind): string[] => {
    const [first, ...others] = reports.map((report) => detailItems(report, kind).covered);
    return [...first].filter((item) => others.every((covered) => covered.has(item))).sort();
  };
  return {
    context: { targetEnv, indexerApiVersion, projects },
    rootFields: Object.fromEntries([...statuses[0].keys()].sort().map((key) => [key, lowest(key)])),
    arguments: coveredByAll('arguments'),
    nestedFields: coveredByAll('nestedFields'),
  };
};

const isStringList = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every((item) => typeof item === 'string');

export const isBaseline = (value: unknown): value is CoverageBaseline =>
  isPlainObject(value) &&
  isPlainObject(value.context) &&
  typeof value.context.targetEnv === 'string' &&
  typeof value.context.indexerApiVersion === 'string' &&
  isStringList(value.context.projects) &&
  isPlainObject(value.rootFields) &&
  Object.values(value.rootFields).every(
    (status) => typeof status === 'string' && Object.hasOwn(STATUS_RANK, status),
  ) &&
  DETAIL_KIND_NAMES.every((kind) => isStringList(value[kind]));

const contextProblems = (now: RunContext, before: BaselineContext): string[] => {
  const problems: string[] = [];
  const compare = (label: string, current: string | undefined, expected: string): void => {
    if (current === expected) return;
    problems.push(`its ${label} is ${expected}, the one of this run is ${current ?? NOT_SET}`);
  };
  compare('target env', now.targetEnv, before.targetEnv);
  compare('API version', now.indexerApiVersion, before.indexerApiVersion);
  const absent = before.projects.filter((project) => !now.projects.includes(project));
  if (absent.length > 0) problems.push(`the run has no ${absent.join(', ')} tests`);
  return problems.map((problem) => `not comparable with the baseline: ${problem}`);
};

/** Compares a report with the baseline, item by item. */
export const compareWithBaseline = (
  report: CoverageReport,
  baseline: CoverageBaseline,
): CheckFindings => {
  const notComparable = contextProblems(contextOf(report), baseline.context);
  if (notComparable.length > 0) return { failures: notComparable, notices: [] };

  const failures: string[] = [];
  const notInSchema: string[] = [];
  const better: string[] = [];

  const statuses = statusByField(report);
  for (const [key, before] of Object.entries(baseline.rootFields)) {
    const now = statuses.get(key);
    if (now === undefined) notInSchema.push(key);
    else if (STATUS_RANK[now] < STATUS_RANK[before]) {
      failures.push(`root field got worse: ${key} was ${before}, is now ${now}`);
    } else if (now !== before) better.push(`${key} (${before} -> ${now})`);
  }
  const newFields = [...statuses].filter(([key]) => !Object.hasOwn(baseline.rootFields, key));
  const newAndMissing = newFields.filter(([, status]) => status === 'missing').map(([key]) => key);
  better.push(
    ...newFields
      .filter(([, status]) => status !== 'missing')
      .map(([key, status]) => `${key} (new, ${status})`),
  );

  for (const kind of DETAIL_KIND_NAMES) {
    const { covered, known } = detailItems(report, kind);
    const expected = new Set(baseline[kind]);
    for (const item of expected) {
      if (!known.has(item)) notInSchema.push(item);
      else if (!covered.has(item)) {
        failures.push(`${DETAIL_KINDS[kind].label} no longer covered: ${item}`);
      }
    }
    better.push(...[...covered].filter((item) => !expected.has(item)));
  }

  const notices: string[] = [];
  if (newAndMissing.length > 0) {
    notices.push(`new root fields that no passed test queried: ${nameList(newAndMissing)}`);
  }
  if (notInSchema.length > 0) {
    notices.push(`remove from baseline, no longer in the schema: ${notInSchema.join(', ')}`);
  }
  if (better.length > 0) {
    notices.push(
      `better than the baseline, refresh it to keep this: ${better.length} item(s): ${nameList(better)}`,
    );
  }
  return { failures, notices };
};
