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

import { Kind } from 'graphql';
import type { DocumentNode, FragmentDefinitionNode, SelectionSetNode } from 'graphql';

export type RootType = 'Query' | 'Mutation' | 'Subscription';

/**
 * What came back for a root field: a value, `null` or an empty list, a GraphQL
 * error, or nothing at all.
 */
export type RootFieldOutcome = 'data' | 'empty' | 'error' | 'none';

/**
 * The keys of a supplied variable, without its values. `true` stands for a
 * scalar, null, or a list of scalars; a list of objects merges their keys.
 */
export type VariableShape = true | { [key: string]: VariableShape };

/** One GraphQL operation a test sent, as stored in `task.meta.graphqlOperations`. */
export interface RecordedOperation {
  transport: 'http' | 'ws';
  /** Operation text with every literal value blanked, or {@link UNPARSABLE_DOCUMENT}. */
  document: string;
  /** The supplied variables, by name. Absent when there were none. */
  variables?: { [name: string]: VariableShape };
  /** `setup` when sent before the test, by a `beforeAll` of one of its suites. */
  phase: 'test' | 'setup';
  /**
   * The distinct outcomes of each root field, by schema name rather than alias.
   * There can be several: a subscription may deliver data and then fail.
   */
  outcomes: { [field: string]: RootFieldOutcome[] };
}

/**
 * Stands for a text that is not valid GraphQL. The text itself is not kept,
 * because its literals cannot be located and so cannot be blanked.
 */
export const UNPARSABLE_DOCUMENT = '<unparsable>';

export interface RootFieldSelection {
  rootType: RootType;
  field: string;
  /** The key of the field in the response: its alias, or its name. */
  responseKey: string;
}

/** The schema type that each kind of operation selects from. */
export const ROOT_TYPES = {
  query: 'Query',
  mutation: 'Mutation',
  subscription: 'Subscription',
} as const;

/** The named fragments a document defines, by name. */
export function collectFragments(document: DocumentNode): Map<string, FragmentDefinitionNode> {
  const fragments = new Map<string, FragmentDefinitionNode>();
  for (const definition of document.definitions) {
    if (definition.kind === Kind.FRAGMENT_DEFINITION) {
      fragments.set(definition.name.value, definition);
    }
  }
  return fragments;
}

/**
 * The root fields a document selects, looking through fragments. Introspection
 * fields (`__schema`, `__type`, `__typename`) are left out: they are not part of
 * the API surface.
 */
export function collectRootFields(document: DocumentNode): RootFieldSelection[] {
  const fragments = collectFragments(document);
  const found: RootFieldSelection[] = [];
  const collect = (rootType: RootType, set: SelectionSetNode, seen: Set<string>): void => {
    for (const selection of set.selections) {
      if (selection.kind === Kind.FIELD) {
        const field = selection.name.value;
        if (field.startsWith('__')) continue;
        found.push({ rootType, field, responseKey: selection.alias?.value ?? field });
      } else if (selection.kind === Kind.INLINE_FRAGMENT) {
        collect(rootType, selection.selectionSet, seen);
      } else {
        const name = selection.name.value;
        const fragment = fragments.get(name);
        if (fragment === undefined || seen.has(name)) continue;
        seen.add(name);
        collect(rootType, fragment.selectionSet, seen);
      }
    }
  };

  for (const definition of document.definitions) {
    if (definition.kind !== Kind.OPERATION_DEFINITION) continue;
    collect(ROOT_TYPES[definition.operation], definition.selectionSet, new Set());
  }
  return found;
}
