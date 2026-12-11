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
        ContractAction, ContractAttributes, LedgerVersion, SerializedContractAddress,
        SerializedTransactionIdentifier, TransactionHash, ViewingKey,
        ledger::{Error, SerializableExt, TransactionV8, TransactionV9, TransactionV10},
    },
    infra::ledger_db::v1_1,
};
use fastrace::trace;
use log::warn;
use midnight_base_crypto_v1::hash::HashOutput;
use midnight_coin_structure_v2::{coin::Info, contract::ContractAddress};
use midnight_coin_structure_v3::{
    coin::Info as InfoV9, contract::ContractAddress as ContractAddressV9,
};
use midnight_coin_structure_v4::{
    coin::Info as InfoV10, contract::ContractAddress as ContractAddressV10,
};
use midnight_ledger_v8::structure::{
    ContractAction as ContractActionV8, StandardTransaction as StandardTransactionV8,
    SystemTransaction as LedgerSystemTransactionV8,
};
use midnight_ledger_v9::structure::{
    ContractAction as ContractActionV9, StandardTransaction as StandardTransactionV9,
    SystemTransaction as LedgerSystemTransactionV9,
};
use midnight_ledger_v10::structure::{
    ContractAction as ContractActionV10, StandardTransaction as StandardTransactionV10,
    SystemTransaction as LedgerSystemTransactionV10,
};
use midnight_serialize_v1::{GLOBAL_TAG, Tagged, tagged_deserialize, tagged_serialize};
use midnight_storage_core_v1::{Storable, Storage, arena::Sp, db::DB};
use midnight_transient_crypto_v2::{encryption::SecretKey, proofs::Proof};
use midnight_transient_crypto_v3::{
    encryption::SecretKey as SecretKeyV9, proofs::Proof as ProofV9,
};
use midnight_transient_crypto_v4::{
    encryption::SecretKey as SecretKeyV10, proofs::Proof as ProofV10,
};
use midnight_zswap_v8::Offer as OfferV8;
use midnight_zswap_v9::Offer as OfferV9;
use midnight_zswap_v10::Offer as OfferV10;
use secrecy::zeroize::Zeroizing;
use sha2::{Digest, Sha256};
use std::{io, str};

/// A ledger transaction, its `Sp` nodes allocated in the storage of `D`.
#[derive(Debug, Clone)]
pub enum Transaction<D: DB = v1_1::LedgerDb> {
    V8(TransactionV8<D>),
    V9(TransactionV9<D>),
    V10(TransactionV10<D>),
}

impl Transaction {
    /// Deserialize into the ledger DB's storage.
    #[trace(properties = { "ledger_version": "{ledger_version}" })]
    pub fn deserialize(
        transaction: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        match ledger_version {
            LedgerVersion::V8 => tagged_deserialize(&mut transaction.as_ref())
                .map(Self::V8)
                .map_err(|error| Error::Deserialize("LedgerTransactionV8", error)),
            LedgerVersion::V9 => tagged_deserialize(&mut transaction.as_ref())
                .map(Self::V9)
                .map_err(|error| Error::Deserialize("LedgerTransactionV9", error)),
            LedgerVersion::V10 => tagged_deserialize(&mut transaction.as_ref())
                .map(Self::V10)
                .map_err(|error| Error::Deserialize("LedgerTransactionV10", error)),
        }
    }
}

impl<D: DB> Transaction<D> {
    /// Deserialize into the given storage.
    pub fn deserialize_into(
        storage: &Storage<D>,
        transaction: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        let transaction = transaction.as_ref();
        match ledger_version {
            LedgerVersion::V8 => tagged_deserialize_into(storage, transaction)
                .map(Self::V8)
                .map_err(|error| Error::Deserialize("LedgerTransactionV8", error)),
            LedgerVersion::V9 => tagged_deserialize_into(storage, transaction)
                .map(Self::V9)
                .map_err(|error| Error::Deserialize("LedgerTransactionV9", error)),
            LedgerVersion::V10 => tagged_deserialize_into(storage, transaction)
                .map(Self::V10)
                .map_err(|error| Error::Deserialize("LedgerTransactionV10", error)),
        }
    }

    /// Get the hash.
    pub fn hash(&self) -> TransactionHash {
        match self {
            Self::V8(transaction) => transaction.transaction_hash().0.0.into(),
            Self::V9(transaction) => transaction.transaction_hash().0.0.into(),
            Self::V10(transaction) => transaction.transaction_hash().0.0.into(),
        }
    }

    /// Get the identifiers.
    pub fn identifiers(&self) -> Result<Vec<SerializedTransactionIdentifier>, Error> {
        match self {
            Self::V8(transaction) => transaction
                .identifiers()
                .map(|identifier| {
                    let identifier = identifier
                        .serialize()
                        .map_err(|error| Error::Serialize("TransactionIdentifierV8", error))?;
                    Ok(identifier)
                })
                .collect(),
            Self::V9(transaction) => transaction
                .identifiers()
                .map(|identifier| {
                    let identifier = identifier
                        .serialize()
                        .map_err(|error| Error::Serialize("TransactionIdentifierV9", error))?;
                    Ok(identifier)
                })
                .collect(),
            Self::V10(transaction) => transaction
                .identifiers()
                .map(|identifier| {
                    let identifier = identifier
                        .serialize()
                        .map_err(|error| Error::Serialize("TransactionIdentifierV10", error))?;
                    Ok(identifier)
                })
                .collect(),
        }
    }

    /// Get the contract actions.
    ///
    /// Purely local: the contract state each action refers to is captured from the indexer's own
    /// ledger state once per block, so no node call is involved.
    ///
    /// Each action carries the physical segment it came from, so the caller can drop the ones
    /// whose execution phases did not apply once the transaction result is known.
    #[trace]
    pub fn contract_actions(&self) -> Result<Vec<ContractAction>, Error> {
        match self {
            Self::V8(transaction) => match transaction {
                TransactionV8::Standard(standard_transaction) => standard_transaction
                    .actions()
                    .enumerate()
                    .map(
                        |(index, (segment, contract_action))| match contract_action {
                            ContractActionV8::Deploy(deploy) => Ok(ContractAction {
                                address: serialize_contract_address(ContractAddress(address(
                                    &deploy,
                                )?))?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Deploy,
                            }),
                            ContractActionV8::Call(call) => {
                                let address = serialize_contract_address(call.address)?;
                                let entry_point = decode_entry_point(call.entry_point.as_ref());

                                Ok(ContractAction {
                                    address,
                                    index: index as u32,
                                    segment,
                                    has_guaranteed_transcript: call.guaranteed_transcript.is_some(),
                                    raw_entry_point: Some(
                                        call.entry_point.as_ref().to_vec().into(),
                                    ),
                                    attributes: ContractAttributes::Call { entry_point },
                                })
                            }
                            ContractActionV8::Maintain(update) => Ok(ContractAction {
                                address: serialize_contract_address(update.address)?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Update,
                            }),
                        },
                    )
                    .collect(),

                TransactionV8::ClaimRewards(_) => Ok(vec![]),
            },

            Self::V9(transaction) => match transaction {
                TransactionV9::Standard(standard_transaction) => standard_transaction
                    .actions()
                    .enumerate()
                    .map(
                        |(index, (segment, contract_action))| match contract_action {
                            ContractActionV9::Deploy(deploy) => Ok(ContractAction {
                                address: serialize_contract_address_v9(ContractAddressV9(
                                    address(&deploy)?,
                                ))?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Deploy,
                            }),
                            ContractActionV9::Call(call) => {
                                let address = serialize_contract_address_v9(call.address)?;
                                let entry_point = decode_entry_point(call.entry_point.as_ref());

                                Ok(ContractAction {
                                    address,
                                    index: index as u32,
                                    segment,
                                    has_guaranteed_transcript: call.guaranteed_transcript.is_some(),
                                    raw_entry_point: Some(
                                        call.entry_point.as_ref().to_vec().into(),
                                    ),
                                    attributes: ContractAttributes::Call { entry_point },
                                })
                            }
                            ContractActionV9::Maintain(update) => Ok(ContractAction {
                                address: serialize_contract_address_v9(update.address)?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Update,
                            }),
                        },
                    )
                    .collect(),

                TransactionV9::ClaimRewards(_) => Ok(vec![]),
            },

            Self::V10(transaction) => match transaction {
                TransactionV10::Standard(standard_transaction) => standard_transaction
                    .actions()
                    .enumerate()
                    .map(
                        |(index, (segment, contract_action))| match contract_action {
                            ContractActionV10::Deploy(deploy) => Ok(ContractAction {
                                address: serialize_contract_address_v10(ContractAddressV10(
                                    address(&deploy)?,
                                ))?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Deploy,
                            }),

                            ContractActionV10::Call(call) => {
                                let address = serialize_contract_address_v10(call.address)?;
                                let entry_point = decode_entry_point(call.entry_point.as_ref());

                                Ok(ContractAction {
                                    address,
                                    index: index as u32,
                                    segment,
                                    has_guaranteed_transcript: call.guaranteed_transcript.is_some(),
                                    raw_entry_point: Some(
                                        call.entry_point.as_ref().to_vec().into(),
                                    ),
                                    attributes: ContractAttributes::Call { entry_point },
                                })
                            }

                            ContractActionV10::Maintain(update) => Ok(ContractAction {
                                address: serialize_contract_address_v10(update.address)?,
                                index: index as u32,
                                segment,
                                has_guaranteed_transcript: false,
                                raw_entry_point: None,
                                attributes: ContractAttributes::Update,
                            }),
                        },
                    )
                    .collect(),

                TransactionV10::ClaimRewards(_) => Ok(vec![]),
            },
        }
    }

    // Check if this transaction belongs to the given viewing key.
    pub fn relevant(&self, viewing_key: &ViewingKey) -> bool {
        match self {
            Self::V8(transaction) => match transaction {
                TransactionV8::Standard(StandardTransactionV8 {
                    guaranteed_coins,
                    fallible_coins,
                    ..
                }) => {
                    let secret_key = Zeroizing::new(
                        SecretKey::from_repr(viewing_key.expose_secret())
                            .expect("SecretKey can be created from repr"),
                    );

                    let can_decrypt_guaranteed_coins = guaranteed_coins
                        .as_ref()
                        .map(|guaranteed_coins| can_decrypt_v8(&secret_key, guaranteed_coins))
                        .unwrap_or_default();

                    let can_decrypt_fallible_coins = || {
                        fallible_coins
                            .values()
                            .any(|fallible_coins| can_decrypt_v8(&secret_key, &fallible_coins))
                    };

                    can_decrypt_guaranteed_coins || can_decrypt_fallible_coins()
                }

                TransactionV8::ClaimRewards(_) => false,
            },

            Self::V9(transaction) => match transaction {
                TransactionV9::Standard(StandardTransactionV9 {
                    guaranteed_coins,
                    fallible_coins,
                    ..
                }) => {
                    let secret_key = Zeroizing::new(
                        SecretKeyV9::from_repr(viewing_key.expose_secret())
                            .expect("SecretKey can be created from repr"),
                    );

                    let can_decrypt_guaranteed_coins = guaranteed_coins
                        .as_ref()
                        .map(|guaranteed_coins| can_decrypt_v9(&secret_key, guaranteed_coins))
                        .unwrap_or_default();

                    let can_decrypt_fallible_coins = || {
                        fallible_coins
                            .values()
                            .any(|fallible_coins| can_decrypt_v9(&secret_key, &fallible_coins))
                    };

                    can_decrypt_guaranteed_coins || can_decrypt_fallible_coins()
                }

                TransactionV9::ClaimRewards(_) => false,
            },

            Self::V10(transaction) => match transaction {
                TransactionV10::Standard(StandardTransactionV10 {
                    guaranteed_coins,
                    fallible_coins,
                    ..
                }) => {
                    let secret_key = Zeroizing::new(
                        SecretKeyV10::from_repr(viewing_key.expose_secret())
                            .expect("SecretKey can be created from repr"),
                    );

                    let can_decrypt_guaranteed_coins = guaranteed_coins
                        .as_ref()
                        .map(|guaranteed_coins| can_decrypt_v10(&secret_key, guaranteed_coins))
                        .unwrap_or_default();

                    let can_decrypt_fallible_coins = || {
                        fallible_coins
                            .values()
                            .any(|fallible_coins| can_decrypt_v10(&secret_key, &fallible_coins))
                    };

                    can_decrypt_guaranteed_coins || can_decrypt_fallible_coins()
                }

                TransactionV10::ClaimRewards(_) => false,
            },
        }
    }
}

/// Facade for `SystemTransaction` from `midnight_ledger` across supported (protocol) versions.
#[derive(Debug, Clone)]
pub enum SystemTransaction {
    V8(LedgerSystemTransactionV8),
    V9(LedgerSystemTransactionV9),
    V10(LedgerSystemTransactionV10),
}

impl SystemTransaction {
    #[trace(properties = { "ledger_version": "{ledger_version}" })]
    pub fn deserialize(
        transaction: impl AsRef<[u8]>,
        ledger_version: LedgerVersion,
    ) -> Result<Self, Error> {
        let transaction = match ledger_version {
            LedgerVersion::V8 => {
                let transaction = tagged_deserialize(&mut transaction.as_ref())
                    .map_err(|error| Error::Deserialize("LedgerSystemTransactionV8", error))?;
                Self::V8(transaction)
            }
            LedgerVersion::V9 => {
                let transaction = tagged_deserialize(&mut transaction.as_ref())
                    .map_err(|error| Error::Deserialize("LedgerSystemTransactionV9", error))?;
                Self::V9(transaction)
            }
            LedgerVersion::V10 => {
                let transaction = tagged_deserialize(&mut transaction.as_ref())
                    .map_err(|error| Error::Deserialize("LedgerSystemTransactionV10", error))?;
                Self::V10(transaction)
            }
        };

        Ok(transaction)
    }

    /// Get the hash.
    pub fn hash(&self) -> TransactionHash {
        match self {
            Self::V8(transaction) => transaction.transaction_hash().0.0.into(),
            Self::V9(transaction) => transaction.transaction_hash().0.0.into(),
            Self::V10(transaction) => transaction.transaction_hash().0.0.into(),
        }
    }
}

/// `tagged_deserialize` of all the given bytes, the value's nodes allocated in the given storage
/// rather than the default storage of `D`.
fn tagged_deserialize_into<T: Storable<D> + Tagged, D: DB>(
    storage: &Storage<D>,
    mut bytes: &[u8],
) -> io::Result<T> {
    // The header tag `{GLOBAL_TAG}{tag}:`, stripped part by part rather than formatted per call.
    let tag = T::tag();
    bytes = bytes
        .strip_prefix(GLOBAL_TAG.as_bytes())
        .and_then(|bytes| bytes.strip_prefix(tag.as_bytes()))
        .and_then(|bytes| bytes.strip_prefix(b":"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected header tag '{GLOBAL_TAG}{tag}:'"),
            )
        })?;
    let value = storage.arena.deserialize_sp::<T, _>(&mut bytes, 0)?;
    if !bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} bytes left after the value", bytes.len()),
        ));
    }

    // The value is cloned out of its `Sp`. Its maps and coin sets are `Sp`-backed themselves, so
    // the clone mostly increments reference counts. `Sp::into_inner` avoids the clone only when
    // nothing else refers to the value, and leaves no way back to it when something does.
    Ok((*value).clone())
}

/// A deploy's address, as `ContractDeploy::address` hashes it: SHA-256 of its tagged
/// serialization. That method serializes through `Sp::new`, which allocates in the default storage
/// and panics if the deploy's nodes are in another one, whereas the deploy's own `Sp` serializes in
/// the storage it is in.
fn address<T: Storable<D> + Tagged, D: DB>(deploy: &Sp<T, D>) -> Result<HashOutput, Error> {
    let mut serialized = vec![];
    tagged_serialize(deploy, &mut serialized)
        .map_err(|error| Error::Serialize("ContractDeploy", error))?;
    Ok(HashOutput(Sha256::digest(&serialized).into()))
}

fn serialize_contract_address(
    address: ContractAddress,
) -> Result<SerializedContractAddress, Error> {
    address
        .serialize()
        .map_err(|error| Error::Serialize("ContractAddress", error))
}

fn serialize_contract_address_v9(
    address: ContractAddressV9,
) -> Result<SerializedContractAddress, Error> {
    address
        .serialize()
        .map_err(|error| Error::Serialize("ContractAddressV9", error))
}

fn serialize_contract_address_v10(
    address: ContractAddressV10,
) -> Result<SerializedContractAddress, Error> {
    address
        .serialize()
        .map_err(|error| Error::Serialize("ContractAddressV10", error))
}

/// Decode arbitrary entry-point bytes for the text-only API representation without allowing a
/// permissionless transaction to halt indexing. Replace NUL as well as invalid UTF-8 because
/// PostgreSQL JSONB cannot store NUL, even JSON-escaped. Raw bytes are retained separately for
/// event correlation. The warning is bounded because entry points are attacker-controlled.
fn decode_entry_point(entry_point: &[u8]) -> String {
    let decoded = match str::from_utf8(entry_point) {
        Ok(entry_point) => entry_point.to_owned(),
        Err(_) => {
            const LOG_PREFIX_BYTES: usize = 64;
            let prefix_len = entry_point.len().min(LOG_PREFIX_BYTES);
            let hex_prefix = const_hex::encode(&entry_point[..prefix_len]);
            warn!(
                length = entry_point.len(),
                hex_prefix:%;
                "entry point is not valid UTF-8"
            );
            String::from_utf8_lossy(entry_point).into_owned()
        }
    };

    if decoded.contains('\0') {
        decoded.replace('\0', "\u{fffd}")
    } else {
        decoded
    }
}

fn can_decrypt_v8<D: DB>(key: &SecretKey, offer: &OfferV8<Proof, D>) -> bool {
    let outputs = offer.outputs.iter().filter_map(|o| o.ciphertext.clone());
    let transient = offer.transient.iter().filter_map(|o| o.ciphertext.clone());
    let mut ciphertexts = outputs.chain(transient);

    ciphertexts.any(|ciphertext| {
        key.decrypt::<Info>(&(*ciphertext).to_owned().into())
            .is_some()
    })
}

fn can_decrypt_v9<D: DB>(key: &SecretKeyV9, offer: &OfferV9<ProofV9, D>) -> bool {
    let outputs = offer.outputs.iter().filter_map(|o| o.ciphertext.clone());
    let transient = offer.transient.iter().filter_map(|o| o.ciphertext.clone());
    let mut ciphertexts = outputs.chain(transient);

    ciphertexts.any(|ciphertext| {
        key.decrypt::<InfoV9>(&(*ciphertext).to_owned().into())
            .is_some()
    })
}

fn can_decrypt_v10<D: DB>(key: &SecretKeyV10, offer: &OfferV10<ProofV10, D>) -> bool {
    let outputs = offer.outputs.iter().filter_map(|o| o.ciphertext.clone());
    let transient = offer.transient.iter().filter_map(|o| o.ciphertext.clone());
    let mut ciphertexts = outputs.chain(transient);

    ciphertexts.any(|ciphertext| {
        key.decrypt::<InfoV10>(&(*ciphertext).to_owned().into())
            .is_some()
    })
}

#[cfg(test)]
mod tests {
    use crate::testing::init_ledger_db;
    use crate::{
        domain::{
            ContractAttributes, LedgerVersion, ViewingKey,
            ledger::{
                Transaction, TransactionV8, TransactionV9, TransactionV10,
                transaction::{
                    address, decode_entry_point, serialize_contract_address,
                    serialize_contract_address_v9, serialize_contract_address_v10,
                },
            },
        },
        error::BoxError,
    };
    use anyhow::Context;
    use bip32::{DerivationPath, XPrv};
    use midnight_base_crypto_v1::hash::HashOutput;
    use midnight_coin_structure_v2::coin::{TokenType, UnshieldedTokenType};
    use midnight_coin_structure_v3::coin::{
        TokenType as TokenTypeV9, UnshieldedTokenType as UnshieldedTokenTypeV9,
    };
    use midnight_coin_structure_v4::coin::{
        TokenType as TokenTypeV10, UnshieldedTokenType as UnshieldedTokenTypeV10,
    };
    use midnight_ledger_v8::structure::{
        ContractAction as ContractActionV8, ContractDeploy as ContractDeployV8,
    };
    use midnight_ledger_v9::structure::{
        ContractAction as ContractActionV9, ContractDeploy as ContractDeployV9,
    };
    use midnight_ledger_v10::structure::{
        ContractAction as ContractActionV10, ContractDeploy as ContractDeployV10,
    };
    use midnight_onchain_runtime_v3::state::ContractState as ContractStateV8;
    use midnight_onchain_runtime_v4::state::ContractState as ContractStateV9;
    use midnight_onchain_runtime_v5::state::ContractState as ContractStateV10;
    use midnight_serialize_v1::{GLOBAL_TAG, Serializable, Tagged, tagged_serialize};
    use midnight_storage_core_v1::{
        Storable, Storage, arena::Sp, db::InMemoryDB, storage::default_storage,
    };
    use midnight_zswap_v8::keys::{SecretKeys, Seed};
    use std::{fs, str::FromStr};

    /// SHA-256 of a transaction's bytes is its hash: deserialization accepts only the tagged
    /// serialization that `transaction_hash` hashes.
    #[tokio::test(flavor = "multi_thread")]
    async fn hash_from_bytes() -> Result<(), BoxError> {
        use crate::domain::ledger::SystemTransaction;
        use sha2::{Digest, Sha256};

        let _ledger_db = init_ledger_db().await?;

        // File, ledger version, system transaction.
        let fixtures = [
            ("block_128537_tx.raw", LedgerVersion::V8, false),
            ("block_164460_tx.raw", LedgerVersion::V8, false),
            ("block_1788980_tx.raw", LedgerVersion::V8, false),
            (
                "v8_regular_tx_deploy_undeployed.raw",
                LedgerVersion::V8,
                false,
            ),
            ("v8_system_tx_devnet_1.raw", LedgerVersion::V8, true),
            ("tx_1_2_2.raw", LedgerVersion::V10, false),
            ("tx_1_2_3.raw", LedgerVersion::V10, false),
            ("v9_regular_tx_devnet_182048.raw", LedgerVersion::V9, false),
            ("v9_regular_tx_devnet_210505.raw", LedgerVersion::V9, false),
            ("v9_system_tx_devnet_169509.raw", LedgerVersion::V9, true),
        ];
        for (file, ledger_version, system) in fixtures {
            let raw = fs::read(format!("{}/tests/{file}", env!("CARGO_MANIFEST_DIR")))?;
            let hash = if system {
                SystemTransaction::deserialize(&raw, ledger_version)?.hash()
            } else {
                Transaction::deserialize(&raw, ledger_version)?.hash()
            };
            assert_eq!(hash.as_ref(), Sha256::digest(&raw).as_slice(), "{file}");
        }

        Ok(())
    }

    /// A contract action's index is its ordinal in the transaction's actions, so every action is
    /// numbered, in order, before any is dropped. Every fixture has one action, so ordinals past 0
    /// are not checked until a fixture with more is recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn contract_action_indices_are_ordinals() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;

        let fixtures = [
            ("v8_regular_tx_deploy_undeployed.raw", LedgerVersion::V8),
            ("v9_regular_tx_devnet_182048.raw", LedgerVersion::V9),
            ("v9_regular_tx_devnet_210505.raw", LedgerVersion::V9),
            ("v10_regular_tx_deploy_undeployed.raw", LedgerVersion::V10),
        ];
        for (file, ledger_version) in fixtures {
            let raw = fs::read(format!("{}/tests/{file}", env!("CARGO_MANIFEST_DIR")))?;
            let contract_actions =
                Transaction::deserialize(&raw, ledger_version)?.contract_actions()?;

            assert!(!contract_actions.is_empty(), "{file} has contract actions");
            assert_eq!(
                contract_actions
                    .iter()
                    .map(|action| action.index)
                    .collect::<Vec<_>>(),
                (0..contract_actions.len() as u32).collect::<Vec<_>>(),
                "{file}"
            );
        }

        Ok(())
    }

    /// Deserialized into an in-memory storage, a transaction gives the same identifiers and contract
    /// actions as deserialized into the ledger DB.
    #[tokio::test(flavor = "multi_thread")]
    async fn deserialization_matches_ledger_db() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let separate_storage = Storage::<InMemoryDB>::new(1_024, InMemoryDB::default());

        let fixtures = [
            ("block_128537_tx.raw", LedgerVersion::V8),
            ("block_164460_tx.raw", LedgerVersion::V8),
            ("block_1788980_tx.raw", LedgerVersion::V8),
            ("v8_regular_tx_deploy_undeployed.raw", LedgerVersion::V8),
            ("tx_1_2_2.raw", LedgerVersion::V10),
            ("tx_1_2_3.raw", LedgerVersion::V10),
            ("v9_regular_tx_devnet_182048.raw", LedgerVersion::V9),
            ("v9_regular_tx_devnet_210505.raw", LedgerVersion::V9),
        ];
        for (file, ledger_version) in fixtures {
            let raw = fs::read(format!("{}/tests/{file}", env!("CARGO_MANIFEST_DIR")))?;
            let ledger_db = Transaction::deserialize(&raw, ledger_version)?;
            let in_memory = Transaction::deserialize_into(&separate_storage, &raw, ledger_version)?;

            assert_eq!(in_memory.identifiers()?, ledger_db.identifiers()?, "{file}");
            assert_eq!(
                in_memory.contract_actions()?,
                ledger_db.contract_actions()?,
                "{file}"
            );
        }

        Ok(())
    }

    /// Each ledger version's deploy, deserialized into a storage of its own, gets the contract
    /// address the ledger's `ContractDeploy::address` gives it in the ledger DB. The v8
    /// fixture is node 1.0.400's `res/test-contract/contract_tx_1_deploy_undeployed.mn`.
    #[tokio::test(flavor = "multi_thread")]
    async fn deploy_addresses_match_the_ledgers() -> Result<(), BoxError> {
        let _ledger_db = init_ledger_db().await?;
        let separate_storage = Storage::<InMemoryDB>::new(1_024, InMemoryDB::default());

        for ledger_version in LedgerVersion::ALL {
            let file = match ledger_version {
                LedgerVersion::V8 => "v8_regular_tx_deploy_undeployed.raw",
                LedgerVersion::V9 => "v9_regular_tx_devnet_182048.raw",
                LedgerVersion::V10 => "v10_regular_tx_deploy_undeployed.raw",
            };
            let raw = fs::read(format!("{}/tests/{file}", env!("CARGO_MANIFEST_DIR")))?;

            // Our addresses for the deploys, deserialized into the separate storage, first, so that
            // no copy of the transaction is in another storage yet.
            let transaction =
                Transaction::deserialize_into(&separate_storage, &raw, ledger_version)?;
            match &transaction {
                Transaction::V8(TransactionV8::Standard(transaction)) => {
                    transaction.actions().for_each(|(_, action)| {
                        if let ContractActionV8::Deploy(deploy) = action {
                            assert_stored_outside_default_storage(&deploy, file);
                        }
                    })
                }
                Transaction::V9(TransactionV9::Standard(transaction)) => {
                    transaction.actions().for_each(|(_, action)| {
                        if let ContractActionV9::Deploy(deploy) = action {
                            assert_stored_outside_default_storage(&deploy, file);
                        }
                    })
                }
                Transaction::V10(TransactionV10::Standard(transaction)) => {
                    transaction.actions().for_each(|(_, action)| {
                        if let ContractActionV10::Deploy(deploy) = action {
                            assert_stored_outside_default_storage(&deploy, file);
                        }
                    })
                }
                Transaction::V8(TransactionV8::ClaimRewards(_))
                | Transaction::V9(TransactionV9::ClaimRewards(_))
                | Transaction::V10(TransactionV10::ClaimRewards(_)) => {}
            }
            let addresses = transaction
                .contract_actions()?
                .into_iter()
                .filter(|action| action.attributes == ContractAttributes::Deploy)
                .map(|action| action.address)
                .collect::<Vec<_>>();

            // The ledger's addresses for the same deploys, deserialized into the ledger DB.
            let ledger_contract_addresses = match Transaction::deserialize(&raw, ledger_version)? {
                Transaction::V8(TransactionV8::Standard(transaction)) => transaction
                    .actions()
                    .filter_map(|(_, action)| match action {
                        ContractActionV8::Deploy(deploy) => Some(deploy.address()),
                        _ => None,
                    })
                    .map(serialize_contract_address)
                    .collect::<Result<Vec<_>, _>>()?,
                Transaction::V9(TransactionV9::Standard(transaction)) => transaction
                    .actions()
                    .filter_map(|(_, action)| match action {
                        ContractActionV9::Deploy(deploy) => Some(deploy.address()),
                        _ => None,
                    })
                    .map(serialize_contract_address_v9)
                    .collect::<Result<Vec<_>, _>>()?,
                Transaction::V10(TransactionV10::Standard(transaction)) => transaction
                    .actions()
                    .filter_map(|(_, action)| match action {
                        ContractActionV10::Deploy(deploy) => Some(deploy.address()),
                        _ => None,
                    })
                    .map(serialize_contract_address_v10)
                    .collect::<Result<Vec<_>, _>>()?,
                Transaction::V8(TransactionV8::ClaimRewards(_))
                | Transaction::V9(TransactionV9::ClaimRewards(_))
                | Transaction::V10(TransactionV10::ClaimRewards(_)) => vec![],
            };
            assert!(
                !ledger_contract_addresses.is_empty(),
                "{file} deploys a contract"
            );

            assert_eq!(addresses, ledger_contract_addresses, "{file}");
        }

        Ok(())
    }

    /// Each ledger version's deploy, built here with a contract state holding balances and
    /// deserialized into a storage of its own, gets the contract address the ledger's
    /// `ContractDeploy::address` gives it in the default storage.
    #[test]
    fn built_deploy_addresses_match_the_ledgers() -> Result<(), BoxError> {
        // Balances in each built contract state, enough for its nodes to exceed storage-core's
        // small object limit, so that they are stored rather than inlined.
        const BALANCES: u8 = 100;

        let separate_storage = Storage::<InMemoryDB>::new(1_024, InMemoryDB::default());

        // The deploy's tagged serialization.
        fn serialized<T: Serializable + Tagged>(deploy: &T) -> Result<Vec<u8>, BoxError> {
            let mut serialized = vec![];
            tagged_serialize(deploy, &mut serialized)?;
            Ok(serialized)
        }

        // The serialized deploy deserialized into the given storage.
        fn sp<T: Storable<InMemoryDB> + Tagged>(
            separate_storage: &Storage<InMemoryDB>,
            serialized: &[u8],
        ) -> Result<Sp<T, InMemoryDB>, BoxError> {
            let tag = format!("{GLOBAL_TAG}{}:", T::tag());
            let mut bytes = serialized
                .strip_prefix(tag.as_bytes())
                .ok_or("serialization starts with its tag")?;
            Ok(separate_storage
                .arena
                .deserialize_sp::<T, _>(&mut bytes, 0)?)
        }

        for ledger_version in LedgerVersion::ALL {
            let (ours, ledgers) = match ledger_version {
                LedgerVersion::V8 => {
                    // Built in the default storage, as `Sp::new` allocates there, and dropped from
                    // it at the end of the block.
                    let (serialized, ledgers) = {
                        let mut state = ContractStateV8::<InMemoryDB>::default();
                        state.balance = (0..BALANCES).fold(state.balance, |balance, n| {
                            let key =
                                TokenType::Unshielded(UnshieldedTokenType(HashOutput([n; 32])));
                            balance.insert(key, 1_000)
                        });
                        let deploy = ContractDeployV8 {
                            initial_state: state,
                            nonce: HashOutput([2; 32]),
                        };
                        (serialized(&deploy)?, deploy.address().0)
                    };
                    let deploy = sp::<ContractDeployV8<_>>(&separate_storage, &serialized)?;
                    assert_stored_outside_default_storage(&deploy, "v8");
                    (address(&deploy)?, ledgers)
                }
                LedgerVersion::V9 => {
                    // Built in the default storage, as `Sp::new` allocates there, and dropped from
                    // it at the end of the block.
                    let (serialized, ledgers) = {
                        let mut state = ContractStateV9::<InMemoryDB>::default();
                        state.balance = (0..BALANCES).fold(state.balance, |balance, n| {
                            let key =
                                TokenTypeV9::Unshielded(UnshieldedTokenTypeV9(HashOutput([n; 32])));
                            balance.insert(key, 1_000)
                        });
                        let deploy = ContractDeployV9 {
                            initial_state: state,
                            nonce: HashOutput([2; 32]),
                        };
                        (serialized(&deploy)?, deploy.address().0)
                    };
                    let deploy = sp::<ContractDeployV9<_>>(&separate_storage, &serialized)?;
                    assert_stored_outside_default_storage(&deploy, "v9");
                    (address(&deploy)?, ledgers)
                }
                LedgerVersion::V10 => {
                    // Built in the default storage, as `Sp::new` allocates there, and dropped from
                    // it at the end of the block.
                    let (serialized, ledgers) = {
                        let mut state = ContractStateV10::<InMemoryDB>::default();
                        state.balance = (0..BALANCES).fold(state.balance, |balance, n| {
                            let key = TokenTypeV10::Unshielded(UnshieldedTokenTypeV10(HashOutput(
                                [n; 32],
                            )));
                            balance.insert(key, 1_000)
                        });
                        let deploy = ContractDeployV10 {
                            initial_state: state,
                            nonce: HashOutput([2; 32]),
                        };
                        (serialized(&deploy)?, deploy.address().0)
                    };
                    let deploy = sp::<ContractDeployV10<_>>(&separate_storage, &serialized)?;
                    assert_stored_outside_default_storage(&deploy, "v10");
                    (address(&deploy)?, ledgers)
                }
            };

            assert_eq!(ours, ledgers, "{ledger_version}");
        }

        Ok(())
    }

    /// Assert that the deploy has nodes stored in its storage rather than inlined, which `address`
    /// must read from there, and that none of them is in the in-memory default storage, where the
    /// ledger's `ContractDeploy::address` reads them.
    fn assert_stored_outside_default_storage<T: ?Sized + 'static>(
        deploy: &Sp<T, InMemoryDB>,
        name: &str,
    ) {
        let key = deploy.as_child();
        let children = key.refs();
        assert!(!children.is_empty(), "{name}: the deploy is inlined");

        let default_storage = default_storage::<InMemoryDB>();
        assert!(
            children.into_iter().all(|hash| default_storage
                .arena
                .with_backend(|backend| backend.get(hash).is_none())),
            "{name}: the deploy's nodes are in the default storage"
        );
    }

    /// Notice: The raw test data is created with `generate_txs.sh`.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_deserialize_relevant() -> Result<(), BoxError> {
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

        let transaction = fs::read(format!("{}/tests/tx_1_2_2.raw", env!("CARGO_MANIFEST_DIR")))
            .expect("transaction file can be read");
        let transaction = Transaction::deserialize(transaction, LedgerVersion::V10)
            .expect("transaction can be deserialized");

        assert!(transaction.relevant(&viewing_key(1)));
        assert!(transaction.relevant(&viewing_key(2)));
        assert!(!transaction.relevant(&viewing_key(3)));

        let transaction = fs::read(format!("{}/tests/tx_1_2_3.raw", env!("CARGO_MANIFEST_DIR")))
            .expect("transaction file can be read");
        let transaction = Transaction::deserialize(transaction, LedgerVersion::V10)
            .expect("transaction can be deserialized");

        assert!(transaction.relevant(&viewing_key(1)));
        assert!(!transaction.relevant(&viewing_key(2)));
        assert!(transaction.relevant(&viewing_key(3)));

        Ok(())
    }

    fn viewing_key(n: u8) -> ViewingKey {
        let mut seed = [0; 32];
        seed[31] = n;

        let derivation_path =
            DerivationPath::from_str("m/44'/2400'/0'/3/0").expect("derivation path can be created");
        let derived_seed: [u8; 32] = XPrv::derive_from_path(seed, &derivation_path)
            .expect("key can be derived")
            .private_key()
            .to_bytes()
            .into();

        SecretKeys::from(Seed::from(derived_seed))
            .encryption_secret_key
            .repr()
            .into()
    }

    /// A contract can be deployed with an entry point which is not valid UTF-8 and then be called,
    /// so decoding it must never fail: no transaction may be able to stop indexing.
    #[test]
    fn test_decode_entry_point() {
        assert_eq!(decode_entry_point(b"transfer"), "transfer");
        assert_eq!(decode_entry_point(b""), "");
        assert_eq!(decode_entry_point("\u{1f680}".as_bytes()), "\u{1f680}");
        assert_eq!(decode_entry_point(b"transfer\xff"), "transfer\u{fffd}");
        assert_eq!(decode_entry_point(b"\xff\xfe"), "\u{fffd}\u{fffd}");
    }

    #[test]
    fn test_decode_entry_point_removes_nul_from_json_attributes() {
        for raw in [b"\0".as_slice(), b"tick\0", b"tick\xff\0"] {
            let entry_point = decode_entry_point(raw);
            assert!(!entry_point.contains('\0'));
            let attributes = crate::domain::ContractAttributes::Call { entry_point };
            let json = serde_json::to_string(&attributes).unwrap();
            assert!(!json.contains("\\u0000"));
        }
        assert_eq!(decode_entry_point(b"tick\0"), "tick\u{fffd}");
        assert_eq!(decode_entry_point(b"tick\xff\0"), "tick\u{fffd}\u{fffd}");
        // Other control characters are supported by JSONB and need no replacement.
        assert_eq!(decode_entry_point(b"\t\n\r\x01"), "\t\n\r\x01");
    }
}
