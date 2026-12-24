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

import { mkdtemp, rm } from 'fs/promises';
import { tmpdir } from 'os';
import path from 'path';
import { toBaseline } from './baseline.ts';
import type { CoverageBaseline } from './baseline.ts';
import { generateCoverageReport } from './generate.ts';
import type { GenerateOptions } from './generate.ts';
import { writeJson } from './io.ts';
import type { CoverageReport } from './types.ts';

export interface CreateBaselineOptions extends Omit<
  GenerateOptions,
  'outputDir' | 'testResultsPath'
> {
  /** One result file per run, each of a full run of the same projects. */
  testResultsPaths: string[];
  baselinePath: string;
}

/** Writes the baseline from the results of one or more runs. The coverage reports are not kept. */
export const createBaseline = async ({
  testResultsPaths,
  baselinePath,
  ...options
}: CreateBaselineOptions): Promise<CoverageBaseline> => {
  const outputDir = await mkdtemp(path.join(tmpdir(), 'coverage-baseline-'));
  try {
    const reports: CoverageReport[] = [];
    for (const testResultsPath of testResultsPaths) {
      const { report } = await generateCoverageReport({ ...options, testResultsPath, outputDir });
      if (!report.metadata.testRunContext.runSuccess) {
        console.warn(
          `${testResultsPath}: the run did not succeed, so the baseline may miss items.`,
        );
      }
      reports.push(report);
    }
    const baseline = toBaseline(reports);
    await writeJson(baselinePath, baseline);
    return baseline;
  } finally {
    await rm(outputDir, { recursive: true, force: true });
  }
};
