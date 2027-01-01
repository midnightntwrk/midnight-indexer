import path from 'path';
import { parse, Kind } from 'graphql';
import type { TypeNode } from 'graphql';
import type { OperationFieldUsage, RootField, RootType } from './types.ts';
import { collectRootFields } from '../../utils/indexer/recorded-operation.ts';
import { listFiles, readText } from './io.ts';
import { toRelativeFromRepo } from './utils.ts';

const OP_RE = /export const\s+([A-Za-z0-9_]+)\s*=\s*`([\s\S]*?)`;/gm;
const INTERPOLATION_RE = /\$\{[^}]+\}/g;

/** A root field of the schema, with whether it returns the `Unit` scalar. */
export interface SchemaRootField extends RootField {
  returnsUnit: boolean;
}

const isUnit = (type: TypeNode): boolean =>
  type.kind === Kind.NON_NULL_TYPE
    ? isUnit(type.type)
    : type.kind === Kind.NAMED_TYPE && type.name.value === 'Unit';

export const readSchemaRootFields = async (schemaPath: string): Promise<SchemaRootField[]> => {
  const schemaText = await readText(schemaPath);
  const document = parse(schemaText);
  const fields: SchemaRootField[] = [];
  for (const definition of document.definitions) {
    if (definition.kind !== Kind.OBJECT_TYPE_DEFINITION) continue;
    const typeName = definition.name.value as RootType | string;
    if (!['Query', 'Mutation', 'Subscription'].includes(typeName)) continue;
    for (const field of definition.fields ?? []) {
      fields.push({
        rootType: typeName as RootType,
        field: field.name.value,
        returnsUnit: isUnit(field.type),
      });
    }
  }
  return fields;
};

export const readOperationFieldUsage = async (
  repoRoot: string,
  operationDirPath: string,
): Promise<OperationFieldUsage[]> => {
  const allFiles = (await listFiles(operationDirPath)).filter((f) => f.endsWith('.ts'));
  const usages: OperationFieldUsage[] = [];

  for (const filePath of allFiles) {
    const source = await readText(filePath);
    const rel = toRelativeFromRepo(repoRoot, filePath);
    const matches = source.matchAll(OP_RE);
    for (const match of matches) {
      const exportName = match[1];
      const templateText = match[2].replace(INTERPOLATION_RE, ' ');
      let doc;
      try {
        doc = parse(templateText);
      } catch {
        continue;
      }
      for (const { rootType, field } of collectRootFields(doc)) {
        usages.push({ rootType, field, sourceFile: rel, exportName });
      }
    }
  }

  return usages;
};

export const inferProjectFromTestFile = (testFile: string): string => {
  const normalized = testFile.replaceAll(path.sep, '/');
  const marker = '/tests/';
  const idx = normalized.lastIndexOf(marker);
  if (idx === -1) return 'unknown';
  const remainder = normalized.slice(idx + marker.length);
  const project = remainder.split('/')[0];
  return project || 'unknown';
};
