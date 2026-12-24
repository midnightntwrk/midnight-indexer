import path from 'path';
import { parse, Kind } from 'graphql';
import type { TypeNode } from 'graphql';
import type {
  CoverageReport,
  FieldCoverage,
  RootField,
  TestEvidence,
  TestStatus,
  VitestJsonResult,
} from './types.ts';
import { TEST_STATUSES } from './types.ts';
import { classifyFacets, type FacetKeywordConfig } from './classify.ts';
import { getBranchName, getCommitSha } from './git.ts';
import { readJson, readText, writeJson, writeText } from './io.ts';
import {
  inferProjectFromTestFile,
  readOperationFieldUsage,
  readSchemaRootFields,
} from './parser.ts';
import { readRecordedEvidence } from './recorded-evidence.ts';
import { fieldKey, sha256, toRelativeFromRepo, toUtcCompact, unique } from './utils.ts';

interface SchemaFieldVariant {
  rootType: RootField['rootType'];
  field: string;
  variants: string[];
}

interface InputObjectMeta {
  oneOf: boolean;
  fields: Array<{ name: string; required: boolean }>;
}

export interface GenerateOptions {
  repoRoot: string;
  schemaPath: string;
  operationDirPath: string;
  testResultsPath: string;
  outputDir: string;
  facetKeywordsPath: string;
  fieldAreasPath: string;
  targetEnv?: string;
  indexerApiVersion?: string;
}

export interface GenerateResult {
  report: CoverageReport;
  outputDir: string;
  uniqueId: string;
}

const parseLabelsFromMeta = (meta?: Record<string, unknown>): string[] => {
  if (!meta) return [];
  const custom = (meta.custom ?? {}) as { labels?: unknown; testKey?: string };
  return Array.isArray(custom.labels) ? custom.labels.filter((x): x is string => typeof x === 'string') : [];
};

const parseExternalId = (meta?: Record<string, unknown>): string | undefined => {
  if (!meta) return undefined;
  const custom = (meta.custom ?? {}) as { testKey?: unknown };
  return typeof custom.testKey === 'string' ? custom.testKey : undefined;
};

const toCoverageStatus = (
  supportCount: number,
  facets: string[],
  rootType: RootField['rootType'],
): FieldCoverage['status'] => {
  if (supportCount === 0) return 'missing';
  if (rootType === 'Subscription' && !facets.includes('streaming')) return 'partial';
  if (facets.length < 2) return 'partial';
  return 'covered';
};

const compareFields = (a: RootField, b: RootField): number => fieldKey(a).localeCompare(fieldKey(b));

const toTestStatus = (status: string): TestStatus =>
  TEST_STATUSES.find((known) => known === status) ?? 'unknown';

const TESTS_NOT_RUN_NOTE =
  'These tests never ran, or stopped before they sent an operation. They may target missing fields.';

const escapeHtml = (text: string): string =>
  text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');

const toMarkdown = (report: CoverageReport): string => {
  const facetColumns = ['positive', 'negative', 'schemaValidation', 'edgeCase', 'streaming'] as const;
  const facetMark = (facets: string[], facet: string): string => (facets.includes(facet) ? 'x' : '');
  const lines: string[] = [];
  lines.push('# API Feature Coverage Report');
  lines.push('');
  lines.push('## Metadata');
  lines.push(`- generated_at_utc: ${report.metadata.generatedAtUtc}`);
  lines.push(`- branch: ${report.metadata.branch}`);
  lines.push(`- commit_sha: ${report.metadata.commitSha}`);
  lines.push(`- output_unique_id: ${report.metadata.output.uniqueId}`);
  lines.push(`- output_dir: ${report.metadata.output.outputDir}`);
  lines.push(`- schema_path: ${report.metadata.schemaFingerprint.path}`);
  lines.push(`- schema_sha256: ${report.metadata.schemaFingerprint.sha256}`);
  lines.push(
    `- test_run_context: source=${report.metadata.testRunContext.sourceResultsPath}, target_env=${report.metadata.testRunContext.targetEnv ?? 'n/a'}, api_version=${report.metadata.testRunContext.indexerApiVersion ?? 'n/a'}, projects=${report.metadata.testRunContext.detectedProjects.join(', ') || 'none'}`,
  );
  lines.push('');
  lines.push('## Summary');
  const { totalTests, testsByStatus, runSuccess } = report.metadata.testRunContext;
  lines.push(
    `- tests: total=${totalTests}, ${TEST_STATUSES.map((status) => `${status}=${testsByStatus[status]}`).join(', ')}, run_success=${runSuccess}`,
  );
  lines.push(
    `- fields: total=${report.summary.totalFields}, covered=${report.summary.coveredFields}, partial=${report.summary.partialFields}, missing=${report.summary.missingFields}, covered_percent=${report.summary.percentCovered.toFixed(2)}`,
  );
  for (const [rootType, stats] of Object.entries(report.summary.byRootType)) {
    lines.push(
      `- ${rootType}: total=${stats.total}, covered=${stats.covered}, partial=${stats.partial}, missing=${stats.missing}, covered_percent=${stats.percentCovered.toFixed(2)}`,
    );
  }
  lines.push('- Area Breakdown:');
  for (const [area, stats] of Object.entries(report.summary.byArea)) {
    lines.push(
      `  - ${area}: total=${stats.total}, covered=${stats.covered}, partial=${stats.partial}, missing=${stats.missing}, covered_percent=${stats.percentCovered.toFixed(2)}`,
    );
  }
  lines.push('');
  lines.push('## Missing Fields');
  for (const gap of report.gaps) {
    lines.push(`- ${gap.rootType}.${gap.field} (${gap.reason})`);
  }
  if (report.gaps.length === 0) lines.push('- none');
  lines.push('');
  lines.push('## Skipped and Todo Tests Without a Recording');
  if (report.diagnostics.testsNotRun.length > 0) lines.push(TESTS_NOT_RUN_NOTE, '');
  for (const { testFile, skipped, todo } of report.diagnostics.testsNotRun) {
    lines.push(`- ${testFile}: skipped=${skipped}, todo=${todo}`);
  }
  if (report.diagnostics.testsNotRun.length === 0) lines.push('- none');
  lines.push('');
  lines.push('## Missing by Area');
  for (const [area, gaps] of Object.entries(report.gapsByArea)) {
    lines.push(`### ${area} (${gaps.length})`);
    if (gaps.length === 0) {
      lines.push('- none');
    } else {
      for (const gap of gaps) lines.push(`- ${gap.rootType}.${gap.field} (${gap.reason})`);
    }
    lines.push('');
  }
  lines.push('');
  lines.push('## Diagnostics');
  lines.push(`- orphan_operation_fields: ${report.diagnostics.orphanOperationFields.length}`);
  lines.push(`- fields_without_passed_test: ${report.diagnostics.fieldsWithoutPassedTest.length}`);
  lines.push(`- test_files_with_tests_not_run: ${report.diagnostics.testsNotRun.length}`);
  lines.push(`- tested_unknown_schema_fields: ${report.diagnostics.testedUnknownSchemaFields.length}`);
  lines.push(`- unparsable_operations: ${report.diagnostics.unparsableOperations.length}`);
  lines.push(`- schema_fields_without_helper: ${report.diagnostics.schemaFieldsWithoutHelper.length}`);
  if (report.diagnostics.fieldsWithoutPassedTest.length > 0) {
    lines.push('');
    lines.push('### Fields Queried Only by Tests That Did Not Pass');
    for (const { rootType, field, tests } of report.diagnostics.fieldsWithoutPassedTest) {
      lines.push(`- ${rootType}.${field}`);
      for (const { testId, status } of tests) lines.push(`  - ${status}: ${testId}`);
    }
  }
  if (report.diagnostics.testedUnknownSchemaFields.length > 0) {
    lines.push('');
    lines.push('### Recorded Fields Not in the Schema');
    for (const { rootType, field, testIds } of report.diagnostics.testedUnknownSchemaFields) {
      lines.push(`- ${rootType}.${field}`);
      for (const testId of testIds) lines.push(`  - ${testId}`);
    }
  }
  if (report.diagnostics.unparsableOperations.length > 0) {
    lines.push('');
    lines.push('### Tests With Unparsable Operations');
    for (const { testId, count } of report.diagnostics.unparsableOperations) {
      lines.push(`- ${testId} (${count})`);
    }
  }
  lines.push('');
  lines.push('## Field Details');
  lines.push(
    '| Field | Status | Projects | positive | negative | schemaValidation | edgeCase | streaming | Tests |',
  );
  lines.push(
    '|---|---|---|---:|---:|---:|---:|---:|---:|',
  );
  for (const field of report.fields) {
    const projects = field.projects.join(', ') || '-';
    lines.push(
      `| ${field.rootType}.${field.field} | ${field.status} | ${projects} | ${facetMark(field.facets, facetColumns[0])} | ${facetMark(field.facets, facetColumns[1])} | ${facetMark(field.facets, facetColumns[2])} | ${facetMark(field.facets, facetColumns[3])} | ${facetMark(field.facets, facetColumns[4])} | ${field.supportingTests.length} |`,
    );
  }
  lines.push('');
  return lines.join('\n');
};

const toSchemaMarkdown = (
  schemaPath: string,
  schemaHash: string,
  fields: RootField[],
  generatedAtUtc: string,
  uniqueId: string,
): string => {
  const byRoot = {
    Query: fields.filter((f) => f.rootType === 'Query').map((f) => f.field).sort(),
    Mutation: fields.filter((f) => f.rootType === 'Mutation').map((f) => f.field).sort(),
    Subscription: fields.filter((f) => f.rootType === 'Subscription').map((f) => f.field).sort(),
  };
  const lines: string[] = [];
  lines.push('# Indexer Schema Snapshot');
  lines.push('');
  lines.push(`- generated_at_utc: ${generatedAtUtc}`);
  lines.push(`- schema_path: ${schemaPath}`);
  lines.push(`- schema_sha256: ${schemaHash}`);
  lines.push(`- output_unique_id: ${uniqueId}`);
  lines.push('');
  for (const rootType of ['Query', 'Mutation', 'Subscription'] as const) {
    lines.push(`## ${rootType} (${byRoot[rootType].length})`);
    for (const field of byRoot[rootType]) lines.push(`- ${field}`);
    lines.push('');
  }
  return lines.join('\n');
};

const typeToVariantHints = (typeName: string): string[] => {
  switch (typeName) {
    case 'BlockOffset':
      return ['hash', 'height'];
    case 'TransactionOffset':
      return ['hash', 'id'];
    case 'ContractActionOffset':
      return ['blockOffset', 'transactionOffset'];
    default:
      return [];
  }
};

const unwrapTypeName = (typeNode: TypeNode): string => {
  let current = typeNode;
  while (current?.kind === Kind.NON_NULL_TYPE || current?.kind === Kind.LIST_TYPE) {
    current = current.type;
  }
  return current?.name?.value ?? 'Unknown';
};

const isNonNull = (typeNode: TypeNode): boolean => typeNode.kind === Kind.NON_NULL_TYPE;

const buildInputObjectMeta = (schemaDoc: ReturnType<typeof parse>): Map<string, InputObjectMeta> => {
  const map = new Map<string, InputObjectMeta>();
  for (const def of schemaDoc.definitions) {
    if (def.kind !== Kind.INPUT_OBJECT_TYPE_DEFINITION) continue;
    const oneOf = (def.directives ?? []).some((d) => d.name.value === 'oneOf');
    const fields = (def.fields ?? []).map((f) => ({
      name: f.name.value,
      required: isNonNull(f.type),
    }));
    map.set(def.name.value, { oneOf, fields });
  }
  return map;
};

const cartesian = (chunks: string[][]): string[][] => {
  let acc: string[][] = [[]];
  for (const chunk of chunks) {
    const next: string[][] = [];
    for (const prev of acc) for (const item of chunk) next.push([...prev, item].filter(Boolean));
    acc = next;
  }
  return acc;
};

const buildExpandedSchema = (schemaText: string): SchemaFieldVariant[] => {
  const doc = parse(schemaText);
  const inputMeta = buildInputObjectMeta(doc);
  const variants: SchemaFieldVariant[] = [];
  for (const def of doc.definitions) {
    if (def.kind !== Kind.OBJECT_TYPE_DEFINITION) continue;
    if (!['Query', 'Mutation', 'Subscription'].includes(def.name.value)) continue;
    const rootType = def.name.value as RootField['rootType'];
    for (const field of def.fields ?? []) {
      const args = field.arguments ?? [];
      if (args.length === 0) {
        variants.push({ rootType, field: field.name.value, variants: [`${field.name.value}()`] });
        continue;
      }
      const hasRequiredArgs = args.some((arg) => isNonNull(arg.type));
      const argChoices: string[][] = [];
      for (const arg of args) {
        const argName = arg.name.value;
        const typeName = unwrapTypeName(arg.type);
        const required = isNonNull(arg.type);
        const oneOfMeta = inputMeta.get(typeName);
        let choices: string[];
        if (oneOfMeta?.oneOf) {
          choices = oneOfMeta.fields.map((f) => `${argName}=${f.name}`);
        } else {
          const hints = typeToVariantHints(typeName);
          choices = hints.length > 0 ? hints.map((h) => `${argName}=${h}`) : [`${argName}=<value>`];
        }
        if (required) argChoices.push(choices);
        else argChoices.push(['', ...choices]);
      }
      const callVariants = cartesian(argChoices)
        .map((parts) => parts.filter(Boolean))
        .filter((parts) => (hasRequiredArgs ? parts.length > 0 : true))
        .map((parts) => `${field.name.value}(${parts.join(', ')})`);
      variants.push({
        rootType,
        field: field.name.value,
        variants: unique(callVariants),
      });
    }
  }
  return variants.sort(compareFields);
};

const toSchemaExpandedMarkdown = (
  generatedAtUtc: string,
  schemaPath: string,
  schemaHash: string,
  uniqueId: string,
  variants: SchemaFieldVariant[],
): string => {
  const byRoot: Record<RootField['rootType'], SchemaFieldVariant[]> = {
    Query: [],
    Mutation: [],
    Subscription: [],
  };
  for (const v of variants) byRoot[v.rootType].push(v);

  const lines: string[] = [];
  lines.push('# Indexer Schema Expanded');
  lines.push('');
  lines.push(`- generated_at_utc: ${generatedAtUtc}`);
  lines.push(`- schema_path: ${schemaPath}`);
  lines.push(`- schema_sha256: ${schemaHash}`);
  lines.push(`- output_unique_id: ${uniqueId}`);
  lines.push('');
  for (const rootType of ['Query', 'Mutation', 'Subscription'] as const) {
    lines.push(`## ${rootType}`);
    for (const v of byRoot[rootType]) {
      for (const call of v.variants) {
        lines.push(`- ${call}`);
      }
    }
    lines.push('');
  }
  return lines.join('\n');
};

const toHtml = (report: CoverageReport): string => {
  const facetColumns = ['positive', 'negative', 'schemaValidation', 'edgeCase', 'streaming'] as const;
  const facetMark = (facets: string[], facet: string): string => (facets.includes(facet) ? '✓' : '');
  const rows = report.fields
    .map((field) => {
      return `<tr><td>${field.rootType}.${field.field}</td><td>${field.status}</td><td>${field.projects.join(', ') || '-'}</td><td>${facetMark(field.facets, facetColumns[0])}</td><td>${facetMark(field.facets, facetColumns[1])}</td><td>${facetMark(field.facets, facetColumns[2])}</td><td>${facetMark(field.facets, facetColumns[3])}</td><td>${facetMark(field.facets, facetColumns[4])}</td><td>${field.supportingTests.length}</td></tr>`;
    })
    .join('\n');
  const areaRows = Object.entries(report.summary.byArea)
    .map(
      ([area, stats]) =>
        `<tr><td>${area}</td><td>${stats.total}</td><td>${stats.covered}</td><td>${stats.partial}</td><td>${stats.missing}</td><td>${stats.percentCovered.toFixed(2)}</td></tr>`,
    )
    .join('\n');
  const coreStats = report.summary.byArea['indexer-core'] ?? {
    total: 0,
    covered: 0,
    partial: 0,
    missing: 0,
    percentCovered: 0,
  };
  const coreCovered = coreStats.covered;
  const corePartial = coreStats.partial;
  const coreMissing = coreStats.missing;
  const coreTotal = Math.max(1, coreCovered + corePartial + coreMissing);
  const degCovered = (coreCovered / coreTotal) * 360;
  const degPartial = (corePartial / coreTotal) * 360;
  const degMissing = Math.max(0, 360 - degCovered - degPartial);
  const pieBackground = `conic-gradient(#4caf50 0deg ${degCovered}deg, #ffb300 ${degCovered}deg ${
    degCovered + degPartial
  }deg, #e53935 ${degCovered + degPartial}deg ${degCovered + degPartial + degMissing}deg)`;
  const missingAreaSections = Object.entries(report.gapsByArea)
    .map(([area, gaps]) => {
      const rows = gaps.length
        ? gaps
            .map((gap) => `<tr><td>${gap.rootType}.${gap.field}</td><td>${gap.reason}</td></tr>`)
            .join('\n')
        : '<tr><td colspan="2">none</td></tr>';
      return `<h3>${area} (${gaps.length})</h3>
  <table>
    <thead><tr><th>Field</th><th>Reason</th></tr></thead>
    <tbody>
      ${rows}
    </tbody>
  </table>`;
    })
    .join('\n');
  const { totalTests, testsByStatus, runSuccess } = report.metadata.testRunContext;
  const testStatusCells = TEST_STATUSES.map((status) => `<td>${testsByStatus[status]}</td>`).join('');
  const withoutPassedTestRows =
    report.diagnostics.fieldsWithoutPassedTest
      .flatMap(({ rootType, field, tests }) =>
        tests.map(
          ({ testId, status }) =>
            `<tr><td>${rootType}.${field}</td><td>${status}</td><td>${escapeHtml(testId)}</td></tr>`,
        ),
      )
      .join('\n') || '<tr><td colspan="3">none</td></tr>';
  const testsNotRunRows =
    report.diagnostics.testsNotRun
      .map(
        ({ testFile, skipped, todo }) =>
          `<tr><td>${escapeHtml(testFile)}</td><td>${skipped}</td><td>${todo}</td></tr>`,
      )
      .join('\n') || '<tr><td colspan="3">none</td></tr>';
  return `<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>API Coverage Report</title>
  <style>
    body { font-family: Arial, sans-serif; margin: 20px; }
    .meta { margin-bottom: 16px; color: #333; }
    .cards { display:flex; gap:12px; margin: 12px 0 20px 0; }
    .card { border:1px solid #ddd; border-radius:8px; padding:12px; min-width:140px; }
    table { border-collapse: collapse; width: 100%; font-size: 13px; }
    th, td { border:1px solid #ddd; padding:6px 8px; text-align:left; }
    th { background:#f7f7f7; }
  </style>
</head>
<body>
  <h1>API Feature Coverage</h1>
  <div class="meta">
    <div>Generated: ${report.metadata.generatedAtUtc}</div>
    <div>Branch: ${report.metadata.branch}</div>
    <div>Commit: ${report.metadata.commitSha}</div>
    <div>Output ID: ${report.metadata.output.uniqueId}</div>
  </div>
  <div class="cards">
    <div class="card"><strong>Total</strong><div>${report.summary.totalFields}</div></div>
    <div class="card"><strong>Covered</strong><div>${report.summary.coveredFields}</div></div>
    <div class="card"><strong>Partial</strong><div>${report.summary.partialFields}</div></div>
    <div class="card"><strong>Missing</strong><div>${report.summary.missingFields}</div></div>
    <div class="card"><strong>Covered %</strong><div>${report.summary.percentCovered.toFixed(2)}</div></div>
  </div>
  <h2>Test Results</h2>
  <table>
    <thead><tr><th>Total</th>${TEST_STATUSES.map((status) => `<th>${status}</th>`).join('')}<th>Run succeeded</th></tr></thead>
    <tbody>
      <tr><td>${totalTests}</td>${testStatusCells}<td>${runSuccess ? 'yes' : 'no'}</td></tr>
    </tbody>
  </table>
  <h2>Area Coverage</h2>
  <table>
    <thead><tr><th>Area</th><th>Total</th><th>Covered</th><th>Partial</th><th>Missing</th><th>Covered %</th></tr></thead>
    <tbody>
      ${areaRows}
    </tbody>
  </table>
  <h2>Indexer-Core Pie Chart</h2>
  <div style="display:flex; gap:16px; align-items:center; margin-bottom:20px;">
    <div style="width:180px; height:180px; border-radius:50%; background:${pieBackground}; border:1px solid #ddd;"></div>
    <div>
      <div><strong>indexer-core coverage:</strong> ${coreStats.percentCovered.toFixed(2)}%</div>
      <div>Covered: ${coreCovered}</div>
      <div>Partial: ${corePartial}</div>
      <div>Missing: ${coreMissing}</div>
      <div>Total: ${coreStats.total}</div>
      <div style="margin-top:8px;">
        <span style="display:inline-block;width:10px;height:10px;background:#4caf50;margin-right:6px;"></span>Covered
        <span style="display:inline-block;width:10px;height:10px;background:#ffb300;margin:0 6px 0 12px;"></span>Partial
        <span style="display:inline-block;width:10px;height:10px;background:#e53935;margin:0 6px 0 12px;"></span>Missing
      </div>
    </div>
  </div>
  <h2>Field Coverage</h2>
  <table>
    <thead><tr><th>Field</th><th>Status</th><th>Projects</th><th>positive</th><th>negative</th><th>schemaValidation</th><th>edgeCase</th><th>streaming</th><th>Tests</th></tr></thead>
    <tbody>
      ${rows}
    </tbody>
  </table>
  <h2>Missing by Area</h2>
  ${missingAreaSections}
  <h2>Skipped and Todo Tests Without a Recording</h2>
  <p>${TESTS_NOT_RUN_NOTE}</p>
  <table>
    <thead><tr><th>Test file</th><th>skipped</th><th>todo</th></tr></thead>
    <tbody>
      ${testsNotRunRows}
    </tbody>
  </table>
  <h2>Fields Queried Only by Tests That Did Not Pass</h2>
  <table>
    <thead><tr><th>Field</th><th>Test status</th><th>Test</th></tr></thead>
    <tbody>
      ${withoutPassedTestRows}
    </tbody>
  </table>
</body>
</html>`;
};

const shortSha = (sha: string, n: number): string => (sha === 'unknown' ? 'unknown' : sha.slice(0, n));

export const generateCoverageReport = async (options: GenerateOptions): Promise<GenerateResult> => {
  const schemaFields = await readSchemaRootFields(options.schemaPath);
  const operationUsage = await readOperationFieldUsage(options.repoRoot, options.operationDirPath);
  const vitest = await readJson<VitestJsonResult>(options.testResultsPath);
  const facetConfig = await readJson<FacetKeywordConfig>(options.facetKeywordsPath);
  const fieldAreas = await readJson<Record<string, string[]>>(options.fieldAreasPath);
  const schemaText = await readText(options.schemaPath);
  const branch = getBranchName(options.repoRoot);
  const commitSha = getCommitSha(options.repoRoot);
  const schemaHash = sha256(schemaText);
  const uniqueId = `${shortSha(schemaHash, 12)}-${shortSha(commitSha, 8)}-${toUtcCompact(new Date())}`;
  const outputDir = path.join(options.outputDir, uniqueId);
  const outputDirRel = toRelativeFromRepo(options.repoRoot, outputDir);

  const knownFieldsMap = new Map<string, RootField>();
  for (const f of schemaFields) knownFieldsMap.set(fieldKey(f), f);
  const operationCandidateFields = unique(
    operationUsage
      .filter((u) => knownFieldsMap.has(fieldKey(u)))
      .map((u) => fieldKey(u)),
  ).map((key) => knownFieldsMap.get(key)!);
  const operationFieldKeys = new Set(operationCandidateFields.map((f) => fieldKey(f)));

  const tests: TestEvidence[] = [];
  const testsByStatus = Object.fromEntries(
    TEST_STATUSES.map((status) => [status, 0]),
  ) as Record<TestStatus, number>;
  const fieldTests = new Map<string, TestEvidence[]>();
  const unknownFields = new Map<string, RootField & { testIds: string[] }>();
  const unparsableOperations: CoverageReport['diagnostics']['unparsableOperations'] = [];
  const testsNotRun = new Map<string, { testFile: string; skipped: number; todo: number }>();
  let recordedOperationCount = 0;
  for (const suite of vitest.testResults) {
    const relativeSuite = toRelativeFromRepo(options.repoRoot, suite.name);
    const project = inferProjectFromTestFile(relativeSuite);
    for (const assertion of suite.assertionResults) {
      const labels = parseLabelsFromMeta(assertion.meta);
      const facets = classifyFacets(
        `${assertion.fullName} ${assertion.title} ${(assertion.ancestorTitles ?? []).join(' ')}`,
        labels,
        facetConfig,
      );
      const testId = `${relativeSuite}#${assertion.fullName}`;
      const test: TestEvidence = {
        testId,
        testFile: relativeSuite,
        fullName: assertion.fullName,
        status: toTestStatus(assertion.status),
        project,
        facets,
        externalId: parseExternalId(assertion.meta),
      };
      tests.push(test);
      testsByStatus[test.status] += 1;

      const evidence = readRecordedEvidence(assertion.meta);
      recordedOperationCount += evidence.operationCount;
      if (evidence.operationCount === 0 && (test.status === 'skipped' || test.status === 'todo')) {
        const notRun = testsNotRun.get(relativeSuite) ?? { testFile: relativeSuite, skipped: 0, todo: 0 };
        notRun[test.status] += 1;
        testsNotRun.set(relativeSuite, notRun);
      }
      if (evidence.unparsableCount > 0) {
        unparsableOperations.push({ testId, count: evidence.unparsableCount });
      }
      for (const field of evidence.rootFields) {
        const key = fieldKey(field);
        if (knownFieldsMap.has(key)) {
          fieldTests.set(key, [...(fieldTests.get(key) ?? []), test]);
        } else {
          const unknown = unknownFields.get(key) ?? { ...field, testIds: [] };
          unknown.testIds.push(testId);
          unknownFields.set(key, unknown);
        }
      }
    }
  }

  // Without this, results from a run that recorded nothing would read as 0% coverage.
  if (recordedOperationCount === 0) {
    const failedHookHint =
      !vitest.success || testsByStatus.passed === 0
        ? ' The run did not succeed or no test passed, so also look for a failed hook, such as a ' +
          'beforeAll: the tests it stops record nothing.'
        : '';
    throw new Error(
      `No recorded GraphQL operation in ${options.testResultsPath}. The coverage report is built ` +
        'from the operations that tests record while they run: run the smoke, integration or e2e ' +
        'project with setup/record-graphql-operations.ts in its setupFiles, then generate again.' +
        failedHookHint,
    );
  }

  for (const queriedBy of fieldTests.values()) {
    queriedBy.sort((a, b) => a.testId.localeCompare(b.testId));
  }

  const fields: FieldCoverage[] = schemaFields
    .map((rootField) => {
      const key = fieldKey(rootField);
      const supportingTests = (fieldTests.get(key) ?? []).filter((test) => test.status === 'passed');
      const facets = unique(supportingTests.flatMap((t) => t.facets));
      const projects = unique(supportingTests.map((t) => t.project));
      const status = toCoverageStatus(supportingTests.length, facets, rootField.rootType);
      return { ...rootField, status, projects, facets, supportingTests };
    })
    .sort(compareFields);

  const byRootType = {
    Query: { total: 0, covered: 0, partial: 0, missing: 0, percentCovered: 0 },
    Mutation: { total: 0, covered: 0, partial: 0, missing: 0, percentCovered: 0 },
    Subscription: { total: 0, covered: 0, partial: 0, missing: 0, percentCovered: 0 },
  } as CoverageReport['summary']['byRootType'];

  for (const field of fields) {
    const stats = byRootType[field.rootType];
    stats.total += 1;
    if (field.status === 'covered') stats.covered += 1;
    else if (field.status === 'partial') stats.partial += 1;
    else stats.missing += 1;
  }
  for (const rootType of ['Query', 'Mutation', 'Subscription'] as const) {
    const stats = byRootType[rootType];
    stats.percentCovered = stats.total === 0 ? 0 : (stats.covered / stats.total) * 100;
  }

  const summary = {
    totalFields: fields.length,
    coveredFields: fields.filter((f) => f.status === 'covered').length,
    partialFields: fields.filter((f) => f.status === 'partial').length,
    missingFields: fields.filter((f) => f.status === 'missing').length,
    percentCovered:
      fields.length === 0 ? 0 : (fields.filter((f) => f.status === 'covered').length / fields.length) * 100,
    byRootType,
    byArea: {} as CoverageReport['summary']['byArea'],
  };

  const areaByField = new Map<string, string>();
  for (const [areaName, fieldKeys] of Object.entries(fieldAreas)) {
    for (const key of fieldKeys) areaByField.set(key, areaName);
  }
  const allAreas = unique(['indexer-core', 'unclassified', ...Object.keys(fieldAreas)]);
  const byArea: CoverageReport['summary']['byArea'] = {};
  for (const area of allAreas) byArea[area] = { total: 0, covered: 0, partial: 0, missing: 0, percentCovered: 0 };
  const resolveArea = (field: RootField): string => {
    const key = fieldKey(field);
    const explicitArea = areaByField.get(key);
    if (explicitArea) return explicitArea;
    // Keep non-query APIs under indexer-core by default; query fields require explicit classification.
    if (field.rootType !== 'Query') return 'indexer-core';
    return 'unclassified';
  };
  for (const field of fields) {
    const area = resolveArea(field);
    const stats = byArea[area];
    stats.total += 1;
    if (field.status === 'covered') stats.covered += 1;
    else if (field.status === 'partial') stats.partial += 1;
    else stats.missing += 1;
  }
  for (const area of Object.keys(byArea)) {
    const stats = byArea[area];
    stats.percentCovered = stats.total === 0 ? 0 : (stats.covered / stats.total) * 100;
  }
  summary.byArea = byArea;
  const expandedSchema = buildExpandedSchema(schemaText);
  const gaps = fields
    .filter((f) => f.status === 'missing')
    .map((f) => ({
      rootType: f.rootType,
      field: f.field,
      reason: fieldTests.has(fieldKey(f))
        ? 'only tests that did not pass queried it'
        : 'no test that ran queried it',
    }));
  const fieldsWithoutPassedTest = gaps
    .map(({ rootType, field }) => ({
      rootType,
      field,
      tests: (fieldTests.get(fieldKey({ rootType, field })) ?? []).map(({ testId, status }) => ({
        testId,
        status,
      })),
    }))
    .filter(({ tests }) => tests.length > 0);
  const gapsByArea: CoverageReport['gapsByArea'] = {};
  for (const area of Object.keys(byArea)) gapsByArea[area] = [];
  for (const gap of gaps) {
    const area = resolveArea(gap);
    gapsByArea[area].push(gap);
  }

  const report: CoverageReport = {
    metadata: {
      generatedAtUtc: new Date().toISOString(),
      branch,
      commitSha,
      schemaFingerprint: {
        path: toRelativeFromRepo(options.repoRoot, options.schemaPath),
        sha256: schemaHash,
      },
      testRunContext: {
        sourceResultsPath: toRelativeFromRepo(options.repoRoot, options.testResultsPath),
        targetEnv: options.targetEnv,
        indexerApiVersion: options.indexerApiVersion,
        totalSuites: vitest.numTotalTestSuites,
        totalTests: vitest.numTotalTests,
        testsByStatus,
        detectedProjects: unique(tests.map((t) => t.project)).sort(),
        runSuccess: vitest.success,
      },
      output: {
        uniqueId,
        outputDir: outputDirRel,
      },
    },
    summary,
    fields,
    gaps,
    gapsByArea,
    diagnostics: {
      orphanOperationFields: operationCandidateFields
        .filter((f) => !fieldTests.has(fieldKey(f)))
        .sort(compareFields),
      fieldsWithoutPassedTest,
      testsNotRun: Array.from(testsNotRun.values()).sort((a, b) =>
        a.testFile.localeCompare(b.testFile),
      ),
      testedUnknownSchemaFields: Array.from(unknownFields.values()).sort(compareFields),
      unparsableOperations,
      schemaFieldsWithoutHelper: schemaFields
        .filter((f) => !operationFieldKeys.has(fieldKey(f)))
        .sort(compareFields),
    },
  };

  await writeJson(path.join(outputDir, 'coverage.json'), report);
  await writeText(path.join(outputDir, 'coverage.md'), toMarkdown(report));
  await writeText(
    path.join(outputDir, 'indexer-schema.md'),
    toSchemaMarkdown(
      toRelativeFromRepo(options.repoRoot, options.schemaPath),
      schemaHash,
      schemaFields,
      report.metadata.generatedAtUtc,
      uniqueId,
    ),
  );
  await writeText(
    path.join(outputDir, 'indexer-schema-expanded.md'),
    toSchemaExpandedMarkdown(
      report.metadata.generatedAtUtc,
      toRelativeFromRepo(options.repoRoot, options.schemaPath),
      schemaHash,
      uniqueId,
      expandedSchema,
    ),
  );
  await writeText(path.join(outputDir, 'report.html'), toHtml(report));
  await writeJson(path.join(options.outputDir, 'latest-run.json'), {
    uniqueId,
    outputDir: outputDirRel,
    generatedAtUtc: report.metadata.generatedAtUtc,
  });
  return { report, outputDir, uniqueId };
};
