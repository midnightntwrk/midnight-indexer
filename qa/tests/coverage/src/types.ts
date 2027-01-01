import type { RootFieldOutcome, RootType } from '../../utils/indexer/recorded-operation.ts';

export type { RootFieldOutcome, RootType };
export type CoverageStatus = 'covered' | 'partial' | 'missing';

/** What tests showed about a root field, in the column order of the reports. */
export const FACETS = [
  'positive',
  'negative',
  'empty',
  'streaming',
  'schemaValidation',
  'edgeCase',
] as const;
export type Facet = (typeof FACETS)[number];

/** `unknown` is defined in CONTRACTS.md, under `testsByStatus`. */
export const TEST_STATUSES = ['passed', 'failed', 'skipped', 'todo', 'unknown'] as const;
export type TestStatus = (typeof TEST_STATUSES)[number];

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
  status: TestStatus;
  project: string;
  externalId?: string;
}

/** What one test showed about one root field. */
export interface FieldSupport extends TestEvidence {
  outcomes: RootFieldOutcome[];
  facets: Facet[];
}

export interface FieldCoverage {
  rootType: RootType;
  field: string;
  status: CoverageStatus;
  projects: string[];
  facets: Facet[];
  supportingTests: FieldSupport[];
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
    testsByStatus: Record<TestStatus, number>;
    detectedProjects: string[];
    runSuccess: boolean;
  };
  output: {
    uniqueId: string;
    outputDir: string;
  };
}

/** How many fields of a group have each status. */
export interface FieldStats {
  total: number;
  covered: number;
  partial: number;
  missing: number;
  /** Fields that a passed test queried: covered and partial together. */
  exercised: number;
  percentCovered: number;
  percentExercised: number;
}

/** How many arguments or nested fields of a group are covered. */
export interface DetailStats {
  total: number;
  covered: number;
  uncovered: number;
  percentCovered: number;
}

/** The arguments of one root field, or the fields of one output type. */
export interface DetailGroup extends DetailStats {
  /** `Query.block` for arguments, `Block` for nested fields. */
  name: string;
  /** Argument paths such as `offset.hash`, or field names. */
  coveredItems: string[];
  uncoveredItems: string[];
}

export interface CoverageReport {
  metadata: CoverageMetadata;
  summary: {
    totalFields: number;
    coveredFields: number;
    partialFields: number;
    missingFields: number;
    exercisedFields: number;
    percentCovered: number;
    percentExercised: number;
    byRootType: Record<RootType, FieldStats>;
    byArea: Record<string, FieldStats>;
    arguments: DetailStats;
    nestedFields: DetailStats;
  };
  fields: FieldCoverage[];
  gaps: Array<RootField & { reason: string }>;
  partials: Array<RootField & { reason: string }>;
  gapsByArea: Record<string, Array<RootField & { reason: string }>>;
  arguments: DetailGroup[];
  nestedFields: DetailGroup[];
  diagnostics: {
    orphanOperationFields: RootField[];
    fieldsWithTestsNotPassed: Array<
      RootField & {
        fieldStatus: CoverageStatus;
        tests: Array<{ testId: string; status: TestStatus }>;
      }
    >;
    testsNotRun: Array<{ testFile: string; skipped: number; todo: number }>;
    testedUnknownSchemaFields: Array<RootField & { testIds: string[] }>;
    testedUnknownArgumentsAndFields: Array<{ name: string; testIds: string[] }>;
    unparsableOperations: Array<{ testId: string; count: number }>;
    schemaFieldsWithoutHelper: RootField[];
  };
}

export interface CriticalFieldRule extends RootField {
  requiredFacets: Facet[];
  minimumProjects: number;
  /** Target envs that cannot provide the evidence. The check reports each one with its reason. */
  exceptions?: Array<{ targetEnv: string; reason: string }>;
}

/** What a check found: a failure fails it, a notice does not. */
export interface CheckFindings {
  failures: string[];
  notices: string[];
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
