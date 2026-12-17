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

// Integration tests for c2m-bridge pool observability queries: bridgePoolSummary,
// bridgeReserveInflows, bridgeTreasuryInflows (#944).
//
// Pool observability tracks where NIGHT flows when bridge transactions are
// processed: the Reserve pool (ReserveTransfer) and the Treasury (Invalid,
// Unapproved, SubminimalFlush). Per-address balance (UserTransfer/claims) is
// covered by #941.
//
// Zero-state cases query genesis: deployed chains can already contain bridge
// events at block 1 and later. Current-state cases are data-driven: they read
// the events an environment holds, bound every read by the last bridge event
// block, and skip where the environment has no event of the kind they need.
//
// Tracking: https://github.com/midnightntwrk/midnight-indexer/issues/944

import log from '@utils/logging/logger';
import { env } from 'environment/model';
import type { TestContext } from 'vitest';
import '@utils/logging/test-logging-hooks';
import { IndexerHttpClient } from '@utils/indexer/http-client';
import {
  BRIDGE_TREASURY_REASONS,
  type BridgeEventOther,
  type BridgePoolSummary,
  type BridgeTreasuryReason,
} from '@utils/indexer/indexer-types';

const httpClient = new IndexerHttpClient();

const ZERO_U128 = '0'.repeat(32);
// Bridge observation starts after genesis.
const GENESIS_BLOCK = 0;

let surfacePresent = false;
let pinnedBlock: number | null = null;

const TREASURY_TYPENAME_BY_REASON: Record<BridgeTreasuryReason, string> = {
  INVALID: 'BridgeInvalidTransfer',
  UNAPPROVED: 'BridgeUnapprovedTransfer',
  SUBMINIMAL_FLUSH: 'BridgeSubminimalFlushTransfer',
};

const PAGE_SIZE = 100;

const hexToBigInt = (hex: string): bigint => BigInt(`0x${hex}`);
const sumAmounts = (events: BridgeEventOther[]): bigint =>
  events.reduce((acc, e) => acc + hexToBigInt(e.amount!), 0n);
const sortedIds = (events: BridgeEventOther[]): number[] =>
  events.map((e) => e.id!).sort((a, b) => a - b);
const poolInflowTotal = (pool: BridgePoolSummary): bigint =>
  pool.treasuryByReason.reduce(
    (acc, t) => acc + hexToBigInt(t.total),
    hexToBigInt(pool.reserveTotal),
  );

/** Pages through an inflow list until a short page, so sums cover every event. */
async function fetchAllPages(
  fetchPage: (offset: number) => Promise<BridgeEventOther[]>,
): Promise<BridgeEventOther[]> {
  const events: BridgeEventOther[] = [];
  for (let offset = 0; ; offset += PAGE_SIZE) {
    const page = await fetchPage(offset);
    events.push(...page);
    if (page.length < PAGE_SIZE) return events;
  }
}

async function fetchTreasuryInflows(filter: {
  reason?: BridgeTreasuryReason;
  blockHeightFrom?: number;
  blockHeightTo?: number;
}): Promise<BridgeEventOther[]> {
  return fetchAllPages(async (offset) => {
    const response = await httpClient.getBridgeTreasuryInflows({
      ...filter,
      offset,
      limit: PAGE_SIZE,
    });
    expect(response).toBeSuccess();
    return response.data!.bridgeTreasuryInflows as BridgeEventOther[];
  });
}

/** Every pool-affecting event (Reserve and Treasury) up to the given block. */
async function fetchPoolInflows(blockHeightTo: number): Promise<BridgeEventOther[]> {
  const reserve = await fetchAllPages(async (offset) => {
    const response = await httpClient.getBridgeReserveInflows({
      blockHeightTo,
      offset,
      limit: PAGE_SIZE,
    });
    expect(response).toBeSuccess();
    return response.data!.bridgeReserveInflows as BridgeEventOther[];
  });
  return [...reserve, ...(await fetchTreasuryInflows({ blockHeightTo }))];
}

// NIGHT not yet available on Midnight mainnet: skip there too until mainnet
// has known NIGHT flows through the bridge pool to observe.
describe.skipIf(env.isUndeployedEnv() || env.isMainnetEnv())('bridge pool queries', () => {
  beforeAll(async () => {
    const probe = await httpClient.getBridgePoolSummary();
    if (probe.errors || !probe.data) {
      log.warn(`Bridge pool surface not present on ${env.getCurrentEnvironmentName()}; skipping`);
      return;
    }
    surfacePresent = true;
    pinnedBlock = probe.data.bridgePoolSummary.lastEventBlockHeight;
  }, 30_000);

  describe('bridgePoolSummary', () => {
    /**
     * @given genesis, before reserve or treasury bridge events can be observed
     * @when bridgePoolSummary is queried
     * @then reserveTotal and every treasuryByReason total are the zero-value hex
     *       string, subminimumTxCount is 0, and the three treasury reasons
     *       (INVALID, UNAPPROVED, SUBMINIMAL_FLUSH) are each present
     */
    test('should return zero pool totals at genesis', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool'] };
      if (!surfacePresent) return ctx.skip();

      const response = await httpClient.getBridgePoolSummary(GENESIS_BLOCK);

      expect(response).toBeSuccess();
      const pool = response.data!.bridgePoolSummary;
      expect(pool.reserveTotal).toBe(ZERO_U128);
      expect(pool.subminimumTxCount).toBe(0);

      const reasons = pool.treasuryByReason.map((t) => t.reason).sort();
      expect(reasons).toEqual([...BRIDGE_TREASURY_REASONS].sort());
      for (const aggregate of pool.treasuryByReason) {
        expect(aggregate.total).toBe(ZERO_U128);
      }
    });

    /**
     * @given an environment where at least one bridge event has been indexed
     * @when bridgePoolSummary is queried
     * @then lastEventBlockHeight is a positive integer
     *
     * On environments with no bridge events at all, lastEventBlockHeight is null
     * and the case is skipped.
     */
    test('should expose lastEventBlockHeight as a positive integer where bridge events exist', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool'] };
      if (!surfacePresent) return ctx.skip();

      const response = await httpClient.getBridgePoolSummary();
      expect(response).toBeSuccess();
      const lastEventBlockHeight = response.data!.bridgePoolSummary.lastEventBlockHeight;

      if (lastEventBlockHeight === null) {
        return ctx.skip(true, 'no bridge events on this env — lastEventBlockHeight is null');
      }
      expect(Number.isInteger(lastEventBlockHeight)).toBe(true);
      expect(lastEventBlockHeight).toBeGreaterThan(0);
    });

    /**
     * @given genesis, before bridge observation begins
     * @when bridgePoolSummary(atBlock: 0) is queried
     * @then the snapshot has null lastEventBlockHeight and zero totals, confirming
     *       the point-in-time snapshot excludes later events
     */
    test('should return an empty snapshot when atBlock predates all bridge events', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'ByHeight'] };
      if (!surfacePresent) return ctx.skip();

      const response = await httpClient.getBridgePoolSummary(GENESIS_BLOCK);

      expect(response).toBeSuccess();
      const pool = response.data!.bridgePoolSummary;
      expect(pool.lastEventBlockHeight).toBeNull();
      expect(pool.reserveTotal).toBe(ZERO_U128);
      expect(pool.subminimumTxCount).toBe(0);
    });

    /**
     * @given a chain with N ReserveTransfer events of known amounts
     * @when bridgePoolSummary is queried
     * @then reserveTotal equals the sum of all ReserveTransfer.amount values
     */
    test.todo('should set reserveTotal to the cumulative sum of ReserveTransfer amounts');

    /**
     * @given treasury-redirected events of one reason, up to the last bridge event block
     * @when bridgePoolSummary(atBlock) and bridgeTreasuryInflows(reason) are read at that block
     * @then the reason's treasuryByReason total equals the sum of that reason's
     *       event amounts, so one reason's inflow never lands in another's total
     */
    test.for(BRIDGE_TREASURY_REASONS)(
      'should set the %s treasury total to the sum of its inflow amounts',
      async (reason, ctx) => {
        ctx.task.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Treasury'] };
        if (!surfacePresent) return ctx.skip();
        if (pinnedBlock === null) return ctx.skip(true, 'no bridge events on this env');

        const events = await fetchTreasuryInflows({ reason, blockHeightTo: pinnedBlock });
        if (events.length === 0) return ctx.skip(true, `no ${reason} treasury inflows on this env`);

        const summary = await httpClient.getBridgePoolSummary(pinnedBlock);
        expect(summary).toBeSuccess();
        const aggregate = summary.data!.bridgePoolSummary.treasuryByReason.find(
          (t) => t.reason === reason,
        );
        expect(aggregate).toBeDefined();

        const expectedTotal = sumAmounts(events);
        expect(expectedTotal).toBeGreaterThan(0n);
        expect(hexToBigInt(aggregate!.total)).toBe(expectedTotal);
      },
    );

    /**
     * @given the first pool-affecting event is indexed at block H
     * @when bridgePoolSummary(atBlock: H - 1) and (atBlock: H) are queried
     * @then the snapshot before H carries no pool inflow, the snapshot at H carries
     *       the amounts of the events at H, and the latest snapshot is at least as large
     */
    test('should accumulate more pool inflow at a later atBlock than an earlier one', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'ByHeight'] };
      if (!surfacePresent) return ctx.skip();
      if (pinnedBlock === null) return ctx.skip(true, 'no bridge events on this env');

      const poolEvents = await fetchPoolInflows(pinnedBlock);
      if (poolEvents.length === 0)
        return ctx.skip(true, 'no reserve or treasury inflows on this env');
      const firstHeight = Math.min(...poolEvents.map((e) => e.blockHeight!));

      const [before, at, latest] = await Promise.all([
        httpClient.getBridgePoolSummary(firstHeight - 1),
        httpClient.getBridgePoolSummary(firstHeight),
        httpClient.getBridgePoolSummary(pinnedBlock),
      ]);
      expect(before).toBeSuccess();
      expect(at).toBeSuccess();
      expect(latest).toBeSuccess();

      const inflowAtFirstHeight = sumAmounts(
        poolEvents.filter((e) => e.blockHeight === firstHeight),
      );
      expect(inflowAtFirstHeight).toBeGreaterThan(0n);
      expect(poolInflowTotal(before.data!.bridgePoolSummary)).toBe(0n);
      expect(poolInflowTotal(at.data!.bridgePoolSummary)).toBe(inflowAtFirstHeight);
      expect(poolInflowTotal(latest.data!.bridgePoolSummary)).toBe(sumAmounts(poolEvents));
    });

    // Blocked: requires crossing the subminimum accumulation threshold to produce
    // a SubminimalFlushTransfer. Pending confirmation of whether the threshold is
    // a configurable genesis parameter (node team) so a flush can be triggered.
    // Tracking: https://github.com/midnightntwrk/midnight-indexer/issues/944
    test.skip('should count SubminimalFlushTransfer.count in subminimumTxCount', () => {});
  });

  describe('bridgeReserveInflows', () => {
    /**
     * @given genesis, before ReserveTransfer events can be observed
     * @when bridgeReserveInflows is queried
     * @then the response is successful and returns an empty array
     */
    test('should return no reserve inflows at genesis', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Negative'] };
      if (!surfacePresent) return ctx.skip();

      const response = await httpClient.getBridgeReserveInflows({ blockHeightTo: GENESIS_BLOCK });

      expect(response).toBeSuccess();
      expect(response.data?.bridgeReserveInflows).toEqual([]);
    });

    /**
     * @given a chain with ReserveTransfer events across multiple blocks
     * @when bridgeReserveInflows(blockHeightFrom: B1, blockHeightTo: B2) is queried
     * @then only events with blockHeight in [B1, B2] are returned
     */
    test.todo('should return ReserveTransfer events within the specified block range');

    /**
     * @given at least one ReserveTransfer is indexed
     * @when bridgeReserveInflows(limit: 1) is queried
     * @then the event exposes id, blockHeight, midnightTxHash, cardanoTxHash, amount
     */
    test.todo('should return events with correct BridgeReserveTransfer field shape');

    /**
     * @given at least 3 ReserveTransfer events are indexed
     * @when queried with limit=2 offset=0 and limit=2 offset=1
     * @then results are consistent and ids are in ascending order
     */
    test.todo('should paginate ReserveTransfer events with offset and limit');
  });

  describe('bridgeTreasuryInflows', () => {
    /**
     * @given genesis, before treasury-redirected events can be observed
     * @when bridgeTreasuryInflows is queried
     * @then the response is successful and returns an empty array
     */
    test('should return no treasury inflows at genesis', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Negative'] };
      if (!surfacePresent) return ctx.skip();

      const response = await httpClient.getBridgeTreasuryInflows({ blockHeightTo: GENESIS_BLOCK });

      expect(response).toBeSuccess();
      expect(response.data?.bridgeTreasuryInflows).toEqual([]);
    });

    /**
     * @given a chain with treasury-redirected events
     * @when bridgeTreasuryInflows is queried with no reason filter
     * @then every event is a treasury variant (never a Reserve or User transfer) and
     *       the result is exactly the union of the three reason-filtered results
     */
    test('should return all treasury event types when no reason filter is given', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Treasury'] };
      if (!surfacePresent) return ctx.skip();
      if (pinnedBlock === null) return ctx.skip(true, 'no bridge events on this env');

      const all = await fetchTreasuryInflows({ blockHeightTo: pinnedBlock });
      if (all.length === 0) return ctx.skip(true, 'no treasury inflows on this env');

      const treasuryTypenames = new Set(Object.values(TREASURY_TYPENAME_BY_REASON));
      for (const event of all) {
        expect(treasuryTypenames).toContain(event.__typename);
      }

      const byReason = await Promise.all(
        BRIDGE_TREASURY_REASONS.map((reason) =>
          fetchTreasuryInflows({ reason, blockHeightTo: pinnedBlock! }),
        ),
      );
      expect(sortedIds(all)).toEqual(sortedIds(byReason.flat()));
    });

    /**
     * @given a chain with treasury-redirected events of one reason
     * @when bridgeTreasuryInflows(reason) is queried
     * @then every returned event is that reason's variant: BridgeInvalidTransfer for
     *       INVALID, BridgeUnapprovedTransfer for UNAPPROVED,
     *       BridgeSubminimalFlushTransfer for SUBMINIMAL_FLUSH
     *
     * Runs per reason and skips a reason the environment has no events for (see the
     * data note on the treasury total cases above).
     */
    test.for(BRIDGE_TREASURY_REASONS)(
      'should return only the matching event variant when reason=%s',
      async (reason, ctx) => {
        ctx.task.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Treasury'] };
        if (!surfacePresent) return ctx.skip();
        if (pinnedBlock === null) return ctx.skip(true, 'no bridge events on this env');

        const events = await fetchTreasuryInflows({ reason, blockHeightTo: pinnedBlock });
        if (events.length === 0) return ctx.skip(true, `no ${reason} treasury inflows on this env`);

        for (const event of events) {
          expect(event.__typename).toBe(TREASURY_TYPENAME_BY_REASON[reason]);
        }
      },
    );

    /**
     * @given treasury events between a first height H1 and a last height H2
     * @when bridgeTreasuryInflows is queried with block ranges around them
     * @then [H1, H1] returns exactly the events at H1, a range ending before H1 is
     *       empty, and a range starting after H2 is empty
     */
    test('should respect blockHeightFrom and blockHeightTo filters for treasury inflows', async (ctx: TestContext) => {
      ctx.task!.meta.custom = { labels: ['Query', 'Bridge', 'Pool', 'Treasury', 'ByHeight'] };
      if (!surfacePresent) return ctx.skip();
      if (pinnedBlock === null) return ctx.skip(true, 'no bridge events on this env');

      const all = await fetchTreasuryInflows({ blockHeightTo: pinnedBlock });
      if (all.length === 0) return ctx.skip(true, 'no treasury inflows on this env');
      const heights = all.map((e) => e.blockHeight!);
      const firstHeight = Math.min(...heights);
      const lastHeight = Math.max(...heights);

      const atFirst = await fetchTreasuryInflows({
        blockHeightFrom: firstHeight,
        blockHeightTo: firstHeight,
      });
      expect(sortedIds(atFirst)).toEqual(
        sortedIds(all.filter((e) => e.blockHeight === firstHeight)),
      );

      const beforeFirst = await fetchTreasuryInflows({ blockHeightTo: firstHeight - 1 });
      expect(beforeFirst).toEqual([]);

      const afterLast = await fetchTreasuryInflows({
        blockHeightFrom: lastHeight + 1,
        blockHeightTo: pinnedBlock,
      });
      expect(afterLast).toEqual([]);
    });
  });
});
