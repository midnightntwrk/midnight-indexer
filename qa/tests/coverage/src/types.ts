import type { RootType } from '../../utils/indexer/recorded-operation.ts';

export type { RootType };
export type CoverageStatus = 'covered' | 'partial' | 'missing';
export type Facet = 'positive' | 'negative' | 'schemaValidation' | 'edgeCase' | 'streaming';

export interface RootField {
  rootType: RootType;
  field: string;
}

export interface OperationFieldUsage extends RootField {
  sourceFile: string;
  exportName: string;
}

export interface TestEvidence {
  testId: string;
  testFile: string;
  fullName: string;
  status: 'passed' | 'failed' | 'skipped' | 'todo' | 'unknown';
  project: string;
  facets: Facet[];
  externalId?: string;
}

export interface FieldCoverage {
  rootType: RootType;
  field: string;
  status: CoverageStatus;
  projects: string[];
  facets: Facet[];
  supportingTests: TestEvidence[];
}

export interface CoverageMetadata {
  generatedAtUtc: string;
  branch: string;
  commitSha: string;
  schemaFingerprint: {
    path: string;
    sha256: string;
  };
  testRunContext: {
    sourceResultsPath: string;
    targetEnv?: string;
    indexerApiVersion?: string;
    totalSuites: number;
    totalTests: number;
    detectedProjects: string[];
    runSuccess: boolean;
  };
  output: {
    uniqueId: string;
    outputDir: string;
  };
}

export interface CoverageReport {
  metadata: CoverageMetadata;
  summary: {
    totalFields: number;
    coveredFields: number;
    partialFields: number;
    missingFields: number;
    percentCovered: number;
    byRootType: Record<
      RootType,
      {
        total: number;
        covered: number;
        partial: number;
        missing: number;
        percentCovered: number;
      }
    >;
    byArea: Record<
      string,
      {
        total: number;
        covered: number;
        partial: number;
        missing: number;
        percentCovered: number;
      }
    >;
  };
  fields: FieldCoverage[];
  gaps: Array<RootField & { reason: string }>;
  gapsByArea: Record<string, Array<RootField & { reason: string }>>;
  diagnostics: {
    orphanOperationFields: RootField[];
    testedUnknownSchemaFields: Array<RootField & { testIds: string[] }>;
    unparsableOperations: Array<{ testId: string; count: number }>;
    schemaFieldsWithoutHelper: RootField[];
  };
}

export interface CriticalFieldRule extends RootField {
  requiredFacets: Facet[];
  minimumProjects: number;
}

export interface VitestAssertionResult {
  fullName: string;
  title: string;
  status: string;
  ancestorTitles?: string[];
  meta?: Record<string, unknown>;
}

export interface VitestSuiteResult {
  name: string;
  assertionResults: VitestAssertionResult[];
}

export interface VitestJsonResult {
  numTotalTestSuites: number;
  numTotalTests: number;
  success: boolean;
  testResults: VitestSuiteResult[];
}
