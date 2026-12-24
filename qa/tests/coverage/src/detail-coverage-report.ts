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

import type { CoverageReport, DetailGroup, DetailStats } from './types.ts';

const SECTIONS = [
  {
    key: 'arguments',
    label: 'Root-field arguments',
    title: 'Uncovered Root-Field Arguments',
    groupHeader: 'Root field',
    note:
      'No passed test supplied these arguments, or these members of an input object. ' +
      'Skipped and todo tests may use them.',
  },
  {
    key: 'nestedFields',
    label: 'Nested output fields',
    title: 'Uncovered Nested Output Fields',
    groupHeader: 'Type',
    note:
      'No passed test selected these fields below a root field that returned data. Skipped and todo ' +
      'tests may use them. Inherited fields are listed on their interface. A covered field was ' +
      'requested, which does not prove that it came back: a list can be empty, an object can be null, ' +
      'and a field inside a fragment on a type needs an object of that type.',
  },
] as const;

const statsText = ({ total, covered, uncovered, percentCovered }: DetailStats): string =>
  `total=${total}, covered=${covered}, uncovered=${uncovered}, covered_percent=${percentCovered.toFixed(2)}`;

const withUncovered = (groups: DetailGroup[]): DetailGroup[] =>
  groups.filter(({ uncovered }) => uncovered > 0);

/** Names the groups that the table leaves out, so that they do not look out of scope. */
const fullyCoveredText = (groups: DetailGroup[]): string => {
  const names = groups.filter(({ uncovered }) => uncovered === 0).map(({ name }) => name);
  return `Fully covered: ${names.join(', ') || 'none'}`;
};

export const detailSummaryMarkdown = ({ summary }: CoverageReport): string[] =>
  SECTIONS.map(({ key, label }) => `- ${label}: ${statsText(summary[key])}`);

export const detailSectionsMarkdown = (report: CoverageReport): string[] =>
  SECTIONS.flatMap(({ key, title, groupHeader, note }) => {
    const groups = withUncovered(report[key]);
    const rows = groups.map(
      ({ name, covered, total, uncoveredItems }) =>
        `| ${name} | ${covered}/${total} | ${uncoveredItems.join(', ')} |`,
    );
    const table = [`| ${groupHeader} | Covered | Uncovered |`, '|---|---:|---|', ...rows];
    const uncovered = groups.length > 0 ? table : ['- none'];
    return [`## ${title}`, note, '', fullyCoveredText(report[key]), '', ...uncovered, ''];
  });

export const detailSectionsHtml = (report: CoverageReport): string => {
  const totals = SECTIONS.map(({ key, label }) => {
    const { total, covered, uncovered, percentCovered } = report.summary[key];
    return `<tr><td>${label}</td><td>${total}</td><td>${covered}</td><td>${uncovered}</td><td>${percentCovered.toFixed(2)}</td></tr>`;
  }).join('\n');
  const sections = SECTIONS.map(({ key, title, groupHeader, note }) => {
    const rows =
      withUncovered(report[key])
        .map(
          ({ name, covered, total, uncoveredItems }) =>
            `<tr><td>${name}</td><td>${covered}/${total}</td><td>${uncoveredItems.join(', ')}</td></tr>`,
        )
        .join('\n') || '<tr><td colspan="3">none</td></tr>';
    return `<h2>${title}</h2>
  <p>${note}</p>
  <p>${fullyCoveredText(report[key])}</p>
  <table>
    <thead><tr><th>${groupHeader}</th><th>Covered</th><th>Uncovered</th></tr></thead>
    <tbody>
      ${rows}
    </tbody>
  </table>`;
  }).join('\n  ');
  return `<h2>Argument and Nested Field Coverage</h2>
  <table>
    <thead><tr><th>Kind</th><th>Total</th><th>Covered</th><th>Uncovered</th><th>Covered %</th></tr></thead>
    <tbody>
      ${totals}
    </tbody>
  </table>
  ${sections}`;
};
