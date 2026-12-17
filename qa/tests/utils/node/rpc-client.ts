// This file is part of midnightntwrk/midnight-indexer.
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

import { env } from 'environment/model';

const DEFAULT_TIMEOUT_MS = 10_000;

interface JsonRpcResponse<T> {
  result?: T;
  error?: { code: number; message: string };
}

interface BlockHeader {
  number: string;
}

/**
 * What the node says about a contract address: either its hex-encoded state, or the
 * RPC error it answered with when it holds no such contract.
 */
export interface ContractStateResult {
  present: boolean;
  state?: string;
  /** What the node actually said, for failure messages. */
  nodeAnswer: string;
}

// How the node says "I hold no such contract". Node 2.x raises an RPC error carrying
// StateRpcError::ContractNotPresent's text; node 1.0.x answers successfully with an empty
// state. Both measured on 2026-10-01 against a real deploy and a rolled-back one. Any other
// error is a different failure and must not be read as absence — see findContractState.
const CONTRACT_ABSENT_MESSAGE = /contract not present/i;

// Storage keys of the node's SystemParameters pallet, `twox128(pallet) ++ twox128(entry)`.
// Mirrors D_PARAMETER and TERMS_AND_CONDITIONS in
// chain-indexer/src/pipeline/sourcing/storage.rs, which is where chain-indexer reads them.
const D_PARAMETER_STORAGE_KEY =
  '0x462867ad150c161b21cfc4daf2b50054ae1794b069666d904bd292df2e73d2c7';
const TERMS_AND_CONDITIONS_STORAGE_KEY =
  '0x462867ad150c161b21cfc4daf2b500547e8b6444f5b63d90c6c4456d11c0c7f5';

/** The D-parameter as the node stores it. */
export interface NodeDParameter {
  numPermissionedCandidates: number;
  numRegisteredCandidates: number;
}

/** The Terms and Conditions as the node stores them; `hash` is hex without `0x`. */
export interface NodeTermsAndConditions {
  hash: string;
  url: string;
}

function with0x(hex: string): string {
  return `0x${hex.replace(/^0x/, '')}`;
}

/**
 * Decodes the SCALE value of SystemParameters.DParameterStorage: two little-endian u16,
 * permissioned candidates first.
 */
export function decodeDParameter(hex: string): NodeDParameter {
  const bytes = Buffer.from(hex.replace(/^0x/, ''), 'hex');
  if (bytes.length !== 4) {
    throw new Error(`D-parameter storage value should be 4 bytes, got ${bytes.length}: ${hex}`);
  }
  return {
    numPermissionedCandidates: bytes.readUInt16LE(0),
    numRegisteredCandidates: bytes.readUInt16LE(2),
  };
}

/**
 * Decodes the SCALE value of SystemParameters.TermsAndConditionsStorage: a 32-byte document
 * hash followed by the URL as a compact-length-prefixed UTF-8 byte string.
 */
export function decodeTermsAndConditions(hex: string): NodeTermsAndConditions {
  const bytes = Buffer.from(hex.replace(/^0x/, ''), 'hex');
  const HASH_BYTES = 32;
  if (bytes.length <= HASH_BYTES) {
    throw new Error(`Terms and Conditions storage value is too short: ${hex}`);
  }

  // SCALE compact length: the two low bits of the first byte select a 1, 2 or 4 byte prefix.
  const mode = bytes[HASH_BYTES] & 0b11;
  if (mode === 3) {
    throw new Error(`Terms and Conditions URL has an unsupported big-integer length: ${hex}`);
  }
  const prefixBytes = [1, 2, 4][mode];
  if (bytes.length < HASH_BYTES + prefixBytes) {
    throw new Error(`Terms and Conditions storage value has a truncated URL length: ${hex}`);
  }
  const urlLength = bytes.readUIntLE(HASH_BYTES, prefixBytes) >>> 2;
  const urlStart = HASH_BYTES + prefixBytes;
  if (bytes.length !== urlStart + urlLength) {
    throw new Error(
      `Terms and Conditions storage value should end after a ${urlLength}-byte URL, got ${bytes.length - urlStart} bytes: ${hex}`,
    );
  }
  return {
    hash: bytes.subarray(0, HASH_BYTES).toString('hex'),
    url: bytes.subarray(urlStart).toString('utf8'),
  };
}

/**
 * Minimal Substrate JSON-RPC client over HTTP.
 *
 * Only the handful of chain methods the QA suites need. Deliberately not a
 * polkadot-js instance: these are one-shot calls where a full API bootstrap
 * (metadata download, type registry) costs far more than the call itself.
 */
export class NodeRpcClient {
  private readonly url: string;

  constructor(url: string = env.getNodeHttpBaseURL()) {
    this.url = url;
  }

  /** The height of the current best block. */
  async getChainTip(): Promise<number> {
    const header = await this.call<BlockHeader>('chain_getHeader');
    return Number.parseInt(header.number, 16);
  }

  /** The block hash at the given height, or null if the height is beyond the tip. */
  async getBlockHash(height: number): Promise<string | null> {
    return await this.call<string | null>('chain_getBlockHash', [height]);
  }

  /**
   * The hex-encoded state of a contract (without `0x`) as the node's ledger serializes it, as of
   * the given block hash or the best block.
   * @throws if the node has no state for it there (unknown contract or pruned state).
   */
  async getContractState(address: string, blockHash?: string): Promise<string> {
    const params = blockHash ? [address, `0x${blockHash.replace(/^0x/, '')}`] : [address];
    const state = await this.call<string | null>('midnight_contractState', params);
    if (state == null) {
      throw new Error(`node has no state for contract ${address} at ${blockHash ?? 'best block'}`);
    }
    return state.replace(/^0x/, '');
  }

  /**
   * The raw hex value (with `0x`) of a storage key as of the given block hash or the best
   * block; null when the key holds no value there.
   * @throws if the node cannot answer, for instance because it pruned that block's state.
   */
  async getStorage(key: string, blockHash?: string): Promise<string | null> {
    const params = blockHash ? [key, with0x(blockHash)] : [key];
    const body = await this.request<string | null>('state_getStorage', params);
    if (body.error) {
      throw new Error(
        `node RPC state_getStorage failed at ${blockHash ?? 'best block'}: ${body.error.message} (${body.error.code})`,
      );
    }
    return body.result ?? null;
  }

  /**
   * The D-parameter in the node's state as of the given block hash or the best block.
   * @throws if the node holds none there: every chain sets it at genesis, so an absent value
   *   means the oracle is broken and must not be read as an answer.
   */
  async getDParameter(blockHash?: string): Promise<NodeDParameter> {
    const value = await this.getStorage(D_PARAMETER_STORAGE_KEY, blockHash);
    if (value === null) {
      throw new Error(`node has no D-parameter at ${blockHash ?? 'best block'}`);
    }
    return decodeDParameter(value);
  }

  /**
   * The Terms and Conditions in the node's state as of the given block hash or the best
   * block; null when none are set there.
   */
  async getTermsAndConditions(blockHash?: string): Promise<NodeTermsAndConditions | null> {
    const value = await this.getStorage(TERMS_AND_CONDITIONS_STORAGE_KEY, blockHash);
    return value === null ? null : decodeTermsAndConditions(value);
  }

  /** The height of the highest finalized block. */
  async getFinalizedHeight(): Promise<number> {
    const hash = await this.call<string>('chain_getFinalizedHead');
    return await this.getBlockHeight(hash);
  }

  /** The version string the node reports for itself. */
  async getSystemVersion(): Promise<string> {
    return await this.call<string>('system_version');
  }

  /** The height of the block with the given hash. */
  async getBlockHeight(hash: string): Promise<number> {
    const header = await this.call<BlockHeader>('chain_getHeader', [hash]);
    return Number.parseInt(header.number, 16);
  }

  /**
   * The state the node holds for a contract address.
   *
   * Only the two known absence answers are reported as absent. An unrecognised RPC error — a
   * renamed method, a rejected parameter, a node that cannot read its own state — is thrown,
   * so a broken oracle fails the run instead of quietly agreeing that nothing is there. A
   * transport failure is thrown for the same reason.
   */
  async findContractState(contractAddress: string): Promise<ContractStateResult> {
    const body = await this.request<string>('midnight_contractState', [contractAddress]);
    if (body.error) {
      if (!CONTRACT_ABSENT_MESSAGE.test(body.error.message)) {
        throw new Error(
          `node RPC midnight_contractState failed: ${body.error.message} (${body.error.code})`,
        );
      }
      return { present: false, nodeAnswer: body.error.message };
    }
    if (body.result === undefined) {
      throw new Error('node RPC midnight_contractState returned no result');
    }
    const state = body.result.replace(/^0x/, '');
    if (state === '') {
      return { present: false, nodeAnswer: 'an empty contract state' };
    }
    return { present: true, state, nodeAnswer: `${state.length} characters of state` };
  }

  private async call<T>(
    method: string,
    params: unknown[] = [],
    timeoutMs: number = DEFAULT_TIMEOUT_MS,
  ): Promise<T> {
    const body = await this.request<T>(method, params, timeoutMs);
    if (body.error) {
      throw new Error(`node RPC ${method} failed: ${body.error.message} (${body.error.code})`);
    }
    if (body.result === undefined) {
      throw new Error(`node RPC ${method} returned no result`);
    }
    return body.result;
  }

  private async request<T>(
    method: string,
    params: unknown[] = [],
    timeoutMs: number = DEFAULT_TIMEOUT_MS,
  ): Promise<JsonRpcResponse<T>> {
    const response = await fetch(this.url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
      signal: AbortSignal.timeout(timeoutMs),
    });

    if (!response.ok) {
      throw new Error(`node RPC ${method} failed: HTTP ${response.status} from ${this.url}`);
    }

    return (await response.json()) as JsonRpcResponse<T>;
  }
}
