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

import {
  getNamedType,
  isAbstractType,
  isCompositeType,
  isInputObjectType,
  isInterfaceType,
  isObjectType,
  Kind,
} from 'graphql';
import type {
  FieldNode,
  FragmentDefinitionNode,
  GraphQLCompositeType,
  GraphQLField,
  GraphQLInputType,
  GraphQLInterfaceType,
  GraphQLNamedType,
  GraphQLObjectType,
  GraphQLSchema,
  InlineFragmentNode,
  SelectionSetNode,
  ValueNode,
} from 'graphql';
import { collectFragments, ROOT_TYPES } from '../../utils/indexer/recorded-operation.ts';
import type { VariableShape } from '../../utils/indexer/recorded-operation.ts';
import type { ParsedOperation } from './recorded-evidence.ts';
import type { CoverageReport, DetailGroup, DetailStats, RootField } from './types.ts';
import { fieldKey, isPlainObject, toPercent } from './utils.ts';

/** The names of the items of each group: arguments per root field, or fields per type. */
type ItemsByGroup = Map<string, Set<string>>;

type TypeWithFields = GraphQLObjectType | GraphQLInterfaceType;

const addItem = (groups: ItemsByGroup, group: string, item: string): void => {
  const items = groups.get(group) ?? new Set();
  groups.set(group, items.add(item));
};

const hasFields = (type: GraphQLNamedType): type is TypeWithFields =>
  isObjectType(type) || isInterfaceType(type);

/** The type a field is counted on: the interface it is inherited from, or its own type. */
const ownerOf = (type: TypeWithFields, field: string): TypeWithFields =>
  type.getInterfaces().find((parent) => field in parent.getFields()) ?? type;

const listArguments = (schema: GraphQLSchema, rootFields: RootField[]): ItemsByGroup => {
  const groups: ItemsByGroup = new Map();
  for (const rootField of rootFields) {
    // An input type inside itself is listed but not expanded again, so recursion ends.
    const expand = (path: string, type: GraphQLInputType, enclosing: GraphQLNamedType[]): void => {
      addItem(groups, fieldKey(rootField), path);
      const named = getNamedType(type);
      if (!isInputObjectType(named) || enclosing.includes(named)) return;
      for (const member of Object.values(named.getFields())) {
        expand(`${path}.${member.name}`, member.type, [...enclosing, named]);
      }
    };
    const rootType = schema.getType(rootField.rootType);
    if (!isObjectType(rootType)) continue;
    for (const arg of rootType.getFields()[rootField.field].args) expand(arg.name, arg.type, []);
  }
  return groups;
};

const listNestedFields = (schema: GraphQLSchema, rootFields: RootField[]): ItemsByGroup => {
  const groups: ItemsByGroup = new Map();
  const reached = new Set<GraphQLNamedType>();
  const reach = (type: GraphQLNamedType): void => {
    if (reached.has(type)) return;
    reached.add(type);
    if (isAbstractType(type)) schema.getPossibleTypes(type).forEach(reach);
    if (!hasFields(type)) return;
    for (const field of Object.values(type.getFields())) {
      addItem(groups, ownerOf(type, field.name).name, field.name);
      reach(getNamedType(field.type));
    }
  };
  for (const { rootType, field } of rootFields) {
    const type = schema.getType(rootType);
    if (isObjectType(type)) reach(getNamedType(type.getFields()[field].type));
  }
  return groups;
};

const toGroups = (all: ItemsByGroup, seen: ItemsByGroup): DetailGroup[] =>
  [...all]
    .map(([name, items]) => {
      const sorted = [...items].sort((a, b) => a.localeCompare(b));
      const coveredItems = sorted.filter((item) => seen.get(name)?.has(item));
      const uncoveredItems = sorted.filter((item) => !seen.get(name)?.has(item));
      return {
        name,
        total: items.size,
        covered: coveredItems.length,
        uncovered: uncoveredItems.length,
        percentCovered: toPercent(coveredItems.length, items.size),
        coveredItems,
        uncoveredItems,
      };
    })
    .sort((a, b) => a.name.localeCompare(b.name));

const toTotals = (groups: DetailGroup[]): DetailStats => {
  const total = groups.reduce((sum, group) => sum + group.total, 0);
  const covered = groups.reduce((sum, group) => sum + group.covered, 0);
  return { total, covered, uncovered: total - covered, percentCovered: toPercent(covered, total) };
};

export interface DetailCoverage {
  arguments: DetailGroup[];
  nestedFields: DetailGroup[];
  totals: { arguments: DetailStats; nestedFields: DetailStats };
  unknownItems: CoverageReport['diagnostics']['testedUnknownArgumentsAndFields'];
}

/**
 * Collects which root-field arguments and nested output fields the recorded operations use.
 * It looks names up in the schema and does not validate: blanked literals would never validate.
 */
export class DetailCoverageCollector {
  private readonly suppliedArguments: ItemsByGroup = new Map();
  private readonly selectedFields: ItemsByGroup = new Map();
  private readonly unknownItems: ItemsByGroup = new Map();

  constructor(
    private readonly schema: GraphQLSchema,
    private readonly rootFields: RootField[],
  ) {}

  /** Adds one operation. A test that did not pass adds only what the schema does not know. */
  add(operation: ParsedOperation, test: { testId: string; passed: boolean }): void {
    new OperationWalk(this.schema, operation, {
      argument: (rootField, path) => {
        if (test.passed) addItem(this.suppliedArguments, rootField, path);
      },
      nestedField: (type, field) => {
        if (test.passed) addItem(this.selectedFields, ownerOf(type, field).name, field);
      },
      unknown: (name) => addItem(this.unknownItems, name, test.testId),
    }).run();
  }

  result(): DetailCoverage {
    const args = toGroups(listArguments(this.schema, this.rootFields), this.suppliedArguments);
    const nestedFields = toGroups(
      listNestedFields(this.schema, this.rootFields),
      this.selectedFields,
    );
    return {
      arguments: args,
      nestedFields,
      totals: { arguments: toTotals(args), nestedFields: toTotals(nestedFields) },
      unknownItems: [...this.unknownItems]
        .map(([name, testIds]) => ({ name, testIds: [...testIds] }))
        .sort((a, b) => a.name.localeCompare(b.name)),
    };
  }
}

interface Findings {
  /** An argument, or a member of its input object, that was supplied. */
  argument(rootField: string, path: string): void;
  /** A field selected below a root field that received data. */
  nestedField(type: TypeWithFields, field: string): void;
  /** A name that the schema does not know. */
  unknown(name: string): void;
}

/** An argument, or a member of the input object it holds. */
interface ArgumentTarget {
  rootField: string;
  /** Such as `offset` or `offset.hash`. */
  path: string;
  type: GraphQLInputType;
}

type Defaults = ReadonlyMap<string, ValueNode | undefined>;

class OperationWalk {
  private readonly fragments: ReadonlyMap<string, FragmentDefinitionNode>;

  constructor(
    private readonly schema: GraphQLSchema,
    private readonly operation: ParsedOperation,
    private readonly findings: Findings,
  ) {
    this.fragments = collectFragments(operation.document);
  }

  run(): void {
    for (const definition of this.operation.document.definitions) {
      if (definition.kind !== Kind.OPERATION_DEFINITION) continue;
      const rootType = ROOT_TYPES[definition.operation];
      const type = this.schema.getType(rootType);
      if (!isObjectType(type)) continue;
      const defaults: Defaults = new Map(
        definition.variableDefinitions?.map((v) => [v.variable.name.value, v.defaultValue]),
      );
      this.eachField(type, definition.selectionSet, new Set(), (_, node) => {
        const field = type.getFields()[node.name.value];
        // The testedUnknownSchemaFields diagnostic already lists an unknown root field.
        if (field) this.walkRootField({ rootType, field: field.name }, field, node, defaults);
      });
    }
  }

  private walkRootField(
    rootField: RootField,
    { args, type }: GraphQLField<unknown, unknown>,
    node: FieldNode,
    defaults: Defaults,
  ): void {
    const key = fieldKey(rootField);
    for (const { name, value } of node.arguments ?? []) {
      const arg = args.find((candidate) => candidate.name === name.value);
      if (arg) this.walkValue({ rootField: key, path: arg.name, type: arg.type }, value, defaults);
      else this.findings.unknown(`${key}(${name.value})`);
    }
    const hasData = this.operation.outcomes[rootField.field]?.includes('data') ?? false;
    this.walkNested(getNamedType(type), node, hasData, new Set());
  }

  private walkNested(
    type: GraphQLNamedType,
    { selectionSet }: FieldNode,
    hasData: boolean,
    expanded: Set<string>,
  ): void {
    if (!selectionSet || !isCompositeType(type)) return;
    this.eachField(type, selectionSet, expanded, (parent, node) => {
      const name = node.name.value;
      const field = hasFields(parent) ? parent.getFields()[name] : undefined;
      if (!field || !hasFields(parent)) {
        this.findings.unknown(`${parent.name}.${name}`);
        return;
      }
      if (hasData) this.findings.nestedField(parent, name);
      for (const { name: argName } of node.arguments ?? []) {
        if (!field.args.some((arg) => arg.name === argName.value)) {
          this.findings.unknown(`${parent.name}.${name}(${argName.value})`);
        }
      }
      this.walkNested(getNamedType(field.type), node, hasData, expanded);
    });
  }

  /**
   * Visits the fields of a selection set, through its fragments, with the type each is on.
   *
   * @param expanded the named fragments already visited below the same root field. Each has its own
   *   type, so a second visit would find the same names, and could repeat without end.
   */
  private eachField(
    type: GraphQLCompositeType,
    set: SelectionSetNode,
    expanded: Set<string>,
    visit: (parent: GraphQLCompositeType, node: FieldNode) => void,
  ): void {
    for (const selection of set.selections) {
      if (selection.kind === Kind.FIELD) {
        if (!selection.name.value.startsWith('__')) visit(type, selection);
        continue;
      }
      let fragment: InlineFragmentNode | FragmentDefinitionNode = selection as InlineFragmentNode;
      if (selection.kind === Kind.FRAGMENT_SPREAD) {
        const name = selection.name.value;
        const definition = this.fragments.get(name);
        if (!definition || expanded.has(name)) continue;
        expanded.add(name);
        fragment = definition;
      }
      const condition = fragment.typeCondition?.name.value;
      const narrowed = condition === undefined ? type : this.schema.getType(condition);
      if (isCompositeType(narrowed)) {
        this.eachField(narrowed, fragment.selectionSet, expanded, visit);
      } else {
        this.findings.unknown(`... on ${condition}`);
      }
    }
  }

  /** Reports an argument value written in the document, down to the variables inside it. */
  private walkValue(target: ArgumentTarget, value: ValueNode, defaults: Defaults): void {
    if (value.kind === Kind.VARIABLE) {
      const name = value.name.value;
      const { variables } = this.operation;
      const defaultValue = defaults.get(name);
      if (Object.hasOwn(variables, name)) this.walkShape(target, variables[name]);
      else if (defaultValue) this.walkValue(target, defaultValue, defaults);
      return;
    }
    this.findings.argument(target.rootField, target.path);
    if (value.kind === Kind.LIST) {
      for (const item of value.values) this.walkValue(target, item, defaults);
    } else if (value.kind === Kind.OBJECT) {
      for (const { name, value: memberValue } of value.fields) {
        const member = this.memberOf(target, name.value);
        if (member) this.walkValue(member, memberValue, defaults);
      }
    }
  }

  /** Reports an argument value supplied through a variable, of which only the keys are known. */
  private walkShape(target: ArgumentTarget, shape: VariableShape): void {
    this.findings.argument(target.rootField, target.path);
    // Anything but an object of keys, null included, says no more than that a value was supplied.
    if (!isPlainObject(shape)) return;
    for (const [key, memberShape] of Object.entries(shape)) {
      const member = this.memberOf(target, key);
      if (member) this.walkShape(member, memberShape);
    }
  }

  private memberOf(target: ArgumentTarget, name: string): ArgumentTarget | undefined {
    const path = `${target.path}.${name}`;
    const named = getNamedType(target.type);
    const field = isInputObjectType(named) ? named.getFields()[name] : undefined;
    if (field) return { ...target, path, type: field.type };
    this.findings.unknown(`${target.rootField}(${path})`);
    return undefined;
  }
}
