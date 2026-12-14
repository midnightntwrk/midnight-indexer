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

// The deprecated ids (`LegacyId`, `Legacy`) are part of this module's API, until they are removed.
#![allow(deprecated)]

use async_graphql::{
    ContextSelectionSet, NewType, OutputType, Positioned, ServerResult, Value,
    parser::types::Field, registry::Registry,
};
use derive_more::Display;
use indexer_common::domain::id::{
    BlockEvent as BlockEventId, ContractAction as ContractActionId, LedgerEvent as LedgerEventId,
    Transaction as TransactionId,
};
use std::borrow::Cow;

/// An id as the API has always exposed it: the wire form of an optional identifier, `0` for none
/// and identifier + 1 for an identifier.
///
/// Identifiers count from zero, while the ids the database used to assign counted from one, and
/// clients pass `0` to mean "from the start". Exposing identifier + 1 keeps both: every id keeps
/// its value and `0` names no item. Transparent in the schema, where it stays an `Int`. An id is
/// made only from an identifier, and read back only as an optional identifier.
#[deprecated = "ids name indexer identifiers; the API replaces them with positions"]
#[derive(Debug, Display, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, NewType)]
pub struct LegacyId(u64);

/// A domain identifier, output as its legacy id: identifier + 1. It is the legacy id in the
/// schema, so a field holds the identifier its resolvers need and outputs the id clients have
/// always seen.
#[deprecated = "ids name indexer identifiers; the API replaces them with positions"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Legacy<I>(pub I);

impl<I: Copy + Send + Sync + Into<LegacyId>> OutputType for Legacy<I> {
    fn type_name() -> Cow<'static, str> {
        LegacyId::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        LegacyId::create_type_info(registry)
    }

    async fn resolve(
        &self,
        cx: &ContextSelectionSet<'_>,
        field: &Positioned<Field>,
    ) -> ServerResult<Value> {
        Into::<LegacyId>::into(self.0).resolve(cx, field).await
    }
}

/// Converts between ids and the identifiers of a kind.
macro_rules! legacy_ids {
    ($($identifier:ident),*) => {$(
        impl From<Option<$identifier>> for LegacyId {
            fn from(identifier: Option<$identifier>) -> Self {
                Self(identifier.map_or(0, |identifier| u64::from(identifier) + 1))
            }
        }

        impl From<$identifier> for LegacyId {
            fn from(identifier: $identifier) -> Self {
                Some(identifier).into()
            }
        }

        impl From<LegacyId> for Option<$identifier> {
            fn from(id: LegacyId) -> Self {
                id.0.checked_sub(1).map($identifier::nth)
            }
        }
    )*};
}

legacy_ids!(TransactionId, ContractActionId, BlockEventId, LedgerEventId);

#[cfg(test)]
mod tests {
    use super::LegacyId;
    use indexer_common::domain::id::Transaction as TransactionId;

    #[test]
    fn ids_are_identifiers_plus_one_and_zero_is_none() {
        assert_eq!(LegacyId::from(TransactionId::nth(0)), LegacyId(1));
        assert_eq!(LegacyId::from(TransactionId::nth(41)), LegacyId(42));
        assert_eq!(LegacyId::from(None::<TransactionId>), LegacyId(0));
        assert_eq!(
            Option::<TransactionId>::from(LegacyId(1)),
            Some(TransactionId::nth(0))
        );
        assert_eq!(
            Option::<TransactionId>::from(LegacyId(42)),
            Some(TransactionId::nth(41))
        );
        assert_eq!(Option::<TransactionId>::from(LegacyId(0)), None);
    }
}
