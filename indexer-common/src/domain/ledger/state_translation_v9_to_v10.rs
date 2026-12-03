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

//! State translation from ledger v9 to ledger v10.
//!
//! # Provenance
//!
//! The translation table is the ledger team's
//! [`v9_to_v10_state_translation::StateTranslationTable`], pinned by commit to the
//! exact crate `node-3.0.0-alpha.1` migrates with. Only the
//! [`translate_ledger_state`] driver below is ours. The node drives the same
//! table in `ledger/src/host_api/migration_9_to_10.rs::migrate_state_v9_to_v10`
//! over the pallet's serialized arena root; the indexer already holds the typed
//! `LedgerState`, so it skips that decode/encode.
//!
//! # Why the pinning matters
//!
//! At the fork boundary the indexer re-derives the ledger state and compares its
//! key against the node's `StateKey`, so both must translate with the same table
//! compiled against the same ledger crates. Every ledger crate in the workspace is
//! pinned to the version and tag `node-3.0.0-alpha.1` resolves, and both pin this
//! crate at the same commit.
//!
//! The v9 side reads through `midnight-storage` 3.x and the v10 side through 4.x.
//! Both share one `midnight-storage-core`, hence one arena, and the translation
//! machinery runs on the v10 side.
//!
//! # Note on dust
//!
//! Unlike v8 -> v9, this translation carries dust state over unchanged
//! (`recast(&source.dust)`), so ledger 10 stays in the same dust epoch as
//! ledger 9 (see [`crate::domain::LedgerVersion::dust_epoch`]).
//! [`tests::dust_state_is_carried_over`] guards it from this side.

use midnight_ledger_v9 as ledger_v9;
use midnight_ledger_v10 as ledger_v10;
use midnight_storage_v4 as storage;

use midnight_base_crypto_v1::cost_model::CostDuration;
use std::io;
use storage::{arena::Sp, db::DB, state_translation::*};
use v9_to_v10_state_translation::StateTranslationTable;

/// Drive [`StateTranslationTable`] over an in-memory v9 `LedgerState`, returning
/// the fully-translated v10 `LedgerState`.
///
/// Mirrors the node's single-block host call: loop `run(budget)` with the node's
/// per-step budget until `result()` is `Some`, with a runaway backstop. The
/// caller ([`crate::domain::ledger::LedgerState::translate`]) reaches this only
/// from a V9 state at the fork boundary.
pub fn translate_ledger_state<D: DB>(
    input: ledger_v9::structure::LedgerState<D>,
) -> io::Result<ledger_v10::structure::LedgerState<D>> {
    // Picoseconds granted per `run` step, matching the node's budget. The step
    // cap is a runaway backstop only.
    const RUN_BUDGET_PS: u64 = 10_000_000_000;
    const MAX_STEPS: usize = 100_000;

    let mut tl = TypedTranslationState::<
        ledger_v9::structure::LedgerState<D>,
        ledger_v10::structure::LedgerState<D>,
        StateTranslationTable,
        D,
    >::start(Sp::new(input))?;

    let budget = CostDuration::from_picoseconds(RUN_BUDGET_PS);
    let mut steps = 0usize;
    loop {
        steps += 1;
        if steps > MAX_STEPS {
            return Err(io::Error::other(
                "v9->v10 ledger state translation did not converge",
            ));
        }
        tl = tl.run(budget)?;
        if let Some(result) = tl.result()? {
            return Ok((*result).clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use midnight_serialize_v1 as serialize;
    use storage::db::InMemoryDB;

    /// Every `TranslationId` a table entry requires must itself be in the table,
    /// or translation errors at runtime the first time the entry is needed.
    #[test]
    fn table_is_closed() {
        <StateTranslationTable as TranslationTable<InMemoryDB>>::assert_closure();
    }

    /// A default v9 `LedgerState` translates to v10 and survives a v10 serialize
    /// round-trip.
    #[test]
    fn empty_state_translates_and_round_trips() {
        let v9 = ledger_v9::structure::LedgerState::<InMemoryDB>::new("test-network");
        let v10 = translate_ledger_state(v9.clone()).expect("translate");

        assert_eq!(v10.network_id, v9.network_id);
        assert_eq!(v10.reserve_pool, v9.reserve_pool);
        assert_eq!(v10.locked_pool, v9.locked_pool);
        assert_eq!(v10.block_reward_pool, v9.block_reward_pool);

        let mut buf = Vec::new();
        serialize::tagged_serialize(&v10, &mut buf).expect("v10 serialize");
        let v10_rt: ledger_v10::structure::LedgerState<InMemoryDB> =
            serialize::tagged_deserialize(&mut &buf[..]).expect("v10 deserialize");
        assert_eq!(v10_rt.network_id, v10.network_id);
    }

    /// The translation carries dust over: the dust epoch mapping relies on it.
    #[test]
    fn dust_state_is_carried_over() {
        let mut v9 = ledger_v9::structure::LedgerState::<InMemoryDB>::new("test-network");
        let mut dust = (*v9.dust).clone();
        dust.generation.generating_tree_first_free = 7;
        dust.utxo.commitments_first_free = 3;
        v9.dust = midnight_storage_v3::arena::Sp::new(dust);

        let v10 = translate_ledger_state(v9).expect("translate");

        assert_eq!(v10.dust.generation.generating_tree_first_free, 7);
        assert_eq!(v10.dust.utxo.commitments_first_free, 3);
    }
}
