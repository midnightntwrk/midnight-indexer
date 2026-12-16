// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// You may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Block persistence: saves synthetic blocks to a migrated SQLite database through the storage
//! API. Each scenario grows its own database, one block per iteration; only `save_block` is timed.

use chain_indexer::{
    domain::{
        Block, ContractAction, RegularTransaction, Transaction,
        id::{self, Next},
        storage::Storage as _,
    },
    infra::storage::Storage,
};
use criterion::{Criterion, criterion_group, criterion_main};
use indexer_common::{
    domain::{
        BlockNumber, ByteArray, ByteVec, ContractAttributes, LedgerEvent, LedgerEventAttributes,
        LedgerEventGrouping, ProtocolVersion, SerializedContractStateKey, TransactionResult,
        UnshieldedUtxo,
    },
    infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    },
};
use std::{
    hint::black_box,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

/// The shape of every block in a scenario.
#[derive(Clone, Copy)]
struct Shape {
    transactions: usize,
    utxos_per_transaction: usize,
    ledger_events_per_transaction: usize,
    contract_actions_per_transaction: usize,
}

const EMPTY: Shape = Shape {
    transactions: 0,
    utxos_per_transaction: 0,
    ledger_events_per_transaction: 0,
    contract_actions_per_transaction: 0,
};
const FEW: Shape = Shape {
    transactions: 3,
    utxos_per_transaction: 2,
    ledger_events_per_transaction: 4,
    contract_actions_per_transaction: 1,
};
const MANY: Shape = Shape {
    transactions: 200,
    utxos_per_transaction: 2,
    ledger_events_per_transaction: 8,
    contract_actions_per_transaction: 2,
};

/// 32 bytes, unique per `(tag, n)`.
fn bytes(tag: u8, n: u64) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[0] = tag;
    bytes[1..9].copy_from_slice(&n.to_be_bytes());
    bytes
}

/// A growing database and the state needed to build its next block.
struct Chain {
    _dir: tempfile::TempDir,
    storage: Storage,
    next: Next,
    height: BlockNumber,
    serial: u64,
    /// Created by the previous block, spent by the next.
    unspent: Vec<UnshieldedUtxo>,
}

impl Chain {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");

        Self {
            _dir: dir,
            storage: Storage::new(pool),
            next: Next::default(),
            height: 0,
            serial: 0,
            unspent: vec![],
        }
    }

    fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    fn utxo(&mut self) -> UnshieldedUtxo {
        let n = self.next_serial();
        UnshieldedUtxo {
            owner: ByteArray(bytes(1, n % 64)),
            token_type: ByteArray::default(),
            value: 1_000,
            intent_hash: ByteArray(bytes(2, n)),
            output_index: 0,
            ctime: Some(self.height.into()),
            initial_nonce: ByteArray(bytes(3, n)),
            registered_for_dust_generation: false,
        }
    }

    fn ledger_event(&mut self, i: usize) -> LedgerEvent {
        let n = self.next_serial();
        let attributes = match i % 2 {
            0 => LedgerEventAttributes::ZswapInput {
                nullifier: ByteVec::from(bytes(4, n).to_vec()),
            },
            _ => LedgerEventAttributes::ZswapOutput,
        };

        LedgerEvent {
            index: i as u32,
            grouping: LedgerEventGrouping::Zswap,
            raw: ByteVec::from(vec![0; 64]),
            attributes,
            contract_action_id: None,
            contract_address: None,
        }
    }

    fn contract_action(&mut self, index: usize) -> ContractAction {
        let n = self.next_serial();
        ContractAction {
            index: index as u32,
            address: ByteVec::from(bytes(5, n % 16).to_vec()),
            segment: 0,
            has_guaranteed_transcript: false,
            raw_entry_point: Some(ByteVec::from(b"tick".to_vec())),
            state_key: Some(SerializedContractStateKey(ByteVec::from(
                bytes(6, n).to_vec(),
            ))),
            zswap_state_key: None,
            extracted_balances: vec![],
            attributes: ContractAttributes::Call {
                entry_point: "tick".to_owned(),
            },
        }
    }

    fn transaction(&mut self, shape: Shape, spent: Vec<UnshieldedUtxo>) -> Transaction {
        let n = self.next_serial();
        let created_unshielded_utxos = (0..shape.utxos_per_transaction)
            .map(|_| self.utxo())
            .collect::<Vec<_>>();
        let ledger_events = (0..shape.ledger_events_per_transaction)
            .map(|i| self.ledger_event(i))
            .collect();
        let contract_actions = (0..shape.contract_actions_per_transaction)
            .map(|index| self.contract_action(index))
            .collect();
        self.unspent
            .extend(created_unshielded_utxos.iter().cloned());

        Transaction::Regular(Box::new(RegularTransaction {
            hash: ByteArray(bytes(7, n)),
            protocol_version: ProtocolVersion::V2_0(2_000_000),
            raw: ByteVec::from(vec![0; 1_024]),
            identifiers: vec![ByteVec::from(bytes(8, n).to_vec())],
            contract_actions,
            contract_action_count: shape.contract_actions_per_transaction as u32,
            paid_fees: 1,
            estimated_fees: 1,
            transaction_result: TransactionResult::Success,
            zswap_merkle_tree_root: ByteVec::from(vec![0; 32]),
            zswap_start_index: Default::default(),
            zswap_end_index: Default::default(),
            dust_commitment_start_index: 0,
            dust_commitment_end_index: 0,
            dust_generation_start_index: 0,
            dust_generation_end_index: 0,
            created_unshielded_utxos,
            spent_unshielded_utxos: spent,
            ledger_events,
            ledger_event_count: shape.ledger_events_per_transaction as u32,
            bridge_claim: None,
        }))
    }

    /// The next block: each transaction spends one UTXO created by the previous block.
    fn next_block(&mut self, shape: Shape) -> (Block, Vec<Transaction>) {
        self.height += 1;
        let mut spendable = std::mem::take(&mut self.unspent).into_iter();
        let transactions = (0..shape.transactions)
            .map(|_| {
                let spent = spendable.next().into_iter().collect();
                self.transaction(shape, spent)
            })
            .collect();

        let block = Block {
            hash: ByteArray(bytes(9, self.height.into())),
            height: self.height,
            protocol_version: ProtocolVersion::V2_0(2_000_000),
            parent_hash: ByteArray(bytes(9, (self.height - 1).into())),
            author: None,
            timestamp: u64::from(self.height) * 6_000,
            event_count: 0,
            dust_registration_events: vec![],
            bridge_events: vec![],
            zswap_merkle_tree_root: ByteVec::from(vec![0; 32]),
            ledger_parameters: ByteVec::from(vec![0; 32]),
            zswap_end_index: Default::default(),
            dust_commitment_end_index: 0,
            dust_generation_end_index: 0,
            dust_commitment_merkle_tree_root: ByteVec::from(vec![0; 32]),
            dust_generation_merkle_tree_root: ByteVec::from(vec![0; 32]),
        };

        (block, transactions)
    }

    async fn save_next_block(&mut self, shape: Shape) -> Duration {
        let (block, transactions) = self.next_block(shape);
        let ledger_state_key = ByteVec::from(vec![0; 32]);

        // Identifiers are computed before saving, so the time to compute them is part of saving.
        let start = Instant::now();
        let (block, transactions) = id::assign(self.next, block, transactions, ledger_state_key);
        self.storage
            .save_block(block, transactions, false, None, &[])
            .await
            .expect("save block");
        let elapsed = start.elapsed();

        // Read back, outside the time saving took, as the chain-indexer does on a restart.
        self.next = black_box(
            self.storage
                .get_next_ids()
                .await
                .expect("get next identifiers"),
        );
        elapsed
    }
}

fn bench_save_block(c: &mut Criterion) {
    let rt = Runtime::new().expect("create runtime");
    let mut group = c.benchmark_group("save_block");

    for (name, shape) in [("empty", EMPTY), ("few", FEW), ("many", MANY)] {
        let mut chain = rt.block_on(Chain::new());

        group.bench_function(name, |b| {
            b.iter_custom(|iterations| {
                rt.block_on(async {
                    let mut total = Duration::ZERO;
                    for _ in 0..iterations {
                        total += chain.save_next_block(shape).await;
                    }
                    total
                })
            })
        });
    }

    group.finish();
}

criterion_group!(benches, bench_save_block);
criterion_main!(benches);
