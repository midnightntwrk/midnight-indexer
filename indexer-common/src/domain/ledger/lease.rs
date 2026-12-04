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

use crate::{
    domain::ledger::{ArenaHash, Error},
    infra::{
        ledger_db::v1_1::{LedgerDbRo, get_root_count},
        pool::sqlite::SqlitePool,
    },
};
use midnight_storage_core_v1::DefaultHasher;
use parking_lot::Mutex;
use std::{collections::HashMap, sync::Arc};

/// The leases readers hold on ledger states while reading them.
///
/// A reader with an arena of its own holds lazy pointers into a ledger state that the writer's gc
/// cannot see. While a state is leased, [gc](super::LedgerState::gc) marks from it as if it were
/// persisted, so its nodes are not culled. Once no longer leased, an unpersisted state is culled
/// like any other: by the gc pass that next marks without it, which may be a pass or two later, as
/// a pass continues a marking begun by an earlier one.
#[derive(Debug, Clone)]
pub struct Leases {
    pool: SqlitePool,
    held: Held,
}

impl LedgerDbRo {
    /// Use this ledger DB with leases on the ledger states read through it, which take it over.
    pub fn with_leases(self) -> Leases {
        Leases::new(self.pool)
    }
}

impl Leases {
    /// Leases checked against the ledger DB through the given pool.
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            held: Held::default(),
        }
    }

    /// Lease the ledger state with the given arena root hash, see
    /// [LedgerState::arena_root_hash](super::LedgerState::arena_root_hash), while it is persisted:
    /// its nodes are not culled until the returned lease is dropped. `None` if it is no longer
    /// persisted.
    ///
    /// The lease is taken before the check: a state still persisted at the check cannot have been
    /// culled by a gc pass before it, and every pass after it sees the lease.
    pub async fn lease(&self, root: &ArenaHash<DefaultHasher>) -> Result<Option<Lease>, Error> {
        let lease = self.held.lease(root.to_owned());

        let persisted = get_root_count(&self.pool, root)
            .await
            .map_err(|error| Error::RootCount(error.into()))?
            > 0;

        Ok(persisted.then_some(lease))
    }

    /// The arena root hashes of the leased ledger states, copied so that the lock is not held
    /// while they are used.
    pub fn leased(&self) -> impl Iterator<Item = ArenaHash<DefaultHasher>> {
        self.held
            .0
            .lock()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// A lease on a ledger state, held while reading it; see [Leases].
#[derive(Debug)]
#[must_use = "a lease ends when dropped"]
pub struct Lease {
    held: Held,
    root: ArenaHash<DefaultHasher>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut held = self.held.0.lock();
        let count = held.get_mut(&self.root).expect("a held lease is counted");
        *count -= 1;
        if *count == 0 {
            held.remove(&self.root);
        }
    }
}

/// The arena root hashes of the leased ledger states, each with its number of leases.
#[derive(Debug, Clone, Default)]
struct Held(Arc<Mutex<HashMap<ArenaHash<DefaultHasher>, usize>>>);

impl Held {
    fn lease(&self, root: ArenaHash<DefaultHasher>) -> Lease {
        *self.0.lock().entry(root.clone()).or_default() += 1;
        Lease {
            held: self.clone(),
            root,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::ledger::{ArenaHash, lease::Held},
        infra::ledger_db::v1_1::arena_hash,
    };
    use midnight_storage_core_v1::DefaultHasher;

    fn root(byte: u8) -> ArenaHash<DefaultHasher> {
        arena_hash([byte; 32])
    }

    fn leased(held: &Held) -> Vec<ArenaHash<DefaultHasher>> {
        held.0.lock().keys().cloned().collect()
    }

    #[test]
    fn leases_end_when_dropped() {
        let held = Held::default();

        let lease = held.lease(root(1));
        assert_eq!(leased(&held), [root(1)]);

        drop(lease);
        assert!(leased(&held).is_empty());
    }

    #[test]
    fn a_state_stays_leased_until_its_last_lease_ends() {
        let held = Held::default();

        let first = held.lease(root(1));
        let second = held.lease(root(1));
        drop(first);
        assert_eq!(leased(&held).len(), 1);

        drop(second);
        assert!(leased(&held).is_empty());
    }
}
