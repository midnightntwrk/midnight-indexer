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

//! # Guard rail
//!
//! Only ever deserialize in-memory states into [DefaultContractState]. Deserializing into
//! [LedgerDbContractState] would allocate nodes into the *shared* ledger arena, and those spill to
//! disk via storage-core's `flush_cache_evictions_to_db`, where only chain-indexer's `gc()` can
//! reclaim them. This is enforced by construction: [ContractState::deserialize] exists only for
//! [DefaultContractState], and states from the ledger arena are obtained with
//! [LedgerDbContractState::load] instead.

use crate::{
    domain::{
        ContractBalance, ContractMaintenanceAuthority, ContractMaintenanceVerifyingKey,
        LedgerVersion, SerializedContractState, SerializedContractStateKey, VerifyingKeyKind,
        ledger::{Error, TaggedSerializableExt},
    },
    infra::ledger_db::v1_1,
};
use fastrace::trace;
use midnight_coin_structure_v2::coin::TokenType as MidnightTokenType;
use midnight_coin_structure_v3::coin::TokenType as MidnightTokenTypeV9;
use midnight_coin_structure_v4::coin::TokenType as MidnightTokenTypeV10;
use midnight_onchain_runtime_v3::state::ContractState as ContractStateV3;
// v8's maintenance authority committee is `Vec<VerifyingKey>` (Schnorr only). v9 generalised it to
// a `ContractMaintenanceVerifyingKey` enum (Schnorr | ECDSA), re-exported by the v9 runtime.
use midnight_onchain_runtime_v4::state::{
    ContractMaintenanceVerifyingKey as ContractMaintenanceVerifyingKeyV4,
    ContractState as ContractStateV4,
};
// v10 keeps v9's maintenance authority shape.
use midnight_onchain_runtime_v5::state::{
    ContractMaintenanceVerifyingKey as ContractMaintenanceVerifyingKeyV5,
    ContractState as ContractStateV5,
};
use midnight_serialize_v1::{GLOBAL_TAG, Tagged, tagged_deserialize};
use midnight_storage_core_v1::{
    DefaultDB,
    arena::{ArenaHash, Sp, TypedArenaKey},
    db::DB,
    storage::default_storage,
};
use std::{
    fmt::{self, Debug},
    sync::LazyLock,
};

/// Hasher of the ledger DB, shared by every arena key this module deals with.
type Hasher = <v1_1::LedgerDb as DB>::Hasher;

/// A contract state deserialized from bytes into the in-memory arena. See the module-level guard
/// rail.
pub type DefaultContractState = ContractState<DefaultDB>;

/// A contract state resident in the persistent ledger arena.
pub type LedgerDbContractState = ContractState<v1_1::LedgerDb>;

/// Facade for `ContractState` from `midnight_ledger` across supported (protocol) versions.
///
/// Holds the arena pointer rather than the value: re-serializing through the pointer is
/// byte-identical to re-serializing the value — the derived `Serializable` of a `Storable` goes
/// through `Sp::new(self.clone())` — but avoids the clone and, more importantly, the
/// re-allocation into the arena that comes with it. Field reads go through `Deref`, which forces
/// only the root node; children stay lazy until touched.
///
/// The type parameter is not defaulted away in expression position, so use the
/// [DefaultContractState] and [LedgerDbContractState] aliases at call sites.
pub enum ContractState<D: DB = DefaultDB> {
    V3(Sp<ContractStateV3<D>, D>),
    V4(Sp<ContractStateV4<D>, D>),
    V5(Sp<ContractStateV5<D>, D>),
}

// `Debug` and `Clone` are written out rather than derived: deriving would add `D: Debug` and
// `D: Clone` bounds, which the DB types do not satisfy.
impl<D: DB> Debug for ContractState<D> {
    /// Deliberately does not force the arena pointer — printing a contract state would otherwise
    /// fault in its whole DAG.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (variant, hash) = match self {
            Self::V3(state) => ("V3", state.hash()),
            Self::V4(state) => ("V4", state.hash()),
            Self::V5(state) => ("V5", state.hash()),
        };

        write!(
            f,
            "ContractState::{variant}({})",
            const_hex::encode(hash.0.as_slice())
        )
    }
}

impl<D: DB> Clone for ContractState<D> {
    fn clone(&self) -> Self {
        match self {
            Self::V3(state) => Self::V3(state.clone()),
            Self::V4(state) => Self::V4(state.clone()),
            Self::V5(state) => Self::V5(state.clone()),
        }
    }
}

impl<D: DB> ContractState<D> {
    /// Tagged-serialize this contract state. Byte-identical to the DAG stored in the arena:
    /// storage-core walks the on-disk node payloads in deterministic topological order, without
    /// rehashing or recomputing annotations.
    #[trace]
    pub fn serialize(&self) -> Result<SerializedContractState, Error> {
        match self {
            Self::V3(state) => state
                .tagged_serialize()
                .map_err(|error| Error::Serialize("ContractStateV8", error)),
            Self::V4(state) => state
                .tagged_serialize()
                .map_err(|error| Error::Serialize("ContractStateV9", error)),
            Self::V5(state) => state
                .tagged_serialize()
                .map_err(|error| Error::Serialize("ContractStateV10", error)),
        }
    }

    /// Get the positive unshielded token balances for this contract.
    ///
    /// Shielded and DUST keys can also appear in the balance map, but they are not unshielded
    /// balances and their tagged encodings do not fit [TokenType](crate::domain::TokenType), so
    /// they are skipped rather than failing the whole block.
    pub fn balances(&self) -> Vec<ContractBalance> {
        match self {
            Self::V3(contract_state) => contract_state
                .balance
                .iter()
                .filter_map(|entry| {
                    // Read via deref: `Sp::into_inner` returns `None` for lazy or shared entries,
                    // silently dropping all balances.
                    let (token_type, amount) = &*entry;
                    let (token_type, amount) = (**token_type, **amount);

                    // Exhaustive, so a new token type variant has to be handled explicitly.
                    match token_type {
                        MidnightTokenType::Unshielded(unshielded) if amount > 0 => {
                            Some(ContractBalance {
                                token_type: unshielded.0.0.into(),
                                amount,
                            })
                        }

                        MidnightTokenType::Unshielded(_)
                        | MidnightTokenType::Shielded(_)
                        | MidnightTokenType::Dust => None,
                    }
                })
                .collect(),

            Self::V4(contract_state) => contract_state
                .balance
                .iter()
                .filter_map(|entry| {
                    // Read via deref: `Sp::into_inner` returns `None` for lazy or shared entries,
                    // silently dropping all balances.
                    let (token_type, amount) = &*entry;
                    let (token_type, amount) = (**token_type, **amount);

                    // Exhaustive, so a new token type variant has to be handled explicitly.
                    match token_type {
                        MidnightTokenTypeV9::Unshielded(unshielded) if amount > 0 => {
                            Some(ContractBalance {
                                token_type: unshielded.0.0.into(),
                                amount,
                            })
                        }

                        MidnightTokenTypeV9::Unshielded(_)
                        | MidnightTokenTypeV9::Shielded(_)
                        | MidnightTokenTypeV9::Dust => None,
                    }
                })
                .collect(),
            Self::V5(contract_state) => contract_state
                .balance
                .iter()
                .filter_map(|entry| {
                    // Read via deref: `Sp::into_inner` returns `None` for lazy or shared entries,
                    // silently dropping all balances.
                    let (token_type, amount) = &*entry;
                    let (token_type, amount) = (**token_type, **amount);

                    // Exhaustive, so a new token type variant has to be handled explicitly.
                    match token_type {
                        MidnightTokenTypeV10::Unshielded(unshielded) if amount > 0 => {
                            Some(ContractBalance {
                                token_type: unshielded.0.0.into(),
                                amount,
                            })
                        }

                        MidnightTokenTypeV10::Unshielded(_)
                        | MidnightTokenTypeV10::Shielded(_)
                        | MidnightTokenTypeV10::Dust => None,
                    }
                })
                .collect(),
        }
    }

    /// Get the maintenance authority for this contract.
    ///
    /// `ContractMaintenanceAuthority` is inline in the contract state's own node payload, so on a
    /// lazily loaded state this forces the root node alone.
    pub fn maintenance_authority(&self) -> Result<ContractMaintenanceAuthority, Error> {
        match self {
            Self::V3(contract_state) => {
                let authority = &contract_state.maintenance_authority;
                // v8 committee keys are all Schnorr (`Vec<VerifyingKey>`, no scheme tag).
                let committee = authority
                    .committee
                    .iter()
                    .map(|key| {
                        let key = key
                            .tagged_serialize()
                            .map_err(|error| Error::Serialize("VerifyingKeyV8", error))?;
                        Ok(ContractMaintenanceVerifyingKey {
                            kind: VerifyingKeyKind::Schnorr,
                            key,
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;

                Ok(ContractMaintenanceAuthority {
                    committee,
                    threshold: authority.threshold,
                    counter: authority.counter,
                })
            }

            Self::V4(contract_state) => {
                let authority = &contract_state.maintenance_authority;
                let committee = authority
                    .committee
                    .iter()
                    .map(|key| {
                        let (kind, key) = match key {
                            ContractMaintenanceVerifyingKeyV4::Schnorr(key) => {
                                (VerifyingKeyKind::Schnorr, key.tagged_serialize())
                            }
                            ContractMaintenanceVerifyingKeyV4::ECDSA(key) => {
                                (VerifyingKeyKind::Ecdsa, key.tagged_serialize())
                            }
                        };
                        let key = key.map_err(|error| Error::Serialize("VerifyingKeyV9", error))?;
                        Ok(ContractMaintenanceVerifyingKey { kind, key })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;

                Ok(ContractMaintenanceAuthority {
                    committee,
                    threshold: authority.threshold,
                    counter: authority.counter,
                })
            }
            Self::V5(contract_state) => {
                let authority = &contract_state.maintenance_authority;
                let committee = authority
                    .committee
                    .iter()
                    .map(|key| {
                        let (kind, key) = match key {
                            ContractMaintenanceVerifyingKeyV5::Schnorr(key) => {
                                (VerifyingKeyKind::Schnorr, key.tagged_serialize())
                            }
                            ContractMaintenanceVerifyingKeyV5::ECDSA(key) => {
                                (VerifyingKeyKind::Ecdsa, key.tagged_serialize())
                            }
                        };
                        let key =
                            key.map_err(|error| Error::Serialize("VerifyingKeyV10", error))?;
                        Ok(ContractMaintenanceVerifyingKey { kind, key })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;

                Ok(ContractMaintenanceAuthority {
                    committee,
                    threshold: authority.threshold,
                    counter: authority.counter,
                })
            }
        }
    }
}

impl DefaultContractState {
    /// Deserialize the given serialized contract state using the given protocol version, into the
    /// in-memory arena. See the module-level guard rail for why this is limited to [DefaultDB].
    #[trace(properties = { "ledger_version": "{ledger_version}" })]
    pub fn deserialize(
        contract_state: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        let contract_state = match ledger_version {
            LedgerVersion::V8 => {
                let contract_state = tagged_deserialize(&mut contract_state.as_ref())
                    .map_err(|error| Error::Deserialize("ContractStateV8", error))?;
                Self::V3(contract_state)
            }
            LedgerVersion::V9 => {
                let contract_state = tagged_deserialize(&mut contract_state.as_ref())
                    .map_err(|error| Error::Deserialize("ContractStateV9", error))?;
                Self::V4(contract_state)
            }
            LedgerVersion::V10 => {
                let contract_state = tagged_deserialize(&mut contract_state.as_ref())
                    .map_err(|error| Error::Deserialize("ContractStateV10", error))?;
                Self::V5(contract_state)
            }
        };

        Ok(contract_state)
    }
}

impl<D: DB> ContractState<D> {
    /// Load the contract state at the given arena key, faulting in nodes only as they are
    /// touched. Use this for reads of individual fields, e.g. the maintenance authority.
    ///
    /// The caller must have established that the key is loadable, e.g. via
    /// [crate::domain::ledger::LedgerState::contract_state_loadable]: a missing node panics
    /// inside storage-core rather than erroring.
    #[trace]
    pub fn load(key: &SerializedContractStateKey) -> Result<Self, Error> {
        Self::load_with_prefetch(key, false)
    }

    /// Load the contract state at the given arena key, breadth-first prefetching its whole DAG
    /// first. Use this before re-serializing the state, which touches every node: `pre_fetch`
    /// issues one batched query per DAG level, whereas faulting nodes in one at a time is one
    /// round trip per node.
    ///
    /// Note that `pre_fetch` truncates its walk at the configured `cache_max_nodes`, so a state
    /// larger than the cache is only partially prefetched.
    #[trace]
    pub fn load_prefetched(key: &SerializedContractStateKey) -> Result<Self, Error> {
        Self::load_with_prefetch(key, true)
    }

    fn load_with_prefetch(key: &SerializedContractStateKey, prefetch: bool) -> Result<Self, Error> {
        let storage = default_storage::<D>();

        match ContractStateArenaKey::<D>::deserialize(key)? {
            ContractStateArenaKey::V3(arena_key) => {
                if prefetch {
                    storage.with_backend(|b| b.pre_fetch(arena_key.key.hash(), None, true));
                }
                let contract_state = storage
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadContractState(key.to_owned(), error))?;

                Ok(Self::V3(contract_state))
            }

            ContractStateArenaKey::V4(arena_key) => {
                if prefetch {
                    storage.with_backend(|b| b.pre_fetch(arena_key.key.hash(), None, true));
                }
                let contract_state = storage
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadContractState(key.to_owned(), error))?;

                Ok(Self::V4(contract_state))
            }
            ContractStateArenaKey::V5(arena_key) => {
                if prefetch {
                    storage.with_backend(|b| b.pre_fetch(arena_key.key.hash(), None, true));
                }
                let contract_state = storage
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadContractState(key.to_owned(), error))?;

                Ok(Self::V5(contract_state))
            }
        }
    }
}

/// The arena key of a contract state, discriminated by the ledger version it was written under.
///
/// The discrimination comes from the key's own tag: `Tagged for TypedArenaKey` yields
/// `storage-key(<inner tag>)`, and the two `ContractState` versions tag themselves
/// `contract-state[v6]`, `contract-state[v8]` and `contract-state[v9]`. That matters because arena node payloads carry
/// no version tag and the two layouts are not compatible — `ContractMaintenanceAuthority` went
/// from `Vec<VerifyingKey>` to `Vec<ContractMaintenanceVerifyingKey>`, an enum with a discriminant
/// byte.
pub(super) enum ContractStateArenaKey<D: DB = v1_1::LedgerDb> {
    V3(TypedArenaKey<ContractStateV3<D>, D::Hasher>),
    V4(TypedArenaKey<ContractStateV4<D>, D::Hasher>),
    V5(TypedArenaKey<ContractStateV5<D>, D::Hasher>),
}

impl<D: DB> ContractStateArenaKey<D> {
    pub(super) fn deserialize(key: &SerializedContractStateKey) -> Result<Self, Error> {
        if key.starts_with(V3_TAG.as_bytes()) {
            let arena_key = tagged_deserialize(&mut key.as_ref())
                .map_err(|error| Error::Deserialize("ContractStateKeyV8", error))?;

            Ok(Self::V3(arena_key))
        } else if key.starts_with(V4_TAG.as_bytes()) {
            let arena_key = tagged_deserialize(&mut key.as_ref())
                .map_err(|error| Error::Deserialize("ContractStateKeyV9", error))?;

            Ok(Self::V4(arena_key))
        } else if key.starts_with(V5_TAG.as_bytes()) {
            let arena_key = tagged_deserialize(&mut key.as_ref())
                .map_err(|error| Error::Deserialize("ContractStateKeyV10", error))?;

            Ok(Self::V5(arena_key))
        } else {
            Err(Error::UnknownContractStateKeyTag(key.to_owned()))
        }
    }

    pub(super) fn hash(&self) -> &ArenaHash<D::Hasher> {
        match self {
            Self::V3(arena_key) => arena_key.key.hash(),
            Self::V4(arena_key) => arena_key.key.hash(),
            Self::V5(arena_key) => arena_key.key.hash(),
        }
    }
}

/// The root of a stored contract state: the hash its key refers to.
impl TryFrom<&SerializedContractStateKey> for ArenaHash<Hasher> {
    type Error = Error;

    fn try_from(key: &SerializedContractStateKey) -> Result<Self, Error> {
        Ok(ContractStateArenaKey::<v1_1::LedgerDb>::deserialize(key)?
            .hash()
            .to_owned())
    }
}

/// The tag prefix `tagged_serialize` writes ahead of a V8 contract state key.
static V3_TAG: LazyLock<String> =
    LazyLock::new(tag_prefix::<TypedArenaKey<ContractStateV3<v1_1::LedgerDb>, Hasher>>);

/// The tag prefix `tagged_serialize` writes ahead of a V9 contract state key.
static V4_TAG: LazyLock<String> =
    LazyLock::new(tag_prefix::<TypedArenaKey<ContractStateV4<v1_1::LedgerDb>, Hasher>>);

/// The tag prefix `tagged_serialize` writes ahead of a V10 contract state key.
static V5_TAG: LazyLock<String> =
    LazyLock::new(tag_prefix::<TypedArenaKey<ContractStateV5<v1_1::LedgerDb>, Hasher>>);

fn tag_prefix<T>() -> String
where
    T: Tagged,
{
    format!("{GLOBAL_TAG}{}:", T::tag())
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            ByteArray, ContractBalance, LedgerVersion, TokenType,
            ledger::{DefaultContractState, TaggedSerializableExt},
        },
        infra::ledger_db::v1_1,
    };
    use midnight_base_crypto_v1::hash::HashOutput;
    use midnight_coin_structure_v2::coin::{
        ShieldedTokenType, TokenType as MidnightTokenType, UnshieldedTokenType,
    };
    use midnight_coin_structure_v3::coin::{
        ShieldedTokenType as ShieldedTokenTypeV9, TokenType as MidnightTokenTypeV9,
        UnshieldedTokenType as UnshieldedTokenTypeV9,
    };
    use midnight_onchain_runtime_v3::state::ContractState as ContractStateV3;
    use midnight_onchain_runtime_v4::state::ContractState as ContractStateV4;
    use midnight_storage_core_v1::{DefaultDB, arena::Sp};
    use std::fmt::Debug;

    type ContractStateArenaKey = super::ContractStateArenaKey<v1_1::LedgerDb>;

    #[test]
    fn test_balances_v8() {
        let unshielded =
            MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput(TOKEN_TYPE.0)));
        let shielded = MidnightTokenType::Shielded(ShieldedTokenType(HashOutput([8; 32])));
        let dust = MidnightTokenType::Dust;

        let cases = [
            (vec![], vec![]),
            (vec![(unshielded, AMOUNT)], vec![AMOUNT]),
            (vec![(unshielded, 0)], vec![]),
            (vec![(shielded, AMOUNT)], vec![]),
            (vec![(dust, AMOUNT)], vec![]),
            (
                vec![(unshielded, AMOUNT), (shielded, AMOUNT), (dust, AMOUNT)],
                vec![AMOUNT],
            ),
        ];

        for (entries, expected) in cases {
            let mut contract_state = ContractStateV3::<DefaultDB>::default();
            contract_state.balance = entries
                .iter()
                .fold(contract_state.balance, |balance, (token_type, amount)| {
                    balance.insert(*token_type, *amount)
                });

            let balances = DefaultContractState::V3(Sp::new(contract_state)).balances();

            assert_balances(&balances, &expected, &entries);
        }
    }

    #[test]
    fn test_balances_v9() {
        let unshielded =
            MidnightTokenTypeV9::Unshielded(UnshieldedTokenTypeV9(HashOutput(TOKEN_TYPE.0)));
        let shielded = MidnightTokenTypeV9::Shielded(ShieldedTokenTypeV9(HashOutput([8; 32])));
        let dust = MidnightTokenTypeV9::Dust;

        let cases = [
            (vec![], vec![]),
            (vec![(unshielded, AMOUNT)], vec![AMOUNT]),
            (vec![(unshielded, 0)], vec![]),
            (vec![(shielded, AMOUNT)], vec![]),
            (vec![(dust, AMOUNT)], vec![]),
            (
                vec![(unshielded, AMOUNT), (shielded, AMOUNT), (dust, AMOUNT)],
                vec![AMOUNT],
            ),
        ];

        for (entries, expected) in cases {
            let mut contract_state = ContractStateV4::<DefaultDB>::default();
            contract_state.balance = entries
                .iter()
                .fold(contract_state.balance, |balance, (token_type, amount)| {
                    balance.insert(*token_type, *amount)
                });

            let balances = DefaultContractState::V4(Sp::new(contract_state)).balances();

            assert_balances(&balances, &expected, &entries);
        }
    }

    /// Every expected balance is for [TOKEN_TYPE], so only the amounts need listing.
    fn assert_balances(balances: &[ContractBalance], expected: &[u128], entries: &impl Debug) {
        let amounts = balances
            .iter()
            .map(|balance| balance.amount)
            .collect::<Vec<_>>();
        assert_eq!(amounts, expected, "amounts for {entries:?}");
        assert!(
            balances
                .iter()
                .all(|balance| balance.token_type == TOKEN_TYPE),
            "token types for {entries:?}"
        );
    }

    /// Round-tripping a state through the in-memory arena must reproduce the exact input bytes;
    /// this is the property the whole key-instead-of-blob change rests on, minus the persistence.
    #[test]
    fn serialize_round_trips_v8() {
        let mut contract_state = ContractStateV3::<DefaultDB>::default();
        contract_state.balance = contract_state.balance.insert(
            MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput(TOKEN_TYPE.0))),
            AMOUNT,
        );
        let expected = contract_state
            .tagged_serialize()
            .expect("contract state can be serialized");

        let serialized = DefaultContractState::deserialize(&expected, LedgerVersion::V8)
            .expect("contract state can be deserialized")
            .serialize()
            .expect("contract state can be serialized");

        assert_eq!(serialized, expected);
    }

    #[test]
    fn serialize_round_trips_v9() {
        let mut contract_state = ContractStateV4::<DefaultDB>::default();
        contract_state.balance = contract_state.balance.insert(
            MidnightTokenTypeV9::Unshielded(UnshieldedTokenTypeV9(HashOutput(TOKEN_TYPE.0))),
            AMOUNT,
        );
        let expected = contract_state
            .tagged_serialize()
            .expect("contract state can be serialized");

        let serialized = DefaultContractState::deserialize(&expected, LedgerVersion::V9)
            .expect("contract state can be deserialized")
            .serialize()
            .expect("contract state can be serialized");

        assert_eq!(serialized, expected);
    }

    /// The two contract state versions must be distinguishable from their keys alone, because the
    /// arena node payloads they point at carry no version tag.
    #[test]
    fn contract_state_key_tags_are_distinct() {
        let v3 = super::tag_prefix::<
            midnight_storage_core_v1::arena::TypedArenaKey<
                ContractStateV3<crate::infra::ledger_db::v1_1::LedgerDb>,
                super::Hasher,
            >,
        >();
        let v4 = super::tag_prefix::<
            midnight_storage_core_v1::arena::TypedArenaKey<
                ContractStateV4<crate::infra::ledger_db::v1_1::LedgerDb>,
                super::Hasher,
            >,
        >();

        assert_ne!(v3, v4);
        assert!(v3.contains("storage-key"));
        assert!(v4.contains("storage-key"));
    }

    /// An unrecognised tag must be refused rather than silently read as one of the known versions.
    #[test]
    fn unknown_contract_state_key_tag_is_rejected() {
        let key = b"midnight:storage-key(nonsense[v1]):".to_vec().into();
        assert!(ContractStateArenaKey::deserialize(&key).is_err());
    }

    const TOKEN_TYPE: TokenType = ByteArray([7; 32]);
    const AMOUNT: u128 = 1_000_000;
}
