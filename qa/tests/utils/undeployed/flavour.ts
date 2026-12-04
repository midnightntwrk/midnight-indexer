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

/**
 * The shape of the undeployed stack, named after the docker compose profile of
 * the root `docker-compose.yaml` that runs it:
 *   - `cloud`: chain-indexer + wallet-indexer + indexer-api + postgres + nats
 *   - `standalone`: a single indexer-standalone container (SQLite, in-memory pub/sub)
 *
 * Kept free of imports so that both the vitest global setup (which runs before
 * `TARGET_ENV` is validated) and `environment/model.ts` can use it.
 */
export type Flavour = 'cloud' | 'standalone';

export const KNOWN_FLAVOURS: readonly Flavour[] = ['cloud', 'standalone'];

export const DEFAULT_FLAVOUR: Flavour = 'standalone';

/**
 * The compose service that serves the indexer API under each flavour. Exactly
 * one of them runs in a stack, so a running one identifies the stack's flavour.
 */
export const API_SERVICE_BY_FLAVOUR: Readonly<Record<Flavour, string>> = {
  cloud: 'indexer-api',
  standalone: 'indexer-standalone',
};

/**
 * Parse a `FLAVOUR` value. Unset or empty means the default (`standalone`); any
 * other unknown value fails fast rather than silently running the default.
 */
export function parseFlavour(raw: string | undefined): Flavour {
  if (raw === undefined || raw === '') return DEFAULT_FLAVOUR;
  if (KNOWN_FLAVOURS.includes(raw as Flavour)) return raw as Flavour;
  throw new Error(
    `[undeployed] Unknown FLAVOUR='${raw}'. Expected one of: ${KNOWN_FLAVOURS.join(', ')}.`,
  );
}
