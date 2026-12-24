// This file is part of midnightntwrk/midnight-indexer
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

// Covers unshielded tokens owned by a contract (#1016): the indexer must report what the
// contract still holds after minting tokens to itself and sending part of them out.

import type { TestContext } from 'vitest';
import '@utils/logging/test-logging-hooks';
import dataProvider from '@utils/testdata-provider';
import { env } from 'environment/model';
import { retry } from '@utils/retry-helper';
import { IndexerHttpClient } from '@utils/indexer/http-client';
import { ToolkitWrapper, type MinterContract } from '@utils/toolkit/toolkit-wrapper';

const TOOLKIT_WRAPPER_TIMEOUT = 120_000;
const CONTRACT_ACTION_TIMEOUT = 180_000;
const TEST_TIMEOUT = 30_000;

// The toolkit image ships this contract already compiled, configured for the undeployed network.
const MINTER_CONTRACT: MinterContract = {
  compiledContractDir: '/toolkit-js/test/minter_contract/out',
  configFile: '/toolkit-js/test/minter_contract/minter.config.ts',
  toolkitJsPath: '/toolkit-js',
};

const DOMAIN_SEP = 'feeb000000000000000000000000000000000000000000000000000000000000';
const MINT_AMOUNT = 1000;
const SEND_AMOUNT = 400; // remainder the contract should still hold: 600

describe.skipIf(!env.isUndeployedEnv() || env.getTxBackend() === 'moth')(
  'a contract that mints unshielded tokens to itself and sends part of them out',
  () => {
    let indexerHttpClient: IndexerHttpClient;
    let toolkit: ToolkitWrapper;
    let fundingSeed: string;

    beforeAll(async () => {
      indexerHttpClient = new IndexerHttpClient();
      fundingSeed = dataProvider.getFundingSeed();
      toolkit = new ToolkitWrapper({});
      await toolkit.start();
    }, TOOLKIT_WRAPPER_TIMEOUT);

    afterAll(async () => {
      await toolkit.stop();
    });

    /**
     * @given a contract that minted unshielded tokens to itself and sent part of them to a user
     * @when its latest contract action is queried by address
     * @then unshieldedBalances reports exactly the amount the contract still holds
     */
    test(
      'should report the remaining balance on the contract action',
      async (context: TestContext) => {
        context.task!.meta.custom = {
          labels: ['ContractAction', 'unshieldedBalances', 'Mint', 'E2E'],
        };

        // Deploy → mint N to self → send M to user.
        const result = await toolkit.deployMintSendUnshielded({
          contract: MINTER_CONTRACT,
          domainSep: DOMAIN_SEP,
          mintAmount: MINT_AMOUNT,
          sendAmount: SEND_AMOUNT,
          fundingSeed,
        });

        // Poll until the indexer has caught up to the mint+send transaction: the
        // contract action carries the minted token's remainder in unshieldedBalances.
        const held = await retry(
          async () => {
            const response = await indexerHttpClient.getContractAction(result.contractAddress);
            const balances = response.data?.contractAction?.unshieldedBalances ?? [];
            const entry = balances.find((balance) => balance.tokenType === result.tokenType);
            if (!entry) {
              throw new Error(
                `indexer has not yet reported token ${result.tokenType} for ${result.contractAddress}`,
              );
            }
            return entry;
          },
          { maxRetries: 10, delayMs: 3000, retryLabel: 'indexer catch-up for minted balance' },
        );

        expect(held).toBeDefined();
        expect(held.amount).toBe(String(result.expectedRemainder));
      },
      CONTRACT_ACTION_TIMEOUT + TEST_TIMEOUT,
    );
  },
);
