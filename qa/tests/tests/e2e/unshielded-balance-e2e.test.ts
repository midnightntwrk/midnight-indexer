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
import type { RegularTransaction } from '@utils/indexer/indexer-types';
import { ToolkitWrapper } from '@utils/toolkit/toolkit-wrapper';

const TOOLKIT_WRAPPER_TIMEOUT = 120_000;
// A first run also downloads the proving keys, and a timeout would not stop the running toolkit command.
const TEST_TIMEOUT = 600_000; // 10 minutes

const DOMAIN_SEP = 'feeb000000000000000000000000000000000000000000000000000000000000';
const MINT_AMOUNT = 1000;
const SEND_AMOUNT = 400;
// Not the funding wallet: the custom token suite must mint its own token, whichever suite runs first.
const RECIPIENT_SEED = '0000000000000000000000000000000000000000000000000000000000e2e003';

// The minter contract is configured for the undeployed network, and only the toolkit backend can run its flow.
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
     * @when that transaction and the contract's latest action are queried
     * @then the user is reported with the amount sent, and the contract with the amount it still holds
     */
    test(
      'should report the amount the contract sent and the amount it still holds',
      async (context: TestContext) => {
        context.task!.meta.custom = {
          labels: ['ContractAction', 'unshieldedBalances', 'Mint', 'E2E'],
        };

        const result = await toolkit.deployMintSendUnshielded({
          domainSep: DOMAIN_SEP,
          mintAmount: MINT_AMOUNT,
          sendAmount: SEND_AMOUNT,
          fundingSeed,
          recipientSeed: RECIPIENT_SEED,
        });

        const transaction = await retry(
          async () => {
            const { data, errors } = await indexerHttpClient.getTransactionByOffset({
              hash: result.mintSendTx.txHash,
            });
            if (!data?.transactions?.length) {
              throw new Error(
                `transaction ${result.mintSendTx.txHash} not reported, GraphQL errors: ${JSON.stringify(errors ?? [])}`,
              );
            }
            return data.transactions[0] as RegularTransaction;
          },
          { maxRetries: 10, delayMs: 3000, retryLabel: 'indexer catch-up for mint and send' },
        );
        expect(transaction.transactionResult?.status).toBe('SUCCESS');

        const received = transaction.unshieldedCreatedOutputs?.filter(
          (output) => output.tokenType === result.tokenType,
        );
        expect(received).toEqual([
          expect.objectContaining({
            owner: result.recipientAddress,
            value: String(SEND_AMOUNT),
          }),
        ]);

        const response = await indexerHttpClient.getContractAction(result.contractAddress);
        expect(response).toBeSuccess();
        expect(response.data?.contractAction?.unshieldedBalances).toEqual([
          { tokenType: result.tokenType, amount: String(MINT_AMOUNT - SEND_AMOUNT) },
        ]);
      },
      TEST_TIMEOUT,
    );
  },
);
