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

import path from 'path';
import { defineConfig } from 'vitest/config';

const root = path.resolve(__dirname, '../../../..');

// Used only by record-graphql-operations.test.ts, which runs it in a child process.
export default defineConfig({
  root,
  test: {
    globals: true,
    include: ['tests/unit/fixtures/operation-recorder/*.fixture.ts'],
    setupFiles: [path.join(root, 'setup/record-graphql-operations.ts')],
  },
  resolve: {
    alias: {
      graphql: path.join(root, 'node_modules/graphql'),
      '@utils': path.join(root, 'utils'),
    },
  },
});
