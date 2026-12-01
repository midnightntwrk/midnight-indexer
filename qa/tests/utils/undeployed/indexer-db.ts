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
 * Read-only access to the undeployed stack's indexer database, for tests that
 * need to observe state the GraphQL API does not expose (e.g. the wallet
 * keep-alive heartbeat).
 *
 * The database is a SQLite file on the `midnight-indexer` service's `/data`
 * volume. A throwaway `sqlite3` container mounts that volume read-only, so it
 * cannot change the live databases, and opens the file with `-readonly`.
 * SQLite (3.22 and later) reads a WAL database on a read-only mount as long as
 * its `-wal` and `-shm` files exist, which they do while the indexer runs; it
 * then keeps the WAL index in its own memory instead of the `-shm` file. It
 * runs as the indexer's user, which owns the files.
 *
 * Undeployed-only: it requires the docker compose stack of this repository
 * to be running on the local docker daemon.
 */

import { execFile } from 'child_process';
import path from 'path';
import { fileURLToPath } from 'url';
import { promisify } from 'util';

const execFileAsync = promisify(execFile);

const INDEXER_SERVICE = 'midnight-indexer';
const INDEXER_DB = '/data/indexer.sqlite';
// The `appuser` the midnight-indexer image runs as.
const INDEXER_USER = '10001:10001';
// Pinned by digest, so every runner reads the database with the same SQLite build.
const SQLITE3_IMAGE =
  'keinos/sqlite3:3.54.1@sha256:b577e65892c6468d94b390097eda4488e05253470c161bdea68a05abb961fa17';

let cachedContainerId: string | undefined;

function resolveRepoRoot(): string {
  // This file lives at qa/tests/utils/undeployed/indexer-db.ts —
  // four levels up reaches the repo root.
  const here = path.dirname(fileURLToPath(import.meta.url));
  return path.resolve(here, '..', '..', '..', '..');
}

/**
 * Resolve the running indexer container of the undeployed stack. The compose
 * project name derives from the checkout directory, so the container is looked
 * up through `docker compose ps` instead of a hardcoded name.
 */
async function getIndexerContainerId(): Promise<string> {
  if (!cachedContainerId) {
    const { stdout } = await execFileAsync('docker', ['compose', 'ps', '-q', INDEXER_SERVICE], {
      cwd: resolveRepoRoot(),
    });
    const [containerId] = stdout.trim().split('\n');
    if (!containerId) {
      throw new Error('Indexer container not found — is the undeployed stack running?');
    }
    cachedContainerId = containerId;
  }
  return cachedContainerId;
}

/**
 * Run one query against the indexer's database. A failure reports the helper's exit code and
 * stderr only, not the command line, which holds the query.
 */
async function queryScalar(sql: string): Promise<string> {
  const containerId = await getIndexerContainerId();
  try {
    const { stdout } = await execFileAsync('docker', [
      'run',
      '--rm',
      '--volumes-from',
      `${containerId}:ro`,
      '--user',
      INDEXER_USER,
      '--entrypoint',
      'sqlite3',
      SQLITE3_IMAGE,
      '-readonly',
      INDEXER_DB,
      sql,
    ]);
    return stdout.trim();
  } catch (error) {
    const { code, stderr } = error as { code?: number | string; stderr?: string };
    throw new Error(`sqlite3 helper failed (exit ${code ?? 'unknown'}): ${stderr?.trim() ?? ''}`);
  }
}

/**
 * Read `wallets.last_active` for the wallet bound to the given API session,
 * as epoch microseconds (at millisecond precision), or undefined when no wallet
 * row matches the session.
 *
 * `last_active` is written by the `connect` mutation and by the shielded
 * subscription's keep-alive heartbeat, and read by the wallet-indexer to
 * decide which wallets are still actively indexed. It is stored as a timestamp
 * string, which `julianday` parses.
 */
export async function getWalletLastActiveEpochMicros(
  sessionId: string,
): Promise<number | undefined> {
  if (!/^[0-9a-f]+$/.test(sessionId)) {
    throw new Error('Session ID is not lowercase hex');
  }
  const value = await queryScalar(
    'SELECT CAST(round((julianday(last_active) - 2440587.5) * 86400000000) AS INTEGER) ' +
      `FROM wallets WHERE session_id = X'${sessionId}';`,
  ).catch((error: Error) => {
    // The session can still be active, so keep it out of the logs: sqlite3 may quote the query.
    throw new Error(error.message.replaceAll(sessionId, '<session ID>'));
  });
  return value === '' ? undefined : Number(value);
}
