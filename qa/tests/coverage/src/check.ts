import path from 'path';
import { compareWithBaseline, isBaseline } from './baseline.ts';
import { checkCriticalFields } from './critical-fields.ts';
import type { CheckFindings, CoverageReport, CriticalFieldRule } from './types.ts';
import { pathExists, readJson } from './io.ts';

interface CheckThresholdsConfig {
  enabled: boolean;
  failOnCriticalRequirements: boolean;
  baselineFile: string;
}

interface CriticalConfig {
  criticalFields: CriticalFieldRule[];
}

export interface CheckOptions {
  repoRoot: string;
  outputDir: string;
  checkThresholdsPath: string;
  criticalOperationsPath: string;
  /** Used instead of the configured baseline, and must exist. */
  baselinePath?: string;
}

export interface CheckResult extends CheckFindings {
  /** The totals of the checked report, one line each. */
  headline: string[];
  /** What was not checked at all, if anything. A pass must not hide it. */
  notChecked?: string;
}

const NO_BASELINE = 'regressions were not checked: there is no baseline';
const TURNED_OFF = 'nothing was checked: the check is turned off';

const readLatestReport = async ({ repoRoot, outputDir }: CheckOptions): Promise<CoverageReport> => {
  const latestRunPath = path.join(outputDir, 'latest-run.json');
  const hasLatestRun = await pathExists(latestRunPath);
  let reportPath = path.join(outputDir, 'coverage.json');
  if (hasLatestRun) {
    const latest = await readJson<{ outputDir: string }>(latestRunPath);
    reportPath = path.join(repoRoot, latest.outputDir, 'coverage.json');
    if (!(await pathExists(reportPath))) {
      throw new Error(
        `latest-run.json points at ${reportPath} which doesn't exist - re-run coverage:generate.`,
      );
    }
  } else if (!(await pathExists(reportPath))) {
    throw new Error(`coverage.json not found at ${reportPath}. Run coverage generation first.`);
  }
  return readJson<CoverageReport>(reportPath);
};

/** The baseline written by `coverage:baseline`: the given one, or the configured one. */
export const resolveBaselinePath = async (
  options: Pick<CheckOptions, 'repoRoot' | 'checkThresholdsPath' | 'baselinePath'>,
): Promise<string> => {
  if (options.baselinePath) return options.baselinePath;
  const { baselineFile } = await readJson<CheckThresholdsConfig>(options.checkThresholdsPath);
  return path.resolve(options.repoRoot, baselineFile);
};

const checkBaseline = async (
  report: CoverageReport,
  options: CheckOptions,
): Promise<Omit<CheckResult, 'headline'>> => {
  const baselinePath = await resolveBaselinePath(options);
  if (!(await pathExists(baselinePath))) {
    if (options.baselinePath) throw new Error(`No baseline at ${baselinePath}.`);
    return { failures: [], notices: [], notChecked: NO_BASELINE };
  }
  const baseline = await readJson<unknown>(baselinePath).catch((error: unknown) => {
    if (error instanceof SyntaxError) return undefined;
    throw error;
  });
  if (!isBaseline(baseline)) {
    return {
      failures: [`${baselinePath} is not a baseline: create it with coverage:baseline`],
      notices: [],
    };
  }
  return compareWithBaseline(report, baseline);
};

const toHeadline = ({ summary }: CoverageReport): string[] => {
  const line = (label: string, part: number, total: number, percent: number): string =>
    `${label}: ${part} of ${total} (${percent.toFixed(2)}%)`;
  const { totalFields, arguments: args, nestedFields } = summary;
  return [
    line('Root fields exercised', summary.exercisedFields, totalFields, summary.percentExercised),
    line('Root fields covered', summary.coveredFields, totalFields, summary.percentCovered),
    line('Arguments covered', args.covered, args.total, args.percentCovered),
    line(
      'Nested fields covered',
      nestedFields.covered,
      nestedFields.total,
      nestedFields.percentCovered,
    ),
  ];
};

/** Checks the latest report. Throws only when there is nothing valid to check. */
export const runCoverageChecks = async (options: CheckOptions): Promise<CheckResult> => {
  const report = await readLatestReport(options);
  const headline = toHeadline(report);
  const thresholds = await readJson<CheckThresholdsConfig>(options.checkThresholdsPath);
  if (!thresholds.enabled) {
    return { headline, failures: [], notices: [], notChecked: TURNED_OFF };
  }

  const { notChecked, ...comparison } = await checkBaseline(report, options);
  const findings = [comparison];
  if (thresholds.failOnCriticalRequirements) {
    const { criticalFields } = await readJson<CriticalConfig>(options.criticalOperationsPath);
    findings.push(checkCriticalFields(report, criticalFields));
  }
  return {
    headline,
    notChecked,
    failures: findings.flatMap(({ failures }) => failures),
    notices: findings.flatMap(({ notices }) => notices),
  };
};
