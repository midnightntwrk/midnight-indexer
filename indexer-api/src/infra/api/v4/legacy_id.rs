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

use async_graphql::NewType;

/// An id as the API has always exposed it: a key plus one.
///
/// Keys count from zero, while the ids the database used to assign counted from one, and clients
/// pass `0` to mean "from the start". Exposing key + 1 keeps both: every id keeps its value and `0`
/// names no item. Transparent in the schema, where it stays an `Int`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, NewType)]
pub struct LegacyId(pub u64);

impl LegacyId {
    /// The id of the item with the given key.
    pub fn from_key(key: u64) -> Self {
        Self(key + 1)
    }

    /// The key of the item this id was made for with [LegacyId::from_key]. An id from a client
    /// goes through [LegacyId::to_key] instead.
    pub fn key(self) -> u64 {
        self.0 - 1
    }

    /// The key right after the item with this id, where a stream resuming after it starts; `0`
    /// for the id `0`, which names no item.
    pub fn after_key(self) -> u64 {
        self.0
    }

    /// The key of the item with this id; `None` for `0`, which means "from the start".
    pub fn to_key(self) -> Option<u64> {
        self.0.checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::LegacyId;

    #[test]
    fn ids_are_keys_plus_one_and_zero_is_the_start() {
        assert_eq!(LegacyId::from_key(0), LegacyId(1));
        assert_eq!(LegacyId::from_key(41), LegacyId(42));
        assert_eq!(LegacyId(1).to_key(), Some(0));
        assert_eq!(LegacyId(42).to_key(), Some(41));
        assert_eq!(LegacyId(0).to_key(), None);
        assert_eq!(LegacyId::from_key(7).to_key(), Some(7));
        assert_eq!(LegacyId::from_key(7).key(), 7);
        assert_eq!(LegacyId::from_key(7).after_key(), 8);
        assert_eq!(LegacyId(0).after_key(), 0);
    }
}
