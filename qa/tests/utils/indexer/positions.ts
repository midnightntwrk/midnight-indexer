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

// Positions in chain order, as the indexer encodes them (docs/api/v4/positions.md): the format
// version `1`, then each component as 7 base32hex digits (RFC 4648, `0-9A-V`).

const VERSION = '1';
const DIGITS = 7;
const ALPHABET = '0123456789ABCDEFGHIJKLMNOPQRSTUV';

function encodeComponent(value: number): string {
  if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) {
    throw new RangeError(`position component out of range: ${value}`);
  }
  let digits = '';
  let rest = value;
  for (let i = 0; i < DIGITS; i++) {
    digits = ALPHABET[rest % 32] + digits;
    rest = Math.floor(rest / 32);
  }
  return digits;
}

/**
 * A `BlockEventPosition`: the start of the block at `height`, or with `eventIndex` the event at
 * that index of the block's Substrate events.
 */
export function blockEventPosition(height: number, eventIndex?: number): string {
  const event = eventIndex === undefined ? '' : encodeComponent(eventIndex);
  return VERSION + encodeComponent(height) + event;
}
