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
    domain::{
        AddressOrContract, ApplyRegularTransactionOutcome, ApplySystemTransactionOutcome,
        ByteArray, ByteVec, IntentHash, LedgerEvent, LedgerEventAttributes, LedgerVersion,
        NetworkId, Nonce, SerializedContractAddress, SerializedContractStateKey,
        SerializedLedgerParameters, SerializedLedgerStateKey, SerializedTransaction,
        SerializedZswapMerkleTreeRoot, SerializedZswapState, SerializedZswapStateKey, TokenType,
        TransactionResult, UnshieldedAddress, UnshieldedUtxo,
        bridge::BridgeClaim,
        dust::{self},
        ledger::{
            ContractState, ContractZswapState, Error, IntentV8, IntentV9, IntentV10,
            LedgerDbContractState, Pin, SerializableExt, TaggedSerializableExt, TransactionV8,
            TransactionV9, TransactionV10, ZswapStateExt,
            contract_state::ContractStateArenaKey,
            state_key::{NodeLedgerV8, NodeLedgerV9, NodeLedgerV10},
        },
    },
    infra::ledger_db::v1_1,
};
use fastrace::trace;
use itertools::Itertools;
use log::{error, info, warn};
use midnight_base_crypto_v1::{
    cost_model::{FixedPoint, NormalizedCost, SyntheticCost},
    hash::{HashOutput, persistent_commit},
    time::Timestamp,
};
use midnight_coin_structure_v2::{
    coin::{NIGHT, TokenType as LedgerTokenType, UnshieldedTokenType, UserAddress},
    contract::ContractAddress as ContractAddressV8,
};
use midnight_coin_structure_v3::{
    coin::{
        NIGHT as NIGHT_V9, UnshieldedTokenType as UnshieldedTokenTypeV9,
        UserAddress as UserAddressV9,
    },
    contract::ContractAddress as ContractAddressV9,
};
use midnight_coin_structure_v4::{
    coin::{
        NIGHT as NIGHT_V10, UnshieldedTokenType as UnshieldedTokenTypeV10,
        UserAddress as UserAddressV10,
    },
    contract::ContractAddress as ContractAddressV10,
};
use midnight_ledger_v8::{
    dust::{
        DustGenerationInfo as DustGenerationInfoV8, InitialNonce as InitialNonceV8,
        QualifiedDustOutput as QualifiedDustOutputV8,
    },
    events::{Event as EventV8, EventDetails as EventDetailsV8},
    semantics::{
        TransactionContext as TransactionContextV8, TransactionResult as TransactionResultV8,
    },
    structure::{
        LedgerParameters as LedgerParametersV8, LedgerState as LedgerStateV8,
        OutputInstructionUnshielded as OutputInstructionUnshieldedV8,
        SystemTransaction as SystemTransactionV8, Utxo as UtxoV8,
    },
    verify::WellFormedStrictness as WellFormedStrictnessV8,
};
use midnight_ledger_v9::{
    dust::{
        DustGenerationInfo as DustGenerationInfoV9, InitialNonce as InitialNonceV9,
        QualifiedDustOutput as QualifiedDustOutputV9,
    },
    error::FeeCalculationError as FeeCalculationErrorV9,
    events::{Event as EventV9, EventDetails as EventDetailsV9},
    semantics::{
        TransactionContext as TransactionContextV9, TransactionResult as TransactionResultV9,
    },
    structure::{
        ClaimKind as ClaimKindV9, LedgerParameters as LedgerParametersV9,
        LedgerState as LedgerStateV9, OutputInstructionUnshielded as OutputInstructionUnshieldedV9,
        SPECKS_PER_DUST as SPECKS_PER_DUST_V9, SystemTransaction as SystemTransactionV9,
        Utxo as UtxoV9,
    },
    verify::WellFormedStrictness as WellFormedStrictnessV9,
};
use midnight_ledger_v10::{
    dust::{
        DustGenerationInfo as DustGenerationInfoV10, InitialNonce as InitialNonceV10,
        QualifiedDustOutput as QualifiedDustOutputV10,
    },
    error::FeeCalculationError as FeeCalculationErrorV10,
    events::{Event as EventV10, EventDetails as EventDetailsV10},
    semantics::{
        TransactionContext as TransactionContextV10, TransactionResult as TransactionResultV10,
    },
    structure::{
        ClaimKind as ClaimKindV10, LedgerParameters as LedgerParametersV10,
        LedgerState as LedgerStateV10,
        OutputInstructionUnshielded as OutputInstructionUnshieldedV10,
        SPECKS_PER_DUST as SPECKS_PER_DUST_V10, SystemTransaction as SystemTransactionV10,
        Utxo as UtxoV10,
    },
    verify::WellFormedStrictness as WellFormedStrictnessV10,
};
use midnight_onchain_runtime_v3::context::BlockContext as BlockContextV3;
use midnight_onchain_runtime_v4::{
    context::BlockContext as BlockContextV4,
    ops::{LogEventType, VersionedLogItem},
    state::{EntryPointBuf, StateValue},
};
use midnight_onchain_runtime_v5::{
    context::BlockContext as BlockContextV5,
    ops::{LogEventType as LogEventTypeV10, VersionedLogItem as VersionedLogItemV10},
    state::{EntryPointBuf as EntryPointBufV10, StateValue as StateValueV10},
};
use midnight_serialize_v1::{Deserializable, tagged_deserialize};
/// The hash a ledger DB node is stored under, such as a gc root's.
pub use midnight_storage_core_v1::arena::ArenaHash;
use midnight_storage_core_v1::{
    DefaultHasher, Storage,
    arena::{Sp, TypedArenaKey},
    backend::StorageBackend,
    db::DB,
    storage::default_storage,
};
use midnight_transient_crypto_v2::merkle_tree::{
    MerkleTreeCollapsedUpdate, MerkleTreeDigest, TreeInsertionPath,
};
use midnight_transient_crypto_v3::merkle_tree::{
    MerkleTreeCollapsedUpdate as MerkleTreeCollapsedUpdateV9,
    MerkleTreeDigest as MerkleTreeDigestV9, TreeInsertionPath as TreeInsertionPathV9,
};
use midnight_transient_crypto_v4::merkle_tree::{
    MerkleTreeCollapsedUpdate as MerkleTreeCollapsedUpdateV10,
    MerkleTreeDigest as MerkleTreeDigestV10, TreeInsertionPath as TreeInsertionPathV10,
};
use midnight_zswap_v8::ledger::State as ZswapStateV8;
use midnight_zswap_v9::ledger::State as ZswapStateV9;
use midnight_zswap_v10::ledger::State as ZswapStateV10;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    ops::Deref,
    sync::LazyLock,
};

const OUTPUT_INDEX_ZERO: u32 = 0;

/// Canonical serialized payload sizes per `LogEventType` variant. The address in the Unshielded
/// Spend/Receive/Burn events is `Either<ZswapCoinPublicKey, ContractAddress>`, which Compact
/// serialises as 65 bytes (`[is_left:1][left:32][right:32]`, both variant slots present; see
/// `take_either_address`). Per MIP-0002, Spend/Receive then carry `domain_sep` (32) + `token_type`
/// (32) + `amount` (16) = 145; Burn has no `domain_sep`, so `65 + 32 + 16 = 113`. `UnshieldedMint`
/// has a `domain_sep` in place of the address (`32 + 32 + 16 = 80`).
const SHIELDED_SPEND_SIZE: usize = 32;
const SHIELDED_RECEIVE_SIZE: usize = 578; // 32 + (1 + 512) + (1 + 32).
const SHIELDED_MINT_SIZE: usize = 81; // 32 + 32 + (1 + 16).
const SHIELDED_BURN_SIZE: usize = 49; // 32 + (1 + 16).
const UNSHIELDED_SPEND_SIZE: usize = 145; // (1 + 32 + 32) + 32 + 32 + 16.
const UNSHIELDED_RECEIVE_SIZE: usize = 145; // (1 + 32 + 32) + 32 + 32 + 16.
const UNSHIELDED_MINT_SIZE: usize = 80; // 32 + 32 + 16.
const UNSHIELDED_BURN_SIZE: usize = 113; // (1 + 32 + 32) + 32 + 16.
const MISC_SIZE: usize = 288; // 32 + 256.

const BYTES_32_SIZE: usize = 32;
const UINT_128_SIZE: usize = 16;
const EITHER_SIZE: usize = 1 + 2 * BYTES_32_SIZE; // is_left + left(32) + right(32).
const MAYBE_512_SIZE: usize = 1 + 512;

static STRICTNESS_V8: LazyLock<WellFormedStrictnessV8> = LazyLock::new(|| {
    let mut strictness = WellFormedStrictnessV8::default();
    strictness.enforce_balancing = false;
    strictness
});

static STRICTNESS_V9: LazyLock<WellFormedStrictnessV9> = LazyLock::new(|| {
    let mut strictness = WellFormedStrictnessV9::default();
    strictness.enforce_balancing = false;
    strictness
});

static STRICTNESS_V10: LazyLock<WellFormedStrictnessV10> = LazyLock::new(|| {
    let mut strictness = WellFormedStrictnessV10::default();
    strictness.enforce_balancing = false;
    strictness
});

/// A ledger state, of any ledger version, on the ledger arena behind `D`: the writer's
/// [v1_1::LedgerDb] by default, or the read-only [v1_1::LedgerDbRo], on which only the loading and
/// reading methods exist.
#[derive(Debug)]
pub enum LedgerState<D: DB = v1_1::LedgerDb> {
    V8 {
        ledger_state: LedgerStateV8<D>,
        block_fullness: SyntheticCost,
    },
    V9 {
        ledger_state: LedgerStateV9<D>,
        // base-crypto is unified at 1.1.0 across v8 and v9, so the cost model
        // types (incl. SyntheticCost) are shared with the V8 variant.
        block_fullness: SyntheticCost,
    },
    V10 {
        ledger_state: LedgerStateV10<D>,
        // base-crypto stays at 1.1.x for v10 too, so `SyntheticCost` is still shared.
        block_fullness: SyntheticCost,
    },
}

/// Leaf indices of each contract's entries in a ledger state's zswap commitment tree, by contract
/// address.
///
/// It covers the leaves below the tree's `first_free` when it last caught up. Commitment tree
/// leaves are never removed, so indices are only ever added.
#[derive(Debug, Default)]
pub struct ContractZswapIndices {
    // The commitment tree's `first_free` when the indices last caught up; leaves below it are indexed.
    first_free: u64,
    // Each contract's leaf indices, ascending.
    indices: HashMap<SerializedContractAddress, Vec<u64>>,
}

impl ContractZswapIndices {
    fn get(&self, address: &SerializedContractAddress) -> &[u64] {
        self.indices.get(address).map_or(&[], Vec::as_slice)
    }
}

// By hand rather than derived: a derive would require `D: Clone + PartialEq`, which neither ledger DB
// is; the states themselves are.
impl<D: DB> Clone for LedgerState<D> {
    fn clone(&self) -> Self {
        match self {
            Self::V8 {
                ledger_state,
                block_fullness,
            } => Self::V8 {
                ledger_state: ledger_state.clone(),
                block_fullness: *block_fullness,
            },
            Self::V9 {
                ledger_state,
                block_fullness,
            } => Self::V9 {
                ledger_state: ledger_state.clone(),
                block_fullness: *block_fullness,
            },
            Self::V10 {
                ledger_state,
                block_fullness,
            } => Self::V10 {
                ledger_state: ledger_state.clone(),
                block_fullness: *block_fullness,
            },
        }
    }
}

impl<D: DB> PartialEq for LedgerState<D> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::V8 {
                    ledger_state,
                    block_fullness,
                },
                Self::V8 {
                    ledger_state: other_ledger_state,
                    block_fullness: other_block_fullness,
                },
            ) => ledger_state == other_ledger_state && block_fullness == other_block_fullness,
            (
                Self::V9 {
                    ledger_state,
                    block_fullness,
                },
                Self::V9 {
                    ledger_state: other_ledger_state,
                    block_fullness: other_block_fullness,
                },
            ) => ledger_state == other_ledger_state && block_fullness == other_block_fullness,
            (
                Self::V10 {
                    ledger_state,
                    block_fullness,
                },
                Self::V10 {
                    ledger_state: other_ledger_state,
                    block_fullness: other_block_fullness,
                },
            ) => ledger_state == other_ledger_state && block_fullness == other_block_fullness,
            _ => false,
        }
    }
}

impl<D: DB> Eq for LedgerState<D> {}

impl LedgerState<v1_1::LedgerDb> {
    #[allow(missing_docs)]
    pub fn new(network_id: NetworkId, ledger_version: LedgerVersion) -> Result<Self, Error> {
        let ledger_state = match ledger_version {
            LedgerVersion::V8 => Self::V8 {
                ledger_state: LedgerStateV8::new(network_id),
                block_fullness: Default::default(),
            },
            LedgerVersion::V9 => Self::V9 {
                ledger_state: LedgerStateV9::new(network_id),
                block_fullness: Default::default(),
            },
            LedgerVersion::V10 => Self::V10 {
                ledger_state: LedgerStateV10::new(network_id),
                block_fullness: Default::default(),
            },
        };

        Ok(ledger_state)
    }

    /// Create a [LedgerState] by deserializing the genesis ledger state from system properties.
    pub fn from_genesis(
        raw: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        match ledger_version {
            LedgerVersion::V8 => {
                let ledger_state =
                    tagged_deserialize::<LedgerStateV8<v1_1::LedgerDb>>(&mut raw.as_ref())
                        .map_err(|error| Error::Deserialize("GenesisLedgerStateV8", error))?;

                let treasury_night = ledger_state
                    .treasury
                    .get(&LedgerTokenType::Unshielded(NIGHT))
                    .copied()
                    .unwrap_or(0);

                info!(
                    locked_pool = ledger_state.locked_pool,
                    reserve_pool = ledger_state.reserve_pool,
                    treasury_night;
                    "deserialized genesis ledger state"
                );

                Ok(Self::V8 {
                    ledger_state,
                    block_fullness: Default::default(),
                })
            }

            LedgerVersion::V9 => {
                let ledger_state =
                    tagged_deserialize::<LedgerStateV9<v1_1::LedgerDb>>(&mut raw.as_ref())
                        .map_err(|error| Error::Deserialize("GenesisLedgerStateV9", error))?;

                Ok(Self::V9 {
                    ledger_state,
                    block_fullness: Default::default(),
                })
            }

            LedgerVersion::V10 => {
                let ledger_state =
                    tagged_deserialize::<LedgerStateV10<v1_1::LedgerDb>>(&mut raw.as_ref())
                        .map_err(|error| Error::Deserialize("GenesisLedgerStateV10", error))?;

                Ok(Self::V10 {
                    ledger_state,
                    block_fullness: Default::default(),
                })
            }
        }
    }
}

impl<D: DB> LedgerState<D> {
    pub fn ledger_parameters(&self) -> LedgerParameters {
        match self {
            Self::V8 { ledger_state, .. } => {
                LedgerParameters::V8(ledger_state.parameters.deref().to_owned())
            }
            Self::V9 { ledger_state, .. } => {
                LedgerParameters::V9(ledger_state.parameters.deref().to_owned())
            }
            Self::V10 { ledger_state, .. } => {
                LedgerParameters::V10(ledger_state.parameters.deref().to_owned())
            }
        }
    }

    /// Net remaining-claimable for the recipient, from the ledger's `bridge_receiving` map
    /// (credited net on deposit, removed on claim). Authoritative, unlike event-derived
    /// `deposited - claimed`, which carries the bridge fee. `0` for V8 (ledger 9 only).
    pub fn bridge_receiving(&self, address: UnshieldedAddress) -> u128 {
        match self {
            Self::V8 { .. } => 0,
            Self::V9 { ledger_state, .. } => {
                let address = UserAddressV9(HashOutput(address.0));
                ledger_state
                    .bridge_receiving
                    .get(&address)
                    .copied()
                    .unwrap_or(0)
            }
            Self::V10 { ledger_state, .. } => {
                let address = UserAddressV10(HashOutput(address.0));
                ledger_state
                    .bridge_receiving
                    .get(&address)
                    .copied()
                    .unwrap_or(0)
            }
        }
    }

    pub fn load(
        key: &SerializedLedgerStateKey,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        let ledger_state = match ledger_version {
            LedgerVersion::V8 => {
                let arena_key = TypedArenaKey::<LedgerStateV8<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV8", error))?;
                let ledger_state = default_storage::<D>()
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadLedgerState(key.to_owned(), error))?;
                let ledger_state = (*ledger_state).clone();

                Self::V8 {
                    ledger_state,
                    block_fullness: Default::default(),
                }
            }

            LedgerVersion::V9 => {
                let arena_key = TypedArenaKey::<LedgerStateV9<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV9", error))?;
                let ledger_state = default_storage::<D>()
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadLedgerState(key.to_owned(), error))?;
                let ledger_state = (*ledger_state).clone();

                Self::V9 {
                    ledger_state,
                    block_fullness: Default::default(),
                }
            }

            LedgerVersion::V10 => {
                let arena_key = TypedArenaKey::<LedgerStateV10<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV10", error))?;
                let ledger_state = default_storage::<D>()
                    .get_lazy(&arena_key)
                    .map_err(|error| Error::LoadLedgerState(key.to_owned(), error))?;
                let ledger_state = (*ledger_state).clone();

                Self::V10 {
                    ledger_state,
                    block_fullness: Default::default(),
                }
            }
        };

        Ok(ledger_state)
    }

    /// Clears the ledger state accrued in memory and loads it lazily again from `key`, its
    /// persisted key.
    ///
    /// A state held across blocks keeps every arena node it has loaded or created in memory. The
    /// reloaded state holds its root's fields, by-reference ones as lazy handles, until later reads
    /// load more, served from the ledger DB's node cache where possible.
    ///
    /// Call it only between blocks: a reloaded state starts with zero block fullness, which matches
    /// only after `finalize_apply_transactions` has reset it.
    ///
    /// # Errors
    /// Returns [Error::ReloadLedgerState] if the block fullness is not zero, and an error if `key`
    /// cannot be deserialized or its state cannot be loaded.
    pub fn reload(self, key: &SerializedLedgerStateKey) -> Result<Self, Error> {
        let (Self::V8 { block_fullness, .. }
        | Self::V9 { block_fullness, .. }
        | Self::V10 { block_fullness, .. }) = &self;
        if *block_fullness != SyntheticCost::default() {
            return Err(Error::ReloadLedgerState);
        }

        let ledger_version = self.ledger_version();
        // Dropping first frees this state's nodes before the load allocates.
        drop(self);
        Self::load(key, ledger_version)
    }
}

impl LedgerState<v1_1::LedgerDb> {
    pub fn translate(self, ledger_version: LedgerVersion) -> Result<Self, Error> {
        match (self, ledger_version) {
            (s @ LedgerState::V8 { .. }, LedgerVersion::V8) => Ok(s),
            (s @ LedgerState::V9 { .. }, LedgerVersion::V9) => Ok(s),
            // The ledger v8 -> v9 hard-fork boundary. At `apply + 1` the indexer
            // holds a replayed V8 state and the block reports V9, so this fires
            // exactly once. The re-ported node table must reproduce the node's
            // post-migration arena root bit-for-bit (see `application.rs`'s
            // per-block root check) — guarded by the golden-root fixture.
            (
                LedgerState::V8 {
                    ledger_state,
                    block_fullness,
                },
                LedgerVersion::V9,
            ) => {
                let ledger_state =
                    super::state_translation_v8_to_v9::translate_ledger_state(ledger_state)
                        .map_err(|error| {
                            Error::LedgerStateTranslation(
                                LedgerVersion::V8,
                                LedgerVersion::V9,
                                error,
                            )
                        })?;
                Ok(LedgerState::V9 {
                    ledger_state,
                    block_fullness,
                })
            }
            // The ledger v9 -> v10 hard-fork boundary, as the v8 -> v9 one above. The node migrates
            // with the same table in `pallet_midnight`'s `MigrateV2ToV3`.
            (
                LedgerState::V9 {
                    ledger_state,
                    block_fullness,
                },
                LedgerVersion::V10,
            ) => {
                let ledger_state =
                    super::state_translation_v9_to_v10::translate_ledger_state(ledger_state)
                        .map_err(|error| {
                            Error::LedgerStateTranslation(
                                LedgerVersion::V9,
                                LedgerVersion::V10,
                                error,
                            )
                        })?;
                Ok(LedgerState::V10 {
                    ledger_state,
                    block_fullness,
                })
            }
            (s @ LedgerState::V10 { .. }, LedgerVersion::V10) => Ok(s),
            // A v8 state replayed up to a v10 block translates one major at a time.
            (s @ LedgerState::V8 { .. }, LedgerVersion::V10) => s
                .translate(LedgerVersion::V9)?
                .translate(LedgerVersion::V10),
            (s, ledger_version) => Err(Error::BackwardsLedgerStateTranslation(
                s.ledger_version(),
                ledger_version,
            )),
        }
    }
}

impl<D: DB> LedgerState<D> {
    pub fn ledger_version(&self) -> LedgerVersion {
        match self {
            LedgerState::V8 { .. } => LedgerVersion::V8,
            LedgerState::V9 { .. } => LedgerVersion::V9,
            LedgerState::V10 { .. } => LedgerVersion::V10,
        }
    }
}

impl LedgerState<v1_1::LedgerDb> {
    /// The tagged arena key of the bare ledger state. Production code validates against
    /// [Self::state_key] instead; this is kept for tests pinning golden ledger state roots,
    /// e.g. across the v8 -> v9 translation.
    #[cfg(test)]
    pub fn root(&self) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(ledger_state.to_owned())
                .as_typed_key()
                .serialize()
                .map_err(|error| Error::Serialize("LedgerStateV8", error)),
            Self::V9 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(ledger_state.to_owned())
                .as_typed_key()
                .serialize()
                .map_err(|error| Error::Serialize("LedgerStateV9", error)),
            Self::V10 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(ledger_state.to_owned())
                .as_typed_key()
                .serialize()
                .map_err(|error| Error::Serialize("LedgerStateV10", error)),
        }
    }

    /// The `Midnight::StateKey` the runtime commits for this ledger state at the end of a block,
    /// i.e. the tagged arena key of the runtime's ledger wrapper with zero block fullness.
    pub fn state_key(&self) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(NodeLedgerV8::end_of_block(ledger_state.to_owned()))
                .as_typed_key()
                .tagged_serialize()
                .map_err(|error| Error::Serialize("StateKeyV8", error)),

            Self::V9 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(NodeLedgerV9::end_of_block(ledger_state.to_owned()))
                .as_typed_key()
                .tagged_serialize()
                .map_err(|error| Error::Serialize("StateKeyV9", error)),

            Self::V10 { ledger_state, .. } => default_storage::<v1_1::LedgerDb>()
                .alloc(NodeLedgerV10::end_of_block(ledger_state.to_owned()))
                .as_typed_key()
                .tagged_serialize()
                .map_err(|error| Error::Serialize("StateKeyV10", error)),
        }
    }

    pub fn persist(self) -> Result<(Self, SerializedLedgerStateKey), Error> {
        match self {
            LedgerState::V8 {
                ledger_state,
                block_fullness,
            } => {
                // The `Sp` holds a clone and drops at the end of this block. Unwrapping it with
                // `Sp::into_inner` instead would leak its entry in storage-core's `Sp` cache, which
                // only `Sp::drop` removes, and only once no other `Arc` holds the data.
                let key = {
                    let mut ledger_state = Sp::new(ledger_state.clone());
                    ledger_state.persist();
                    default_storage::<v1_1::LedgerDb>()
                        .with_backend(|b| b.flush_all_changes_to_db());

                    ledger_state
                        .as_typed_key()
                        .serialize()
                        .map_err(|error| Error::Serialize("TypedArenaKeyV8", error))?
                };

                let ledger_state = LedgerState::V8 {
                    ledger_state,
                    block_fullness,
                };

                Ok((ledger_state, key))
            }

            LedgerState::V9 {
                ledger_state,
                block_fullness,
            } => {
                // The `Sp` holds a clone and drops at the end of this block. Unwrapping it with
                // `Sp::into_inner` instead would leak its entry in storage-core's `Sp` cache, which
                // only `Sp::drop` removes, and only once no other `Arc` holds the data.
                let key = {
                    let mut ledger_state = Sp::new(ledger_state.clone());
                    ledger_state.persist();
                    default_storage::<v1_1::LedgerDb>()
                        .with_backend(|b| b.flush_all_changes_to_db());

                    ledger_state
                        .as_typed_key()
                        .serialize()
                        .map_err(|error| Error::Serialize("TypedArenaKeyV9", error))?
                };

                let ledger_state = LedgerState::V9 {
                    ledger_state,
                    block_fullness,
                };

                Ok((ledger_state, key))
            }

            LedgerState::V10 {
                ledger_state,
                block_fullness,
            } => {
                // The `Sp` holds a clone and drops at the end of this block. Unwrapping it with
                // `Sp::into_inner` instead would leak its entry in storage-core's `Sp` cache, which
                // only `Sp::drop` removes, and only once no other `Arc` holds the data.
                let key = {
                    let mut ledger_state = Sp::new(ledger_state.clone());
                    ledger_state.persist();
                    default_storage::<v1_1::LedgerDb>()
                        .with_backend(|b| b.flush_all_changes_to_db());

                    ledger_state
                        .as_typed_key()
                        .serialize()
                        .map_err(|error| Error::Serialize("TypedArenaKeyV10", error))?
                };

                let ledger_state = LedgerState::V10 {
                    ledger_state,
                    block_fullness,
                };

                Ok((ledger_state, key))
            }
        }
    }

    /// Unpersist a previously-persisted ledger state by its serialized key, decrementing the
    /// GC root count on the underlying arena node so it becomes eligible for garbage collection
    /// on the next `gc()` pass. Each call should balance a prior `persist()` call for the same key.
    pub fn unpersist(
        key: &SerializedLedgerStateKey,
        ledger_version: LedgerVersion,
    ) -> Result<(), Error> {
        let hash = Self::arena_root_hash(key, ledger_version)?;
        default_storage::<v1_1::LedgerDb>().with_backend(|b| b.unpersist(&hash));

        Ok(())
    }
}

impl<D: DB> LedgerState<D> {
    /// Whether the root node of a previously persisted ledger state is still present in the
    /// ledger DB, i.e. the state is loadable and has not been garbage collected. Goes through
    /// the ledger DB itself, which is separate from the main storage.
    pub fn root_loadable(
        key: &SerializedLedgerStateKey,
        ledger_version: LedgerVersion,
    ) -> Result<bool, Error> {
        let hash = Self::arena_root_hash(key, ledger_version)?;
        Ok(default_storage::<D>().with_backend(|b| b.get(&hash).is_some()))
    }
}

impl LedgerState<v1_1::LedgerDb> {
    /// Raise the ledger DB's gc root counts to match `window`, the retention window's ledger state
    /// keys with the ledger version each was persisted under - one entry per block, so a key
    /// appearing in `n` blocks must have root count `n`.
    ///
    /// Repairs DBs written before the `get_root_count` read fix, whose corruption outlives that
    /// fix: the old read saturated at 1, so the write path stored `1 + delta` and counts capped at
    /// 2 however many blocks referenced a root. Such a root then takes `n` unpersists as the window
    /// advances, and the third drives storage-core's `stored + delta` negative, panicking the
    /// chain-indexer ("roots counts can't be negative").
    ///
    /// Those reads being lossy in one direction only, every error is an *under*-count: this only
    /// ever raises, and is a no-op on a DB whose counts already match the window.
    ///
    /// Not only a migration - do not delete it once pre-fix DBs are gone. Raising
    /// `ledger_state_retention` across a restart under-counts the same way on a DB written
    /// entirely by the fixed code: the enlarged window re-seeds occurrences that the old, smaller
    /// window had already unpersisted, and the seed is all-or-nothing per root, so a root shared
    /// by several blocks takes more unpersists than its stored count allows.
    ///
    /// Call at startup, to seed the retention window: returns, in order, the window's keys whose
    /// roots are roots once repaired.
    pub fn repair_root_counts(
        window: Vec<(SerializedLedgerStateKey, LedgerVersion)>,
    ) -> Result<
        (
            RootCountRepair,
            Vec<(SerializedLedgerStateKey, LedgerVersion)>,
        ),
        Error,
    > {
        let window = window
            .into_iter()
            .map(|(key, ledger_version)| {
                Self::arena_root_hash(&key, ledger_version)
                    .map(|hash| ((key, ledger_version), hash))
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(repair_window(&default_storage::<v1_1::LedgerDb>(), window))
    }
}

impl<D: DB> LedgerState<D> {
    /// The arena root hash of the persisted ledger state with the given key.
    pub fn arena_root_hash(
        key: &SerializedLedgerStateKey,
        ledger_version: LedgerVersion,
    ) -> Result<ArenaHash<D::Hasher>, Error> {
        match ledger_version {
            LedgerVersion::V8 => {
                let arena_key = TypedArenaKey::<LedgerStateV8<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV8", error))?;

                Ok(arena_key.key.hash().clone())
            }

            LedgerVersion::V9 => {
                let arena_key = TypedArenaKey::<LedgerStateV9<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV9", error))?;

                Ok(arena_key.key.hash().clone())
            }

            LedgerVersion::V10 => {
                let arena_key = TypedArenaKey::<LedgerStateV10<D>, D::Hasher>::deserialize(
                    &mut key.as_slice(),
                    0,
                )
                .map_err(|error| Error::Deserialize("TypedArenaKeyV10", error))?;

                Ok(arena_key.key.hash().clone())
            }
        }
    }
}

impl LedgerState<v1_1::LedgerDb> {
    /// Run a time-bounded mark-and-sweep garbage collection on the ledger DB.
    /// Returns the number of nodes culled. The bound is observed best-effort:
    /// gc() checks the budget between batches and stops when exceeded.
    ///
    /// Marks from the unpinned roots, and from the given `leased` arena roots as if they were
    /// persisted: a reader may still be reading a state unpersisted meanwhile, see
    /// [Leases](super::Leases). What a pinned root reaches is pinned, and the sweep never scans
    /// pinned nodes.
    pub fn gc(
        bound: std::time::Duration,
        leased: impl IntoIterator<Item = ArenaHash<DefaultHasher>>,
    ) -> usize {
        default_storage::<v1_1::LedgerDb>().with_backend(|b| {
            b.gc_override_gc_roots(bound, |db| {
                let mut roots = db.unpinned_roots();
                roots.extend(leased);
                roots
            })
        })
    }

    /// Apply the given serialized regular transaction to this ledger state and return the
    /// transaction result as well as the created and spent unshielded UTXOs.
    ///
    /// `block_timestamp` drives the block context passed to `apply`, and thus the timestamps the
    /// ledger writes into its state (e.g. dust generation `dtime`), so it must always be the real
    /// block time. `well_formed_timestamp` is the `tblock` of the intent TTL and dust validity
    /// window checks in `well_formed`. It normally equals `block_timestamp`; the caller may pass
    /// the node's adjusted `tblock` instead (see `chain-indexer`'s `apply_transactions`).
    ///
    /// The node can cache mempool validity at a time the indexer cannot reconstruct. A failed
    /// check is therefore retried at the ends of the transaction's validity window:
    /// `[max(latest dust ctime, latest intent TTL - global TTL),
    /// min(earliest intent TTL, earliest dust ctime + dust grace period)]`.
    /// Try the latest instant first, then the earliest. A passing retry logs a warning;
    /// if neither passes, return the error from the supplied `well_formed_timestamp`.
    ///
    /// These retries only validate the transaction. The applied state always uses the real
    /// `block_timestamp`.
    #[trace]
    pub fn apply_regular_transaction(
        &mut self,
        transaction: &SerializedTransaction,
        parent_block_hash: ByteArray<32>,
        block_timestamp: u64,
        parent_block_timestamp: u64,
        well_formed_timestamp: u64,
    ) -> Result<ApplyRegularTransactionOutcome, Error> {
        let bytes = transaction.as_ref();
        match self {
            Self::V8 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<TransactionV8<v1_1::LedgerDb>>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("LedgerTransactionV8", error))?;
                // The indexer's transaction hash is SHA-256 of the transaction's bytes, whereas the
                // ledger's hashes its re-serialization. They are equal because deserialization
                // accepts only the normal form, which re-serializes to the same bytes. Checked in
                // debug builds only, as the ledger's hash re-serializes the transaction.
                debug_assert_eq!(
                    transaction.transaction_hash().0.0,
                    <[u8; 32]>::from(Sha256::digest(bytes))
                );

                let cx = TransactionContextV8 {
                    ref_state: ledger_state.clone(),
                    block_context: BlockContextV3 {
                        tblock: timestamp(block_timestamp),
                        tblock_err: 30,
                        parent_block_hash: HashOutput(parent_block_hash.0),
                        last_block_time: timestamp(parent_block_timestamp),
                    },
                    whitelist: None,
                };

                let cost = transaction
                    .cost(&ledger_state.parameters, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                let fees = transaction
                    .fees(&ledger_state.parameters, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                let verified_ledger_transaction = transaction
                    .well_formed(
                        &cx.ref_state,
                        *STRICTNESS_V8,
                        timestamp(well_formed_timestamp),
                    )
                    .or_else(|error| {
                        // Retry at the ends of the transaction's own validity window, see the doc
                        // comment.
                        let parameters = &ledger_state.parameters;
                        let ttls = transaction
                            .intents()
                            .map(|(_, intent)| intent.ttl)
                            .minmax()
                            .into_option();
                        let ctimes = transaction
                            .intents()
                            .filter_map(|(_, intent)| {
                                intent.dust_actions.as_ref().map(|dust| dust.ctime)
                            })
                            .minmax()
                            .into_option();
                        let latest = [
                            ttls.map(|(min_ttl, _)| min_ttl),
                            ctimes.map(|(min_ctime, _)| {
                                min_ctime + parameters.dust.dust_grace_period
                            }),
                        ]
                        .into_iter()
                        .flatten()
                        .min();
                        let earliest = [
                            ctimes.map(|(_, max_ctime)| max_ctime),
                            ttls.map(|(_, max_ttl)| max_ttl - parameters.global_ttl),
                        ]
                        .into_iter()
                        .flatten()
                        .max();
                        [latest, earliest]
                            .into_iter()
                            .flatten()
                            .find_map(|tblock| {
                                let verified = transaction
                                    .well_formed(&cx.ref_state, *STRICTNESS_V8, tblock)
                                    .ok()?;
                                warn!(
                                    error:%, well_formed_timestamp, tblock:?;
                                    "well-formed check failed at well_formed_timestamp, \
                                     passed at a validity window end"
                                );
                                Some(verified)
                            })
                            .ok_or(error)
                    })
                    .map_err(|error| Error::MalformedTransaction(error.into()))?;
                let (ledger_state, transaction_result) =
                    ledger_state.apply(&verified_ledger_transaction, &cx);

                let (transaction_result, events, failure_reason) = match transaction_result {
                    TransactionResultV8::Success(events) => {
                        (TransactionResult::Success, events, None)
                    }

                    TransactionResultV8::PartialSuccess(segments, events) => {
                        let segments = segments
                            .into_iter()
                            .map(|(id, result)| (id, result.is_ok()))
                            .collect::<Vec<_>>();
                        (TransactionResult::PartialSuccess(segments), events, None)
                    }

                    TransactionResultV8::Failure(reason) => (
                        TransactionResult::Failure,
                        vec![],
                        Some(format!("{reason:?}")),
                    ),
                };
                let should_count_cost = failure_reason.is_none();

                // A failed transaction pays no fees.
                let fees = if should_count_cost { fees } else { 0 };

                // Only count cost for successful/partial transactions (match node behavior)
                let block_fullness = if should_count_cost {
                    *block_fullness + cost
                } else {
                    *block_fullness
                };

                let (created_unshielded_utxos, spent_unshielded_utxos) =
                    make_unshielded_utxos_for_regular_transaction_v8(
                        transaction,
                        &transaction_result,
                        &ledger_state,
                    );

                let ledger_events = make_ledger_events_v8(events)?;

                *self = Self::V8 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplyRegularTransactionOutcome {
                    transaction_result,
                    created_unshielded_utxos,
                    spent_unshielded_utxos,
                    ledger_events,
                    fees,
                    failure_reason,
                    // The bridge relies on ledger 9 primitives, so a `CardanoBridge` claim cannot
                    // occur on a ledger 8 chain; there is never a bridge claim to extract here.
                    bridge_claim: None,
                })
            }

            Self::V9 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<TransactionV9<v1_1::LedgerDb>>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("LedgerTransactionV9", error))?;
                // The indexer's transaction hash is SHA-256 of the transaction's bytes, whereas the
                // ledger's hashes its re-serialization. They are equal because deserialization
                // accepts only the normal form, which re-serializes to the same bytes. Checked in
                // debug builds only, as the ledger's hash re-serializes the transaction.
                debug_assert_eq!(
                    transaction.transaction_hash().0.0,
                    <[u8; 32]>::from(Sha256::digest(bytes))
                );

                let cx = TransactionContextV9 {
                    ref_state: ledger_state.clone(),
                    block_context: BlockContextV4 {
                        tblock: timestamp(block_timestamp),
                        tblock_err: 30,
                        parent_block_hash: HashOutput(parent_block_hash.0),
                        last_block_time: timestamp(parent_block_timestamp),
                    },
                    whitelist: None,
                };

                // Must match the node byte-for-byte: the node feeds `block_fullness`
                // with the stateless `cost`, and fee prices derive from this
                // accumulator — a state-aware cost diverges on contract calls and
                // poisons all fee-derived ledger values (shielded-sre#515).
                let fullness_cost = transaction
                    .cost(&ledger_state.parameters, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                // State-aware cost (accurate for contract calls) — for the reported
                // `fees` only, never for consensus-relevant state.
                let cost = transaction
                    .cost_with_state(&ledger_state.parameters, ledger_state, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                let fees = {
                    let normalized = cost
                        .normalize(ledger_state.parameters.limits.block_limits)
                        .ok_or(FeeCalculationErrorV9::BlockLimitExceeded)
                        .map_err(|error| Error::TransactionCost(error.into()))?;
                    ledger_state
                        .parameters
                        .fee_prices
                        .overall_cost(&normalized)
                        .into_atomic_units(SPECKS_PER_DUST_V9)
                };
                let verified_ledger_transaction = transaction
                    .well_formed(
                        &cx.ref_state,
                        *STRICTNESS_V9,
                        timestamp(well_formed_timestamp),
                    )
                    .or_else(|error| {
                        // Retry at the ends of the transaction's own validity window, see the doc
                        // comment.
                        let parameters = &ledger_state.parameters;
                        let ttls = transaction
                            .intents()
                            .map(|(_, intent)| intent.ttl)
                            .minmax()
                            .into_option();
                        let ctimes = transaction
                            .intents()
                            .filter_map(|(_, intent)| {
                                intent.dust_actions.as_ref().map(|dust| dust.ctime)
                            })
                            .minmax()
                            .into_option();
                        let latest = [
                            ttls.map(|(min_ttl, _)| min_ttl),
                            ctimes.map(|(min_ctime, _)| {
                                min_ctime + parameters.dust.dust_grace_period
                            }),
                        ]
                        .into_iter()
                        .flatten()
                        .min();
                        let earliest = [
                            ctimes.map(|(_, max_ctime)| max_ctime),
                            ttls.map(|(_, max_ttl)| max_ttl - parameters.global_ttl),
                        ]
                        .into_iter()
                        .flatten()
                        .max();
                        [latest, earliest]
                            .into_iter()
                            .flatten()
                            .find_map(|tblock| {
                                let verified = transaction
                                    .well_formed(&cx.ref_state, *STRICTNESS_V9, tblock)
                                    .ok()?;
                                warn!(
                                    error:%, well_formed_timestamp, tblock:?;
                                    "well-formed check failed at well_formed_timestamp, \
                                     passed at a validity window end"
                                );
                                Some(verified)
                            })
                            .ok_or(error)
                    })
                    .map_err(|error| Error::MalformedTransaction(error.into()))?;
                let (ledger_state, transaction_result) =
                    ledger_state.apply(&verified_ledger_transaction, &cx);

                let (transaction_result, events, failure_reason) = match transaction_result {
                    TransactionResultV9::Success(events) => {
                        (TransactionResult::Success, events, None)
                    }

                    TransactionResultV9::PartialSuccess(segments, events) => {
                        let segments = segments
                            .into_iter()
                            .map(|(id, result)| (id, result.is_ok()))
                            .collect::<Vec<_>>();
                        (TransactionResult::PartialSuccess(segments), events, None)
                    }

                    TransactionResultV9::Failure(reason) => (
                        TransactionResult::Failure,
                        vec![],
                        Some(format!("{reason:?}")),
                    ),
                };
                let should_count_cost = failure_reason.is_none();

                // A failed transaction pays no fees.
                let fees = if should_count_cost { fees } else { 0 };

                // Only count cost for successful/partial transactions (match node behavior)
                let block_fullness = if should_count_cost {
                    *block_fullness + fullness_cost
                } else {
                    *block_fullness
                };

                // Extract a Cardano-bridge claim before `transaction` is moved into
                // `make_unshielded_utxos_for_regular_transaction_v9`. A `ClaimRewards` with
                // `ClaimKind::CardanoBridge` is a user claiming bridged NIGHT: the recipient is the
                // claim owner and the amount is the claim value.
                let bridge_claim = match &transaction {
                    TransactionV9::ClaimRewards(claim)
                        if claim.kind == ClaimKindV9::CardanoBridge =>
                    {
                        Some(BridgeClaim {
                            recipient: UserAddressV9::from(claim.owner.clone()).0.0.into(),
                            amount: claim.value,
                        })
                    }
                    _ => None,
                };

                let (created_unshielded_utxos, spent_unshielded_utxos) =
                    make_unshielded_utxos_for_regular_transaction_v9(
                        transaction,
                        &transaction_result,
                        &ledger_state,
                    );

                let ledger_events = make_ledger_events_v9(events)?;

                *self = Self::V9 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplyRegularTransactionOutcome {
                    transaction_result,
                    created_unshielded_utxos,
                    spent_unshielded_utxos,
                    ledger_events,
                    fees,
                    failure_reason,
                    bridge_claim,
                })
            }

            Self::V10 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<TransactionV10<v1_1::LedgerDb>>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("LedgerTransactionV10", error))?;
                // The indexer's transaction hash is SHA-256 of the transaction's bytes, whereas the
                // ledger's hashes its re-serialization. They are equal because deserialization
                // accepts only the normal form, which re-serializes to the same bytes. Checked in
                // debug builds only, as the ledger's hash re-serializes the transaction.
                debug_assert_eq!(
                    transaction.transaction_hash().0.0,
                    <[u8; 32]>::from(Sha256::digest(bytes))
                );

                let cx = TransactionContextV10 {
                    ref_state: ledger_state.clone(),
                    block_context: BlockContextV5 {
                        tblock: timestamp(block_timestamp),
                        tblock_err: 30,
                        parent_block_hash: HashOutput(parent_block_hash.0),
                        last_block_time: timestamp(parent_block_timestamp),
                    },
                    whitelist: None,
                };

                // Must match the node byte-for-byte: the node feeds `block_fullness`
                // with the stateless `cost`, and fee prices derive from this
                // accumulator — a state-aware cost diverges on contract calls and
                // poisons all fee-derived ledger values (shielded-sre#515).
                let fullness_cost = transaction
                    .cost(&ledger_state.parameters, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                // State-aware cost (accurate for contract calls) — for the reported
                // `fees` only, never for consensus-relevant state.
                let cost = transaction
                    .cost_with_state(&ledger_state.parameters, ledger_state, true)
                    .map_err(|error| Error::TransactionCost(error.into()))?;
                let fees = {
                    let normalized = cost
                        .normalize(ledger_state.parameters.limits.block_limits)
                        .ok_or(FeeCalculationErrorV10::BlockLimitExceeded)
                        .map_err(|error| Error::TransactionCost(error.into()))?;
                    ledger_state
                        .parameters
                        .fee_prices
                        .overall_cost(&normalized)
                        .into_atomic_units(SPECKS_PER_DUST_V10)
                };
                let verified_ledger_transaction = transaction
                    .well_formed(
                        &cx.ref_state,
                        *STRICTNESS_V10,
                        timestamp(well_formed_timestamp),
                    )
                    .map_err(|error| Error::MalformedTransaction(error.into()))?;
                let (ledger_state, transaction_result) =
                    ledger_state.apply(&verified_ledger_transaction, &cx);

                let (transaction_result, events, failure_reason) = match transaction_result {
                    TransactionResultV10::Success(events) => {
                        (TransactionResult::Success, events, None)
                    }

                    TransactionResultV10::PartialSuccess(segments, events) => {
                        let segments = segments
                            .into_iter()
                            .map(|(id, result)| (id, result.is_ok()))
                            .collect::<Vec<_>>();
                        (TransactionResult::PartialSuccess(segments), events, None)
                    }

                    TransactionResultV10::Failure(reason) => (
                        TransactionResult::Failure,
                        vec![],
                        Some(format!("{reason:?}")),
                    ),
                };
                let should_count_cost = failure_reason.is_none();

                // A failed transaction pays no fees.
                let fees = if should_count_cost { fees } else { 0 };

                // Only count cost for successful/partial transactions (match node behavior)
                let block_fullness = if should_count_cost {
                    *block_fullness + fullness_cost
                } else {
                    *block_fullness
                };

                // Extract a Cardano-bridge claim before `transaction` is moved into
                // `make_unshielded_utxos_for_regular_transaction_v10`. A `ClaimRewards` with
                // `ClaimKind::CardanoBridge` is a user claiming bridged NIGHT: the recipient is the
                // claim owner and the amount is the claim value.
                let bridge_claim = match &transaction {
                    TransactionV10::ClaimRewards(claim)
                        if claim.kind == ClaimKindV10::CardanoBridge =>
                    {
                        Some(BridgeClaim {
                            recipient: UserAddressV10::from(claim.owner.clone()).0.0.into(),
                            amount: claim.value,
                        })
                    }
                    _ => None,
                };

                let (created_unshielded_utxos, spent_unshielded_utxos) =
                    make_unshielded_utxos_for_regular_transaction_v10(
                        transaction,
                        &transaction_result,
                        &ledger_state,
                    );

                let ledger_events = make_ledger_events_v10(events)?;

                *self = Self::V10 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplyRegularTransactionOutcome {
                    transaction_result,
                    created_unshielded_utxos,
                    spent_unshielded_utxos,
                    ledger_events,
                    fees,
                    failure_reason,
                    bridge_claim,
                })
            }
        }
    }

    /// Apply the given serialized system transaction to this ledger state.
    #[trace]
    pub fn apply_system_transaction(
        &mut self,
        transaction: &SerializedTransaction,
        block_timestamp: u64,
    ) -> Result<ApplySystemTransactionOutcome, Error> {
        match self {
            Self::V8 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<SystemTransactionV8>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("SystemTransactionV8", error))?;

                let cost = transaction.cost(&ledger_state.parameters);
                let (ledger_state, events) = ledger_state
                    .apply_system_tx(&transaction, timestamp(block_timestamp))
                    .map_err(|error| Error::SystemTransaction(error.into()))?;
                let block_fullness = *block_fullness + cost;

                let created_unshielded_utxos =
                    make_unshielded_utxos_for_system_transaction_v8(transaction, &ledger_state);

                let ledger_events = make_ledger_events_v8(events)?;

                *self = Self::V8 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplySystemTransactionOutcome {
                    created_unshielded_utxos,
                    ledger_events,
                })
            }

            Self::V9 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<SystemTransactionV9>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("SystemTransactionV9", error))?;

                let cost = transaction.cost(&ledger_state.parameters);
                let (ledger_state, events) = ledger_state
                    .apply_system_tx(&transaction, timestamp(block_timestamp))
                    .map_err(|error| Error::SystemTransaction(error.into()))?;
                let block_fullness = *block_fullness + cost;

                let created_unshielded_utxos =
                    make_unshielded_utxos_for_system_transaction_v9(transaction, &ledger_state);

                let ledger_events = make_ledger_events_v9(events)?;

                *self = Self::V9 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplySystemTransactionOutcome {
                    created_unshielded_utxos,
                    ledger_events,
                })
            }

            Self::V10 {
                ledger_state,
                block_fullness,
            } => {
                let transaction =
                    tagged_deserialize::<SystemTransactionV10>(&mut transaction.as_ref())
                        .map_err(|error| Error::Deserialize("SystemTransactionV10", error))?;

                let cost = transaction.cost(&ledger_state.parameters);
                let (ledger_state, events) = ledger_state
                    .apply_system_tx(&transaction, timestamp(block_timestamp))
                    .map_err(|error| Error::SystemTransaction(error.into()))?;
                let block_fullness = *block_fullness + cost;

                let created_unshielded_utxos =
                    make_unshielded_utxos_for_system_transaction_v10(transaction, &ledger_state);

                let ledger_events = make_ledger_events_v10(events)?;

                *self = Self::V10 {
                    ledger_state,
                    block_fullness,
                };

                Ok(ApplySystemTransactionOutcome {
                    created_unshielded_utxos,
                    ledger_events,
                })
            }
        }
    }
}

impl<D: DB> LedgerState<D> {
    /// Get the first free index of the zswap state.
    pub fn zswap_first_free(&self) -> u64 {
        match self {
            Self::V8 { ledger_state, .. } => ledger_state.zswap.first_free,
            Self::V9 { ledger_state, .. } => ledger_state.zswap.first_free,
            Self::V10 { ledger_state, .. } => ledger_state.zswap.first_free,
        }
    }

    /// Get the first free index of the dust commitment tree.
    pub fn dust_commitments_first_free(&self) -> u64 {
        match self {
            Self::V8 { ledger_state, .. } => ledger_state.dust.utxo.commitments_first_free,
            Self::V9 { ledger_state, .. } => ledger_state.dust.utxo.commitments_first_free,
            Self::V10 { ledger_state, .. } => ledger_state.dust.utxo.commitments_first_free,
        }
    }

    /// Get the first free index of the dust generation tree.
    pub fn dust_generations_first_free(&self) -> u64 {
        match self {
            Self::V8 { ledger_state, .. } => {
                ledger_state.dust.generation.generating_tree_first_free
            }
            Self::V9 { ledger_state, .. } => {
                ledger_state.dust.generation.generating_tree_first_free
            }
            Self::V10 { ledger_state, .. } => {
                ledger_state.dust.generation.generating_tree_first_free
            }
        }
    }

    /// Get the Merkle tree root of the zswap state.
    pub fn zswap_merkle_tree_root(&self) -> ZswapMerkleTreeRoot {
        match self {
            Self::V8 { ledger_state, .. } => {
                let root = ledger_state
                    .zswap
                    .coin_coms
                    .rehash()
                    .root()
                    .expect("zswap state Merkle tree root should exist");
                ZswapMerkleTreeRoot::V8(root)
            }
            Self::V9 { ledger_state, .. } => {
                let root = ledger_state
                    .zswap
                    .coin_coms
                    .rehash()
                    .root()
                    .expect("zswap state Merkle tree root should exist");
                ZswapMerkleTreeRoot::V9(root)
            }
            Self::V10 { ledger_state, .. } => {
                let root = ledger_state
                    .zswap
                    .coin_coms
                    .rehash()
                    .root()
                    .expect("zswap state Merkle tree root should exist");
                ZswapMerkleTreeRoot::V10(root)
            }
        }
    }

    /// Get the serialized merkle tree root of the dust commitment tree.
    pub fn dust_commitment_merkle_tree_root(&self) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => ledger_state
                .dust
                .utxo
                .commitments
                .rehash()
                .root()
                .expect("dust commitment merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustCommitmentMerkleTreeRoot", error)),
            Self::V9 { ledger_state, .. } => ledger_state
                .dust
                .utxo
                .commitments
                .rehash()
                .root()
                .expect("dust commitment merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustCommitmentMerkleTreeRoot", error)),
            Self::V10 { ledger_state, .. } => ledger_state
                .dust
                .utxo
                .commitments
                .rehash()
                .root()
                .expect("dust commitment merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustCommitmentMerkleTreeRoot", error)),
        }
    }

    /// Get the serialized merkle tree root of the dust generation tree.
    pub fn dust_generation_merkle_tree_root(&self) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => ledger_state
                .dust
                .generation
                .generating_tree
                .rehash()
                .root()
                .expect("dust generation merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustGenerationMerkleTreeRoot", error)),
            Self::V9 { ledger_state, .. } => ledger_state
                .dust
                .generation
                .generating_tree
                .rehash()
                .root()
                .expect("dust generation merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustGenerationMerkleTreeRoot", error)),
            Self::V10 { ledger_state, .. } => ledger_state
                .dust
                .generation
                .generating_tree
                .rehash()
                .root()
                .expect("dust generation merkle tree root should exist")
                .serialize()
                .map_err(|error| Error::Serialize("DustGenerationMerkleTreeRoot", error)),
        }
    }
}

impl LedgerState<v1_1::LedgerDb> {
    /// The given contract's state and the ledger-arena key referencing it, or `None` if the
    /// contract is not in this ledger state — a failed action, or an address that does not (yet)
    /// exist. Today that case is represented as an empty `state` blob.
    ///
    /// The returned node is rooted, so it survives garbage collection independently of the ledger
    /// state it came from. Rooting is intentionally never balanced by an unpersist: a contract
    /// state must stay readable for as long as the action referencing it exists, which is
    /// forever. Reindexing a block therefore takes an existing root's count from K to K+1, which
    /// is semantically free precisely because these roots are never released — the exact inverse
    /// of the ledger-state retention invariant, where a double persist would corrupt the balance.
    ///
    /// Content addressing does the deduplication: consecutive identical states are one node with
    /// one root row whose count is the number of actions sharing it.
    /// Returns the key together with the state itself, rather than only the key, so that anything
    /// derived from the state — the token balances, for instance — comes off the pointer that is
    /// already in hand. Loading it back by key instead would be a second arena lookup for a node
    /// that has been rooted but not yet flushed, which is only safe while it happens to still be
    /// cached.
    #[trace(properties = { "address": "{address}" })]
    pub fn contract_state(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<Option<(SerializedContractStateKey, LedgerDbContractState)>, Error> {
        // ORDER IS LOAD-BEARING: `persist()` before `as_typed_key()`. `ContractState`'s own node
        // payload is under storage-core's small-object limit, so beforehand its key is an
        // `ArenaKey::Direct` that inlines the payload instead of referencing a row; `persist()`
        // promotes it to a `Ref`. Getting this backwards yields a fat key over an unrooted subtree.
        //
        // `lookup_sp` hands back the `Sp` that is already in the map, so nothing is hashed,
        // copied or re-allocated here.
        match self {
            Self::V8 { ledger_state, .. } => {
                let address = ContractAddressV8::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV8", error))?;

                ledger_state
                    .contract
                    .lookup_sp(&address)
                    .map(|mut contract_state| {
                        contract_state.pin();
                        let key = contract_state
                            .as_typed_key()
                            .tagged_serialize()
                            .map(SerializedContractStateKey::from)
                            .map_err(|error| Error::Serialize("ContractStateKeyV8", error))?;

                        Ok((key, ContractState::V3(contract_state)))
                    })
                    .transpose()
            }

            Self::V9 { ledger_state, .. } => {
                let address = ContractAddressV9::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV9", error))?;

                ledger_state
                    .contract
                    .lookup_sp(&address)
                    .map(|mut contract_state| {
                        contract_state.pin();
                        let key = contract_state
                            .as_typed_key()
                            .tagged_serialize()
                            .map(SerializedContractStateKey::from)
                            .map_err(|error| Error::Serialize("ContractStateKeyV9", error))?;

                        Ok((key, ContractState::V4(contract_state)))
                    })
                    .transpose()
            }

            Self::V10 { ledger_state, .. } => {
                let address = ContractAddressV10::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV10", error))?;

                ledger_state
                    .contract
                    .lookup_sp(&address)
                    .map(|mut contract_state| {
                        contract_state.pin();
                        let key = contract_state
                            .as_typed_key()
                            .tagged_serialize()
                            .map(SerializedContractStateKey::from)
                            .map_err(|error| Error::Serialize("ContractStateKeyV10", error))?;

                        Ok((key, ContractState::V5(contract_state)))
                    })
                    .transpose()
            }
        }
    }

    /// The ledger-arena key of the given contract's filtered zswap state, always available: unlike
    /// the contract state this value is *constructed* from the global commitment tree rather than
    /// resident, so it exists even for a failed action, matching what is stored today.
    ///
    /// Because it is constructed, its nodes are new to the arena and referenced by nothing else,
    /// so it has to be allocated rather than looked up. `alloc` is content-addressed and
    /// idempotent and the SQL write is an upsert, so an identical value maps onto an identical key
    /// and is stored once however often it is captured.
    ///
    /// The filtered tree matches zswap's `State::filter`, but `contract_zswap_indices` supplies the
    /// contract's entries in place of a scan of the whole commitment tree. The indices must have
    /// been built against this ledger state or an earlier state of the same chain. Indices from
    /// another chain produce a wrong tree without an error.
    #[trace(properties = { "address": "{address}" })]
    pub fn contract_zswap_state_key(
        &self,
        address: &SerializedContractAddress,
        contract_zswap_indices: &mut ContractZswapIndices,
    ) -> Result<SerializedZswapStateKey, Error> {
        let storage = default_storage::<v1_1::LedgerDb>();

        self.update_contract_zswap_indices(contract_zswap_indices)?;

        // As above: persist before taking the key.
        let key = match self {
            Self::V8 { ledger_state, .. } => {
                let mut contract_zswap_state = ZswapStateV8::new();
                contract_zswap_state.coin_coms = ledger_state
                    .zswap
                    .filter_indices(contract_zswap_indices.get(address));

                let mut contract_zswap_state = storage.alloc(contract_zswap_state);
                contract_zswap_state.pin();
                contract_zswap_state
                    .as_typed_key()
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateKeyV8", error))?
            }

            Self::V9 { ledger_state, .. } => {
                let mut contract_zswap_state = ZswapStateV9::new();
                contract_zswap_state.coin_coms = ledger_state
                    .zswap
                    .filter_indices(contract_zswap_indices.get(address));

                let mut contract_zswap_state = storage.alloc(contract_zswap_state);
                contract_zswap_state.pin();
                contract_zswap_state
                    .as_typed_key()
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateKeyV9", error))?
            }

            Self::V10 { ledger_state, .. } => {
                let mut contract_zswap_state = ZswapStateV10::new();
                contract_zswap_state.coin_coms = ledger_state
                    .zswap
                    .filter_indices(contract_zswap_indices.get(address));

                let mut contract_zswap_state = storage.alloc(contract_zswap_state);
                contract_zswap_state.pin();
                contract_zswap_state
                    .as_typed_key()
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateKeyV10", error))?
            }
        };

        Ok(key.into())
    }
}

impl<D: DB> LedgerState<D> {
    // Adds the contract entries committed since `contract_zswap_indices` last caught up with this
    // ledger state, reading only the new leaves of the commitment tree.
    fn update_contract_zswap_indices(
        &self,
        contract_zswap_indices: &mut ContractZswapIndices,
    ) -> Result<(), Error> {
        let first_free = self.zswap_first_free();

        // A commitment tree shorter than the one already indexed belongs to another state.
        if contract_zswap_indices.first_free > first_free {
            *contract_zswap_indices = ContractZswapIndices::default();
        }

        let range = contract_zswap_indices.first_free..first_free;
        let owned_leaves = match self {
            Self::V8 { ledger_state, .. } => ledger_state
                .zswap
                .owned_leaves(range)
                .map(|(index, address)| Ok((index, address.serialize()?)))
                .collect::<Result<Vec<_>, io::Error>>()
                .map_err(|error| Error::Serialize("ContractAddressV8", error))?,
            Self::V9 { ledger_state, .. } => ledger_state
                .zswap
                .owned_leaves(range)
                .map(|(index, address)| Ok((index, address.serialize()?)))
                .collect::<Result<Vec<_>, io::Error>>()
                .map_err(|error| Error::Serialize("ContractAddressV9", error))?,
            Self::V10 { ledger_state, .. } => ledger_state
                .zswap
                .owned_leaves(range)
                .map(|(index, address)| Ok((index, address.serialize()?)))
                .collect::<Result<Vec<_>, io::Error>>()
                .map_err(|error| Error::Serialize("ContractAddressV10", error))?,
        };

        for (index, address) in owned_leaves {
            contract_zswap_indices
                .indices
                .entry(address)
                .or_default()
                .push(index);
        }
        contract_zswap_indices.first_free = first_free;

        Ok(())
    }

    /// Whether the node a contract state key points at is still present in the ledger DB. Must be
    /// checked before loading: `get_lazy` hands back a lazy pointer without reading anything, so a
    /// missing node surfaces as a panic inside storage-core when the pointer is used, not as an
    /// error.
    pub fn contract_state_loadable(key: &SerializedContractStateKey) -> Result<bool, Error> {
        let hash = ContractStateArenaKey::<D>::deserialize(key)?
            .hash()
            .to_owned();

        Ok(default_storage::<D>().with_backend(|b| b.get(&hash).is_some()))
    }

    /// Whether the given contract state key is in this ledger state's contract-state encoding:
    /// `contract-state[v6]` for V8, `contract-state[v8]` for V9.
    pub fn contract_state_key_in_current_encoding(
        &self,
        key: &SerializedContractStateKey,
    ) -> Result<bool, Error> {
        let key = ContractStateArenaKey::<D>::deserialize(key)?;

        // The key variants are named after the dependency defining `ContractState`: V8 holds
        // `midnight-onchain-runtime_v3`'s, V9 `midnight-onchain-runtime_v4`'s and V10
        // `midnight-onchain-runtime_v5`'s.
        Ok(matches!(
            (self, key),
            (Self::V8 { .. }, ContractStateArenaKey::V3(_))
                | (Self::V9 { .. }, ContractStateArenaKey::V4(_))
                | (Self::V10 { .. }, ContractStateArenaKey::V5(_))
        ))
    }

    /// Whether the node a contract zswap state key points at is still present in the ledger DB.
    /// See [Self::contract_state_loadable].
    pub fn contract_zswap_state_loadable(key: &SerializedZswapStateKey) -> Result<bool, Error> {
        let hash = ContractZswapState::<D>::arena_key(key)?
            .key
            .hash()
            .to_owned();

        Ok(default_storage::<D>().with_backend(|b| b.get(&hash).is_some()))
    }

    /// Extract the zswap state for the given contract address.
    #[trace(properties = { "address": "{address}" })]
    pub fn extract_contract_zswap_state(
        &self,
        address: &SerializedContractAddress,
    ) -> Result<SerializedZswapState, Error> {
        match self {
            Self::V8 { ledger_state, .. } => {
                let address = ContractAddressV8::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV8", error))?;

                let mut contract_zswap_state = ZswapStateV8::new();
                contract_zswap_state.coin_coms = ledger_state.zswap.filter(&[address]);

                contract_zswap_state
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateV8", error))
            }

            Self::V9 { ledger_state, .. } => {
                let address = ContractAddressV9::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV9", error))?;

                let mut contract_zswap_state = ZswapStateV9::new();
                contract_zswap_state.coin_coms = ledger_state.zswap.filter(&[address]);

                contract_zswap_state
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateV9", error))
            }

            Self::V10 { ledger_state, .. } => {
                let address = ContractAddressV10::deserialize(&mut address.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("ContractAddressV10", error))?;

                let mut contract_zswap_state = ZswapStateV10::new();
                contract_zswap_state.coin_coms = ledger_state.zswap.filter(&[address]);

                contract_zswap_state
                    .tagged_serialize()
                    .map_err(|error| Error::Serialize("ZswapStateV10", error))
            }
        }
    }

    /// Create a zswap state Merkle tree collapsed update.
    pub fn make_zswap_collapsed_update(
        &self,
        start_index: u64,
        end_index: u64,
    ) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => MerkleTreeCollapsedUpdate::new(
                &ledger_state.zswap.coin_coms.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("MerkleTreeCollapsedUpdate", error)),
            Self::V9 { ledger_state, .. } => MerkleTreeCollapsedUpdateV9::new(
                &ledger_state.zswap.coin_coms.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("MerkleTreeCollapsedUpdate", error)),
            Self::V10 { ledger_state, .. } => MerkleTreeCollapsedUpdateV10::new(
                &ledger_state.zswap.coin_coms.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("MerkleTreeCollapsedUpdate", error)),
        }
    }

    /// Get the serialized dust generations merkle-tree collapsed update for the given indices.
    pub fn dust_generations_collapsed_update(
        &self,
        start_index: u64,
        end_index: u64,
    ) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => MerkleTreeCollapsedUpdate::new(
                &ledger_state.dust.generation.generating_tree.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustGenerationsMerkleTreeCollapsedUpdate", error)),
            Self::V9 { ledger_state, .. } => MerkleTreeCollapsedUpdateV9::new(
                &ledger_state.dust.generation.generating_tree.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustGenerationsMerkleTreeCollapsedUpdate", error)),
            Self::V10 { ledger_state, .. } => MerkleTreeCollapsedUpdateV10::new(
                &ledger_state.dust.generation.generating_tree.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustGenerationsMerkleTreeCollapsedUpdate", error)),
        }
    }

    /// Get the serialized dust commitments merkle-tree collapsed update for the given indices.
    pub fn dust_commitments_collapsed_update(
        &self,
        start_index: u64,
        end_index: u64,
    ) -> Result<ByteVec, Error> {
        match self {
            Self::V8 { ledger_state, .. } => MerkleTreeCollapsedUpdate::new(
                &ledger_state.dust.utxo.commitments.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustCommitmentsMerkleTreeCollapsedUpdate", error)),
            Self::V9 { ledger_state, .. } => MerkleTreeCollapsedUpdateV9::new(
                &ledger_state.dust.utxo.commitments.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustCommitmentsMerkleTreeCollapsedUpdate", error)),
            Self::V10 { ledger_state, .. } => MerkleTreeCollapsedUpdateV10::new(
                &ledger_state.dust.utxo.commitments.rehash(),
                start_index,
                end_index,
            )
            .map_err(|error| Error::InvalidUpdate(error.into()))?
            .tagged_serialize()
            .map_err(|error| Error::Serialize("DustCommitmentsMerkleTreeCollapsedUpdate", error)),
        }
    }
}

impl LedgerState<v1_1::LedgerDb> {
    /// To be called after applying transactions.
    pub fn finalize_apply_transactions(
        &mut self,
        block_timestamp: u64,
    ) -> Result<LedgerParameters, Error> {
        match self {
            Self::V8 {
                ledger_state,
                block_fullness,
            } => {
                let timestamp = timestamp(block_timestamp);
                let block_limits = ledger_state.parameters.limits.block_limits;
                let normalized_fullness =
                    clamp_and_normalize(block_fullness, &block_limits, "post_block_update")?;
                let overall_fullness = FixedPoint::max(
                    FixedPoint::max(
                        FixedPoint::max(
                            normalized_fullness.read_time,
                            normalized_fullness.compute_time,
                        ),
                        normalized_fullness.block_usage,
                    ),
                    FixedPoint::max(
                        normalized_fullness.bytes_written,
                        normalized_fullness.bytes_churned,
                    ),
                );

                let ledger_state = ledger_state
                    .post_block_update(timestamp, normalized_fullness, overall_fullness)
                    .map_err(|error| Error::BlockLimitExceeded(error.into()))?;

                let ledger_parameters = ledger_state.parameters.deref().to_owned();

                *self = Self::V8 {
                    ledger_state,
                    block_fullness: Default::default(),
                };

                Ok(LedgerParameters::V8(ledger_parameters))
            }

            Self::V9 {
                ledger_state,
                block_fullness,
            } => {
                let timestamp = timestamp(block_timestamp);
                let block_limits = ledger_state.parameters.limits.block_limits;
                let normalized_fullness =
                    clamp_and_normalize(block_fullness, &block_limits, "post_block_update")?;
                let overall_fullness = FixedPoint::max(
                    FixedPoint::max(
                        FixedPoint::max(
                            normalized_fullness.read_time,
                            normalized_fullness.compute_time,
                        ),
                        normalized_fullness.block_usage,
                    ),
                    FixedPoint::max(
                        normalized_fullness.bytes_written,
                        normalized_fullness.bytes_churned,
                    ),
                );

                let ledger_state = ledger_state
                    .post_block_update(timestamp, normalized_fullness, overall_fullness)
                    .map_err(|error| Error::BlockLimitExceeded(error.into()))?;

                let ledger_parameters = ledger_state.parameters.deref().to_owned();

                *self = Self::V9 {
                    ledger_state,
                    block_fullness: Default::default(),
                };

                Ok(LedgerParameters::V9(ledger_parameters))
            }

            Self::V10 {
                ledger_state,
                block_fullness,
            } => {
                let timestamp = timestamp(block_timestamp);
                let block_limits = ledger_state.parameters.limits.block_limits;
                let normalized_fullness =
                    clamp_and_normalize(block_fullness, &block_limits, "post_block_update")?;
                let overall_fullness = FixedPoint::max(
                    FixedPoint::max(
                        FixedPoint::max(
                            normalized_fullness.read_time,
                            normalized_fullness.compute_time,
                        ),
                        normalized_fullness.block_usage,
                    ),
                    FixedPoint::max(
                        normalized_fullness.bytes_written,
                        normalized_fullness.bytes_churned,
                    ),
                );

                let ledger_state = ledger_state
                    .post_block_update(timestamp, normalized_fullness, overall_fullness)
                    .map_err(|error| Error::BlockLimitExceeded(error.into()))?;

                let ledger_parameters = ledger_state.parameters.deref().to_owned();

                *self = Self::V10 {
                    ledger_state,
                    block_fullness: Default::default(),
                };

                Ok(LedgerParameters::V10(ledger_parameters))
            }
        }
    }
}

/// Facade for ledger parameters across supported (protocol) versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerParameters {
    V8(LedgerParametersV8),
    V9(LedgerParametersV9),
    V10(LedgerParametersV10),
}

impl LedgerParameters {
    /// Serialize these ledger parameters.
    #[trace]
    pub fn serialize(&self) -> Result<SerializedLedgerParameters, Error> {
        match self {
            Self::V8(parameters) => parameters
                .tagged_serialize()
                .map_err(|error| Error::Serialize("SerializedLedgerParametersV8", error)),
            Self::V9(parameters) => parameters
                .tagged_serialize()
                .map_err(|error| Error::Serialize("SerializedLedgerParametersV9", error)),
            Self::V10(parameters) => parameters
                .tagged_serialize()
                .map_err(|error| Error::Serialize("SerializedLedgerParametersV10", error)),
        }
    }
}

/// Facade for zswap state Merkle tree root across supported (protocol) versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZswapMerkleTreeRoot {
    V8(MerkleTreeDigest),
    V9(MerkleTreeDigestV9),
    V10(MerkleTreeDigestV10),
}

impl ZswapMerkleTreeRoot {
    /// Untagged deserialize the given serialized zswap state root using the given protocol version.
    #[trace(properties = { "ledger_version": "{ledger_version}" })]
    pub fn deserialize(
        zswap_state_root: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        let zswap_state_root = match ledger_version {
            LedgerVersion::V8 => {
                let digest = MerkleTreeDigest::deserialize(&mut zswap_state_root.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("MerkleTreeDigestV8", error))?;
                Self::V8(digest)
            }
            LedgerVersion::V9 => {
                let digest = MerkleTreeDigestV9::deserialize(&mut zswap_state_root.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("MerkleTreeDigestV9", error))?;
                Self::V9(digest)
            }
            LedgerVersion::V10 => {
                let digest = MerkleTreeDigestV10::deserialize(&mut zswap_state_root.as_ref(), 0)
                    .map_err(|error| Error::Deserialize("MerkleTreeDigestV10", error))?;
                Self::V10(digest)
            }
        };

        Ok(zswap_state_root)
    }

    /// Serialize this zswap state root.
    #[trace]
    pub fn serialize(&self) -> Result<SerializedZswapMerkleTreeRoot, Error> {
        match self {
            Self::V8(digest) => digest
                .serialize()
                .map_err(|error| Error::Serialize("MerkleTreeDigestV8", error)),
            Self::V9(digest) => digest
                .serialize()
                .map_err(|error| Error::Serialize("MerkleTreeDigestV9", error)),
            Self::V10(digest) => digest
                .serialize()
                .map_err(|error| Error::Serialize("MerkleTreeDigestV10", error)),
        }
    }
}

fn timestamp(block_timestamp: u64) -> Timestamp {
    Timestamp::from_secs(block_timestamp / 1000)
}

fn make_ledger_events_v8<D>(events: Vec<EventV8<D>>) -> Result<Vec<LedgerEvent>, Error>
where
    D: DB,
{
    events
        .into_iter()
        .map(|event| {
            let raw = event
                .tagged_serialize()
                .map_err(|error| Error::Serialize("EventV8", error))?;
            Ok::<_, Error>((event, raw))
        })
        .filter_map_ok(|(event, raw)| match event.content {
            EventDetailsV8::ZswapInput { nullifier, .. } => Some(Ok(LedgerEvent::zswap_input(
                raw,
                nullifier.0.0.to_vec().into(),
            ))),

            EventDetailsV8::ZswapOutput { .. } => Some(Ok(LedgerEvent::zswap_output(raw))),

            EventDetailsV8::ContractDeploy { .. } => None,

            EventDetailsV8::ContractLog { .. } => None,

            EventDetailsV8::ParamChange(..) => Some(Ok(LedgerEvent::param_change(raw))),

            EventDetailsV8::DustInitialUtxo {
                output,
                generation,
                generation_index,
                ..
            } => Some(make_dust_initial_utxo_v8(
                output,
                generation,
                generation_index,
                raw,
            )),

            EventDetailsV8::DustGenerationDtimeUpdate { update, .. } => {
                Some(make_dust_generation_dtime_update_v8(update, raw))
            }

            EventDetailsV8::DustSpendProcessed {
                nullifier,
                commitment,
                ..
            } => Some(Ok(LedgerEvent::dust_spend_processed(
                raw,
                nullifier.0.0.to_bytes_le().to_vec().into(),
                commitment.0.0.to_bytes_le().to_vec().into(),
            ))),

            other => Some(Err(Error::UnsupportedEventVariant(format!("{other:?}")))),
        })
        .flatten()
        .collect::<Result<_, _>>()
}

fn make_dust_initial_utxo_v8(
    output: QualifiedDustOutputV8,
    generation: DustGenerationInfoV8,
    generation_index: u64,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let owner = output
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV8", error))?;

    let qualified_output = dust::QualifiedDustOutput {
        initial_value: output.initial_value,
        owner,
        nonce: output.nonce.0.to_bytes_le().into(),
        seq: output.seq,
        ctime: output.ctime.to_secs(),
        backing_night: output.backing_night.0.0.into(),
        mt_index: output.mt_index,
    };

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV8", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: output.backing_night.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: output.ctime.to_secs(),
        dtime: generation.dtime.to_secs(),
    };

    Ok(LedgerEvent::dust_initial_utxo(
        raw,
        qualified_output,
        generation_info,
        generation_index,
    ))
}

fn make_dust_generation_dtime_update_v8(
    update: TreeInsertionPath<DustGenerationInfoV8>,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let generation = &update.leaf.1;

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV8", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: generation.nonce.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: 0, // DustGenerationInfo from ledger doesn't have ctime, only dtime
        dtime: generation.dtime.to_secs(),
    };

    let mt_index = update
        .path
        .iter()
        .rev()
        .enumerate()
        .fold(0u64, |mt_index, (depth, entry)| {
            if !entry.goes_left {
                mt_index | (1u64 << depth)
            } else {
                mt_index
            }
        });

    let tree_insertion_path = update
        .tagged_serialize()
        .map_err(|error| Error::Serialize("TreeInsertionPath<DustGenerationInfoV8>", error))?;

    Ok(LedgerEvent::dust_generation_dtime_update(
        raw,
        generation_info,
        mt_index,
        tree_insertion_path,
    ))
}

fn make_unshielded_utxos_for_regular_transaction_v8<D>(
    transaction: TransactionV8<D>,
    transaction_result: &TransactionResult,
    ledger_state: &LedgerStateV8<D>,
) -> (Vec<UnshieldedUtxo>, Vec<UnshieldedUtxo>)
where
    D: DB,
{
    // Skip UTXO creation entirely for failed transactions, because no state changes occurred on the
    // ledger.
    if matches!(transaction_result, TransactionResult::Failure) {
        return (vec![], vec![]);
    }

    match transaction {
        TransactionV8::Standard(transaction) => {
            let successful_segments = match &transaction_result {
                TransactionResult::Success => transaction.segments().into_iter().collect(),

                TransactionResult::PartialSuccess(segments) => segments
                    .iter()
                    .filter_map(|(id, success)| success.then_some(id))
                    .copied()
                    .collect(),

                TransactionResult::Failure => HashSet::new(),
            };

            let mut outputs = vec![];
            let mut inputs = vec![];

            for segment in transaction.segments() {
                // Guaranteed phase.
                if segment == 0 {
                    for intent in transaction.intents.values() {
                        extend_unshielded_utxos_v8(
                            &mut outputs,
                            &mut inputs,
                            segment,
                            &intent,
                            true,
                            ledger_state,
                        );
                    }

                // Fallible phase.
                } else if let Some(intent) = transaction.intents.get(&segment)
                    && successful_segments.contains(&segment)
                {
                    extend_unshielded_utxos_v8(
                        &mut outputs,
                        &mut inputs,
                        segment,
                        &intent,
                        false,
                        ledger_state,
                    );
                }
            }

            (outputs, inputs)
        }

        // ClaimRewards creates a single unshielded UTXO for the claimed amount.
        TransactionV8::ClaimRewards(claim) => {
            let owner = UserAddress::from(claim.owner);
            let ledger_intent_hash = {
                // ClaimRewards don't have intents, but UTXOs need an intent hash. We compute this
                // hash the same way that the ledger does internally.
                let output = OutputInstructionUnshieldedV8 {
                    amount: claim.value,
                    target_address: owner,
                    nonce: claim.nonce,
                };
                output.mk_intent_hash(NIGHT)
            };
            let intent_hash = ledger_intent_hash.0.0.into();
            let initial_nonce = make_initial_nonce_v8(OUTPUT_INDEX_ZERO, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v8(OUTPUT_INDEX_ZERO, intent_hash, ledger_state);
            let utxo = UtxoV8 {
                value: claim.value,
                owner,
                type_: UnshieldedTokenType::default(),
                intent_hash: ledger_intent_hash,
                output_no: OUTPUT_INDEX_ZERO,
            };

            let utxo = UnshieldedUtxo {
                owner: owner.0.0.into(),
                token_type: TokenType::default(), // Native token (all zeros).
                value: claim.value,
                intent_hash,
                output_index: OUTPUT_INDEX_ZERO,
                ctime: ctime_v8(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            };

            (vec![utxo], vec![]) // Creates one UTXO, spends none.
        }
    }
}

fn make_unshielded_utxos_for_system_transaction_v8<D>(
    transaction: SystemTransactionV8,
    ledger_state: &LedgerStateV8<D>,
) -> Vec<UnshieldedUtxo>
where
    D: DB,
{
    match transaction {
        SystemTransactionV8::PayFromTreasuryUnshielded {
            outputs,
            token_type,
        } => {
            outputs
                .iter()
                .enumerate()
                .map(|(index, output)| {
                    // Compute intent_hash same way ledger does:
                    // midnight-ledger/ledger/src/structure.rs:589
                    let ledger_intent_hash = output.clone().mk_intent_hash(token_type);
                    let intent_hash = ledger_intent_hash.0.0.into();
                    let initial_nonce = make_initial_nonce_v8(index as u32, intent_hash);
                    let registered_for_dust_generation =
                        registered_for_dust_generation_v8(index as u32, intent_hash, ledger_state);
                    let utxo = UtxoV8 {
                        value: output.amount,
                        owner: output.target_address,
                        type_: token_type,
                        intent_hash: ledger_intent_hash,
                        output_no: index as u32,
                    };

                    UnshieldedUtxo {
                        owner: output.target_address.0.0.into(),
                        token_type: token_type.0.0.into(),
                        value: output.amount,
                        intent_hash,
                        output_index: index as u32,
                        ctime: ctime_v8(&utxo, ledger_state),
                        initial_nonce,
                        registered_for_dust_generation,
                    }
                })
                .collect()
        }

        _ => vec![], // Other system transaction types don't create unshielded UTXOs.
    }
}

fn extend_unshielded_utxos_v8<D>(
    outputs: &mut Vec<UnshieldedUtxo>,
    inputs: &mut Vec<UnshieldedUtxo>,
    segment_id: u16,
    intent: &IntentV8<D>,
    guaranteed: bool,
    ledger_state: &LedgerStateV8<D>,
) where
    D: DB,
{
    let ledger_intent_hash = intent
        .erase_proofs()
        .erase_signatures()
        .intent_hash(segment_id);
    let intent_hash = ledger_intent_hash.0.0.into();

    let intent_outputs = if guaranteed {
        intent.guaranteed_outputs()
    } else {
        intent.fallible_outputs()
    };
    let intent_outputs = intent_outputs
        .into_iter()
        .enumerate()
        .map(|(output_index, output)| {
            let output_index = output_index as u32;
            let initial_nonce = make_initial_nonce_v8(output_index, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v8(output_index, intent_hash, ledger_state);
            let utxo = UtxoV8 {
                value: output.value,
                owner: output.owner,
                type_: output.type_,
                intent_hash: ledger_intent_hash,
                output_no: output_index,
            };

            UnshieldedUtxo {
                owner: output.owner.0.0.into(),
                token_type: output.type_.0.0.into(),
                value: output.value,
                intent_hash,
                output_index,
                ctime: ctime_v8(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            }
        });
    outputs.extend(intent_outputs);

    let intent_inputs = if guaranteed {
        intent.guaranteed_inputs()
    } else {
        intent.fallible_inputs()
    };
    let intent_inputs = intent_inputs.into_iter().map(|spend| {
        let intent_hash = spend.intent_hash.0.0.into();
        let initial_nonce = make_initial_nonce_v8(spend.output_no, intent_hash);
        let registered_for_dust_generation =
            registered_for_dust_generation_v8(spend.output_no, intent_hash, ledger_state);
        let utxo = UtxoV8 {
            value: spend.value,
            owner: UserAddress::from(spend.owner.clone()),
            type_: spend.type_,
            intent_hash: spend.intent_hash,
            output_no: spend.output_no,
        };

        UnshieldedUtxo {
            owner: UserAddress::from(spend.owner).0.0.into(),
            token_type: spend.type_.0.0.into(),
            value: spend.value,
            intent_hash,
            output_index: spend.output_no,
            ctime: ctime_v8(&utxo, ledger_state),
            initial_nonce,
            registered_for_dust_generation,
        }
    });
    inputs.extend(intent_inputs);
}

fn make_initial_nonce_v8(output_index: u32, intent_hash: IntentHash) -> Nonce {
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV8(persistent_commit(&output_index, intent_hash));
    ByteArray(initial_nonce.0.0)
}

fn registered_for_dust_generation_v8<D>(
    output_index: u32,
    intent_hash: IntentHash,
    ledger_state: &LedgerStateV8<D>,
) -> bool
where
    D: DB,
{
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV8(persistent_commit(&output_index, intent_hash));
    ledger_state
        .dust
        .generation
        .night_indices
        .contains_key(&initial_nonce)
}

fn ctime_v8<D>(utxo: &UtxoV8, ledger_state: &LedgerStateV8<D>) -> Option<u64>
where
    D: DB,
{
    ledger_state
        .utxo
        .utxos
        .get(utxo)
        .map(|meta| meta.ctime.to_secs())
}

// --- ledger v9 mirrors of the above helpers ---
//
// base-crypto, coin-structure and transient-crypto are unified across v8 and
// v9, so the shared domain / cost / merkle types are reused; only the ledger
// (events, dust, structure) types are v9-specific.

fn make_ledger_events_v9<D>(events: Vec<EventV9<D>>) -> Result<Vec<LedgerEvent>, Error>
where
    D: DB,
{
    events
        .into_iter()
        .map(|event| {
            let raw = event
                .tagged_serialize()
                .map_err(|error| Error::Serialize("EventV9", error))?;
            Ok::<_, Error>((event, raw))
        })
        .filter_map_ok(|(event, raw)| match event.content {
            EventDetailsV9::ZswapInput { nullifier, .. } => Some(Ok(LedgerEvent::zswap_input(
                raw,
                nullifier.0.0.to_vec().into(),
            ))),

            EventDetailsV9::ZswapOutput { .. } => Some(Ok(LedgerEvent::zswap_output(raw))),

            EventDetailsV9::ContractDeploy { .. } => None,

            EventDetailsV9::ContractLog {
                address,
                entry_point,
                logged_item,
            } => {
                let attributes = make_contract_event_attributes(&logged_item, entry_point);
                Some(Ok(LedgerEvent::contract_event(
                    raw,
                    address.0.0.to_vec().into(),
                    None,
                    attributes,
                )))
            }

            EventDetailsV9::ParamChange(..) => Some(Ok(LedgerEvent::param_change(raw))),

            EventDetailsV9::DustInitialUtxo {
                output,
                generation,
                generation_index,
                ..
            } => Some(make_dust_initial_utxo_v9(
                output,
                generation,
                generation_index,
                raw,
            )),

            EventDetailsV9::DustGenerationDtimeUpdate { update, .. } => {
                Some(make_dust_generation_dtime_update_v9(update, raw))
            }

            EventDetailsV9::DustSpendProcessed {
                nullifier,
                commitment,
                ..
            } => Some(Ok(LedgerEvent::dust_spend_processed(
                raw,
                nullifier.0.0.to_bytes_le().to_vec().into(),
                commitment.0.0.to_bytes_le().to_vec().into(),
            ))),

            other => Some(Err(Error::UnsupportedEventVariant(format!("{other:?}")))),
        })
        .flatten()
        .collect::<Result<_, _>>()
}

fn make_ledger_events_v10<D>(events: Vec<EventV10<D>>) -> Result<Vec<LedgerEvent>, Error>
where
    D: DB,
{
    events
        .into_iter()
        .map(|event| {
            let raw = event
                .tagged_serialize()
                .map_err(|error| Error::Serialize("EventV10", error))?;
            Ok::<_, Error>((event, raw))
        })
        .filter_map_ok(|(event, raw)| match event.content {
            EventDetailsV10::ZswapInput { nullifier, .. } => Some(Ok(LedgerEvent::zswap_input(
                raw,
                nullifier.0.0.to_vec().into(),
            ))),

            EventDetailsV10::ZswapOutput { .. } => Some(Ok(LedgerEvent::zswap_output(raw))),

            EventDetailsV10::ContractDeploy { .. } => None,

            EventDetailsV10::ContractLog {
                address,
                entry_point,
                logged_item,
            } => {
                let attributes = make_contract_event_attributes_v10(&logged_item, entry_point);
                Some(Ok(LedgerEvent::contract_event(
                    raw,
                    address.0.0.to_vec().into(),
                    None,
                    attributes,
                )))
            }

            EventDetailsV10::ParamChange(..) => Some(Ok(LedgerEvent::param_change(raw))),

            EventDetailsV10::DustInitialUtxo {
                output,
                generation,
                generation_index,
                ..
            } => Some(make_dust_initial_utxo_v10(
                output,
                generation,
                generation_index,
                raw,
            )),

            EventDetailsV10::DustGenerationDtimeUpdate { update, .. } => {
                Some(make_dust_generation_dtime_update_v10(update, raw))
            }

            EventDetailsV10::DustSpendProcessed {
                nullifier,
                commitment,
                ..
            } => Some(Ok(LedgerEvent::dust_spend_processed(
                raw,
                nullifier.0.0.to_bytes_le().to_vec().into(),
                commitment.0.0.to_bytes_le().to_vec().into(),
            ))),

            other => Some(Err(Error::UnsupportedEventVariant(format!("{other:?}")))),
        })
        .flatten()
        .collect::<Result<_, _>>()
}

/// Map a v9 `VersionedLogItem` to the corresponding `LedgerEventAttributes`
/// variant based on its `LogEventType` and decode the per-event payload from
/// `StateValue<D>`. The decoder follows the CoIP-442 + MIP-0002 spec exactly.
///
/// Wire format assumptions (verified against the onchain-vm
/// `try_decode_event` path, Compact compiler `serialize<T, n>` circuit, and
/// the `midnight-events.ss` per-event size table):
/// - `VersionedLogItem.data` is `StateValue::Cell(AlignedValue)` with a single `ValueAtom`
///   containing the flat concatenated bytes of the event struct.
/// - `ValueAtom` strips trailing zeros; the decoder pads back to the expected size before slicing.
/// - `Bytes<N>` = N raw bytes.
/// - `Uint<128>` = 16 bytes, little-endian.
/// - `Maybe<T>` = 1 tag byte (0=None, 1=Some) + sizeof(T) value bytes; value is zeroed in the wire
///   when `is_some=false`.
/// - `Either<A,B>` = 1 tag byte (0=Left/User, 1=Right/Contract) + sizeof(max(A,B)) value bytes.
///
/// If the wire shape diverges (non-Cell, wrong size, multi-atom, etc.), the
/// decoder logs a warning and returns the variant with empty/default payload
/// fields, so the event still flows through to the events surface without
/// silent data corruption.
fn make_contract_event_attributes<D>(
    item: &VersionedLogItem<D>,
    entry_point: EntryPointBuf,
) -> LedgerEventAttributes
where
    D: DB,
{
    let version = item.version;
    let entry_point: ByteVec = entry_point.0.into();
    // Per-event minimum atom-bytes lengths after Compact's trailing-zero
    // stripping. Set so that an emission whose only-trailing-zero stripping
    // is the final value field still decodes correctly, while an emission
    // with a missing (truncated) leading field falls back. Crucial for the
    // UnshieldedSpend / UnshieldedReceive layouts: the spec size is 145
    // bytes; min 129 (= 145 - 16, only the u128 amount fully stripped)
    // rejects superseded shorter layouts (e.g. the pre-domainSep 113-byte
    // emissions) cleanly.
    match item.event_type {
        LogEventType::ShieldedSpend => {
            // nullifier is a 32-byte hash; require all 32 bytes.
            let bytes = extract_flat_bytes(&item.data, SHIELDED_SPEND_SIZE, SHIELDED_SPEND_SIZE);
            let nullifier = bytes
                .and_then(|bytes| take_bytes(&bytes, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            LedgerEventAttributes::ContractShieldedSpend {
                version,
                entry_point,
                nullifier,
            }
        }
        LogEventType::ShieldedReceive => {
            // Canonical MIP-0002 (mips/mip-0002-public-contract-log-emission.md
            // Appendix A on main): (commitment, ciphertext: Maybe<Bytes<512>>,
            // contractAddress: Maybe<ContractAddress>). The CoIP-442 head agrees
            // (commit e537fc9 "Reorder ShieldedReceive fields"). Compact issue-377
            // currently emits the older (commitment, contractAddress, ciphertext)
            // order; that's a Compact-side catch-up issue, not the indexer's.
            //
            // Trailing-zero stripping can strip the entire trailing
            // contractAddress (33 bytes) + the ciphertext value bytes
            // (up to 512), so min = 32 (commitment only).
            let bytes = extract_flat_bytes(&item.data, BYTES_32_SIZE, SHIELDED_RECEIVE_SIZE);
            let commitment = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let ciphertext = bytes
                .as_deref()
                .and_then(|b| take_maybe_bytes(b, BYTES_32_SIZE, 512));
            let receiving_contract_address = bytes
                .as_deref()
                .and_then(|b| take_maybe_bytes(b, BYTES_32_SIZE + MAYBE_512_SIZE, BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedReceive {
                version,
                entry_point,
                commitment,
                ciphertext,
                receiving_contract_address,
            }
        }
        LogEventType::ShieldedMint => {
            // (commitment 32, domain_sep 32, amount Maybe<Uint128> 17).
            // Min = 32+32 (commitment+domain_sep) since amount Maybe can be
            // fully stripped (tag byte 0 + 16 zero bytes = 17 strippable).
            let bytes = extract_flat_bytes(&item.data, 2 * BYTES_32_SIZE, SHIELDED_MINT_SIZE);
            let commitment = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_maybe_uint_128_le(b, 2 * BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedMint {
                version,
                entry_point,
                commitment,
                domain_sep,
                amount,
            }
        }
        LogEventType::ShieldedBurn => {
            // (nullifier 32, amount Maybe<Uint128> 17). Min = 32.
            let bytes = extract_flat_bytes(&item.data, BYTES_32_SIZE, SHIELDED_BURN_SIZE);
            let nullifier = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_maybe_uint_128_le(b, BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedBurn {
                version,
                entry_point,
                nullifier,
                amount,
            }
        }
        LogEventType::UnshieldedSpend => {
            // (sender Either 65, domain_sep 32, token_type 32, amount u128 16). 145 bytes.
            // Min = 129 (= 145 - 16, only the amount u128 fully stripped to zero).
            let bytes = extract_flat_bytes(
                &item.data,
                UNSHIELDED_SPEND_SIZE - UINT_128_SIZE,
                UNSHIELDED_SPEND_SIZE,
            );
            let sender = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE + BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedSpend {
                version,
                entry_point,
                sender,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventType::UnshieldedReceive => {
            // Same shape and min as UnshieldedSpend (recipient instead of sender).
            let bytes = extract_flat_bytes(
                &item.data,
                UNSHIELDED_RECEIVE_SIZE - UINT_128_SIZE,
                UNSHIELDED_RECEIVE_SIZE,
            );
            let recipient = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE + BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedReceive {
                version,
                entry_point,
                recipient,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventType::UnshieldedMint => {
            // (domain_sep 32, token_type 32, amount u128 16). 80 bytes.
            // Min = 64 (amount fully stripped to zero).
            let bytes = extract_flat_bytes(
                &item.data,
                UNSHIELDED_MINT_SIZE - UINT_128_SIZE,
                UNSHIELDED_MINT_SIZE,
            );
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedMint {
                version,
                entry_point,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventType::UnshieldedBurn => {
            // (sender Either 65, token_type 32, amount u128 16). 113 bytes.
            // Min = 97 (amount fully stripped to zero).
            let bytes = extract_flat_bytes(
                &item.data,
                UNSHIELDED_BURN_SIZE - UINT_128_SIZE,
                UNSHIELDED_BURN_SIZE,
            );
            let sender = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedBurn {
                version,
                entry_point,
                sender,
                token_type,
                amount,
            }
        }
        LogEventType::Paused => LedgerEventAttributes::ContractPaused {
            version,
            entry_point,
        },
        LogEventType::Unpaused => LedgerEventAttributes::ContractUnpaused {
            version,
            entry_point,
        },
        LogEventType::Misc => {
            // (name 32, payload 256). Min = 32 (payload all-zero strippable).
            let bytes = extract_flat_bytes(&item.data, BYTES_32_SIZE, MISC_SIZE);
            let name = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let payload = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, 256))
                .unwrap_or_default();
            LedgerEventAttributes::ContractMisc {
                version,
                entry_point,
                name,
                payload,
            }
        }
    }
}

/// Map a v9 `VersionedLogItemV10` to the corresponding `LedgerEventAttributes`
/// variant based on its `LogEventType` and decode the per-event payload from
/// `StateValueV10<D>`. The decoder follows the CoIP-442 + MIP-0002 spec exactly.
///
/// Wire format assumptions (verified against the onchain-vm
/// `try_decode_event` path, Compact compiler `serialize<T, n>` circuit, and
/// the `midnight-events.ss` per-event size table):
/// - `VersionedLogItemV10.data` is `StateValueV10::Cell(AlignedValue)` with a single `ValueAtom`
///   containing the flat concatenated bytes of the event struct.
/// - `ValueAtom` strips trailing zeros; the decoder pads back to the expected size before slicing.
/// - `Bytes<N>` = N raw bytes.
/// - `Uint<128>` = 16 bytes, little-endian.
/// - `Maybe<T>` = 1 tag byte (0=None, 1=Some) + sizeof(T) value bytes; value is zeroed in the wire
///   when `is_some=false`.
/// - `Either<A,B>` = 1 tag byte (0=Left/User, 1=Right/Contract) + sizeof(max(A,B)) value bytes.
///
/// If the wire shape diverges (non-Cell, wrong size, multi-atom, etc.), the
/// decoder logs a warning and returns the variant with empty/default payload
/// fields, so the event still flows through to the events surface without
/// silent data corruption.
fn make_contract_event_attributes_v10<D>(
    item: &VersionedLogItemV10<D>,
    entry_point: EntryPointBufV10,
) -> LedgerEventAttributes
where
    D: DB,
{
    let version = item.version;
    let entry_point: ByteVec = entry_point.0.into();
    // Per-event minimum atom-bytes lengths after Compact's trailing-zero
    // stripping. Set so that an emission whose only-trailing-zero stripping
    // is the final value field still decodes correctly, while an emission
    // with a missing (truncated) leading field falls back. Crucial for the
    // UnshieldedSpend / UnshieldedReceive layouts: the spec size is 145
    // bytes; min 129 (= 145 - 16, only the u128 amount fully stripped)
    // rejects superseded shorter layouts (e.g. the pre-domainSep 113-byte
    // emissions) cleanly.
    match item.event_type {
        LogEventTypeV10::ShieldedSpend => {
            // nullifier is a 32-byte hash; require all 32 bytes.
            let bytes =
                extract_flat_bytes_v10(&item.data, SHIELDED_SPEND_SIZE, SHIELDED_SPEND_SIZE);
            let nullifier = bytes
                .and_then(|bytes| take_bytes(&bytes, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            LedgerEventAttributes::ContractShieldedSpend {
                version,
                entry_point,
                nullifier,
            }
        }
        LogEventTypeV10::ShieldedReceive => {
            // Canonical MIP-0002 (mips/mip-0002-public-contract-log-emission.md
            // Appendix A on main): (commitment, ciphertext: Maybe<Bytes<512>>,
            // contractAddress: Maybe<ContractAddress>). The CoIP-442 head agrees
            // (commit e537fc9 "Reorder ShieldedReceive fields"). Compact issue-377
            // currently emits the older (commitment, contractAddress, ciphertext)
            // order; that's a Compact-side catch-up issue, not the indexer's.
            //
            // Trailing-zero stripping can strip the entire trailing
            // contractAddress (33 bytes) + the ciphertext value bytes
            // (up to 512), so min = 32 (commitment only).
            let bytes = extract_flat_bytes_v10(&item.data, BYTES_32_SIZE, SHIELDED_RECEIVE_SIZE);
            let commitment = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let ciphertext = bytes
                .as_deref()
                .and_then(|b| take_maybe_bytes(b, BYTES_32_SIZE, 512));
            let receiving_contract_address = bytes
                .as_deref()
                .and_then(|b| take_maybe_bytes(b, BYTES_32_SIZE + MAYBE_512_SIZE, BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedReceive {
                version,
                entry_point,
                commitment,
                ciphertext,
                receiving_contract_address,
            }
        }
        LogEventTypeV10::ShieldedMint => {
            // (commitment 32, domain_sep 32, amount Maybe<Uint128> 17).
            // Min = 32+32 (commitment+domain_sep) since amount Maybe can be
            // fully stripped (tag byte 0 + 16 zero bytes = 17 strippable).
            let bytes = extract_flat_bytes_v10(&item.data, 2 * BYTES_32_SIZE, SHIELDED_MINT_SIZE);
            let commitment = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_maybe_uint_128_le(b, 2 * BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedMint {
                version,
                entry_point,
                commitment,
                domain_sep,
                amount,
            }
        }
        LogEventTypeV10::ShieldedBurn => {
            // (nullifier 32, amount Maybe<Uint128> 17). Min = 32.
            let bytes = extract_flat_bytes_v10(&item.data, BYTES_32_SIZE, SHIELDED_BURN_SIZE);
            let nullifier = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_maybe_uint_128_le(b, BYTES_32_SIZE));
            LedgerEventAttributes::ContractShieldedBurn {
                version,
                entry_point,
                nullifier,
                amount,
            }
        }
        LogEventTypeV10::UnshieldedSpend => {
            // (sender Either 65, domain_sep 32, token_type 32, amount u128 16). 145 bytes.
            // Min = 129 (= 145 - 16, only the amount u128 fully stripped to zero).
            let bytes = extract_flat_bytes_v10(
                &item.data,
                UNSHIELDED_SPEND_SIZE - UINT_128_SIZE,
                UNSHIELDED_SPEND_SIZE,
            );
            let sender = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE + BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedSpend {
                version,
                entry_point,
                sender,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventTypeV10::UnshieldedReceive => {
            // Same shape and min as UnshieldedSpend (recipient instead of sender).
            let bytes = extract_flat_bytes_v10(
                &item.data,
                UNSHIELDED_RECEIVE_SIZE - UINT_128_SIZE,
                UNSHIELDED_RECEIVE_SIZE,
            );
            let recipient = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE + BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedReceive {
                version,
                entry_point,
                recipient,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventTypeV10::UnshieldedMint => {
            // (domain_sep 32, token_type 32, amount u128 16). 80 bytes.
            // Min = 64 (amount fully stripped to zero).
            let bytes = extract_flat_bytes_v10(
                &item.data,
                UNSHIELDED_MINT_SIZE - UINT_128_SIZE,
                UNSHIELDED_MINT_SIZE,
            );
            let domain_sep = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, 2 * BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedMint {
                version,
                entry_point,
                domain_sep,
                token_type,
                amount,
            }
        }
        LogEventTypeV10::UnshieldedBurn => {
            // (sender Either 65, token_type 32, amount u128 16). 113 bytes.
            // Min = 97 (amount fully stripped to zero).
            let bytes = extract_flat_bytes_v10(
                &item.data,
                UNSHIELDED_BURN_SIZE - UINT_128_SIZE,
                UNSHIELDED_BURN_SIZE,
            );
            let sender = bytes
                .as_deref()
                .and_then(|b| take_either_address(b, 0))
                .unwrap_or_else(|| AddressOrContract::User(ByteVec::default()));
            let token_type = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, EITHER_SIZE, BYTES_32_SIZE))
                .unwrap_or_default();
            let amount = bytes
                .as_deref()
                .and_then(|b| take_uint_128_le(b, EITHER_SIZE + BYTES_32_SIZE))
                .unwrap_or_else(|| "0".to_string());
            LedgerEventAttributes::ContractUnshieldedBurn {
                version,
                entry_point,
                sender,
                token_type,
                amount,
            }
        }
        LogEventTypeV10::Paused => LedgerEventAttributes::ContractPaused {
            version,
            entry_point,
        },
        LogEventTypeV10::Unpaused => LedgerEventAttributes::ContractUnpaused {
            version,
            entry_point,
        },
        LogEventTypeV10::Misc => {
            // (name 32, payload 256). Min = 32 (payload all-zero strippable).
            let bytes = extract_flat_bytes_v10(&item.data, BYTES_32_SIZE, MISC_SIZE);
            let name = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, 0, BYTES_32_SIZE))
                .unwrap_or_default();
            let payload = bytes
                .as_deref()
                .and_then(|b| take_bytes(b, BYTES_32_SIZE, 256))
                .unwrap_or_default();
            LedgerEventAttributes::ContractMisc {
                version,
                entry_point,
                name,
                payload,
            }
        }
    }
}

/// Extract a `Vec<u8>` of exactly `max` bytes from a `StateValue::Cell`,
/// padding with trailing zeros if Compact stripped them on the wire. Returns
/// `None` on any structural mismatch:
/// - non-Cell `StateValue`
/// - multi-atom `AlignedValue` (Compact's `serialize<T, n>` produces a single atom for the flat
///   byte payload)
/// - atom longer than `max` (oversize — wrong event type or unexpected layout)
/// - atom shorter than `min` (undersize — likely a different event-struct layout, e.g. a
///   superseded pre-domainSep UnshieldedSpend/Receive emission shorter than the spec's 145-byte
///   layout)
///
/// `min` is the per-event minimum atom-byte length after maximum trailing-zero
/// stripping of the last variable-width field. `max` is the canonical full
/// size per CoIP-442 + MIP-0002.
fn extract_flat_bytes<D>(data: &StateValue<D>, min: usize, max: usize) -> Option<Vec<u8>>
where
    D: DB,
{
    let aligned = match data {
        StateValue::Cell(sp) => sp,
        other => {
            let got = std::mem::discriminant(other);
            warn!(got:?; "contract log data: expected StateValue::Cell");
            return None;
        }
    };
    let atoms = aligned.value.0.len();
    if atoms != 1 {
        warn!(atoms; "contract log data: expected single ValueAtom");
        return None;
    }
    let atom_bytes = &aligned.value.0[0].0;
    let atom_len = atom_bytes.len();
    if atom_len > max {
        warn!(atom_len, max; "contract log data: atom length exceeds expected max");
        return None;
    }
    if atom_len < min {
        warn!(atom_len, min; "contract log data: atom length below expected min, likely wrong event-struct layout");
        return None;
    }
    let mut buf = vec![0u8; max];
    buf[..atom_len].copy_from_slice(atom_bytes);
    Some(buf)
}

/// Extract a `Vec<u8>` of exactly `max` bytes from a `StateValueV10::Cell`,
/// padding with trailing zeros if Compact stripped them on the wire. Returns
/// `None` on any structural mismatch:
/// - non-Cell `StateValueV10`
/// - multi-atom `AlignedValue` (Compact's `serialize<T, n>` produces a single atom for the flat
///   byte payload)
/// - atom longer than `max` (oversize — wrong event type or unexpected layout)
/// - atom shorter than `min` (undersize — likely a different event-struct layout, e.g. a
///   superseded pre-domainSep UnshieldedSpend/Receive emission shorter than the spec's 145-byte
///   layout)
///
/// `min` is the per-event minimum atom-byte length after maximum trailing-zero
/// stripping of the last variable-width field. `max` is the canonical full
/// size per CoIP-442 + MIP-0002.
fn extract_flat_bytes_v10<D>(data: &StateValueV10<D>, min: usize, max: usize) -> Option<Vec<u8>>
where
    D: DB,
{
    let aligned = match data {
        StateValueV10::Cell(sp) => sp,
        other => {
            let got = std::mem::discriminant(other);
            warn!(got:?; "contract log data: expected StateValueV10::Cell");
            return None;
        }
    };
    let atoms = aligned.value.0.len();
    if atoms != 1 {
        warn!(atoms; "contract log data: expected single ValueAtom");
        return None;
    }
    let atom_bytes = &aligned.value.0[0].0;
    let atom_len = atom_bytes.len();
    if atom_len > max {
        warn!(atom_len, max; "contract log data: atom length exceeds expected max");
        return None;
    }
    if atom_len < min {
        warn!(atom_len, min; "contract log data: atom length below expected min, likely wrong event-struct layout");
        return None;
    }
    let mut buf = vec![0u8; max];
    buf[..atom_len].copy_from_slice(atom_bytes);
    Some(buf)
}

fn take_bytes(bytes: &[u8], offset: usize, len: usize) -> Option<ByteVec> {
    bytes.get(offset..offset + len).map(|s| s.to_vec().into())
}

fn take_uint_128_le(bytes: &[u8], offset: usize) -> Option<String> {
    let slice: [u8; UINT_128_SIZE] = bytes.get(offset..offset + UINT_128_SIZE)?.try_into().ok()?;
    Some(u128::from_le_bytes(slice).to_string())
}

fn take_maybe_bytes(bytes: &[u8], offset: usize, value_len: usize) -> Option<ByteVec> {
    let tag = *bytes.get(offset)?;
    if tag == 0 {
        return None;
    }
    bytes
        .get(offset + 1..offset + 1 + value_len)
        .map(|s| s.to_vec().into())
}

fn take_maybe_uint_128_le(bytes: &[u8], offset: usize) -> Option<String> {
    let tag = *bytes.get(offset)?;
    if tag == 0 {
        return None;
    }
    let slice: [u8; UINT_128_SIZE] = bytes
        .get(offset + 1..offset + 1 + UINT_128_SIZE)?
        .try_into()
        .ok()?;
    Some(u128::from_le_bytes(slice).to_string())
}

// Decode an `Either<ZswapCoinPublicKey, ContractAddress>` address. Compact serialises `Either<A,B>`
// as the full struct `{ is_left: Boolean, left: A, right: B }`, so on the wire it is 65 bytes:
// `[is_left:1][left:32][right:32]` with both slots present and the inactive one zero-filled
// (`compiler/standard-library.compact`, where `left(v) = { is_left: true, left: v, right: default
// }`). `left` is `ZswapCoinPublicKey` (a user key) and `right` is `ContractAddress`, so `is_left`
// selects the variant and which slot holds the value.
fn take_either_address(bytes: &[u8], offset: usize) -> Option<AddressOrContract> {
    let is_left = *bytes.get(offset)?;
    let left = offset + 1;
    let right = left + BYTES_32_SIZE;
    Some(if is_left == 0 {
        let value = bytes.get(right..right + BYTES_32_SIZE)?.to_vec().into();
        AddressOrContract::Contract(value)
    } else {
        let value = bytes.get(left..left + BYTES_32_SIZE)?.to_vec().into();
        AddressOrContract::User(value)
    })
}

fn make_dust_initial_utxo_v9(
    output: QualifiedDustOutputV9,
    generation: DustGenerationInfoV9,
    generation_index: u64,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let owner = output
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV9", error))?;

    let qualified_output = dust::QualifiedDustOutput {
        initial_value: output.initial_value,
        owner,
        nonce: output.nonce.0.to_bytes_le().into(),
        seq: output.seq,
        ctime: output.ctime.to_secs(),
        backing_night: output.backing_night.0.0.into(),
        mt_index: output.mt_index,
    };

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV9", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: output.backing_night.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: output.ctime.to_secs(),
        dtime: generation.dtime.to_secs(),
    };

    Ok(LedgerEvent::dust_initial_utxo(
        raw,
        qualified_output,
        generation_info,
        generation_index,
    ))
}

fn make_dust_initial_utxo_v10(
    output: QualifiedDustOutputV10,
    generation: DustGenerationInfoV10,
    generation_index: u64,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let owner = output
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV10", error))?;

    let qualified_output = dust::QualifiedDustOutput {
        initial_value: output.initial_value,
        owner,
        nonce: output.nonce.0.to_bytes_le().into(),
        seq: output.seq,
        ctime: output.ctime.to_secs(),
        backing_night: output.backing_night.0.0.into(),
        mt_index: output.mt_index,
    };

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV10", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: output.backing_night.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: output.ctime.to_secs(),
        dtime: generation.dtime.to_secs(),
    };

    Ok(LedgerEvent::dust_initial_utxo(
        raw,
        qualified_output,
        generation_info,
        generation_index,
    ))
}

fn make_dust_generation_dtime_update_v9(
    update: TreeInsertionPathV9<DustGenerationInfoV9>,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let generation = &update.leaf.1;

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV9", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: generation.nonce.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: 0, // DustGenerationInfo from ledger doesn't have ctime, only dtime
        dtime: generation.dtime.to_secs(),
    };

    let mt_index = update
        .path
        .iter()
        .rev()
        .enumerate()
        .fold(0u64, |mt_index, (depth, entry)| {
            if !entry.goes_left {
                mt_index | (1u64 << depth)
            } else {
                mt_index
            }
        });

    let tree_insertion_path = update
        .tagged_serialize()
        .map_err(|error| Error::Serialize("TreeInsertionPath<DustGenerationInfoV9>", error))?;

    Ok(LedgerEvent::dust_generation_dtime_update(
        raw,
        generation_info,
        mt_index,
        tree_insertion_path,
    ))
}

fn make_dust_generation_dtime_update_v10(
    update: TreeInsertionPathV10<DustGenerationInfoV10>,
    raw: ByteVec,
) -> Result<LedgerEvent, Error> {
    let generation = &update.leaf.1;

    let owner = generation
        .owner
        .serialize()
        .map_err(|error| Error::Serialize("DustPublicKeyV10", error))?;

    let generation_info = dust::DustGenerationInfo {
        night_utxo_hash: generation.nonce.0.0.into(),
        value: generation.value,
        owner,
        nonce: generation.nonce.0.0.into(),
        ctime: 0, // DustGenerationInfo from ledger doesn't have ctime, only dtime
        dtime: generation.dtime.to_secs(),
    };

    let mt_index = update
        .path
        .iter()
        .rev()
        .enumerate()
        .fold(0u64, |mt_index, (depth, entry)| {
            if !entry.goes_left {
                mt_index | (1u64 << depth)
            } else {
                mt_index
            }
        });

    let tree_insertion_path = update
        .tagged_serialize()
        .map_err(|error| Error::Serialize("TreeInsertionPath<DustGenerationInfoV10>", error))?;

    Ok(LedgerEvent::dust_generation_dtime_update(
        raw,
        generation_info,
        mt_index,
        tree_insertion_path,
    ))
}

fn make_unshielded_utxos_for_regular_transaction_v9<D>(
    transaction: TransactionV9<D>,
    transaction_result: &TransactionResult,
    ledger_state: &LedgerStateV9<D>,
) -> (Vec<UnshieldedUtxo>, Vec<UnshieldedUtxo>)
where
    D: DB,
{
    // Skip UTXO creation entirely for failed transactions, because no state changes occurred on the
    // ledger.
    if matches!(transaction_result, TransactionResult::Failure) {
        return (vec![], vec![]);
    }

    match transaction {
        TransactionV9::Standard(transaction) => {
            let successful_segments = match &transaction_result {
                TransactionResult::Success => transaction.segments().into_iter().collect(),

                TransactionResult::PartialSuccess(segments) => segments
                    .iter()
                    .filter_map(|(id, success)| success.then_some(id))
                    .copied()
                    .collect(),

                TransactionResult::Failure => HashSet::new(),
            };

            let mut outputs = vec![];
            let mut inputs = vec![];

            for segment in transaction.segments() {
                // Guaranteed phase.
                if segment == 0 {
                    for intent in transaction.intents.values() {
                        extend_unshielded_utxos_v9(
                            &mut outputs,
                            &mut inputs,
                            segment,
                            &intent,
                            true,
                            ledger_state,
                        );
                    }

                // Fallible phase.
                } else if let Some(intent) = transaction.intents.get(&segment)
                    && successful_segments.contains(&segment)
                {
                    extend_unshielded_utxos_v9(
                        &mut outputs,
                        &mut inputs,
                        segment,
                        &intent,
                        false,
                        ledger_state,
                    );
                }
            }

            (outputs, inputs)
        }

        // ClaimRewards creates a single unshielded UTXO for the claimed amount.
        TransactionV9::ClaimRewards(claim) => {
            let owner = UserAddressV9::from(claim.owner);
            let ledger_intent_hash = {
                // ClaimRewards don't have intents, but UTXOs need an intent hash. We compute this
                // hash the same way that the ledger does internally.
                let output = OutputInstructionUnshieldedV9 {
                    amount: claim.value,
                    target_address: owner,
                    nonce: claim.nonce,
                };
                output.mk_intent_hash(NIGHT_V9)
            };
            let intent_hash = ledger_intent_hash.0.0.into();
            let initial_nonce = make_initial_nonce_v9(OUTPUT_INDEX_ZERO, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v9(OUTPUT_INDEX_ZERO, intent_hash, ledger_state);
            let utxo = UtxoV9 {
                value: claim.value,
                owner,
                type_: UnshieldedTokenTypeV9::default(),
                intent_hash: ledger_intent_hash,
                output_no: OUTPUT_INDEX_ZERO,
            };

            let utxo = UnshieldedUtxo {
                owner: owner.0.0.into(),
                token_type: TokenType::default(), // Native token (all zeros).
                value: claim.value,
                intent_hash,
                output_index: OUTPUT_INDEX_ZERO,
                ctime: ctime_v9(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            };

            (vec![utxo], vec![]) // Creates one UTXO, spends none.
        }
    }
}

fn make_unshielded_utxos_for_regular_transaction_v10<D>(
    transaction: TransactionV10<D>,
    transaction_result: &TransactionResult,
    ledger_state: &LedgerStateV10<D>,
) -> (Vec<UnshieldedUtxo>, Vec<UnshieldedUtxo>)
where
    D: DB,
{
    // Skip UTXO creation entirely for failed transactions, because no state changes occurred on the
    // ledger.
    if matches!(transaction_result, TransactionResult::Failure) {
        return (vec![], vec![]);
    }

    match transaction {
        TransactionV10::Standard(transaction) => {
            let successful_segments = match &transaction_result {
                TransactionResult::Success => transaction.segments().into_iter().collect(),

                TransactionResult::PartialSuccess(segments) => segments
                    .iter()
                    .filter_map(|(id, success)| success.then_some(id))
                    .copied()
                    .collect(),

                TransactionResult::Failure => HashSet::new(),
            };

            let mut outputs = vec![];
            let mut inputs = vec![];

            for segment in transaction.segments() {
                // Guaranteed phase.
                if segment == 0 {
                    for intent in transaction.intents.values() {
                        extend_unshielded_utxos_v10(
                            &mut outputs,
                            &mut inputs,
                            segment,
                            &intent,
                            true,
                            ledger_state,
                        );
                    }

                // Fallible phase.
                } else if let Some(intent) = transaction.intents.get(&segment)
                    && successful_segments.contains(&segment)
                {
                    extend_unshielded_utxos_v10(
                        &mut outputs,
                        &mut inputs,
                        segment,
                        &intent,
                        false,
                        ledger_state,
                    );
                }
            }

            (outputs, inputs)
        }

        // ClaimRewards creates a single unshielded UTXO for the claimed amount.
        TransactionV10::ClaimRewards(claim) => {
            let owner = UserAddressV10::from(claim.owner);
            let ledger_intent_hash = {
                // ClaimRewards don't have intents, but UTXOs need an intent hash. We compute this
                // hash the same way that the ledger does internally.
                let output = OutputInstructionUnshieldedV10 {
                    amount: claim.value,
                    target_address: owner,
                    nonce: claim.nonce,
                };
                output.mk_intent_hash(NIGHT_V10)
            };
            let intent_hash = ledger_intent_hash.0.0.into();
            let initial_nonce = make_initial_nonce_v10(OUTPUT_INDEX_ZERO, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v10(OUTPUT_INDEX_ZERO, intent_hash, ledger_state);
            let utxo = UtxoV10 {
                value: claim.value,
                owner,
                type_: UnshieldedTokenTypeV10::default(),
                intent_hash: ledger_intent_hash,
                output_no: OUTPUT_INDEX_ZERO,
            };

            let utxo = UnshieldedUtxo {
                owner: owner.0.0.into(),
                token_type: TokenType::default(), // Native token (all zeros).
                value: claim.value,
                intent_hash,
                output_index: OUTPUT_INDEX_ZERO,
                ctime: ctime_v10(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            };

            (vec![utxo], vec![]) // Creates one UTXO, spends none.
        }
    }
}

fn make_unshielded_utxos_for_system_transaction_v9<D>(
    transaction: SystemTransactionV9,
    ledger_state: &LedgerStateV9<D>,
) -> Vec<UnshieldedUtxo>
where
    D: DB,
{
    match transaction {
        SystemTransactionV9::PayFromTreasuryUnshielded {
            outputs,
            token_type,
        } => outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                let ledger_intent_hash = output.clone().mk_intent_hash(token_type);
                let intent_hash = ledger_intent_hash.0.0.into();
                let initial_nonce = make_initial_nonce_v9(index as u32, intent_hash);
                let registered_for_dust_generation =
                    registered_for_dust_generation_v9(index as u32, intent_hash, ledger_state);
                let utxo = UtxoV9 {
                    value: output.amount,
                    owner: output.target_address,
                    type_: token_type,
                    intent_hash: ledger_intent_hash,
                    output_no: index as u32,
                };

                UnshieldedUtxo {
                    owner: output.target_address.0.0.into(),
                    token_type: token_type.0.0.into(),
                    value: output.amount,
                    intent_hash,
                    output_index: index as u32,
                    ctime: ctime_v9(&utxo, ledger_state),
                    initial_nonce,
                    registered_for_dust_generation,
                }
            })
            .collect(),

        _ => vec![], // Other system transaction types don't create unshielded UTXOs.
    }
}

fn make_unshielded_utxos_for_system_transaction_v10<D>(
    transaction: SystemTransactionV10,
    ledger_state: &LedgerStateV10<D>,
) -> Vec<UnshieldedUtxo>
where
    D: DB,
{
    match transaction {
        SystemTransactionV10::PayFromTreasuryUnshielded {
            outputs,
            token_type,
        } => outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                let ledger_intent_hash = output.clone().mk_intent_hash(token_type);
                let intent_hash = ledger_intent_hash.0.0.into();
                let initial_nonce = make_initial_nonce_v10(index as u32, intent_hash);
                let registered_for_dust_generation =
                    registered_for_dust_generation_v10(index as u32, intent_hash, ledger_state);
                let utxo = UtxoV10 {
                    value: output.amount,
                    owner: output.target_address,
                    type_: token_type,
                    intent_hash: ledger_intent_hash,
                    output_no: index as u32,
                };

                UnshieldedUtxo {
                    owner: output.target_address.0.0.into(),
                    token_type: token_type.0.0.into(),
                    value: output.amount,
                    intent_hash,
                    output_index: index as u32,
                    ctime: ctime_v10(&utxo, ledger_state),
                    initial_nonce,
                    registered_for_dust_generation,
                }
            })
            .collect(),

        _ => vec![], // Other system transaction types don't create unshielded UTXOs.
    }
}

fn extend_unshielded_utxos_v9<D>(
    outputs: &mut Vec<UnshieldedUtxo>,
    inputs: &mut Vec<UnshieldedUtxo>,
    segment_id: u16,
    intent: &IntentV9<D>,
    guaranteed: bool,
    ledger_state: &LedgerStateV9<D>,
) where
    D: DB,
{
    let ledger_intent_hash = intent
        .erase_proofs()
        .erase_signatures()
        .intent_hash(segment_id);
    let intent_hash = ledger_intent_hash.0.0.into();

    let intent_outputs = if guaranteed {
        intent.guaranteed_outputs()
    } else {
        intent.fallible_outputs()
    };
    let intent_outputs = intent_outputs
        .into_iter()
        .enumerate()
        .map(|(output_index, output)| {
            let output_index = output_index as u32;
            let initial_nonce = make_initial_nonce_v9(output_index, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v9(output_index, intent_hash, ledger_state);
            let utxo = UtxoV9 {
                value: output.value,
                owner: output.owner,
                type_: output.type_,
                intent_hash: ledger_intent_hash,
                output_no: output_index,
            };

            UnshieldedUtxo {
                owner: output.owner.0.0.into(),
                token_type: output.type_.0.0.into(),
                value: output.value,
                intent_hash,
                output_index,
                ctime: ctime_v9(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            }
        });
    outputs.extend(intent_outputs);

    let intent_inputs = if guaranteed {
        intent.guaranteed_inputs()
    } else {
        intent.fallible_inputs()
    };
    let intent_inputs = intent_inputs.into_iter().map(|spend| {
        let intent_hash = spend.intent_hash.0.0.into();
        let initial_nonce = make_initial_nonce_v9(spend.output_no, intent_hash);
        let registered_for_dust_generation =
            registered_for_dust_generation_v9(spend.output_no, intent_hash, ledger_state);
        let utxo = UtxoV9 {
            value: spend.value,
            owner: UserAddressV9::from(spend.owner.clone()),
            type_: spend.type_,
            intent_hash: spend.intent_hash,
            output_no: spend.output_no,
        };

        UnshieldedUtxo {
            owner: UserAddressV9::from(spend.owner).0.0.into(),
            token_type: spend.type_.0.0.into(),
            value: spend.value,
            intent_hash,
            output_index: spend.output_no,
            ctime: ctime_v9(&utxo, ledger_state),
            initial_nonce,
            registered_for_dust_generation,
        }
    });
    inputs.extend(intent_inputs);
}

fn extend_unshielded_utxos_v10<D>(
    outputs: &mut Vec<UnshieldedUtxo>,
    inputs: &mut Vec<UnshieldedUtxo>,
    segment_id: u16,
    intent: &IntentV10<D>,
    guaranteed: bool,
    ledger_state: &LedgerStateV10<D>,
) where
    D: DB,
{
    let ledger_intent_hash = intent
        .erase_proofs()
        .erase_signatures()
        .intent_hash(segment_id);
    let intent_hash = ledger_intent_hash.0.0.into();

    let intent_outputs = if guaranteed {
        intent.guaranteed_outputs()
    } else {
        intent.fallible_outputs()
    };
    let intent_outputs = intent_outputs
        .into_iter()
        .enumerate()
        .map(|(output_index, output)| {
            let output_index = output_index as u32;
            let initial_nonce = make_initial_nonce_v10(output_index, intent_hash);
            let registered_for_dust_generation =
                registered_for_dust_generation_v10(output_index, intent_hash, ledger_state);
            let utxo = UtxoV10 {
                value: output.value,
                owner: output.owner,
                type_: output.type_,
                intent_hash: ledger_intent_hash,
                output_no: output_index,
            };

            UnshieldedUtxo {
                owner: output.owner.0.0.into(),
                token_type: output.type_.0.0.into(),
                value: output.value,
                intent_hash,
                output_index,
                ctime: ctime_v10(&utxo, ledger_state),
                initial_nonce,
                registered_for_dust_generation,
            }
        });
    outputs.extend(intent_outputs);

    let intent_inputs = if guaranteed {
        intent.guaranteed_inputs()
    } else {
        intent.fallible_inputs()
    };
    let intent_inputs = intent_inputs.into_iter().map(|spend| {
        let intent_hash = spend.intent_hash.0.0.into();
        let initial_nonce = make_initial_nonce_v10(spend.output_no, intent_hash);
        let registered_for_dust_generation =
            registered_for_dust_generation_v10(spend.output_no, intent_hash, ledger_state);
        let utxo = UtxoV10 {
            value: spend.value,
            owner: UserAddressV10::from(spend.owner.clone()),
            type_: spend.type_,
            intent_hash: spend.intent_hash,
            output_no: spend.output_no,
        };

        UnshieldedUtxo {
            owner: UserAddressV10::from(spend.owner).0.0.into(),
            token_type: spend.type_.0.0.into(),
            value: spend.value,
            intent_hash,
            output_index: spend.output_no,
            ctime: ctime_v10(&utxo, ledger_state),
            initial_nonce,
            registered_for_dust_generation,
        }
    });
    inputs.extend(intent_inputs);
}

fn make_initial_nonce_v9(output_index: u32, intent_hash: IntentHash) -> Nonce {
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV9(persistent_commit(&output_index, intent_hash));
    ByteArray(initial_nonce.0.0)
}

fn make_initial_nonce_v10(output_index: u32, intent_hash: IntentHash) -> Nonce {
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV10(persistent_commit(&output_index, intent_hash));
    ByteArray(initial_nonce.0.0)
}

fn registered_for_dust_generation_v9<D>(
    output_index: u32,
    intent_hash: IntentHash,
    ledger_state: &LedgerStateV9<D>,
) -> bool
where
    D: DB,
{
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV9(persistent_commit(&output_index, intent_hash));
    ledger_state
        .dust
        .generation
        .night_indices
        .contains_key(&initial_nonce)
}

fn registered_for_dust_generation_v10<D>(
    output_index: u32,
    intent_hash: IntentHash,
    ledger_state: &LedgerStateV10<D>,
) -> bool
where
    D: DB,
{
    let intent_hash = HashOutput(intent_hash.0);
    let initial_nonce = InitialNonceV10(persistent_commit(&output_index, intent_hash));
    ledger_state
        .dust
        .generation
        .night_indices
        .contains_key(&initial_nonce)
}

fn ctime_v9<D>(utxo: &UtxoV9, ledger_state: &LedgerStateV9<D>) -> Option<u64>
where
    D: DB,
{
    ledger_state
        .utxo
        .utxos
        .get(utxo)
        .map(|meta| meta.ctime.to_secs())
}

fn ctime_v10<D>(utxo: &UtxoV10, ledger_state: &LedgerStateV10<D>) -> Option<u64>
where
    D: DB,
{
    ledger_state
        .utxo
        .utxos
        .get(utxo)
        .map(|meta| meta.ctime.to_secs())
}

/// Matches the node's `clamp_and_normalize`: falling back to `NormalizedCost::ZERO` on
/// overflow would drive `overall_price` opposite to the node and compound drift.
fn clamp_and_normalize(
    cost: &SyntheticCost,
    limits: &SyntheticCost,
    context: &str,
) -> Result<NormalizedCost, Error> {
    let clamped = SyntheticCost {
        read_time: cost.read_time.min(limits.read_time),
        compute_time: cost.compute_time.min(limits.compute_time),
        block_usage: cost.block_usage.min(limits.block_usage),
        bytes_written: cost.bytes_written.min(limits.bytes_written),
        bytes_churned: cost.bytes_churned.min(limits.bytes_churned),
    };
    if clamped != *cost {
        error!(
            original:? = *cost,
            limits:? = *limits,
            context;
            "block fullness exceeded limits, clamping"
        );
    }
    clamped.normalize(*limits).ok_or_else(|| {
        Error::TransactionCost(
            format!("cannot normalise block fullness {clamped:?} against limits {limits:?}").into(),
        )
    })
}

/// What [LedgerState::repair_root_counts] changed and what it deliberately left alone.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RootCountRepair {
    /// Roots whose stored count was raised.
    pub raised_roots: usize,

    /// Sum of the increments applied, i.e. the persists the old read path lost.
    pub raised_total: u32,

    /// Window keys that are no longer roots and whose DAG gc has begun culling, so they cannot be
    /// brought back: re-rooting one would hand the window seeding a state it reports as loadable
    /// and cannot load. See `dag_is_complete`. Roots that are still roots, and roots needing no
    /// raise, are never checked, so they never land here.
    pub culled_roots: usize,

    /// Root rows outside the window. Left alone - nothing will ever unpersist them, so they leak
    /// disk, but deleting one that is still needed costs a resync.
    pub strays: usize,
}

/// Gc root counts by arena hash. Ordered, so the repair's DB writes happen in the same sequence on
/// every run.
type RootCounts = BTreeMap<ArenaHash<<v1_1::LedgerDb as DB>::Hasher>, u32>;

/// The count each of the retention window's roots must have: one per block referencing it, given
/// the root of each block's ledger state.
fn window_root_counts<'a>(
    hashes: impl IntoIterator<Item = &'a ArenaHash<<v1_1::LedgerDb as DB>::Hasher>>,
) -> RootCounts {
    hashes
        .into_iter()
        .fold(BTreeMap::new(), |mut wanted, hash| {
            *wanted.entry(hash.to_owned()).or_insert(0) += 1;
            wanted
        })
}

/// Repairs the counts of [repair_window], with the storage passed in so tests can drive it without
/// the process-global default. Returns what it changed and the keys of `wanted` that are roots
/// once repaired.
///
/// Reads every root once, via `get_roots`: storage-core's backend exposes no read of the counts of
/// given keys.
fn raise_root_counts(
    storage: &Storage<v1_1::LedgerDb>,
    wanted: &RootCounts,
) -> (
    RootCountRepair,
    HashSet<ArenaHash<<v1_1::LedgerDb as DB>::Hasher>>,
) {
    storage.with_backend(|backend| {
        let stored = backend.get_roots();
        let mut rooted = HashSet::new();
        let mut repair = RootCountRepair {
            strays: stored
                .keys()
                .filter(|hash| !wanted.contains_key(*hash))
                .count(),
            ..Default::default()
        };

        for (hash, want) in wanted {
            // Healthy roots cost nothing: no node read, no write. That is what makes an
            // unconditional run at every startup cheap.
            let have = stored.get(hash).copied().unwrap_or_default();
            let missing = want.saturating_sub(have);
            if missing == 0 {
                rooted.insert(hash.to_owned());
                continue;
            }

            // A root that is still a root has been marked by every gc pass since it was written,
            // so its DAG is intact and raising its count needs no check. Bringing one back from
            // zero does - see [RootCountRepair::culled_roots].
            if have == 0 && !dag_is_complete(backend, hash) {
                repair.culled_roots += 1;
                continue;
            }

            // Persist rather than write the count directly: it is the supported API, and repeated
            // persists coalesce into one delta, hence one row write per root.
            for _ in 0..missing {
                backend.persist(hash);
            }
            rooted.insert(hash.to_owned());
            repair.raised_roots += 1;
            repair.raised_total += missing;
        }

        backend.flush_all_changes_to_db();

        (repair, rooted)
    })
}

/// Body of [LedgerState::repair_root_counts] once the window's keys are decoded, with the storage
/// passed in so tests can drive it: repairs the counts of the roots of `window`, one entry per
/// block with its root, and returns, in order, the entries whose roots are roots once repaired.
fn repair_window<T>(
    storage: &Storage<v1_1::LedgerDb>,
    window: Vec<(T, ArenaHash<<v1_1::LedgerDb as DB>::Hasher>)>,
) -> (RootCountRepair, Vec<T>) {
    let wanted = window_root_counts(window.iter().map(|(_, hash)| hash));
    let (repair, rooted) = raise_root_counts(storage, &wanted);

    let window = window
        .into_iter()
        .filter(|(_, hash)| rooted.contains(hash))
        .map(|(entry, _)| entry)
        .collect();

    (repair, window)
}

/// Whether every node of the DAG rooted at `hash` is present in the ledger DB.
///
/// Guards bringing a root back from a stored count of zero. Such a root was garbage as far as gc
/// was concerned, so an incremental sweep is entitled to have culled any part of its DAG - and the
/// sweep is a resumable table scan in arena-hash order whose cursor lives only in memory, so a
/// restart can leave the root node on disk with descendants already deleted. The root node's own
/// presence therefore proves nothing.
///
/// Takes `backend` rather than the storage so the walk shares one borrow with the re-rooting it
/// guards, leaving no point at which a gc pass could cull between check and use. Cost is the DAG's
/// nodes, paid only for roots being brought back from zero.
fn dag_is_complete(
    backend: &mut StorageBackend<v1_1::LedgerDb>,
    hash: &ArenaHash<<v1_1::LedgerDb as DB>::Hasher>,
) -> bool {
    let mut visited = HashSet::new();
    let mut frontier = vec![hash.to_owned()];

    while let Some(hash) = frontier.pop() {
        if !visited.insert(hash.clone()) {
            continue;
        }

        match backend.get(&hash) {
            Some(node) => {
                frontier.extend(node.children.iter().flat_map(|child| child.refs()).cloned())
            }

            None => return false,
        }
    }

    true
}

#[cfg(test)]
pub(super) mod tests {
    /// Regression scaffold for shielded-sre#515: the node feeds `block_fullness`
    /// with the stateless `Transaction::cost`; a state-aware cost diverges on
    /// contract calls and poisons fee-derived dust commitments.
    ///
    /// To arm: commit `tests/contract_deploy_tx.raw` + `tests/contract_call_tx.raw`
    /// (generated against `tests/genesis_state.raw`), drop the `#[ignore]`, apply
    /// both, then assert (1) `cost != cost_with_state` for the call tx and
    /// (2) accumulated `block_fullness` equals the sum of the stateless costs.
    /// On-chain repro: stagenet txs 0733c136… / 3c0898a7… (blocks 33532/33537).
    #[test]
    #[ignore = "requires contract deploy/call fixtures; see doc comment"]
    fn block_fullness_uses_stateless_cost_node_parity() {
        let deploy =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contract_deploy_tx.raw");
        let call =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contract_call_tx.raw");
        assert!(
            deploy.exists() && call.exists(),
            "contract fixtures missing — generate per the doc comment above"
        );
        unimplemented!("apply genesis + deploy + call; assert invariants 1 and 2 per doc comment");
    }

    use crate::{
        domain::{
            AddressOrContract, LedgerEventAttributes, LedgerVersion,
            ledger::{
                contract_state,
                ledger_state::{make_contract_event_attributes, take_either_address},
            },
        },
        error::BoxError,
        infra::ledger_db::v1_1,
    };
    use anyhow::Context;

    type LedgerState = super::LedgerState<v1_1::LedgerDb>;
    type ContractStateArenaKey = contract_state::ContractStateArenaKey<v1_1::LedgerDb>;
    type ContractZswapState = crate::domain::ledger::ContractZswapState<v1_1::LedgerDb>;
    use midnight_base_crypto_v1::{
        cost_model::SyntheticCost,
        fab::{AlignedValue, Alignment, Value, ValueAtom},
    };
    use midnight_onchain_runtime_v4::{
        ops::{LogEventType, VersionedLogItem},
        state::{EntryPointBuf, StateValue},
    };
    use midnight_storage_core_v1::{arena::Sp, db::InMemoryDB};

    #[tokio::test(flavor = "multi_thread")]
    async fn test_translate() -> Result<(), BoxError> {
        {
            use crate::infra::{
                ledger_db, migrations,
                pool::{self, sqlite::SqlitePool},
            };

            let temp_dir = tempfile::tempdir().context("cannot create tempdir")?;
            let sqlite_file = temp_dir.path().join("indexer.sqlite").display().to_string();
            let sqlite_ledger_db_file = temp_dir
                .path()
                .join("ledger-db.sqlite")
                .display()
                .to_string();

            let pool = SqlitePool::new(pool::sqlite::Config::with_url(sqlite_file))
                .await
                .context("create pool")?;
            migrations::sqlite::run(&pool)
                .await
                .context("run migrations")?;

            ledger_db::init(ledger_db::Config {
                cache_max_nodes: 1_024,
                cnn_url: sqlite_ledger_db_file,
                ..Default::default()
            })
            .await
            .expect("ledger DB can be initialized");
        }

        let ledger_state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        assert_eq!(ledger_state.ledger_version(), LedgerVersion::V8);

        let new_ledger_state = ledger_state
            .clone()
            .translate(LedgerVersion::V8)
            .expect("ledger state v8 can be translated to v8");
        assert_eq!(new_ledger_state, ledger_state);

        let ledger_state_v9 = LedgerState::new("undeployed".try_into()?, LedgerVersion::V9)
            .expect("ledger state v9 can be constructed");
        assert_eq!(ledger_state_v9.ledger_version(), LedgerVersion::V9);

        let new_ledger_state_v9 = ledger_state_v9
            .clone()
            .translate(LedgerVersion::V9)
            .expect("ledger state v9 can be translated to v9");
        assert_eq!(new_ledger_state_v9, ledger_state_v9);

        // V8 -> V9 runs the real (empty-state) hard-fork translation; V9 -> V8 is
        // still unsupported (backwards). A default v8 state carries only empty
        // tries, so the translation converges and the version flips to V9.
        let translated_v9 = ledger_state
            .translate(LedgerVersion::V9)
            .expect("ledger state v8 can be translated to v9");
        assert_eq!(translated_v9.ledger_version(), LedgerVersion::V9);
        assert!(ledger_state_v9.translate(LedgerVersion::V8).is_err());

        // Characterization guard for the v8 -> v9 translation. `application.rs`
        // compares the key of exactly this state against the node's `StateKey`
        // at every block, so pinning it locks the re-ported
        // table's output — including the placeholder v9 parameters the migration
        // seeds from `ledger_v9 INITIAL_PARAMETERS`. A diff means the table, a
        // ledger-v9 type, or a seeded param drifted.
        //
        // This empty-state pin is a fast supplementary guard; the authoritative
        // node cross-validation is the populated devnet fixture below (the node's
        // own translation table produces the identical root over a real state).
        let v9_root = translated_v9.root().expect("compute translated v9 root");
        let golden = std::fs::read(format!(
            "{}/tests/golden_v8_to_v9_empty_root.raw",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("read golden v9 root fixture");
        assert_eq!(
            v9_root.0, golden,
            "v8 -> v9 empty-state root drifted from the golden fixture; if intentional, \
             regenerate the fixture and re-check against the node"
        );

        // Populated, UPSTREAM-VALIDATED coverage: a devnet ledger-8 genesis
        // (extracted from node-0.22.0, `ledger-state[v13]`, ~67 KB) exercises the
        // table's MPT walking — contracts, bridge_receiving, treasury — that the
        // empty state does not.
        //
        // The pinned v9 root below was reproduced byte-for-byte by the ledger
        // team's `v8-to-v9-state-translation` crate, at the tag
        // `node-2.1.101` itself translates with, over this same blob, so
        // this fixture is authoritative for the translation. It moved when the
        // ledger 8 -> 9 dust wipe landed (midnight-node #2012, backported as
        // #2057): the v8 dust state is dropped rather than recast, which changes
        // the arena root over any blob whose dust is non-empty.
        //
        // To re-derive after an upstream change, add
        //   v8-to-v9-state-translation = { git = "https://github.com/midnightntwrk/midnight-ledger", tag = "<tag>" }
        // to indexer-common's dev-dependencies and run both tables over this blob
        // (see `state_translation_v8_to_v9`'s `matches_upstream_crate_on_devnet_genesis`).
        // (The full live-fork `apply + 1` RPC-format check is still Phase 3.)
        let v8_devnet = std::fs::read(format!(
            "{}/tests/v8_genesis_devnet_0_22_0.raw",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("read v8 devnet genesis fixture");
        let v8_devnet_state = LedgerState::from_genesis(&v8_devnet, LedgerVersion::V8)
            .expect("deserialize v8 devnet genesis");
        assert_eq!(v8_devnet_state.ledger_version(), LedgerVersion::V8);
        let v9_devnet_state = v8_devnet_state
            .translate(LedgerVersion::V9)
            .expect("translate devnet v8 -> v9");
        assert_eq!(v9_devnet_state.ledger_version(), LedgerVersion::V9);
        let v9_devnet_root = v9_devnet_state.root().expect("compute devnet v9 root");
        let golden_devnet = std::fs::read(format!(
            "{}/tests/golden_v8_to_v9_devnet_root.raw",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("read devnet golden v9 root fixture");
        assert_eq!(
            v9_devnet_root.0, golden_devnet,
            "v8 -> v9 devnet root drifted from the golden fixture; if intentional, \
             regenerate the fixture and re-check against the node"
        );

        Ok(())
    }

    /// Populates a V8 zswap Merkle tree, `persist()`s it to the ledger DB, and reloads it via
    /// `LedgerState::load` — the depth-0 `get_lazy` path that left the newest leaf's hash
    /// unmaterialised and surfaced the bug. It then exercises the actual fix site,
    /// `make_zswap_collapsed_update`, and asserts that a tree rebuilt from that collapsed update
    /// reconstructs the same root the (rehashing) `zswap_merkle_tree_root` accessor serves.
    ///
    /// Unlike the in-memory `merkle_collapsed_update_tests`, this calls the indexer's own method
    /// through the real `v1_1::LedgerDb` load path, so reverting the `.rehash()` from #1266 makes
    /// this assertion fail (the reloaded tree is stale) — a genuine guard for the fix.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_zswap_collapsed_update_survives_lazy_reload() -> Result<(), BoxError> {
        use midnight_serialize_v1::tagged_deserialize;
        use midnight_storage_core_v1::arena::Sp;
        use midnight_transient_crypto_v2::{curve::Fr, merkle_tree::MerkleTreeCollapsedUpdate};

        const LEAVES: u64 = 86;

        let _temp_dir = {
            use crate::infra::ledger_db;

            let temp_dir = tempfile::tempdir().context("cannot create tempdir")?;
            let sqlite_ledger_db_file = temp_dir
                .path()
                .join("ledger-db.sqlite")
                .display()
                .to_string();

            ledger_db::init(ledger_db::Config {
                cache_max_nodes: 1_024,
                cnn_url: sqlite_ledger_db_file,
                ..Default::default()
            })
            .await
            .expect("ledger DB can be initialized");

            temp_dir
        };

        let mut state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        match &mut state {
            LedgerState::V8 { ledger_state, .. } => {
                let mut zswap = (*ledger_state.zswap).clone();
                let coin_coms = (0..LEAVES).fold(zswap.coin_coms.clone(), |tree, i| {
                    tree.try_update(i, &Fr::from(i + 1), None)
                        .expect("insert coin commitment")
                });
                zswap.coin_coms = coin_coms;
                zswap.first_free = LEAVES;
                ledger_state.zswap = Sp::new(zswap);
            }
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        }

        let (state, key) = state.persist()?;
        drop(state);

        let reloaded = LedgerState::load(&key, LedgerVersion::V8)?;

        let served = match reloaded.zswap_merkle_tree_root() {
            super::ZswapMerkleTreeRoot::V8(root) => root,
            super::ZswapMerkleTreeRoot::V9(_) | super::ZswapMerkleTreeRoot::V10(_) => {
                panic!("expected a V8 zswap root")
            }
        };

        let update_bytes = reloaded.make_zswap_collapsed_update(0, LEAVES - 1)?;
        let update = tagged_deserialize::<MerkleTreeCollapsedUpdate>(&mut update_bytes.as_ref())
            .map_err(|error| format!("deserialize collapsed update: {error}"))?;

        let blank = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        let blank_coin_coms = match &blank {
            LedgerState::V8 { ledger_state, .. } => ledger_state.zswap.coin_coms.clone(),
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        };
        let reconstructed = blank_coin_coms
            .apply_collapsed_update(&update)
            .expect("apply collapsed update")
            .rehash();

        assert_eq!(
            reconstructed.root(),
            Some(served),
            "collapsed update from make_zswap_collapsed_update (through the lazy reload) must \
             reconstruct the served rehashed root",
        );

        Ok(())
    }

    /// End-to-end guard for the exact reported repro of #1265: pre-populate the zswap tree,
    /// persist and lazily reload it (`get_lazy`), and take a first collapsed update; then add
    /// more leaves to that lazily loaded state, persist and lazily reload again, and take a
    /// second collapsed update — the contiguous inclusive ranges the subscription API serves.
    /// Finally replay both updates over a blank tree, as a syncing wallet does, asserting after
    /// each update that the reconstructed root matches the served (rehashing) root.
    ///
    /// Without the `.rehash()` from #1266 the `make_zswap_collapsed_update` calls are built off
    /// an un-rehashed, lazily loaded tree and fail with `InvalidUpdate(NotFullyRehashed)` — the
    /// same staleness that surfaced to wallets as a root hash mismatch.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_two_collapsed_updates_from_lazy_reloads_replay_over_blank_state()
    -> Result<(), BoxError> {
        use midnight_serialize_v1::tagged_deserialize;
        use midnight_transient_crypto_v2::{curve::Fr, merkle_tree::MerkleTreeCollapsedUpdate};

        const FIRST_LEAVES: u64 = 86;
        const SECOND_LEAVES: u64 = 35;

        let _temp_dir = {
            use crate::infra::ledger_db;

            let temp_dir = tempfile::tempdir().context("cannot create tempdir")?;
            let sqlite_ledger_db_file = temp_dir
                .path()
                .join("ledger-db.sqlite")
                .display()
                .to_string();

            ledger_db::init(ledger_db::Config {
                cache_max_nodes: 1_024,
                cnn_url: sqlite_ledger_db_file,
                ..Default::default()
            })
            .await
            .expect("ledger DB can be initialized");

            temp_dir
        };

        // Insert the given range of coin commitments and advance `first_free`, as applying
        // transactions would.
        let add_zswap_leaves = |state: &mut LedgerState, leaves: std::ops::Range<u64>| match state {
            LedgerState::V8 { ledger_state, .. } => {
                let mut zswap = (*ledger_state.zswap).clone();
                let coin_coms = leaves.clone().fold(zswap.coin_coms.clone(), |tree, i| {
                    tree.try_update(i, &Fr::from(i + 1), None)
                        .expect("insert coin commitment")
                });
                zswap.coin_coms = coin_coms;
                zswap.first_free = leaves.end;
                ledger_state.zswap = Sp::new(zswap);
            }
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        };

        let v8_zswap_root = |state: &LedgerState| match state.zswap_merkle_tree_root() {
            super::ZswapMerkleTreeRoot::V8(root) => root,
            super::ZswapMerkleTreeRoot::V9(_) | super::ZswapMerkleTreeRoot::V10(_) => {
                panic!("expected a V8 zswap root")
            }
        };

        // Pre-populate the tree, persist, and reload via the lazy `get_lazy` path.
        let mut state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        add_zswap_leaves(&mut state, 0..FIRST_LEAVES);
        let (state, key) = state.persist()?;
        drop(state);
        let reloaded = LedgerState::load(&key, LedgerVersion::V8)?;

        // First collapsed update and served root, as the subscription API serves them.
        let first_update_bytes = reloaded.make_zswap_collapsed_update(0, FIRST_LEAVES - 1)?;
        let first_root = v8_zswap_root(&reloaded);

        // Add more leaves to the lazily reloaded state, persist, and reload again.
        let mut state = reloaded;
        add_zswap_leaves(&mut state, FIRST_LEAVES..FIRST_LEAVES + SECOND_LEAVES);
        let (state, key) = state.persist()?;
        drop(state);
        let reloaded = LedgerState::load(&key, LedgerVersion::V8)?;

        // Second collapsed update over the newly added range only — contiguous with the first,
        // matching the `[index, zswap_start_index - 1]` ranges of the shielded subscription.
        let second_update_bytes =
            reloaded.make_zswap_collapsed_update(FIRST_LEAVES, FIRST_LEAVES + SECOND_LEAVES - 1)?;
        let second_root = v8_zswap_root(&reloaded);

        let first_update =
            tagged_deserialize::<MerkleTreeCollapsedUpdate>(&mut first_update_bytes.as_ref())
                .map_err(|error| format!("deserialize first collapsed update: {error}"))?;
        let second_update =
            tagged_deserialize::<MerkleTreeCollapsedUpdate>(&mut second_update_bytes.as_ref())
                .map_err(|error| format!("deserialize second collapsed update: {error}"))?;

        // A wallet replays both updates over a blank tree, rehashing after each to compute the
        // root it compares against the served one.
        let blank = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        let blank_coin_coms = match &blank {
            LedgerState::V8 { ledger_state, .. } => ledger_state.zswap.coin_coms.clone(),
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        };

        let after_first = blank_coin_coms
            .apply_collapsed_update(&first_update)
            .expect("apply first collapsed update")
            .rehash();
        assert_eq!(
            after_first.root(),
            Some(first_root),
            "first collapsed update must reconstruct the root served after pre-population",
        );

        let after_second = after_first
            .apply_collapsed_update(&second_update)
            .expect("apply second collapsed update")
            .rehash();
        assert_eq!(
            after_second.root(),
            Some(second_root),
            "both collapsed updates replayed over the blank state must reconstruct the root \
             served after the second batch of leaves",
        );

        Ok(())
    }

    /// Translating a V8 state to V9 gives each contract a new `contract-state[v8]` key with the
    /// same content, which survives a reload from the ledger DB.
    #[tokio::test(flavor = "multi_thread")]
    async fn translated_contract_state_key_is_tagged_for_ledger_9() -> Result<(), BoxError> {
        use crate::domain::ledger::{LedgerDbContractState, SerializableExt};
        use midnight_base_crypto_v1::hash::HashOutput;
        use midnight_coin_structure_v2::{
            coin::{TokenType as MidnightTokenType, UnshieldedTokenType},
            contract::ContractAddress as ContractAddressV8,
        };
        use midnight_onchain_runtime_v3::state::ContractState as ContractStateV3;

        const AMOUNT: u128 = 42;

        let _ledger_db = init_ledger_db().await?;

        let address = ContractAddressV8(HashOutput([11; 32]));
        let serialized_address = address.serialize()?;
        let mut state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        match &mut state {
            LedgerState::V8 { ledger_state, .. } => {
                let mut contract_state = ContractStateV3::default();
                contract_state.balance = contract_state.balance.insert(
                    MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput([7; 32]))),
                    AMOUNT,
                );
                ledger_state.contract = ledger_state.contract.insert(address, contract_state);
            }
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        }
        let (v8_key, _) = state
            .contract_state(&serialized_address)?
            .expect("the contract is in the V8 ledger state");
        assert!(state.contract_state_key_in_current_encoding(&v8_key)?);

        let state = state.translate(LedgerVersion::V9)?;
        let (v9_key, translated) = state
            .contract_state(&serialized_address)?
            .expect("the contract survives the translation");
        assert_ne!(
            v9_key, v8_key,
            "the translated key carries the ledger-9 tag"
        );
        // The tag, then a by-reference key: one discriminant byte and the 32-byte hash.
        assert!(
            v9_key
                .as_ref()
                .starts_with(b"midnight:storage-key(contract-state[v8]):")
        );
        assert_eq!(v9_key.as_ref().len(), 41 + 1 + 32);
        assert!(state.contract_state_key_in_current_encoding(&v9_key)?);
        assert!(
            !state.contract_state_key_in_current_encoding(&v8_key)?,
            "the pre-fork key is not in the ledger-9 encoding"
        );
        let translated_bytes = translated.serialize()?;
        assert!(
            translated_bytes
                .as_ref()
                .starts_with(b"midnight:contract-state[v8]:"),
            "the translated state must serialize with the ledger-9 tag"
        );
        let balances = translated.balances();
        assert_eq!(balances.len(), 1);
        assert_eq!(
            balances[0].amount, AMOUNT,
            "the translation keeps the balances"
        );

        let (state, _) = state.persist()?;
        drop(state);

        assert!(
            LedgerState::contract_state_loadable(&v9_key)?,
            "the translated key must be loadable after its ledger state is gone"
        );
        let reloaded = LedgerDbContractState::load_prefetched(&v9_key)?;
        assert_eq!(
            reloaded.serialize()?,
            translated_bytes,
            "re-serializing the reloaded translated state must be byte-identical"
        );

        Ok(())
    }

    /// The property the key-instead-of-blob change rests on: capturing a contract state's arena
    /// key, dropping the ledger state it came from, then reloading and re-serializing must yield
    /// exactly the bytes that state serializes to. It also covers the rooting, since the ledger
    /// state whose `contract` map held the node is gone by the time the key is used.
    ///
    /// This goes through the real `v1_1::LedgerDb`, so it exercises the depth-0 `get_lazy` path
    /// that made lazily reloaded Merkle trees serve stale hashes (#1265).
    #[tokio::test(flavor = "multi_thread")]
    async fn contract_state_key_round_trips_through_the_ledger_db() -> Result<(), BoxError> {
        use crate::domain::{
            SerializedContractStateKey,
            ledger::{LedgerDbContractState, SerializableExt, TaggedSerializableExt},
        };
        use midnight_base_crypto_v1::hash::HashOutput;
        use midnight_coin_structure_v2::{
            coin::{TokenType as MidnightTokenType, UnshieldedTokenType},
            contract::ContractAddress as ContractAddressV8,
        };
        use midnight_onchain_runtime_v3::state::ContractState as ContractStateV3;
        use midnight_storage_core_v1::{DefaultDB, storage::default_storage};

        const AMOUNT: u128 = 1_000_000;

        let _ledger_db = init_ledger_db().await?;

        let address = ContractAddressV8(HashOutput([9; 32]));
        let serialized_address = address.serialize()?;

        // The same logical state in the in-memory arena: content addressing is backend-independent
        // (both arenas hash with `DefaultHasher`), so this is what the reload must serialize to.
        let expected = {
            let mut contract_state = ContractStateV3::<DefaultDB>::default();
            contract_state.balance = contract_state.balance.insert(
                MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput([7; 32]))),
                AMOUNT,
            );
            contract_state.tagged_serialize()?
        };

        let mut state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        match &mut state {
            LedgerState::V8 { ledger_state, .. } => {
                let mut contract_state = ContractStateV3::default();
                contract_state.balance = contract_state.balance.insert(
                    MidnightTokenType::Unshielded(UnshieldedTokenType(HashOutput([7; 32]))),
                    AMOUNT,
                );
                ledger_state.contract = ledger_state.contract.insert(address, contract_state);
            }
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        }

        let (key, captured) = state
            .contract_state(&serialized_address)?
            .expect("the contract is in the ledger state");

        // The tag, then a by-reference key: one discriminant byte and the 32-byte hash.
        assert!(
            key.as_ref()
                .starts_with(b"midnight:storage-key(contract-state[v6]):")
        );
        assert_eq!(key.as_ref().len(), 41 + 1 + 32);

        // Anything derived from the state comes off the pointer the accessor hands back, without a
        // second arena lookup for a node that is rooted but not yet flushed.
        assert_eq!(captured.serialize()?, expected);

        // Capturing the same state again is idempotent in the key — it is content-addressed — and
        // takes the root count to two rather than replacing it. That is safe only because these
        // roots are never unpersisted, which is the exact inverse of the ledger-state retention
        // invariant, and it is what lets a reindexed block need no dedup logic on the write path.
        assert_eq!(
            state
                .contract_state(&serialized_address)?
                .expect("the contract is in the ledger state")
                .0,
            key
        );

        // `persist()` flushes the arena's pending writes, which is what gets the newly rooted
        // contract state node into SQL; one flush per block covers all of that block's actions.
        let (state, _) = state.persist()?;
        drop(state);

        let hash = ContractStateArenaKey::deserialize(&key)?.hash().to_owned();
        assert_eq!(
            default_storage::<v1_1::LedgerDb>()
                .with_backend(|b| b.get_roots())
                .get(&hash)
                .copied(),
            Some(2),
            "two captures of one state share a single root row whose count is two"
        );

        assert!(
            LedgerState::contract_state_loadable(&key)?,
            "the captured key must be loadable after its ledger state is gone"
        );

        let reloaded = LedgerDbContractState::load_prefetched(&key)?;
        assert_eq!(
            reloaded.serialize()?,
            expected,
            "re-serializing the reloaded contract state must be byte-identical"
        );

        // Field reads must survive the lazy reload too, not just the byte-level walk.
        let balances = reloaded.balances();
        assert_eq!(balances.len(), 1);
        assert_eq!(balances[0].amount, AMOUNT);

        // An absent contract yields no key rather than an error, which is how a failed action is
        // represented.
        let absent = ContractAddressV8(HashOutput([1; 32])).serialize()?;
        let state = LedgerState::load(
            &LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
                .expect("ledger state can be constructed")
                .persist()?
                .1,
            LedgerVersion::V8,
        )?;
        assert!(state.contract_state(&absent)?.is_none());

        // A key whose node was never written is reported as not loadable rather than panicking on
        // use.
        let unknown = SerializedContractStateKey::from({
            let mut bytes = key.as_ref().to_vec();
            *bytes.last_mut().expect("key is not empty") ^= 0xff;
            bytes
        });
        assert!(!LedgerState::contract_state_loadable(&unknown)?);

        Ok(())
    }

    /// A contract's zswap state is constructed rather than resident, so it is allocated into the
    /// arena. Capturing it must round-trip to exactly the bytes `extract_contract_zswap_state`
    /// produces today, and identical values must map onto identical keys.
    #[tokio::test(flavor = "multi_thread")]
    async fn contract_zswap_state_key_round_trips_and_dedups() -> Result<(), BoxError> {
        use crate::domain::ledger::{ContractZswapIndices, SerializableExt};
        use midnight_base_crypto_v1::hash::HashOutput;
        use midnight_coin_structure_v2::contract::ContractAddress as ContractAddressV8;
        use midnight_transient_crypto_v2::curve::Fr;
        use std::ops::Deref;

        const LEAVES: u64 = 12;

        let _ledger_db = init_ledger_db().await?;

        let serialized_address = ContractAddressV8(HashOutput([9; 32])).serialize()?;

        let mut state = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .expect("ledger state can be constructed");
        match &mut state {
            LedgerState::V8 { ledger_state, .. } => {
                let mut zswap = ledger_state.zswap.deref().to_owned();
                zswap.coin_coms = (0..LEAVES).fold(zswap.coin_coms.clone(), |tree, i| {
                    tree.try_update(i, &Fr::from(i + 1), None)
                        .expect("insert coin commitment")
                });
                zswap.first_free = LEAVES;
                ledger_state.zswap = Sp::new(zswap);
            }
            LedgerState::V9 { .. } | LedgerState::V10 { .. } => unreachable!("constructed as V8"),
        }

        let expected = state.extract_contract_zswap_state(&serialized_address)?;

        let mut contract_zswap_indices = ContractZswapIndices::default();
        let key =
            state.contract_zswap_state_key(&serialized_address, &mut contract_zswap_indices)?;
        // Allocation is content-addressed, so capturing the same value again yields the same key.
        assert_eq!(
            state.contract_zswap_state_key(&serialized_address, &mut contract_zswap_indices)?,
            key
        );

        let (state, _) = state.persist()?;
        drop(state);

        assert!(LedgerState::contract_zswap_state_loadable(&key)?);

        let reloaded = ContractZswapState::load_prefetched(&key)?;
        assert_eq!(
            reloaded.serialize()?,
            expected,
            "re-serializing the reloaded zswap state must be byte-identical to what is stored today"
        );

        Ok(())
    }

    /// The node's `pallet_midnight::StateKey` at block 0 of an undeployed chain, read from node
    /// 0.22.0 (ledger 8), node 2.1.0-rc.4 (ledger 9) and node 3.0.0-alpha.1 (ledger 10), is reproduced from the genesis ledger state
    /// from system properties. This pins the mirrored node ledger wrapper byte for byte.
    ///
    /// Each vector has its own versioned genesis fixture, independent of `tests/genesis_state.raw`
    /// which `just generate-txs` regenerates on node bumps.
    #[tokio::test(flavor = "multi_thread")]
    async fn state_key_matches_node_at_genesis() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;

        // Every ledger version, oldest to latest. A new variant does not compile until it has a
        // position, and once it is `LATEST` the array length no longer matches until it is listed.
        const fn position(ledger_version: LedgerVersion) -> usize {
            match ledger_version {
                LedgerVersion::V8 => 0,
                LedgerVersion::V9 => 1,
                LedgerVersion::V10 => 2,
            }
        }
        const LEDGER_VERSIONS: [LedgerVersion; position(LedgerVersion::LATEST) + 1] =
            [LedgerVersion::V8, LedgerVersion::V9, LedgerVersion::V10];
        assert!(
            LEDGER_VERSIONS
                .iter()
                .enumerate()
                .all(|(index, ledger_version)| position(*ledger_version) == index)
        );

        for ledger_version in LEDGER_VERSIONS {
            // Exhaustive on purpose: a new ledger version does not compile here until its genesis
            // and block-0 `StateKey` from a real node are pinned, matching the node's golden test.
            let (fixture, expected) = match ledger_version {
                LedgerVersion::V8 => (
                    "v8_genesis_undeployed_0_22_0.raw",
                    "6d69646e696768743a73746f726167652d6b6579286c65646765722d73746174655b7631335d293a0094da59ebc5abee3d5abc325275ee39df52f01eed96b86ea635c4f18b31f99689",
                ),
                LedgerVersion::V9 => (
                    "v9_genesis_undeployed_2_1_0_rc_4.raw",
                    "6d69646e696768743a73746f726167652d6b6579286c65646765722d73746174655b7631385d293a0067100cb9fcfc392a863e7b22751c6baf4602e96deef27c4e5339205586ab44c3",
                ),
                LedgerVersion::V10 => (
                    "v10_genesis_undeployed_3_0_0_alpha_1.raw",
                    "6d69646e696768743a73746f726167652d6b6579286c65646765722d73746174655b7631395d293a00eb6bb79394e369e8575fa08e641c1357ada6bd8aed1d5085d70ffeddfc5ff565",
                ),
            };

            let genesis = std::fs::read(format!("{}/tests/{fixture}", env!("CARGO_MANIFEST_DIR")))?;
            let ledger_state = LedgerState::from_genesis(genesis, ledger_version)?;

            assert_eq!(
                const_hex::encode(ledger_state.state_key()?),
                expected,
                "state key for {fixture} drifted from the node's StateKey at genesis"
            );
        }

        Ok(())
    }

    // One test per ledger version: the commitment tree filtered with `ContractZswapIndices` is the one
    // zswap's `State::filter` produces, for contracts with entries, a contract without, after the
    // indices catch up with leaves added since their previous use, and after indices built against a
    // longer tree are reused with a shorter one.
    macro_rules! contract_zswap_indices_match_filter {
        ($test:ident, $variant:ident, $address:path, $fr:path) => {
            #[tokio::test(flavor = "multi_thread")]
            async fn $test() -> Result<(), BoxError> {
                use crate::domain::ledger::{ContractZswapIndices, SerializableExt, ZswapStateExt};
                use midnight_base_crypto_v1::hash::HashOutput;
                use std::ops::{Deref, Range};
                use $address as Address;
                use $fr as Fr;

                const LEAVES: u64 = 20;

                let _ledger_db = init_ledger_db().await?;

                let addresses = [1, 2, 3].map(|byte| Address(HashOutput([byte; 32])));

                // The first address owns every third leaf and the last, so its final two leaves are
                // adjacent and end the tree. The second owns adjacent leaves 1 and 2 and leaf 7.
                // The third owns none.
                let owner = |index: u64| match index {
                    1 | 2 | 7 => Some(Sp::new(addresses[1])),
                    index if index % 3 == 0 || index == LEAVES - 1 => Some(Sp::new(addresses[0])),
                    _ => None,
                };
                let insert = |state: &mut LedgerState, leaves: Range<u64>| match state {
                    LedgerState::$variant { ledger_state, .. } => {
                        let mut zswap = ledger_state.zswap.deref().to_owned();
                        zswap.coin_coms =
                            leaves.clone().fold(zswap.coin_coms.clone(), |tree, index| {
                                tree.try_update(index, &Fr::from(index + 1), owner(index))
                                    .expect("insert coin commitment")
                            });
                        zswap.first_free = leaves.end;
                        ledger_state.zswap = Sp::new(zswap);
                    }
                    _ => unreachable!("constructed as {}", stringify!($variant)),
                };
                // Updates the indices to `state` and checks the tree they filter is `State::filter`'s.
                let assert_matches_filter = |state: &LedgerState,
                                             contract_zswap_indices: &mut ContractZswapIndices,
                                             address: Address|
                 -> Result<(), BoxError> {
                    state.update_contract_zswap_indices(contract_zswap_indices)?;
                    let LedgerState::$variant { ledger_state, .. } = state else {
                        unreachable!("constructed as {}", stringify!($variant))
                    };
                    assert!(
                        ledger_state
                            .zswap
                            .filter_indices(contract_zswap_indices.get(&address.serialize()?))
                            == ledger_state.zswap.filter(&[address])
                    );
                    Ok(())
                };
                let new_state = || {
                    LedgerState::new("undeployed".try_into()?, LedgerVersion::$variant)
                        .map_err(BoxError::from)
                };

                let mut contract_zswap_indices = ContractZswapIndices::default();

                // The first range builds the indices from an empty tree. The second adds leaves, so
                // the indices catch up with only those.
                let mut state = new_state()?;
                for Range { start, end } in [0..12, 12..LEAVES] {
                    insert(&mut state, start..end);
                    assert_eq!(contract_zswap_indices.first_free, start);
                    for address in addresses {
                        assert_matches_filter(&state, &mut contract_zswap_indices, address)?;
                    }
                    assert_eq!(contract_zswap_indices.first_free, end);
                }

                // Existing contract zswap indices covering a longer tree than the state's belong to
                // another state, and would keep leaves the state does not have, so the update
                // discards them and rebuilds from the state's tree.
                let mut state = new_state()?;
                insert(&mut state, 0..6);
                for address in addresses {
                    assert_matches_filter(&state, &mut contract_zswap_indices, address)?;
                }
                assert_eq!(contract_zswap_indices.first_free, 6);

                Ok(())
            }
        };
    }

    contract_zswap_indices_match_filter!(
        contract_zswap_indices_match_filter_v8,
        V8,
        midnight_coin_structure_v2::contract::ContractAddress,
        midnight_transient_crypto_v2::curve::Fr
    );
    contract_zswap_indices_match_filter!(
        contract_zswap_indices_match_filter_v9,
        V9,
        midnight_coin_structure_v3::contract::ContractAddress,
        midnight_transient_crypto_v3::curve::Fr
    );
    contract_zswap_indices_match_filter!(
        contract_zswap_indices_match_filter_v10,
        V10,
        midnight_coin_structure_v4::contract::ContractAddress,
        midnight_transient_crypto_v4::curve::Fr
    );

    pub(in crate::domain::ledger) async fn init_ledger_db() -> Result<tempfile::TempDir, BoxError> {
        use crate::infra::{
            ledger_db, migrations,
            pool::{self, sqlite::SqlitePool},
        };

        let temp_dir = tempfile::tempdir().context("cannot create tempdir")?;
        let sqlite_file = temp_dir.path().join("indexer.sqlite").display().to_string();
        let sqlite_ledger_db_file = temp_dir
            .path()
            .join("ledger-db.sqlite")
            .display()
            .to_string();

        let pool = SqlitePool::new(pool::sqlite::Config::with_url(sqlite_file))
            .await
            .context("create pool")?;
        migrations::sqlite::run(&pool)
            .await
            .context("run migrations")?;

        ledger_db::init(ledger_db::Config {
            cache_max_nodes: 1_024,
            cnn_url: sqlite_ledger_db_file,
            ..Default::default()
        })
        .await
        .context("init ledger db")?;

        Ok(temp_dir)
    }

    /// Overflow in any dimension clamps to the corresponding limit; resulting `NormalizedCost`
    /// has each dim = 1.0. Regression guard for GH #1060: previously we used
    /// `.normalize().unwrap_or(NormalizedCost::ZERO)` which flipped the sign of the
    /// price adjustment relative to the node.
    #[test]
    fn test_clamp_and_normalize_overflow_normalises_to_one() {
        use super::clamp_and_normalize;
        use midnight_base_crypto_v1::cost_model::{CostDuration, FixedPoint};

        let limits = SyntheticCost {
            read_time: CostDuration::from_picoseconds(1_000),
            compute_time: CostDuration::from_picoseconds(1_000),
            block_usage: 1_000,
            bytes_written: 1_000,
            bytes_churned: 1_000,
        };
        let overfull = SyntheticCost {
            read_time: limits.read_time,
            compute_time: limits.compute_time,
            block_usage: limits.block_usage + 1,
            bytes_written: limits.bytes_written,
            bytes_churned: limits.bytes_churned,
        };

        let normalized = clamp_and_normalize(&overfull, &limits, "test").unwrap();
        assert_eq!(normalized.read_time, FixedPoint::ONE);
        assert_eq!(normalized.compute_time, FixedPoint::ONE);
        assert_eq!(normalized.block_usage, FixedPoint::ONE);
        assert_eq!(normalized.bytes_written, FixedPoint::ONE);
        assert_eq!(normalized.bytes_churned, FixedPoint::ONE);
    }

    /// Non-overfull cost normalises to the expected ratios.
    #[test]
    fn test_clamp_and_normalize_below_limits_preserves_ratios() {
        use super::clamp_and_normalize;
        use midnight_base_crypto_v1::cost_model::{CostDuration, FixedPoint};

        let limits = SyntheticCost {
            read_time: CostDuration::from_picoseconds(1_000),
            compute_time: CostDuration::from_picoseconds(1_000),
            block_usage: 1_000,
            bytes_written: 1_000,
            bytes_churned: 1_000,
        };
        let cost = SyntheticCost {
            read_time: CostDuration::from_picoseconds(500),
            compute_time: CostDuration::from_picoseconds(500),
            block_usage: 500,
            bytes_written: 500,
            bytes_churned: 500,
        };

        let normalized = clamp_and_normalize(&cost, &limits, "test").unwrap();
        let half = FixedPoint::from_u64_div(1, 2);
        assert_eq!(normalized.read_time, half);
        assert_eq!(normalized.compute_time, half);
        assert_eq!(normalized.block_usage, half);
        assert_eq!(normalized.bytes_written, half);
        assert_eq!(normalized.bytes_churned, half);
    }

    /// A zero limit in any dimension cannot be normalised against: an error, not a panic.
    #[test]
    fn test_clamp_and_normalize_zero_limit_is_an_error() {
        use super::clamp_and_normalize;
        use crate::domain::ledger::Error;
        use midnight_base_crypto_v1::cost_model::CostDuration;

        let limits = SyntheticCost {
            read_time: CostDuration::from_picoseconds(1_000),
            compute_time: CostDuration::from_picoseconds(1_000),
            block_usage: 0,
            bytes_written: 1_000,
            bytes_churned: 1_000,
        };
        let cost = SyntheticCost {
            read_time: CostDuration::from_picoseconds(500),
            compute_time: CostDuration::from_picoseconds(500),
            block_usage: 0,
            bytes_written: 500,
            bytes_churned: 500,
        };

        let result = clamp_and_normalize(&cost, &limits, "test");
        assert!(matches!(result, Err(Error::TransactionCost(_))));
    }

    #[test]
    fn make_contract_event_attributes_dispatches_each_log_event_type() {
        let entry_point = EntryPointBuf(b"ep".to_vec());
        let dispatch = |t: LogEventType| {
            make_contract_event_attributes(
                &VersionedLogItem::<InMemoryDB> {
                    version: 1,
                    event_type: t,
                    data: StateValue::Null,
                },
                entry_point.clone(),
            )
        };

        assert!(matches!(
            dispatch(LogEventType::ShieldedSpend),
            LedgerEventAttributes::ContractShieldedSpend { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::ShieldedReceive),
            LedgerEventAttributes::ContractShieldedReceive { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::ShieldedMint),
            LedgerEventAttributes::ContractShieldedMint { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::ShieldedBurn),
            LedgerEventAttributes::ContractShieldedBurn { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::UnshieldedSpend),
            LedgerEventAttributes::ContractUnshieldedSpend { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::UnshieldedReceive),
            LedgerEventAttributes::ContractUnshieldedReceive { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::UnshieldedMint),
            LedgerEventAttributes::ContractUnshieldedMint { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::UnshieldedBurn),
            LedgerEventAttributes::ContractUnshieldedBurn { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::Paused),
            LedgerEventAttributes::ContractPaused { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::Unpaused),
            LedgerEventAttributes::ContractUnpaused { .. }
        ));
        assert!(matches!(
            dispatch(LogEventType::Misc),
            LedgerEventAttributes::ContractMisc { .. }
        ));
    }

    #[test]
    fn decodes_shielded_spend_nullifier() {
        let nullifier_bytes = vec![0xAA; 32];
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::ShieldedSpend,
            data: make_cell_data(nullifier_bytes.clone()),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedSpend {
                version,
                entry_point,
                nullifier,
            } => {
                assert_eq!(version, 1);
                assert_eq!(&*entry_point, b"spend");
                assert_eq!(&*nullifier, nullifier_bytes.as_slice());
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_shielded_receive_canonical_mip_0002_order() {
        // Canonical layout per merged MIP-0002 (main):
        // (commitment, ciphertext: Maybe<Bytes<512>>, contractAddress: Maybe<ContractAddress>).
        let mut bytes = Vec::with_capacity(578);
        bytes.extend_from_slice(&[0xAA; 32]); // commitment
        bytes.push(1); // ciphertext.is_some = true
        bytes.extend_from_slice(&[0xBB; 512]); // ciphertext value
        bytes.push(1); // contractAddress.is_some = true
        bytes.extend_from_slice(&[0xCC; 32]); // contractAddress value
        assert_eq!(bytes.len(), 578);
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::ShieldedReceive,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"receive".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedReceive {
                commitment,
                ciphertext,
                receiving_contract_address,
                ..
            } => {
                assert_eq!(&*commitment, &[0xAA; 32]);
                let ct = ciphertext.expect("ciphertext should be Some");
                assert_eq!(ct.len(), 512);
                assert!(ct.iter().all(|&b| b == 0xBB));
                let rca = receiving_contract_address.expect("contractAddress should be Some");
                assert_eq!(&*rca, &[0xCC; 32]);
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_shielded_receive_with_both_maybes_none() {
        // Spec-compliant emission with both Maybes None: only commitment +
        // two zero tag bytes on the wire. Trailing-zero stripping reduces
        // atom to 32 bytes (commitment alone). Decoder pads to 578 with
        // zeros; ciphertext and contractAddress tags both 0 → None.
        let bytes = vec![0xDD; 32]; // commitment only
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::ShieldedReceive,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"receive".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedReceive {
                commitment,
                ciphertext,
                receiving_contract_address,
                ..
            } => {
                assert_eq!(&*commitment, &[0xDD; 32]);
                assert!(ciphertext.is_none());
                assert!(receiving_contract_address.is_none());
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_shielded_mint_with_optional_amount_some() {
        let mut bytes = Vec::with_capacity(81);
        bytes.extend_from_slice(&[0xC1; 32]); // commitment
        bytes.extend_from_slice(&[0xD2; 32]); // domain_sep
        bytes.push(1); // amount.is_some = true
        bytes.extend_from_slice(&12345u128.to_le_bytes()); // amount value
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::ShieldedMint,
            data: make_cell_data(bytes.clone()),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"mint".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedMint {
                commitment,
                domain_sep,
                amount,
                ..
            } => {
                assert_eq!(&*commitment, &[0xC1; 32]);
                assert_eq!(&*domain_sep, &[0xD2; 32]);
                assert_eq!(amount.as_deref(), Some("12345"));
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_shielded_burn_with_optional_amount_none() {
        let mut bytes = Vec::with_capacity(49);
        bytes.extend_from_slice(&[0xBB; 32]); // nullifier
        bytes.push(0); // amount.is_some = false
        bytes.extend_from_slice(&[0u8; 16]); // amount value (zeroed)
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::ShieldedBurn,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"burn".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedBurn {
                nullifier, amount, ..
            } => {
                assert_eq!(&*nullifier, &[0xBB; 32]);
                assert_eq!(amount, None);
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_spend_user_sender() {
        // is_left = 1 → left variant = user; value from the left slot.
        let mut bytes = Vec::with_capacity(145);
        bytes.push(1); // is_left
        bytes.extend_from_slice(&[0xCC; 32]); // left slot (user key)
        bytes.extend_from_slice(&[0x00; 32]); // right slot (unused)
        bytes.extend_from_slice(&[0xDD; 32]); // domain_sep
        bytes.extend_from_slice(&[0xEE; 32]); // token_type
        bytes.extend_from_slice(&500u128.to_le_bytes()); // amount
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedSpend,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedSpend {
                sender,
                domain_sep,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::User(_)));
                if let AddressOrContract::User(bytes) = sender {
                    assert_eq!(&*bytes, &[0xCC; 32]);
                }
                assert_eq!(&*domain_sep, &[0xDD; 32]);
                assert_eq!(&*token_type, &[0xEE; 32]);
                assert_eq!(amount, "500");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_spend_contract_sender() {
        // is_left = 0 → right variant = contract; value from the right slot.
        let mut bytes = Vec::with_capacity(145);
        bytes.push(0); // is_left
        bytes.extend_from_slice(&[0x00; 32]); // left slot (unused)
        bytes.extend_from_slice(&[0xCC; 32]); // right slot (contract address)
        bytes.extend_from_slice(&[0xDD; 32]); // domain_sep
        bytes.extend_from_slice(&[0xEE; 32]); // token_type
        bytes.extend_from_slice(&500u128.to_le_bytes()); // amount
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedSpend,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedSpend {
                sender,
                domain_sep,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::Contract(_)));
                if let AddressOrContract::Contract(bytes) = sender {
                    assert_eq!(&*bytes, &[0xCC; 32]);
                }
                assert_eq!(&*domain_sep, &[0xDD; 32]);
                assert_eq!(&*token_type, &[0xEE; 32]);
                assert_eq!(amount, "500");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_receive_contract_recipient() {
        // 145-byte Receive (Either 65 + domain_sep 32 + token_type 32 + amount 16); is_left = 0.
        let mut bytes = Vec::with_capacity(145);
        bytes.push(0); // is_left
        bytes.extend_from_slice(&[0x00; 32]); // left slot (unused)
        bytes.extend_from_slice(&[0xCC; 32]); // right slot (contract address)
        bytes.extend_from_slice(&[0xDD; 32]); // domain_sep
        bytes.extend_from_slice(&[0xEE; 32]); // token_type
        bytes.extend_from_slice(&500u128.to_le_bytes()); // amount
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedReceive,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_recv".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedReceive {
                recipient,
                domain_sep,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(recipient, AddressOrContract::Contract(_)));
                if let AddressOrContract::Contract(bytes) = recipient {
                    assert_eq!(&*bytes, &[0xCC; 32]);
                }
                assert_eq!(&*domain_sep, &[0xDD; 32]);
                assert_eq!(&*token_type, &[0xEE; 32]);
                assert_eq!(amount, "500");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_burn() {
        // 113-byte Burn (Either 65 + token_type 32 + amount 16). #1279 rejected this as 81 bytes
        // and returned empty fields; it must now decode.
        let mut bytes = Vec::with_capacity(113);
        bytes.push(1); // is_left → user
        bytes.extend_from_slice(&[0xCC; 32]); // left slot (user key)
        bytes.extend_from_slice(&[0x00; 32]); // right slot (unused)
        bytes.extend_from_slice(&[0xEE; 32]); // token_type
        bytes.extend_from_slice(&500u128.to_le_bytes()); // amount
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedBurn,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_burn".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedBurn {
                sender,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::User(_)));
                if let AddressOrContract::User(bytes) = sender {
                    assert_eq!(&*bytes, &[0xCC; 32]);
                }
                assert_eq!(&*token_type, &[0xEE; 32]);
                assert_eq!(amount, "500");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_mint_amount_le() {
        let mut bytes = Vec::with_capacity(80);
        bytes.extend_from_slice(&[0x11; 32]); // domain_sep
        bytes.extend_from_slice(&[0x22; 32]); // token_type
        bytes.extend_from_slice(&1_000_000u128.to_le_bytes());
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedMint,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_mint".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedMint {
                domain_sep,
                token_type,
                amount,
                ..
            } => {
                assert_eq!(&*domain_sep, &[0x11; 32]);
                assert_eq!(&*token_type, &[0x22; 32]);
                assert_eq!(amount, "1000000");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_misc_name_and_payload() {
        let mut bytes = Vec::with_capacity(288);
        bytes.extend_from_slice(&[0x55; 32]); // name
        bytes.extend_from_slice(&[0x66; 256]); // payload
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::Misc,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"misc".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractMisc { name, payload, .. } => {
                assert_eq!(&*name, &[0x55; 32]);
                assert_eq!(payload.len(), 256);
                assert!(payload.iter().all(|&b| b == 0x66));
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_empty_when_data_exceeds_max() {
        // Atom longer than the canonical max for the event type. Decoder
        // logs warning + falls back to empty payload fields.
        let bytes = vec![0xFF; 200]; // larger than the expected 145-byte spec size
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedSpend,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedSpend {
                sender,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::User(b) if b.is_empty()));
                assert!(token_type.is_empty());
                assert_eq!(amount, "0");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_empty_when_data_below_min() {
        // A payload shorter than the 129-byte min (= 145 - 16 amount strip) is rejected and falls
        // back to empty rather than misinterpreting shifted fields.
        let bytes = vec![0xAA; 81]; // below the 129-byte min
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedSpend,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedSpend {
                sender,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::User(b) if b.is_empty()));
                assert!(token_type.is_empty());
                assert_eq!(amount, "0");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn decodes_unshielded_spend_amount_zero_fully_stripped() {
        // amount=0 strips the trailing u128 (16 zeros), leaving 129 bytes (Either 65 + domain_sep
        // 32 + token_type 32). The decoder pads back to 145 and decodes correctly.
        let mut bytes = Vec::with_capacity(129);
        bytes.push(1); // is_left → user
        bytes.extend_from_slice(&[0x11; 32]); // left slot (user key)
        bytes.extend_from_slice(&[0x00; 32]); // right slot (unused)
        bytes.extend_from_slice(&[0x22; 32]); // domain_sep
        bytes.extend_from_slice(&[0x33; 32]); // token_type
        // amount = 0, all 16 bytes stripped by ValueAtom
        assert_eq!(bytes.len(), 129);
        let item = VersionedLogItem {
            version: 1,
            event_type: LogEventType::UnshieldedSpend,
            data: make_cell_data(bytes),
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"u_spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractUnshieldedSpend {
                sender,
                domain_sep,
                token_type,
                amount,
                ..
            } => {
                assert!(matches!(sender, AddressOrContract::User(_)));
                if let AddressOrContract::User(b) = sender {
                    assert_eq!(&*b, &[0x11; 32]);
                }
                assert_eq!(&*domain_sep, &[0x22; 32]);
                assert_eq!(&*token_type, &[0x33; 32]);
                assert_eq!(amount, "0");
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    #[test]
    fn take_either_address_maps_is_left_tag() {
        // 65-byte Either: [is_left][left:32][right:32].
        // is_left = 1 → user (left slot); is_left = 0 → contract (right slot).
        let mut left = vec![1u8];
        left.extend_from_slice(&[0xAB; 32]); // left slot
        left.extend_from_slice(&[0xCD; 32]); // right slot
        match take_either_address(&left, 0) {
            Some(AddressOrContract::User(b)) => assert_eq!(&*b, &[0xAB; 32]),
            other => panic!("expected user, got {other:?}"),
        }

        let mut right = vec![0u8];
        right.extend_from_slice(&[0xAB; 32]); // left slot
        right.extend_from_slice(&[0xCD; 32]); // right slot
        match take_either_address(&right, 0) {
            Some(AddressOrContract::Contract(b)) => assert_eq!(&*b, &[0xCD; 32]),
            other => panic!("expected contract, got {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_empty_when_data_is_not_cell() {
        let item = VersionedLogItem::<InMemoryDB> {
            version: 1,
            event_type: LogEventType::ShieldedSpend,
            data: StateValue::Null,
        };
        let attrs = make_contract_event_attributes(&item, EntryPointBuf(b"spend".to_vec()));
        match attrs {
            LedgerEventAttributes::ContractShieldedSpend { nullifier, .. } => {
                assert!(nullifier.is_empty());
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }

    /// Build a `StateValue::Cell(AlignedValue)` carrying the given flat-byte
    /// payload, matching the wire shape produced by Compact's
    /// `serialize<T, n>` lowering of `emit(StructValue)`. The decoder only
    /// reads `aligned.value.0[0].0`, so the alignment field is left empty.
    fn make_cell_data(bytes: Vec<u8>) -> StateValue {
        let aligned = AlignedValue {
            value: Value(vec![ValueAtom(bytes)]),
            alignment: Alignment(vec![]),
        };
        StateValue::Cell(Sp::new(aligned))
    }
}

#[cfg(test)]
mod root_count_repair_tests {
    use crate::{
        domain::{
            LedgerVersion,
            ledger::ledger_state::{
                RootCountRepair, raise_root_counts, repair_window, window_root_counts,
            },
        },
        infra::{
            ledger_db,
            ledger_db::v1_1::{
                LedgerDb, arena_hash,
                sqlite_tests::{setup_pool, stored_root_count},
            },
            pool::sqlite::SqlitePool,
        },
    };
    use anyhow::Context;

    type LedgerState = crate::domain::ledger::LedgerState<LedgerDb>;
    use midnight_storage_core_v1::{
        DefaultHasher, Storage,
        arena::{ArenaHash, Sp},
        db::DB,
        storable::SMALL_OBJECT_LIMIT,
    };
    use std::{
        collections::{BTreeMap, HashSet},
        error::Error as StdError,
    };

    /// Blocks in the retention window referencing one and the same ledger state root.
    const WINDOW_HITS: u32 = 5;

    /// The count a pre-fix indexer stored for any root persisted two or more times.
    const CAPPED_COUNT: u32 = 2;

    /// A fresh ledger DB plus a storage over it, sharing the pool so tests can read the stored
    /// counts back without going through storage-core.
    async fn pool_and_storage() -> Result<(SqlitePool, Storage<LedgerDb>), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        Ok((pool.clone(), Storage::new(16, LedgerDb::new(pool))))
    }

    /// Reproducer for the single-connection pin on the ledger DB's writer pool
    /// (`ledger_db::MAX_CONNECTIONS`): the persist / unpersist / repair workload of a retention
    /// window, on a file-backed writer pool of two connections, where storage-core's
    /// read-then-write of root counts can be routed to different connections. Ignored: run by hand
    /// with `--run-ignored only`; the outcome is recorded at `ledger_db::init`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "reproducer for the writer-pool pin, run by hand"]
    async fn writer_pool_with_two_connections_workload() -> Result<(), Box<dyn StdError>> {
        use crate::infra::{migrations, pool::sqlite};

        const ROUNDS: u32 = 1_000;
        const WINDOW: u32 = 5;

        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let cnn_url = temp_dir
            .path()
            .join("ledger-db.sqlite")
            .display()
            .to_string();
        let pool = SqlitePool::new(sqlite::Config {
            max_connections: 2,
            synchronous_full: true,
            ..sqlite::Config::with_url(cnn_url)
        })
        .await?;
        migrations::sqlite::run_for_ledger_db(&pool).await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));

        // One root every block references, as consecutive identical ledger states do, so the same
        // key's count goes up and down; plus one fresh root per block.
        let mut shared = storage.alloc(u32::MAX);
        let mut window = Vec::new();
        for round in 0..ROUNDS {
            let mut fresh = storage.alloc(round);
            fresh.persist();
            shared.persist();
            window.push(fresh);

            if window.len() > WINDOW as usize {
                let expired = window.remove(0);
                expired.unpersist();
                shared.unpersist();
            }
            storage.with_backend(|backend| backend.flush_all_changes_to_db());

            if round % 100 == 99 {
                let wanted = window
                    .iter()
                    .map(|root| (root.hash(), 1))
                    .chain([(shared.hash(), WINDOW)])
                    .collect::<BTreeMap<_, _>>();
                raise_root_counts(&storage, &wanted);
            }
        }

        assert_eq!(
            stored_root_count(&pool, &shared.hash()).await?,
            Some(WINDOW.into())
        );
        for root in &window {
            assert_eq!(stored_root_count(&pool, &root.hash()).await?, Some(1));
        }

        Ok(())
    }

    /// A healthy root on disk: allocated, persisted once, flushed.
    fn persisted_root(storage: &Storage<LedgerDb>, value: u32) -> Sp<u32, LedgerDb> {
        let mut root = storage.alloc(value);
        root.persist();
        storage.with_backend(|backend| backend.flush_all_changes_to_db());
        root
    }

    /// Plant the state a pre-fix indexer left behind. Goes through the real write path - only the
    /// read was broken, so this is what actually put those rows on disk. A `count` of 0 would
    /// delete the row.
    fn set_stored_root_count(pool: &SqlitePool, key: &ArenaHash<DefaultHasher>, count: u32) {
        LedgerDb::new(pool.clone()).set_root_count(key.clone(), count);
    }

    /// A root under-counted by the pre-fix read path is raised to the count the retention window
    /// implies, and a healthy root is left alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn repair_raises_under_counted_roots() -> Result<(), Box<dyn StdError>> {
        let (pool, storage) = pool_and_storage().await?;
        let under_counted = persisted_root(&storage, 42);
        let healthy = persisted_root(&storage, 43);

        // What a pre-fix indexer left on disk: WINDOW_HITS persists, count capped at 2.
        set_stored_root_count(&pool, &under_counted.hash(), CAPPED_COUNT);
        set_stored_root_count(&pool, &healthy.hash(), 1);

        let wanted = BTreeMap::from([(under_counted.hash(), WINDOW_HITS), (healthy.hash(), 1)]);
        let (repair, rooted) = raise_root_counts(&storage, &wanted);

        assert_eq!(
            repair,
            RootCountRepair {
                raised_roots: 1,
                raised_total: WINDOW_HITS - CAPPED_COUNT,
                culled_roots: 0,
                strays: 0,
            }
        );
        assert_eq!(
            rooted,
            HashSet::from([under_counted.hash(), healthy.hash()])
        );
        assert_eq!(
            stored_root_count(&pool, &under_counted.hash()).await?,
            Some(WINDOW_HITS.into())
        );
        assert_eq!(stored_root_count(&pool, &healthy.hash()).await?, Some(1));

        Ok(())
    }

    /// Counts are never lowered, window keys whose node is gone are not re-rooted, and root rows
    /// outside the window are reported but left in place.
    #[tokio::test(flavor = "multi_thread")]
    async fn repair_never_lowers_and_reports_what_it_skips() -> Result<(), Box<dyn StdError>> {
        let (pool, storage) = pool_and_storage().await?;
        let over_counted = persisted_root(&storage, 42);
        let stray = persisted_root(&storage, 43);

        set_stored_root_count(&pool, &over_counted.hash(), 3);

        // A window key whose arena node was already culled: never allocated, so no node exists.
        let culled = arena_hash([0xcc; 32]);

        let wanted = BTreeMap::from([(over_counted.hash(), 1), (culled.clone(), WINDOW_HITS)]);
        let (repair, rooted) = raise_root_counts(&storage, &wanted);

        assert_eq!(
            repair,
            RootCountRepair {
                raised_roots: 0,
                raised_total: 0,
                culled_roots: 1,
                strays: 1,
            }
        );
        assert_eq!(rooted, HashSet::from([over_counted.hash()]));
        assert_eq!(
            stored_root_count(&pool, &over_counted.hash()).await?,
            Some(3)
        );
        assert_eq!(stored_root_count(&pool, &culled).await?, None);
        assert_eq!(stored_root_count(&pool, &stray.hash()).await?, Some(1));

        Ok(())
    }

    /// The seed keeps the window's entries whose roots are roots once repaired, in window order and
    /// with repeated roots repeated, leaving out a root that cannot be brought back.
    #[tokio::test(flavor = "multi_thread")]
    async fn repair_returns_the_rooted_window_in_order() -> Result<(), Box<dyn StdError>> {
        let (_pool, storage) = pool_and_storage().await?;
        let (a, b) = (persisted_root(&storage, 42), persisted_root(&storage, 43));

        // A window key whose arena node was already culled: never allocated, so no node exists.
        let culled = arena_hash([0xcc; 32]);

        let window = vec![
            ("a", a.hash()),
            ("culled", culled),
            ("b", b.hash()),
            ("a again", a.hash()),
        ];
        let (_, rooted) = repair_window(&storage, window);

        assert_eq!(rooted, vec!["a", "b", "a again"]);

        Ok(())
    }

    /// Repairing is idempotent: a second pass over an already-repaired DB changes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn repair_is_idempotent() -> Result<(), Box<dyn StdError>> {
        let (pool, storage) = pool_and_storage().await?;
        let root = persisted_root(&storage, 42);
        set_stored_root_count(&pool, &root.hash(), CAPPED_COUNT);

        let wanted = BTreeMap::from([(root.hash(), WINDOW_HITS)]);
        raise_root_counts(&storage, &wanted);
        let (second, rooted) = raise_root_counts(&storage, &wanted);

        assert_eq!(second, RootCountRepair::default());
        assert_eq!(rooted, HashSet::from([root.hash()]));
        assert_eq!(
            stored_root_count(&pool, &root.hash()).await?,
            Some(WINDOW_HITS.into())
        );

        Ok(())
    }

    /// The point of the whole exercise: after repair, a root the pre-fix indexer under-counted
    /// survives the window rolling past it. Without repair the third unpersist drives
    /// storage-core's `stored + delta` negative and panics.
    #[tokio::test(flavor = "multi_thread")]
    async fn repaired_root_survives_the_window_rolling_over() -> Result<(), Box<dyn StdError>> {
        let (pool, storage) = pool_and_storage().await?;
        let root = persisted_root(&storage, 42);
        set_stored_root_count(&pool, &root.hash(), CAPPED_COUNT);

        raise_root_counts(&storage, &BTreeMap::from([(root.hash(), WINDOW_HITS)]));

        for _ in 0..WINDOW_HITS {
            root.unpersist();
            storage.with_backend(|backend| backend.flush_all_changes_to_db());
        }

        assert_eq!(
            stored_root_count(&pool, &root.hash()).await?,
            None,
            "no longer a root"
        );

        Ok(())
    }

    /// The window is a list of per-block keys, so the same key appearing in `n` blocks must tally
    /// to `n` - that tally is what the repair treats as the truth. Goes through a real serialized
    /// ledger state key, exercising the version-dependent `TypedArenaKey` decode.
    #[tokio::test(flavor = "multi_thread")]
    async fn window_root_counts_tallies_repeated_keys() -> Result<(), Box<dyn StdError>> {
        let temp_dir = tempfile::tempdir().context("create tempdir")?;
        let cnn_url = temp_dir
            .path()
            .join("ledger-db.sqlite")
            .display()
            .to_string();
        ledger_db::init(ledger_db::Config {
            cache_max_nodes: 1_024,
            cnn_url,
            ..Default::default()
        })
        .await
        .context("init ledger DB")?;

        let (state, key) = LedgerState::new("undeployed".try_into()?, LedgerVersion::V8)
            .context("create ledger state")?
            .persist()
            .context("persist ledger state")?;
        let ledger_version = state.ledger_version();

        let hash = LedgerState::arena_root_hash(&key, ledger_version)?;
        let tally = window_root_counts((0..WINDOW_HITS).map(|_| &hash));

        assert_eq!(tally, BTreeMap::from([(hash, WINDOW_HITS)]));

        Ok(())
    }

    /// A root whose stored count reached 0 is garbage as far as gc is concerned, so an
    /// incremental sweep is entitled to have culled part of its DAG. The sweep is a resumable
    /// table scan in key order whose cursor lives only in memory, so a restart can leave the root
    /// node on disk with descendants already deleted. Re-rooting such a root hands the retention
    /// window an unloadable state that it reports as loadable; the root node's own presence
    /// cannot rule this out.
    #[tokio::test(flavor = "multi_thread")]
    async fn repair_does_not_resurrect_a_root_whose_dag_has_holes() -> Result<(), Box<dyn StdError>>
    {
        let (pool, storage) = pool_and_storage().await?;

        // A three-node DAG. Both children exceed the inline limit, so the parent references them
        // by hash instead of carrying them as direct children.
        let kept = storage.alloc([0u32; SMALL_OBJECT_LIMIT / 4]);
        let culled = storage.alloc([1u32; SMALL_OBJECT_LIMIT / 4]);
        let mut parent = storage.alloc((kept.clone(), culled.clone()));
        parent.persist();
        storage.with_backend(|backend| backend.flush_all_changes_to_db());

        let (parent_hash, culled_hash) = (parent.hash(), culled.hash());
        let refs = storage.with_backend(|backend| {
            backend
                .get(&parent_hash)
                .expect("parent node on disk")
                .children
                .iter()
                .flat_map(|child| child.refs())
                .cloned()
                .collect::<Vec<_>>()
        });
        assert_eq!(
            refs,
            vec![kept.hash(), culled_hash.clone()],
            "parent must reference its children by hash, not inline them"
        );

        // What a restart mid-sweep leaves behind: no root row, the root node still on disk, a
        // descendant already culled.
        set_stored_root_count(&pool, &parent_hash, 0);
        LedgerDb::new(pool.clone()).delete_node(&culled_hash);

        // A fresh storage over the same DB stands in for the restart: an empty cache, so reads
        // see only what is on disk.
        let restarted = Storage::new(16, LedgerDb::new(pool.clone()));
        let wanted = BTreeMap::from([(parent_hash.clone(), WINDOW_HITS)]);
        let (repair, rooted) = raise_root_counts(&restarted, &wanted);

        assert_eq!(
            repair,
            RootCountRepair {
                raised_roots: 0,
                raised_total: 0,
                culled_roots: 1,
                strays: 0,
            },
            "a root with a culled descendant must be skipped, not re-rooted"
        );
        assert!(rooted.is_empty());
        assert_eq!(
            stored_root_count(&pool, &parent_hash).await?,
            None,
            "still not a root"
        );

        Ok(())
    }
}

#[cfg(test)]
mod merkle_collapsed_update_tests {
    use midnight_storage_core_v1::db::InMemoryDB;

    const LEAVES: u64 = 86;
    const HEIGHT: u8 = 32;

    /// V8 (transient-crypto v2): a tree rebuilt from the collapsed update
    /// covering the newest leaf reconstructs the rehashed root. This is the
    /// invariant PR #1266 guarantees; it would break if the collapsed update
    /// were built from a tree carrying a stale hash for the newest leaf.
    #[test]
    fn v8_collapsed_update_over_newest_leaf_reconstructs_rehashed_root() {
        use midnight_transient_crypto_v2::{
            curve::Fr,
            merkle_tree::{MerkleTree, MerkleTreeCollapsedUpdate},
        };

        // Build a tree with LEAVES leaves and rehash — as the fixed
        // collapsed-update methods now do before `MerkleTreeCollapsedUpdate::new`.
        let tree = (0..LEAVES)
            .try_fold(MerkleTree::<(), InMemoryDB>::blank(HEIGHT), |tree, i| {
                tree.try_update(i, &Fr::from(i + 1), ())
            })
            .expect("insert leaves")
            .rehash();
        let served_root = tree.root().expect("rehashed tree has a root");

        // Collapsed update covering the whole populated range, including the
        // newest leaf (index LEAVES - 1) — the shape the sync endpoints serve.
        let update = MerkleTreeCollapsedUpdate::new(&tree, 0, LEAVES - 1)
            .expect("collapsed update over a rehashed tree");

        // A wallet rebuilds its tree from the collapsed update and rehashes.
        let rebuilt = MerkleTree::<(), InMemoryDB>::blank(HEIGHT)
            .apply_collapsed_update(&update)
            .expect("apply collapsed update")
            .rehash();

        assert_eq!(
            rebuilt.root().expect("rebuilt tree has a root"),
            served_root,
            "tree rebuilt from the collapsed update must match the rehashed served root",
        );
    }

    /// V8 (transient-crypto v2): building the collapsed update off an
    /// un-rehashed tree fails with `NotFullyRehashed`. This is the concrete
    /// reason the fix adds `.rehash()` — the pre-fix call path could not
    /// produce a correct update from a tree whose hashes were not finalised.
    #[test]
    fn v8_collapsed_update_requires_rehash() {
        use midnight_transient_crypto_v2::{
            curve::Fr,
            merkle_tree::{InvalidUpdate, MerkleTree, MerkleTreeCollapsedUpdate},
        };

        let unrehashed = (0..LEAVES)
            .try_fold(MerkleTree::<(), InMemoryDB>::blank(HEIGHT), |tree, i| {
                tree.try_update(i, &Fr::from(i + 1), ())
            })
            .expect("insert leaves");

        let result = MerkleTreeCollapsedUpdate::new(&unrehashed, 0, LEAVES - 1);
        assert!(
            matches!(result, Err(InvalidUpdate::NotFullyRehashed)),
            "collapsed update off an un-rehashed tree must fail with NotFullyRehashed, got {result:?}",
        );
    }

    #[test]
    fn v9_collapsed_update_over_newest_leaf_reconstructs_rehashed_root() {
        use midnight_transient_crypto_v3::{
            curve::Fr,
            merkle_tree::{MerkleTree, MerkleTreeCollapsedUpdate},
        };

        let tree = (0..LEAVES)
            .try_fold(MerkleTree::<(), InMemoryDB>::blank(HEIGHT), |tree, i| {
                tree.try_update(i, &Fr::from(i + 1), ())
            })
            .expect("insert leaves")
            .rehash();
        let served_root = tree.root().expect("rehashed tree has a root");

        let update = MerkleTreeCollapsedUpdate::new(&tree, 0, LEAVES - 1)
            .expect("collapsed update over a rehashed tree");

        let rebuilt = MerkleTree::<(), InMemoryDB>::blank(HEIGHT)
            .apply_collapsed_update(&update)
            .expect("apply collapsed update")
            .rehash();

        assert_eq!(
            rebuilt.root().expect("rebuilt tree has a root"),
            served_root,
            "tree rebuilt from the collapsed update must match the rehashed served root",
        );
    }
}

#[cfg(test)]
mod well_formed_timestamp_tests {
    use crate::{
        domain::{LedgerVersion, TransactionResult, ledger::LedgerState},
        error::BoxError,
        testing::{
            Malformed, NETWORK_ID, NOW, dust_registration, init_ledger_db, malformed, millis,
        },
    };
    use midnight_ledger_v8::structure::INITIAL_PARAMETERS as INITIAL_PARAMETERS_V8;
    use midnight_ledger_v9::structure::INITIAL_PARAMETERS as INITIAL_PARAMETERS_V9;
    use midnight_ledger_v10::structure::INITIAL_PARAMETERS as INITIAL_PARAMETERS_V10;

    // Intent TTL, in seconds after `NOW`, of transactions whose window the intent TTL bounds
    // from above. It must lie in `[2, global_ttl - 1]` and be at most `dust_grace_period`: the
    // block timestamp sits at its midpoint, the case one second before `NOW` must pass the TTL
    // check to reach the dust check, and the case at the intent TTL must pass the dust check.
    const TTL_OFFSET: u64 = 60;

    // Block and parent block timestamps of every test block, in milliseconds. The block timestamp
    // lies strictly inside `[NOW, NOW + TTL_OFFSET]`, so it differs from both ends of the window.
    const BLOCK_TIMESTAMP: u64 = millis(NOW + TTL_OFFSET / 2);
    const PARENT_BLOCK_TIMESTAMP: u64 = BLOCK_TIMESTAMP - 6_000;

    // `well_formed_timestamp` is the `tblock` of both `well_formed` time checks: it must lie in
    // `[ttl - global_ttl, ttl]` for the intent TTL and in `[ctime, ctime + dust_grace_period]` for
    // the dust actions, with inclusive bounds at whole-second granularity. A `well_formed_timestamp`
    // outside the window both admit is retried at that window's ends, so a transaction with a valid
    // instant is applied wherever `well_formed_timestamp` lands. Only a transaction with no valid
    // instant, e.g. a dust ctime past the intent TTL, is rejected, with the error `well_formed`
    // reports at `well_formed_timestamp`.
    #[tokio::test(flavor = "multi_thread")]
    async fn well_formed_timestamp_outside_the_window_is_retried_at_the_window_ends()
    -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let ttl = NOW + TTL_OFFSET;

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9] {
            let (global_ttl, dust_grace_period) = time_parameters(ledger_version)?;
            let late_ttl = NOW + dust_grace_period + TTL_OFFSET;
            let far_ttl = NOW + global_ttl;

            // Intent TTL and dust ctime in seconds, `well_formed_timestamp` in milliseconds.
            let cases = [
                ("inside both windows", ttl, NOW, BLOCK_TIMESTAMP, Ok(())),
                ("at the intent TTL", ttl, NOW, millis(ttl), Ok(())),
                (
                    "sub-second past the intent TTL",
                    ttl,
                    NOW,
                    millis(ttl) + 999,
                    Ok(()),
                ),
                (
                    "one second past the intent TTL",
                    ttl,
                    NOW,
                    millis(ttl + 1),
                    Ok(()),
                ),
                (
                    "at the global TTL horizon",
                    far_ttl,
                    NOW,
                    millis(NOW),
                    Ok(()),
                ),
                (
                    "one second before the global TTL horizon",
                    far_ttl,
                    NOW,
                    millis(NOW - 1),
                    Ok(()),
                ),
                ("at the dust ctime", ttl, NOW, millis(NOW), Ok(())),
                (
                    "one second before the dust ctime",
                    ttl,
                    NOW,
                    millis(NOW - 1),
                    Ok(()),
                ),
                (
                    "at the end of the dust grace period",
                    late_ttl,
                    NOW,
                    millis(NOW + dust_grace_period),
                    Ok(()),
                ),
                // The window is `[late_ttl - global_ttl, NOW + dust_grace_period]`, clipped by
                // both parameters rather than by the intent TTL and the dust ctime.
                (
                    "one second past the end of the dust grace period",
                    late_ttl,
                    NOW,
                    millis(NOW + dust_grace_period + 1),
                    Ok(()),
                ),
                (
                    "dust ctime past the intent TTL",
                    ttl,
                    ttl + 1,
                    BLOCK_TIMESTAMP,
                    Err(Malformed::OutOfDustValidityWindow),
                ),
                (
                    "dust ctime past the intent TTL, checked past the intent TTL",
                    ttl,
                    ttl + 1,
                    millis(ttl + 1),
                    Err(Malformed::IntentTtlExpired),
                ),
            ];

            for (name, ttl, ctime, well_formed_timestamp, expected) in cases {
                let transaction = dust_registration(ledger_version, ttl, ctime).await?;
                let mut ledger_state = LedgerState::new(NETWORK_ID.try_into()?, ledger_version)?;
                let actual = match ledger_state.apply_regular_transaction(
                    &transaction,
                    Default::default(),
                    BLOCK_TIMESTAMP,
                    PARENT_BLOCK_TIMESTAMP,
                    well_formed_timestamp,
                ) {
                    Ok(_) => Ok(()),
                    Err(error) => Err(malformed(&error)
                        .ok_or_else(|| format!("{name}: unexpected error: {error:#}"))?),
                };

                assert_eq!(actual, expected, "{ledger_version}: {name}");
            }
        }

        Ok(())
    }

    // `well_formed_timestamp` only decides whether `well_formed` passes: a transaction verified at
    // either end of the window it admits produces the same ledger state as one verified at the
    // block timestamp.
    #[tokio::test(flavor = "multi_thread")]
    async fn well_formed_timestamp_does_not_change_the_applied_state() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let ttl = NOW + TTL_OFFSET;

        // The dust ctime and the intent TTL bound the window both time checks admit.
        let min_well_formed_timestamp = millis(NOW);
        let max_well_formed_timestamp = millis(ttl);

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9] {
            let transaction = dust_registration(ledger_version, ttl, NOW).await?;

            let [min, at_block_timestamp, max] = [
                min_well_formed_timestamp,
                BLOCK_TIMESTAMP,
                max_well_formed_timestamp,
            ]
            .map(|well_formed_timestamp| {
                let mut ledger_state = LedgerState::new(NETWORK_ID.try_into()?, ledger_version)?;
                let outcome = ledger_state.apply_regular_transaction(
                    &transaction,
                    Default::default(),
                    BLOCK_TIMESTAMP,
                    PARENT_BLOCK_TIMESTAMP,
                    well_formed_timestamp,
                )?;
                Ok::<_, BoxError>((outcome.transaction_result, ledger_state.root()?))
            });

            let at_block_timestamp = at_block_timestamp?;
            assert_eq!(
                at_block_timestamp.0,
                TransactionResult::Success,
                "{ledger_version}"
            );
            assert_eq!(min?, at_block_timestamp, "{ledger_version}: min");
            assert_eq!(max?, at_block_timestamp, "{ledger_version}: max");
        }

        Ok(())
    }

    // `apply` checks the intent TTL against the block timestamp: a transaction whose
    // `well_formed_timestamp` lies inside its window but whose block timestamp lies past its TTL
    // applies as a failure.
    #[tokio::test(flavor = "multi_thread")]
    async fn block_timestamp_past_the_intent_ttl_fails_the_transaction() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let ttl = NOW + TTL_OFFSET;

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9] {
            let transaction = dust_registration(ledger_version, ttl, NOW).await?;

            for (block_timestamp, expected) in [
                (millis(ttl), TransactionResult::Success),
                (millis(ttl + 1), TransactionResult::Failure),
            ] {
                let mut ledger_state = LedgerState::new(NETWORK_ID.try_into()?, ledger_version)?;
                let outcome = ledger_state.apply_regular_transaction(
                    &transaction,
                    Default::default(),
                    block_timestamp,
                    block_timestamp - 6_000,
                    millis(ttl),
                )?;

                assert_eq!(
                    outcome.transaction_result, expected,
                    "{ledger_version}: block timestamp {block_timestamp}"
                );

                // A failed transaction pays no fees; a successful one does.
                assert_eq!(
                    outcome.fees == 0,
                    expected == TransactionResult::Failure,
                    "{ledger_version}: block timestamp {block_timestamp}: fees {}",
                    outcome.fees
                );

                // Only a failure has a reason.
                assert_eq!(
                    outcome.failure_reason.is_some(),
                    expected == TransactionResult::Failure,
                    "{ledger_version}: block timestamp {block_timestamp}: {:?}",
                    outcome.failure_reason
                );
            }
        }

        Ok(())
    }

    // Returns the global TTL and the dust grace period `LedgerState::new` starts from, in seconds.
    fn time_parameters(ledger_version: LedgerVersion) -> Result<(u64, u64), BoxError> {
        let (global_ttl, dust_grace_period) = match ledger_version {
            LedgerVersion::V8 => (
                INITIAL_PARAMETERS_V8.global_ttl,
                INITIAL_PARAMETERS_V8.dust.dust_grace_period,
            ),
            LedgerVersion::V9 => (
                INITIAL_PARAMETERS_V9.global_ttl,
                INITIAL_PARAMETERS_V9.dust.dust_grace_period,
            ),
            LedgerVersion::V10 => (
                INITIAL_PARAMETERS_V10.global_ttl,
                INITIAL_PARAMETERS_V10.dust.dust_grace_period,
            ),
        };

        Ok((
            global_ttl.as_seconds().try_into()?,
            dust_grace_period.as_seconds().try_into()?,
        ))
    }
}

#[cfg(test)]
mod reload_tests {
    use super::{Error, SyntheticCost};
    use crate::{
        domain::{LedgerVersion, SerializedLedgerStateKey, TransactionResult, ledger::LedgerState},
        infra::ledger_db::v1_1::LedgerDb,
        testing::{NETWORK_ID, NOW, dust_registration, init_ledger_db, millis},
    };
    use anyhow::{Context, anyhow, ensure};
    use midnight_storage_core_v1::storage::default_storage;

    // Blocks each test indexes.
    const BLOCKS: u64 = 50;
    // Seconds between consecutive blocks.
    const BLOCK_TIME: u64 = 6;

    // The devnet genesis state, translated to `ledger_version`. Unlike a new state, it is large
    // enough that the arena tracks its nodes by reference. The V8 state is persisted before the
    // translation, as the chain-indexer does at the fork, so the translated state's references to
    // V8 nodes resolve.
    fn devnet_genesis(ledger_version: LedgerVersion) -> anyhow::Result<LedgerState> {
        let raw = std::fs::read(format!(
            "{}/tests/v8_genesis_devnet_0_22_0.raw",
            env!("CARGO_MANIFEST_DIR")
        ))
        .context("read v8 devnet genesis fixture")?;
        let (ledger_state, _) = LedgerState::from_genesis(&raw, LedgerVersion::V8)?.persist()?;
        Ok(ledger_state.translate(ledger_version)?)
    }

    // Indexes `BLOCKS` blocks from a new state, the first with a dust registration and the rest
    // empty, and returns each block's persisted key, reloading after every block when `reload` is
    // set.
    async fn index_blocks(
        ledger_version: LedgerVersion,
        reload: bool,
    ) -> anyhow::Result<Vec<SerializedLedgerStateKey>> {
        // The intent TTL is block 1's timestamp, the latest the ledger accepts it at.
        let transaction = dust_registration(ledger_version, NOW + BLOCK_TIME, NOW)
            .await
            .map_err(|error| anyhow!(error))?;
        let mut ledger_state = LedgerState::new(NETWORK_ID.try_into()?, ledger_version)?;
        let mut parent_block_timestamp = millis(NOW);
        let mut keys = Vec::new();

        for block in 1..=BLOCKS {
            let block_timestamp = millis(NOW + block * BLOCK_TIME);
            if block == 1 {
                let outcome = ledger_state.apply_regular_transaction(
                    &transaction,
                    Default::default(),
                    block_timestamp,
                    parent_block_timestamp,
                    block_timestamp,
                )?;
                ensure!(
                    outcome.transaction_result == TransactionResult::Success,
                    "{ledger_version}: dust registration failed"
                );
            }
            ledger_state.finalize_apply_transactions(block_timestamp)?;

            let (persisted, key) = ledger_state.persist()?;
            ledger_state = if reload {
                persisted.reload(&key)?
            } else {
                persisted
            };
            keys.push(key);
            parent_block_timestamp = block_timestamp;
        }

        Ok(keys)
    }

    // A reloaded state carries on exactly where the held state would, so indexing with a reload
    // after every block persists the same states.
    #[tokio::test(flavor = "multi_thread")]
    async fn reload_keeps_the_state() -> anyhow::Result<()> {
        let _ledger_db = init_ledger_db().await.map_err(|error| anyhow!(error))?;

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9, LedgerVersion::V10] {
            let held = index_blocks(ledger_version, false).await?;
            let reloaded = index_blocks(ledger_version, true).await?;
            assert_eq!(held, reloaded, "{ledger_version:?}");
        }

        Ok(())
    }

    // A reload releases every node materialised since the state loaded, so the arena tracks no
    // more nodes than it did right after loading the genesis state, and fewer than before the reload.
    #[tokio::test(flavor = "multi_thread")]
    async fn reload_releases_materialised_nodes() -> anyhow::Result<()> {
        let _ledger_db = init_ledger_db().await.map_err(|error| anyhow!(error))?;

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9, LedgerVersion::V10] {
            let mut ledger_state = devnet_genesis(ledger_version)?;
            let genesis = default_storage::<LedgerDb>().arena.size();
            let mut key = SerializedLedgerStateKey::default();
            for block in 1..=BLOCKS {
                ledger_state.finalize_apply_transactions(millis(NOW + block * BLOCK_TIME))?;
                (ledger_state, key) = ledger_state.persist()?;
            }

            let held = default_storage::<LedgerDb>().arena.size();
            let ledger_state = ledger_state.reload(&key)?;
            let reloaded = default_storage::<LedgerDb>().arena.size();
            assert!(
                reloaded < held && reloaded <= genesis,
                "{ledger_version:?}: the arena tracks {reloaded} nodes after the reload, {held} \
                 before it and {genesis} after loading the genesis state"
            );
            drop(ledger_state);
        }

        Ok(())
    }

    // A reload mid-block would drop the cost of the block's transactions so far, so it fails.
    #[tokio::test(flavor = "multi_thread")]
    async fn reload_mid_block_fails() -> anyhow::Result<()> {
        let _ledger_db = init_ledger_db().await.map_err(|error| anyhow!(error))?;

        for ledger_version in [LedgerVersion::V8, LedgerVersion::V9, LedgerVersion::V10] {
            let mut ledger_state = devnet_genesis(ledger_version)?;
            let block_fullness = match &mut ledger_state {
                LedgerState::V8 { block_fullness, .. } => block_fullness,
                LedgerState::V9 { block_fullness, .. } => block_fullness,
                LedgerState::V10 { block_fullness, .. } => block_fullness,
            };
            *block_fullness = SyntheticCost {
                block_usage: 1,
                ..Default::default()
            };

            let result = ledger_state.reload(&SerializedLedgerStateKey::default());
            assert!(
                matches!(result, Err(Error::ReloadLedgerState)),
                "{ledger_version}: {result:?}"
            );
        }

        Ok(())
    }
}
