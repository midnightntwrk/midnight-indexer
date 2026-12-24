import path from 'path';
import { fileURLToPath } from 'url';
import { generateCoverageReport } from './generate.ts';
import { resolveBaselinePath, runCoverageChecks } from './check.ts';
import { createBaseline } from './create-baseline.ts';

const parseArgs = (argv: string[]): Record<string, string> => {
  const out: Record<string, string> = {};
  for (const arg of argv) {
    if (!arg.startsWith('--')) continue;
    const [k, ...rest] = arg.slice(2).split('=');
    out[k] = rest.join('=') || 'true';
  }
  return out;
};

const main = async (): Promise<void> => {
  const [, , command = 'generate', ...rawArgs] = process.argv;
  const args = parseArgs(rawArgs);
  const thisDir = path.dirname(fileURLToPath(import.meta.url));
  const repoRoot = path.resolve(thisDir, '../../../../');
  const qaTestsRoot = path.resolve(thisDir, '../../');

  const schemaPath = args['schema-path']
    ? path.resolve(repoRoot, args['schema-path'])
    : path.resolve(repoRoot, 'indexer-api/graphql/schema-v4.graphql');
  const operationDirPath = args['operations-dir']
    ? path.resolve(repoRoot, args['operations-dir'])
    : path.resolve(repoRoot, 'qa/tests/utils/indexer/graphql');
  const testResultsPath = args['results-file']
    ? path.resolve(qaTestsRoot, args['results-file'])
    : path.resolve(qaTestsRoot, 'reports/json/test-results.json');
  const outputDir = args['output-dir']
    ? path.resolve(qaTestsRoot, args['output-dir'])
    : path.resolve(qaTestsRoot, 'coverage/output');
  const fieldAreasPath = path.resolve(qaTestsRoot, 'coverage/config/field-areas.json');
  const checkThresholdsPath = path.resolve(qaTestsRoot, 'coverage/config/check-thresholds.json');
  const criticalOperationsPath = path.resolve(qaTestsRoot, 'coverage/config/critical-operations.json');

  const baselinePath = args['baseline-file']
    ? path.resolve(qaTestsRoot, args['baseline-file'])
    : undefined;
  const reportOptions = {
    repoRoot,
    schemaPath,
    operationDirPath,
    fieldAreasPath,
    targetEnv: args['target-env'] ?? process.env.TARGET_ENV,
    indexerApiVersion:
      args['indexer-api-version'] ?? /schema-(v\d+)\.graphql$/.exec(schemaPath)?.[1],
  };

  if (command === 'generate') {
    const result = await generateCoverageReport({ ...reportOptions, testResultsPath, outputDir });
    console.log(`Coverage reports written to ${result.outputDir}`);
    return;
  }

  if (command === 'baseline') {
    const resultFiles = rawArgs.filter((arg) => !arg.startsWith('--'));
    const outputPath = await resolveBaselinePath({ repoRoot, checkThresholdsPath, baselinePath });
    await createBaseline({
      ...reportOptions,
      testResultsPaths: resultFiles.length
        ? resultFiles.map((file) => path.resolve(qaTestsRoot, file))
        : [testResultsPath],
      baselinePath: outputPath,
    });
    console.log(`Baseline of ${resultFiles.length || 1} run(s) written to ${outputPath}`);
    return;
  }

  if (command === 'check') {
    const { headline, notices, failures, notChecked } = await runCoverageChecks({
      repoRoot,
      outputDir,
      checkThresholdsPath,
      criticalOperationsPath,
      baselinePath,
    });
    for (const line of headline) console.log(line);
    if (notices.length > 0) console.log(`Notices:\n- ${notices.join('\n- ')}`);
    if (failures.length > 0) {
      if (notChecked) console.log(`Note: ${notChecked}`);
      throw new Error(`Coverage checks failed:\n- ${failures.join('\n- ')}`);
    }
    console.log(`Coverage checks passed${notChecked ? `, but ${notChecked}` : ''}`);
    return;
  }

  throw new Error(`Unknown command "${command}". Use: generate | baseline | check`);
};

main().catch((error: unknown) => {
  const message = error instanceof Error ? error.message : String(error);
  console.error(message);
  process.exit(1);
});
