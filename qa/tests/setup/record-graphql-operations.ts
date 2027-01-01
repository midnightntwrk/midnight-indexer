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

import { aroundEach, beforeAll } from 'vitest';
import { enterFile, recordAttempt, startRecording } from '@utils/indexer/operation-recorder';

// `aroundEach` wraps every attempt of a test together with its `beforeEach` and
// `afterEach` hooks, so their operations are recorded as the test's own.
startRecording();
// Vitest accepts nothing but an object pattern as the first parameter of a hook.
// eslint-disable-next-line no-empty-pattern
beforeAll(({}, file) => enterFile(file));
aroundEach((runTest, { task }) => recordAttempt(task, runTest));
