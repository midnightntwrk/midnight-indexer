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

use crate::domain::{
    self, Block, BlockRef, ContractAction, ContractStateTranslation, DParameter,
    DustRegistrationEvent, LatestContractAction, RegularTransaction, SystemParametersChange,
    TermsAndConditions, Transaction,
    extrinsic::EventIndex,
    keys::{BlockKeys, Ends, TransactionKeys},
};
use fastrace::trace;
use indexer_common::{
    domain::{
        BlockHash, ByteVec, ContractAttributes, LedgerEvent, LedgerEventAttributes,
        LedgerEventGrouping, ProtocolVersion, SerializedContractAddress,
        SerializedContractStateKey, SerializedLedgerStateKey, SerializedZswapStateKey,
        TermsAndConditionsHash, UnshieldedUtxo, bridge::BridgeEvent,
    },
    error::BoxError,
    infra::sqlx::U128BeBytes,
    startup::{Entry, Journal, Value},
};
use indoc::indoc;
use log::debug;
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Sqlite, Type, query_builder::Separated, types::Json};
use std::{collections::HashMap, num::NonZeroUsize, time::SystemTime};

/// Sqlx transaction for Sqlite.
type SqlxTransaction = sqlx::Transaction<'static, sqlx::Sqlite>;

/// Storage implementation on SQLite.
#[derive(Debug, Clone)]
pub struct Storage {
    pool: indexer_common::infra::pool::sqlite::SqlitePool,
}

impl Storage {
    pub fn new(pool: indexer_common::infra::pool::sqlite::SqlitePool) -> Self {
        Self { pool }
    }
}

impl domain::storage::Storage for Storage {
    #[trace]
    async fn save_block(
        &mut self,
        block: &Block,
        keys: &BlockKeys<'_>,
        ends: &Ends,
        dust_registration_events: &[DustRegistrationEvent],
        ledger_state_key: &SerializedLedgerStateKey,
        system_parameters_change: Option<&SystemParametersChange>,
        contract_state_translations: &[(u64, ContractStateTranslation)],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        save_block(
            block,
            keys,
            ends,
            dust_registration_events,
            ledger_state_key,
            contract_state_translations,
            &mut tx,
        )
        .await?;

        if let Some(change) = system_parameters_change {
            save_system_parameters_change(change, &mut tx).await?;
        }

        tx.commit().await?;

        Ok(())
    }

    #[trace]
    async fn get_ends(&self) -> Result<Ends, sqlx::Error> {
        let query = indoc! {"
            SELECT transaction_end, contract_action_end, block_event_end, ledger_event_end
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        let ends = sqlx::query_as::<_, (i64, i64, i64, i64)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(
                |(transaction, contract_action, block_event, ledger_event)| Ends {
                    transaction: transaction as u64,
                    contract_action: contract_action as u64,
                    block_event: block_event as u64,
                    ledger_event: ledger_event as u64,
                },
            )
            .unwrap_or_default();

        Ok(ends)
    }

    #[trace]
    async fn get_highest_block(
        &self,
    ) -> Result<Option<(BlockRef, ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error> {
        let query = indoc! {"
            SELECT hash, height, protocol_version, ledger_state_key
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        sqlx::query_as::<_, (ByteVec, i64, i64, SerializedLedgerStateKey)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(hash, height, protocol_version, key)| {
                let hash = BlockHash::try_from(hash.as_ref())
                    .map_err(|error| sqlx::Error::Decode(error.into()))?;

                let block_ref = BlockRef {
                    hash,
                    height: height as u64,
                };

                let protocol_version = ProtocolVersion::try_from(protocol_version)
                    .map_err(|error| sqlx::Error::Decode(error.into()))?;

                Ok((block_ref, protocol_version, key))
            })
            .transpose()
    }

    #[trace]
    async fn get_highest_block_timestamp(&self) -> Result<Option<u64>, sqlx::Error> {
        let query = indoc! {"
            SELECT timestamp
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        let timestamp = sqlx::query_as::<_, (i64,)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(timestamp,)| timestamp as u64);

        Ok(timestamp)
    }

    #[trace]
    async fn get_newest_ledger_state_keys(
        &self,
        limit: NonZeroUsize,
    ) -> Result<Vec<(ProtocolVersion, SerializedLedgerStateKey)>, sqlx::Error> {
        let query = indoc! {"
            SELECT protocol_version, ledger_state_key
            FROM blocks
            ORDER BY height DESC
            LIMIT $1
        "};

        let mut keys = sqlx::query_as::<_, (i64, SerializedLedgerStateKey)>(query)
            .bind(limit.get() as i64)
            .fetch_all(&*self.pool)
            .await?
            .into_iter()
            .map(|(protocol_version, key)| {
                let protocol_version = ProtocolVersion::try_from(protocol_version)
                    .map_err(|error| sqlx::Error::Decode(error.into()))?;
                Ok((protocol_version, key))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
        keys.reverse();

        Ok(keys)
    }

    #[trace]
    async fn get_transaction_count(&self) -> Result<u64, sqlx::Error> {
        let query = indoc! {"
            SELECT count(*)
            FROM transactions
        "};

        let (count,) = sqlx::query_as::<_, (i64,)>(query)
            .fetch_one(&*self.pool)
            .await?;

        Ok(count as u64)
    }

    #[trace]
    async fn get_contract_action_count(&self) -> Result<(u64, u64, u64), sqlx::Error> {
        let query = indoc! {"
            SELECT count(*)
            FROM contract_actions
            WHERE variant = $1
        "};

        let (deploy_count,) = sqlx::query_as::<_, (i64,)>(query)
            .bind(ContractActionVariant::Deploy)
            .fetch_one(&*self.pool)
            .await?;
        let (call_count,) = sqlx::query_as::<_, (i64,)>(query)
            .bind(ContractActionVariant::Call)
            .fetch_one(&*self.pool)
            .await?;
        let (update_count,) = sqlx::query_as::<_, (i64,)>(query)
            .bind(ContractActionVariant::Update)
            .fetch_one(&*self.pool)
            .await?;

        Ok((deploy_count as u64, call_count as u64, update_count as u64))
    }

    #[trace]
    async fn get_latest_contract_actions(
        &self,
    ) -> Result<Vec<(u64, LatestContractAction)>, sqlx::Error> {
        let query = indoc! {"
            SELECT id, address, state_key
            FROM contract_actions
            WHERE id IN (SELECT max(id) FROM contract_actions GROUP BY address)
        "};

        let actions = sqlx::query_as::<
            _,
            (
                i64,
                SerializedContractAddress,
                Option<SerializedContractStateKey>,
            ),
        >(query)
        .fetch_all(&*self.pool)
        .await?
        .into_iter()
        .map(|(id, address, state_key)| (id as u64, LatestContractAction { address, state_key }))
        .collect();

        Ok(actions)
    }

    #[trace]
    async fn contract_actions_without_state_keys_exist(&self) -> Result<bool, sqlx::Error> {
        let query = indoc! {"
            SELECT 1
            FROM contract_actions
            WHERE state_key IS NULL AND zswap_state_key IS NULL
            LIMIT 1
        "};

        sqlx::query(query)
            .fetch_optional(&*self.pool)
            .await
            .map(|row| row.is_some())
    }

    #[trace]
    async fn get_latest_d_parameter(&self) -> Result<Option<DParameter>, sqlx::Error> {
        let query = indoc! {"
            SELECT num_permissioned_candidates, num_registered_candidates
            FROM system_parameters_d
            ORDER BY block_height DESC
            LIMIT 1
        "};

        let result = sqlx::query_as::<_, (i32, i32)>(query)
            .fetch_optional(&*self.pool)
            .await?;

        Ok(result.map(|(num_perm, num_reg)| DParameter {
            num_permissioned_candidates: num_perm as u16,
            num_registered_candidates: num_reg as u16,
        }))
    }

    #[trace]
    async fn get_latest_terms_and_conditions(
        &self,
    ) -> Result<Option<TermsAndConditions>, sqlx::Error> {
        let query = indoc! {"
            SELECT hash, url
            FROM system_parameters_terms_and_conditions
            ORDER BY block_height DESC
            LIMIT 1
        "};

        sqlx::query_as::<_, (ByteVec, String)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(hash_bytes, url)| {
                let hash = TermsAndConditionsHash::try_from(hash_bytes)
                    .map_err(|error| sqlx::Error::Decode(error.into()))?;
                Ok(TermsAndConditions { hash, url })
            })
            .transpose()
    }

    async fn get_contract_state_keys(
        &self,
    ) -> Result<
        (
            Vec<SerializedContractStateKey>,
            Vec<SerializedZswapStateKey>,
        ),
        sqlx::Error,
    > {
        let state_keys = indoc! {"
            SELECT state_key FROM contract_actions WHERE state_key IS NOT NULL
            UNION
            SELECT state_key FROM contract_action_translations
        "};
        let zswap_state_keys = indoc! {"
            SELECT DISTINCT zswap_state_key
            FROM contract_actions
            WHERE zswap_state_key IS NOT NULL
        "};
        let (state_keys, zswap_state_keys) = tokio::try_join!(
            sqlx::query_as::<_, (Vec<u8>,)>(state_keys).fetch_all(&*self.pool),
            sqlx::query_as::<_, (Vec<u8>,)>(zswap_state_keys).fetch_all(&*self.pool),
        )?;

        Ok((
            state_keys.into_iter().map(|(key,)| key.into()).collect(),
            zswap_state_keys
                .into_iter()
                .map(|(key,)| key.into())
                .collect(),
        ))
    }
}

/// The journal of startup tasks, in the indexer database.
impl Journal for Storage {
    async fn latest(&self, id: &str) -> Result<Option<Entry<Value>>, BoxError> {
        self.pool.latest(id).await
    }

    async fn append(
        &self,
        id: &str,
        version: u32,
        state: Value,
        started_at: SystemTime,
        ended_at: SystemTime,
    ) -> Result<(), BoxError> {
        self.pool
            .append(id, version, state, started_at, ended_at)
            .await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
enum ContractActionVariant {
    Deploy,
    Call,
    Update,
}

impl From<&ContractAttributes> for ContractActionVariant {
    fn from(attributes: &ContractAttributes) -> Self {
        match attributes {
            ContractAttributes::Deploy => Self::Deploy,
            ContractAttributes::Call { .. } => Self::Call,
            ContractAttributes::Update => Self::Update,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum LedgerEventVariant {
    ZswapInput,
    ZswapOutput,
    ParamChange,
    DustInitialUtxo,
    DustGenerationDtimeUpdate,
    DustSpendProcessed,
    // Contract event variants (per MIP-107 / CoIP-442 LogEventType enum).
    ShieldedSpend,
    ShieldedReceive,
    ShieldedMint,
    ShieldedBurn,
    UnshieldedSpend,
    UnshieldedReceive,
    UnshieldedMint,
    UnshieldedBurn,
    Paused,
    Unpaused,
    Misc,
}

impl From<&LedgerEventAttributes> for LedgerEventVariant {
    fn from(attributes: &LedgerEventAttributes) -> Self {
        match attributes {
            LedgerEventAttributes::ZswapInput { .. } => Self::ZswapInput,
            LedgerEventAttributes::ZswapOutput => Self::ZswapOutput,
            LedgerEventAttributes::ParamChange => Self::ParamChange,
            LedgerEventAttributes::DustInitialUtxo { .. } => Self::DustInitialUtxo,
            LedgerEventAttributes::DustGenerationDtimeUpdate { .. } => {
                Self::DustGenerationDtimeUpdate
            }
            LedgerEventAttributes::DustSpendProcessed { .. } => Self::DustSpendProcessed,
            LedgerEventAttributes::ContractShieldedSpend { .. } => Self::ShieldedSpend,
            LedgerEventAttributes::ContractShieldedReceive { .. } => Self::ShieldedReceive,
            LedgerEventAttributes::ContractShieldedMint { .. } => Self::ShieldedMint,
            LedgerEventAttributes::ContractShieldedBurn { .. } => Self::ShieldedBurn,
            LedgerEventAttributes::ContractUnshieldedSpend { .. } => Self::UnshieldedSpend,
            LedgerEventAttributes::ContractUnshieldedReceive { .. } => Self::UnshieldedReceive,
            LedgerEventAttributes::ContractUnshieldedMint { .. } => Self::UnshieldedMint,
            LedgerEventAttributes::ContractUnshieldedBurn { .. } => Self::UnshieldedBurn,
            LedgerEventAttributes::ContractPaused { .. } => Self::Paused,
            LedgerEventAttributes::ContractUnpaused { .. } => Self::Unpaused,
            LedgerEventAttributes::ContractMisc { .. } => Self::Misc,
        }
    }
}

/// SQLite's limit on the values bound in one statement.
const MAX_BINDS: usize = 32_766;

/// The most rows of `binds_per_row` values each that one statement can bind.
const fn max_rows(binds_per_row: usize) -> usize {
    MAX_BINDS / binds_per_row
}

/// Save the block and everything in it, with the keys computed beforehand: one statement per
/// table, chunked to the bind limit, and nothing read back. Only updates of earlier rows go per
/// row.
#[trace]
async fn save_block(
    block: &Block,
    keys: &BlockKeys<'_>,
    ends: &Ends,
    dust_registration_events: &[DustRegistrationEvent],
    ledger_state_key: &SerializedLedgerStateKey,
    contract_state_translations: &[(u64, ContractStateTranslation)],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let block_id = keys.block as i64;

    let query = indoc! {"
        INSERT INTO blocks (
            id,
            hash,
            height,
            protocol_version,
            parent_hash,
            author,
            timestamp,
            zswap_merkle_tree_root,
            ledger_parameters,
            ledger_state_key,
            zswap_end_index,
            dust_commitment_end_index,
            dust_generation_end_index,
            dust_commitment_merkle_tree_root,
            dust_generation_merkle_tree_root,
            transaction_end,
            contract_action_end,
            block_event_end,
            ledger_event_end
        )
    "};

    QueryBuilder::new(query)
        .push_values([()], |mut q, _| {
            let Block {
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root,
                ..
            } = block;

            q.push_bind(block_id)
                .push_bind(hash.as_ref())
                .push_bind(*height as i64)
                .push_bind(protocol_version.into_i64())
                .push_bind(parent_hash.as_ref())
                .push_bind(author.as_ref().map(|a| a.as_ref()))
                .push_bind(*timestamp as i64)
                .push_bind(zswap_merkle_tree_root.as_ref())
                .push_bind(ledger_parameters.as_ref())
                .push_bind(ledger_state_key)
                .push_bind(*zswap_end_index as i64)
                .push_bind(*dust_commitment_end_index as i64)
                .push_bind(*dust_generation_end_index as i64)
                .push_bind(dust_commitment_merkle_tree_root.as_ref())
                .push_bind(dust_generation_merkle_tree_root.as_ref())
                .push_bind(ends.transaction as i64)
                .push_bind(ends.contract_action as i64)
                .push_bind(ends.block_event as i64)
                .push_bind(ends.ledger_event as i64);
        })
        .build()
        .execute(&mut **tx)
        .await?;

    save_contract_state_translations(
        contract_state_translations,
        block_id,
        CONTRACT_STATE_TRANSLATION_CHUNK,
        tx,
    )
    .await?;

    save_transactions(&keys.transactions, block_id, tx).await?;

    save_dust_registration_events(dust_registration_events, block_id, block.timestamp, tx).await?;

    save_bridge_events(&keys.bridge_events, &keys.transactions, block_id, tx).await?;

    Ok(())
}

/// The block's regular transactions with their keys.
fn regular_transactions<'a>(
    transactions: &'a [TransactionKeys<'a>],
) -> impl Iterator<Item = (&'a TransactionKeys<'a>, &'a RegularTransaction)> {
    transactions
        .iter()
        .filter_map(|keys| match keys.transaction {
            Transaction::Regular(transaction) => Some((keys, transaction.as_ref())),
            Transaction::System(_) => None,
        })
}

/// A transaction's stored ledger events, as decoded, regular or system.
fn ledger_events_of(transaction: &Transaction) -> &[LedgerEvent] {
    match transaction {
        Transaction::Regular(transaction) => &transaction.ledger_events,
        Transaction::System(transaction) => &transaction.ledger_events,
    }
}

/// Save the block's transactions and everything they carry, table by table.
#[trace(properties = { "block_id": "{block_id}" })]
async fn save_transactions(
    transactions: &[TransactionKeys<'_>],
    block_id: i64,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if transactions.is_empty() {
        return Ok(());
    }

    let query = indoc! {"
        INSERT INTO transactions (
            id,
            block_id,
            transaction_index,
            variant,
            hash,
            protocol_version,
            raw
        )
    "};
    insert_chunked(
        query,
        transactions,
        max_rows(7),
        |mut q, keys| {
            let hash = match keys.transaction {
                Transaction::Regular(transaction) => &transaction.hash,
                Transaction::System(transaction) => &transaction.hash,
            };
            q.push_bind(keys.key as i64)
                .push_bind(block_id)
                .push_bind(keys.index as i64)
                .push_bind(keys.transaction.variant())
                .push_bind(hash.as_ref())
                .push_bind(keys.transaction.protocol_version().into_i64())
                .push_bind(keys.transaction.raw());
        },
        tx,
    )
    .await?;

    let regular = regular_transactions(transactions).collect::<Vec<_>>();

    let query = indoc! {"
        INSERT INTO regular_transactions (
            id,
            transaction_result,
            zswap_merkle_tree_root,
            zswap_start_index,
            zswap_end_index,
            dust_commitment_start_index,
            dust_commitment_end_index,
            dust_generation_start_index,
            dust_generation_end_index,
            paid_fees,
            estimated_fees
        )
    "};
    insert_chunked(
        query,
        &regular,
        max_rows(11),
        |mut q, (keys, transaction)| {
            q.push_bind(keys.key as i64)
                .push_bind(Json(&transaction.transaction_result))
                .push_bind(&transaction.zswap_merkle_tree_root)
                .push_bind(transaction.zswap_start_index as i64)
                .push_bind(transaction.zswap_end_index as i64)
                .push_bind(transaction.dust_commitment_start_index as i64)
                .push_bind(transaction.dust_commitment_end_index as i64)
                .push_bind(transaction.dust_generation_start_index as i64)
                .push_bind(transaction.dust_generation_end_index as i64)
                .push_bind(U128BeBytes::from(transaction.paid_fees))
                .push_bind(U128BeBytes::from(transaction.estimated_fees));
        },
        tx,
    )
    .await?;

    let identifiers = regular
        .iter()
        .flat_map(|(keys, transaction)| {
            transaction
                .identifiers
                .iter()
                .map(|identifier| (keys.key as i64, identifier))
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO transaction_identifiers (
            transaction_id,
            identifier
        )
    "};
    insert_chunked(
        query,
        &identifiers,
        max_rows(2),
        |mut q, (transaction_id, identifier)| {
            q.push_bind(*transaction_id).push_bind(*identifier);
        },
        tx,
    )
    .await?;

    save_contract_actions(transactions, tx).await?;

    save_unshielded_utxos(transactions, tx).await?;

    save_ledger_events(transactions, tx).await?;

    save_dust_generation_info(transactions, tx).await?;

    save_nullifiers(&regular, block_id, tx).await?;

    let claims = regular
        .iter()
        .filter_map(|(keys, transaction)| {
            transaction
                .bridge_claim
                .as_ref()
                .map(|claim| (keys.key as i64, claim))
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO bridge_claims (
            transaction_id,
            recipient,
            amount
        )
    "};
    insert_chunked(
        query,
        &claims,
        max_rows(3),
        |mut q, (transaction_id, claim)| {
            q.push_bind(*transaction_id)
                .push_bind(claim.recipient.as_ref())
                .push_bind(U128BeBytes::from(claim.amount));
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the contract actions of the block's regular transactions and their balances.
#[trace]
async fn save_contract_actions(
    transactions: &[TransactionKeys<'_>],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let contract_actions = transactions
        .iter()
        .flat_map(|keys| {
            keys.contract_actions
                .iter()
                .map(|(key, action)| (keys.key as i64, *key as i64, *action))
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO contract_actions (
            id,
            transaction_id,
            variant,
            address,
            state_key,
            zswap_state_key,
            attributes
        )
    "};
    insert_chunked(
        query,
        &contract_actions,
        max_rows(7),
        |mut q, (transaction_id, id, action)| {
            q.push_bind(*id)
                .push_bind(*transaction_id)
                .push_bind(ContractActionVariant::from(&action.attributes))
                .push_bind(&action.address)
                .push_bind(action.state_key.as_ref())
                .push_bind(action.zswap_state_key.as_ref())
                .push_bind(Json(&action.attributes));
        },
        tx,
    )
    .await?;

    let balances = contract_actions
        .iter()
        .flat_map(|(_, id, action)| {
            action
                .extracted_balances
                .iter()
                .map(move |balance| (*id, balance))
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO contract_balances (
            contract_action_id,
            token_type,
            amount
        )
    "};
    insert_chunked(
        query,
        &balances,
        max_rows(3),
        |mut q, (contract_action_id, balance)| {
            q.push_bind(*contract_action_id)
                .push_bind(balance.token_type.as_ref())
                .push_bind(U128BeBytes::from(balance.amount));
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the unshielded UTXOs the block's transactions create, then mark the ones its regular
/// transactions spend: a UTXO may be created and spent in the same block.
#[trace]
async fn save_unshielded_utxos(
    transactions: &[TransactionKeys<'_>],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let created = transactions
        .iter()
        .flat_map(|keys| {
            let utxos = match keys.transaction {
                Transaction::Regular(transaction) => &transaction.created_unshielded_utxos,
                Transaction::System(transaction) => &transaction.created_unshielded_utxos,
            };
            utxos.iter().map(|utxo| (keys.key as i64, utxo))
        })
        .collect::<Vec<_>>();

    if !created.is_empty() {
        debug!(utxos:? = created; "saving created unshielded UTXOs");
    }

    let query = indoc! {"
        INSERT INTO unshielded_utxos (
            creating_transaction_id,
            owner,
            token_type,
            value,
            intent_hash,
            output_index,
            ctime,
            initial_nonce,
            registered_for_dust_generation
        )
    "};
    insert_chunked(
        query,
        &created,
        max_rows(9),
        |mut q, (transaction_id, utxo)| {
            let UnshieldedUtxo {
                owner,
                token_type,
                value,
                intent_hash,
                output_index,
                ctime,
                initial_nonce,
                registered_for_dust_generation,
            } = utxo;

            q.push_bind(*transaction_id)
                .push_bind(owner.as_ref())
                .push_bind(token_type.as_ref())
                .push_bind(U128BeBytes::from(value))
                .push_bind(intent_hash.as_ref())
                .push_bind(*output_index as i64)
                .push_bind(ctime.map(|n| n as i64))
                .push_bind(initial_nonce.as_ref())
                .push_bind(registered_for_dust_generation);
        },
        tx,
    )
    .await?;

    let spent = regular_transactions(transactions)
        .flat_map(|(keys, transaction)| {
            transaction
                .spent_unshielded_utxos
                .iter()
                .map(|utxo| (keys.key as i64, utxo))
        })
        .collect::<Vec<_>>();
    save_spent_unshielded_utxos(&spent, tx).await?;

    Ok(())
}

/// Save the ledger events of the block's transactions, correlating contract events with the
/// emitting `ContractCall` via `correlate_contract_action_ids` (ticket #1162), and the indexed
/// fields of the contract events.
#[trace]
async fn save_ledger_events(
    transactions: &[TransactionKeys<'_>],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let ledger_events = transactions
        .iter()
        .flat_map(|keys| {
            let contract_actions = match keys.transaction {
                Transaction::Regular(transaction) => transaction.contract_actions.as_slice(),
                Transaction::System(_) => &[],
            };
            let contract_action_ids = keys
                .contract_actions
                .iter()
                .map(|(key, _)| *key as i64)
                .collect::<Vec<_>>();
            let correlated = correlate_contract_action_ids(
                ledger_events_of(keys.transaction),
                contract_actions,
                &contract_action_ids,
            );

            keys.ledger_events
                .iter()
                .zip(correlated)
                .map(move |((key, event), correlated)| {
                    let contract_action_id =
                        correlated.or_else(|| event.contract_action_id.map(|id| id as i64));
                    (keys.key as i64, *key as i64, *event, contract_action_id)
                })
        })
        .collect::<Vec<_>>();

    let query = indoc! {"
        INSERT INTO ledger_events (
            id,
            transaction_id,
            event_index,
            variant,
            grouping,
            raw,
            attributes,
            contract_address,
            contract_action_id
        )
    "};
    insert_chunked(
        query,
        &ledger_events,
        max_rows(9),
        |mut q, (transaction_id, id, event, contract_action_id)| {
            q.push_bind(*id)
                .push_bind(*transaction_id)
                .push_bind(event.index as i64)
                .push_bind(LedgerEventVariant::from(&event.attributes))
                .push_bind(event.grouping)
                .push_bind(event.raw.as_ref())
                .push_bind(Json(&event.attributes))
                .push_bind(
                    event
                        .contract_address
                        .as_ref()
                        .map(|address| address.as_ref()),
                )
                .push_bind(*contract_action_id);
        },
        tx,
    )
    .await?;

    let indexed_fields = ledger_events
        .iter()
        .filter(|(_, _, event, _)| matches!(event.grouping, LedgerEventGrouping::Contract))
        .flat_map(|(_, id, event, _)| {
            event
                .indexable_contract_fields()
                .into_iter()
                .map(|(name, value)| (*id, name, value))
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO contract_event_indexed_fields (
            ledger_event_id,
            field_name,
            field_value
        )
    "};
    insert_chunked(
        query,
        &indexed_fields,
        max_rows(3),
        |mut q, (ledger_event_id, name, value)| {
            q.push_bind(*ledger_event_id)
                .push_bind(*name)
                .push_bind(value.as_ref());
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the DUST and zswap nullifiers the block's regular transactions reveal.
#[trace(properties = { "block_id": "{block_id}" })]
async fn save_nullifiers(
    regular: &[(&TransactionKeys<'_>, &RegularTransaction)],
    block_id: i64,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let ledger_events = || {
        regular.iter().flat_map(|(keys, transaction)| {
            transaction
                .ledger_events
                .iter()
                .map(|event| (keys.key as i64, event))
        })
    };

    let dust_nullifiers = ledger_events()
        .filter_map(|(transaction_id, event)| match &event.attributes {
            LedgerEventAttributes::DustSpendProcessed {
                nullifier,
                commitment,
            } => Some((transaction_id, nullifier, commitment)),

            _ => None,
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO dust_nullifiers (
            nullifier,
            commitment,
            transaction_id,
            block_id
        )
    "};
    insert_chunked(
        query,
        &dust_nullifiers,
        max_rows(4),
        |mut q, (transaction_id, nullifier, commitment)| {
            q.push_bind(nullifier.as_ref())
                .push_bind(commitment.as_ref())
                .push_bind(*transaction_id)
                .push_bind(block_id);
        },
        tx,
    )
    .await?;

    let zswap_nullifiers = ledger_events()
        .filter_map(|(transaction_id, event)| match &event.attributes {
            LedgerEventAttributes::ZswapInput { nullifier } => Some((transaction_id, nullifier)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO zswap_nullifiers (
            transaction_id,
            block_id,
            nullifier
        )
    "};
    insert_chunked(
        query,
        &zswap_nullifiers,
        max_rows(3),
        |mut q, (transaction_id, nullifier)| {
            q.push_bind(*transaction_id)
                .push_bind(block_id)
                .push_bind(nullifier.as_ref());
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Insert `rows` with the `INSERT INTO <table> (<columns>)` head `query`, at most
/// `rows_per_statement` rows per statement, binding each row's values with `push_row`, and return
/// the number of rows affected.
async fn insert_chunked<'a, T>(
    query: &'static str,
    rows: &'a [T],
    rows_per_statement: usize,
    mut push_row: impl FnMut(Separated<'_, 'a, Sqlite, &'static str>, &'a T) + Send,
    tx: &mut SqlxTransaction,
) -> Result<u64, sqlx::Error>
where
    T: Sync,
{
    let mut affected = 0;
    for chunk in rows.chunks(rows_per_statement.max(1)) {
        affected += QueryBuilder::new(query)
            .push_values(chunk, &mut push_row)
            .build()
            .execute(&mut **tx)
            .await?
            .rows_affected();
    }

    Ok(affected)
}

/// Rows per contract state translation insert: three binds each, within SQLite's bind limit
/// (32,766).
const CONTRACT_STATE_TRANSLATION_CHUNK: usize = 1_000;

/// Save the given contract state translations against the block `block_id`, `chunk_size` rows per
/// statement. Fewer rows affected than given is an error.
#[trace(properties = { "block_id": "{block_id}" })]
async fn save_contract_state_translations(
    contract_state_translations: &[(u64, ContractStateTranslation)],
    block_id: i64,
    chunk_size: usize,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if contract_state_translations.is_empty() {
        return Ok(());
    }

    let query = indoc! {"
        INSERT INTO contract_action_translations (
            contract_action_id,
            block_id,
            state_key
        )
    "};

    let inserted = insert_chunked(
        query,
        contract_state_translations,
        chunk_size,
        |mut q, (contract_action_id, translation)| {
            q.push_bind(*contract_action_id as i64)
                .push_bind(block_id)
                .push_bind(&translation.0);
        },
        tx,
    )
    .await?;

    if inserted as usize != contract_state_translations.len() {
        return Err(sqlx::Error::Protocol(format!(
            "inserted {inserted} of {} contract state translations for block {block_id}",
            contract_state_translations.len()
        )));
    }

    Ok(())
}

/// The head of the statement marking UTXOs spent, followed by `VALUES` rows of the spending
/// transaction's key, the intent hash and the output index, and [SPENT_UNSHIELDED_UTXOS_TAIL].
const SPENT_UNSHIELDED_UTXOS_HEAD: &str = indoc! {"
    UPDATE unshielded_utxos
    SET spending_transaction_id = spent.column1
    FROM (
"};

/// Matches each spent row on `(intent_hash, output_index)`. The unary `+` keeps
/// `spending_transaction_id` out of index selection: otherwise SQLite drives the update from
/// `unshielded_spending_idx` and visits every unspent row, over a second per block on a large
/// table, rather than seeking the `UNIQUE (intent_hash, output_index)` index once per row.
const SPENT_UNSHIELDED_UTXOS_TAIL: &str = indoc! {"
    ) AS spent
    WHERE unshielded_utxos.intent_hash = spent.column2
    AND unshielded_utxos.output_index = spent.column3
    AND +unshielded_utxos.spending_transaction_id IS NULL
"};

/// Mark the given UTXOs spent by the transactions with the given keys, in one statement per chunk.
/// Fewer rows updated than given is an error: a UTXO spent that is unknown or already spent.
#[trace]
async fn save_spent_unshielded_utxos(
    spent: &[(i64, &UnshieldedUtxo)],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if spent.is_empty() {
        return Ok(());
    }

    debug!(utxos:? = spent; "saving spent unshielded UTXOs");

    let mut rows_affected = 0;
    for chunk in spent.chunks(max_rows(3)) {
        let mut query = QueryBuilder::new(SPENT_UNSHIELDED_UTXOS_HEAD);
        query.push_values(chunk, |mut q, (transaction_id, utxo)| {
            q.push_bind(*transaction_id)
                .push_bind(utxo.intent_hash.as_ref())
                .push_bind(utxo.output_index as i64);
        });
        query.push(SPENT_UNSHIELDED_UTXOS_TAIL);
        rows_affected += query.build().execute(&mut **tx).await?.rows_affected();
    }

    if rows_affected != spent.len() as u64 {
        return Err(sqlx::Error::Protocol(format!(
            "expected {} spent UTXOs but updated {rows_affected}: {spent:?}",
            spent.len()
        )));
    }

    Ok(())
}

/// Pair each ledger event with the id of the emitting `ContractCall` by
/// matching `(contract_address, raw_entry_point)` against the contract actions of
/// the same transaction (ticket #1162). Only an unambiguous match is
/// attributed: if several calls in the same transaction share address and
/// entry point, the events stay unattributed (`NULL`) rather than risking
/// wrong attribution; they remain reachable via the top-level `contractEvents`
/// query. Zswap and dust events map to `None`.
fn correlate_contract_action_ids(
    ledger_events: &[LedgerEvent],
    contract_actions: &[ContractAction],
    contract_action_ids: &[i64],
) -> Vec<Option<i64>> {
    ledger_events
        .iter()
        .map(|ledger_event| {
            let contract_address = ledger_event.contract_address.as_ref()?;
            let entry_point = ledger_event.attributes.contract_entry_point()?;

            let mut matches =
                contract_actions
                    .iter()
                    .zip(contract_action_ids)
                    .filter(|(action, _)| {
                        matches!(&action.attributes, ContractAttributes::Call { .. })
                            && action.raw_entry_point.as_ref() == Some(entry_point)
                            && action.address == *contract_address
                    });

            let (_, &contract_action_id) = matches.next()?;
            matches.next().is_none().then_some(contract_action_id)
        })
        .collect()
}

/// Save the DUST generations the block's transactions start, in one statement per chunk, then
/// apply their dtime updates per row and in chain order: an update can only follow the start of
/// the generation it updates, in an earlier block or earlier in this one, and the same generation
/// can be updated twice, the later update winning.
///
/// Each row is stamped with its transaction's `dust_epoch`: the incarnation of the DUST generation
/// tree its events belong to, taken from the ledger version the transaction was applied against
/// (see `LedgerVersion::dust_epoch`). A hard fork that wipes dust starts the tree over, and rows
/// from the previous epoch stay behind un-retired -- the wipe happens inside the state translation,
/// so no `DustGenerationDtimeUpdate` ever fires for them. Stamping the epoch is what lets readers
/// ignore them instead of double-counting balances and serving indices into a tree that no longer
/// exists.
#[trace]
async fn save_dust_generation_info(
    transactions: &[TransactionKeys<'_>],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let events = transactions
        .iter()
        .flat_map(|keys| {
            let dust_epoch = keys
                .transaction
                .protocol_version()
                .ledger_version()
                .dust_epoch();
            ledger_events_of(keys.transaction)
                .iter()
                .filter(|event| {
                    matches!(
                        event.attributes,
                        LedgerEventAttributes::DustInitialUtxo { .. }
                            | LedgerEventAttributes::DustGenerationDtimeUpdate { .. }
                    )
                })
                .map(move |event| (keys.key as i64, dust_epoch, event))
        })
        .collect::<Vec<_>>();

    let generations = events
        .iter()
        .filter_map(
            |(transaction_id, dust_epoch, event)| match &event.attributes {
                LedgerEventAttributes::DustInitialUtxo {
                    output,
                    generation_info,
                    generation_index,
                } => Some((
                    *transaction_id,
                    *dust_epoch,
                    output,
                    generation_info,
                    *generation_index,
                )),
                _ => None,
            },
        )
        .collect::<Vec<_>>();
    let query = indoc! {"
        INSERT INTO dust_generation_info (
            night_utxo_hash,
            value,
            owner,
            nonce,
            ctime,
            merkle_index,
            generation_index,
            backing_night,
            initial_value,
            dtime,
            transaction_id,
            dust_epoch
        )
    "};
    insert_chunked(
        query,
        &generations,
        max_rows(12),
        |mut q, (transaction_id, dust_epoch, output, generation_info, generation_index)| {
            let dtime = (generation_info.dtime != u64::MAX).then_some(generation_info.dtime as i64);
            q.push_bind(generation_info.night_utxo_hash.as_ref())
                .push_bind(U128BeBytes::from(&generation_info.value))
                .push_bind(generation_info.owner.as_ref())
                .push_bind(generation_info.nonce.as_ref())
                .push_bind(generation_info.ctime as i64)
                .push_bind(output.mt_index as i64)
                .push_bind(*generation_index as i64)
                .push_bind(output.backing_night.as_ref())
                .push_bind(U128BeBytes::from(&output.initial_value))
                .push_bind(dtime)
                .push_bind(*transaction_id)
                .push_bind(*dust_epoch);
        },
        tx,
    )
    .await?;

    for (_, dust_epoch, event) in &events {
        if let LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info, ..
        } = &event.attributes
        {
            let query = indoc! {"
                UPDATE dust_generation_info
                SET dtime = $1
                WHERE night_utxo_hash = $2
                AND dust_epoch = $3
            "};

            sqlx::query(query)
                .bind(generation_info.dtime as i64)
                .bind(generation_info.night_utxo_hash.as_ref())
                .bind(dust_epoch)
                .execute(&mut **tx)
                .await?;
        }
    }

    Ok(())
}

#[trace]
async fn save_dust_registration_events(
    events: &[DustRegistrationEvent],
    block_id: i64,
    block_timestamp: u64,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    for event in events {
        match event {
            DustRegistrationEvent::Registration {
                cardano_stake_key,
                dust_address,
            } => {
                let query = indoc! {"
                    INSERT INTO cnight_registrations (
                        cardano_stake_key,
                        dust_address,
                        valid,
                        registered_at,
                        block_id
                    )
                    VALUES ($1, $2, $3, $4, $5)
                    ON CONFLICT (cardano_stake_key, dust_address)
                    DO UPDATE SET
                        valid = EXCLUDED.valid,
                        registered_at = EXCLUDED.registered_at,
                        removed_at = NULL,
                        block_id = EXCLUDED.block_id
                "};

                sqlx::query(query)
                    .bind(cardano_stake_key.as_ref())
                    .bind(dust_address.as_ref())
                    .bind(true)
                    .bind(block_timestamp as i64)
                    .bind(block_id)
                    .execute(&mut **tx)
                    .await?;
            }

            DustRegistrationEvent::Deregistration {
                cardano_stake_key,
                dust_address,
            } => {
                let query = indoc! {"
                    UPDATE cnight_registrations
                    SET valid = $1,
                        removed_at = $2,
                        block_id = $3
                    WHERE cardano_stake_key = $4
                    AND dust_address = $5
                "};

                sqlx::query(query)
                    .bind(false)
                    .bind(block_timestamp as i64)
                    .bind(block_id)
                    .bind(cardano_stake_key.as_ref())
                    .bind(dust_address.as_ref())
                    .execute(&mut **tx)
                    .await?;
            }

            DustRegistrationEvent::MappingAdded {
                cardano_stake_key,
                dust_address,
                utxo_id,
                utxo_index,
            } => {
                let query = indoc! {"
                    UPDATE cnight_registrations
                    SET utxo_tx_hash = $1,
                        utxo_output_index = $2
                    WHERE cardano_stake_key = $3
                    AND dust_address = $4
                "};

                sqlx::query(query)
                    .bind(utxo_id.as_ref())
                    .bind(*utxo_index as i64)
                    .bind(cardano_stake_key.as_ref())
                    .bind(dust_address.as_ref())
                    .execute(&mut **tx)
                    .await?;
            }

            DustRegistrationEvent::MappingRemoved {
                cardano_stake_key,
                dust_address,
                ..
            } => {
                let query = indoc! {"
                    UPDATE cnight_registrations
                    SET utxo_tx_hash = NULL,
                        utxo_output_index = NULL
                    WHERE cardano_stake_key = $1
                    AND dust_address = $2
                "};

                sqlx::query(query)
                    .bind(cardano_stake_key.as_ref())
                    .bind(dust_address.as_ref())
                    .execute(&mut **tx)
                    .await?;
            }
        }
    }

    Ok(())
}

#[trace(properties = { "change": "{change:?}" })]
async fn save_system_parameters_change(
    change: &SystemParametersChange,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if let Some(ref d_parameter) = change.d_parameter {
        let query = indoc! {"
            INSERT INTO system_parameters_d (
                block_height,
                block_hash,
                timestamp,
                num_permissioned_candidates,
                num_registered_candidates
            )
            VALUES ($1, $2, $3, $4, $5)
        "};

        sqlx::query(query)
            .bind(change.block_height as i64)
            .bind(change.block_hash.as_ref())
            .bind(change.timestamp as i64)
            .bind(d_parameter.num_permissioned_candidates as i32)
            .bind(d_parameter.num_registered_candidates as i32)
            .execute(&mut **tx)
            .await?;
    }

    if let Some(ref terms_and_conditions) = change.terms_and_conditions {
        let query = indoc! {"
            INSERT INTO system_parameters_terms_and_conditions (
                block_height,
                block_hash,
                timestamp,
                hash,
                url
            )
            VALUES ($1, $2, $3, $4, $5)
        "};

        sqlx::query(query)
            .bind(change.block_height as i64)
            .bind(change.block_hash.as_ref())
            .bind(change.timestamp as i64)
            .bind(terms_and_conditions.hash.as_ref())
            .bind(&terms_and_conditions.url)
            .execute(&mut **tx)
            .await?;
    }

    Ok(())
}

/// Save the block's bridge events, each linked to the system transaction its handler produced:
/// the one in this block whose hash is the event's `midnight_tx_hash`.
#[trace(properties = { "block_id": "{block_id}" })]
async fn save_bridge_events(
    events: &[(u64, &(EventIndex, BridgeEvent))],
    transactions: &[TransactionKeys<'_>],
    block_id: i64,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if events.is_empty() {
        return Ok(());
    }

    // In reverse, so that the first of transactions sharing a hash wins.
    let transaction_ids = transactions
        .iter()
        .rev()
        .map(|keys| (keys.transaction.hash(), keys.key as i64))
        .collect::<HashMap<_, _>>();
    let query = indoc! {"
        INSERT INTO protocol_bridge_events (
            id,
            block_id,
            event_index,
            transaction_id,
            variant,
            mc_tx_hash,
            amount,
            recipient,
            midnight_tx_hash,
            count
        )
    "};

    insert_chunked(
        query,
        events,
        max_rows(10),
        |mut q, (id, (event_index, event))| {
            let transaction_id = transaction_ids.get(event.midnight_tx_hash()).copied();
            let count = match event {
                BridgeEvent::SubminimalFlushTransfer { count, .. } => Some(*count as i32),
                _ => None,
            };

            q.push_bind(*id as i64)
                .push_bind(block_id)
                .push_bind(*event_index as i64)
                .push_bind(transaction_id)
                .push_bind(event.variant())
                .push_bind(event.mc_tx_hash().map(|h| h.as_ref()))
                .push_bind(event.amount().to_be_bytes().to_vec())
                .push_bind(event.recipient().map(|r| r.as_bytes()))
                .push_bind(event.midnight_tx_hash().as_ref())
                .push_bind(count);
        },
        tx,
    )
    .await?;

    Ok(())
}

#[cfg(test)]
mod contract_event_variant_tests {
    use super::*;
    use indexer_common::domain::{AddressOrContract, ByteVec};

    fn bv(bytes: &[u8]) -> ByteVec {
        ByteVec::from(bytes.to_vec())
    }

    // The From impl maps each ContractEvent attribute variant to the matching
    // SQL LedgerEventVariant. A missing arm would fail the match exhaustively;
    // this test pins the mapping so renames don't silently shift names.
    #[test]
    fn from_attributes_to_variant_covers_every_contract_event_variant() {
        let cases: Vec<(LedgerEventAttributes, LedgerEventVariant)> = vec![
            (
                LedgerEventAttributes::ContractShieldedSpend {
                    version: 1,
                    entry_point: bv(b""),
                    nullifier: bv(&[0; 32]),
                },
                LedgerEventVariant::ShieldedSpend,
            ),
            (
                LedgerEventAttributes::ContractShieldedReceive {
                    version: 1,
                    entry_point: bv(b""),
                    commitment: bv(&[0; 32]),
                    ciphertext: None,
                    receiving_contract_address: None,
                },
                LedgerEventVariant::ShieldedReceive,
            ),
            (
                LedgerEventAttributes::ContractShieldedMint {
                    version: 1,
                    entry_point: bv(b""),
                    commitment: bv(&[0; 32]),
                    domain_sep: bv(&[0; 32]),
                    amount: None,
                },
                LedgerEventVariant::ShieldedMint,
            ),
            (
                LedgerEventAttributes::ContractShieldedBurn {
                    version: 1,
                    entry_point: bv(b""),
                    nullifier: bv(&[0; 32]),
                    amount: None,
                },
                LedgerEventVariant::ShieldedBurn,
            ),
            (
                LedgerEventAttributes::ContractUnshieldedSpend {
                    version: 1,
                    entry_point: bv(b""),
                    sender: AddressOrContract::User(bv(&[0; 32])),
                    domain_sep: bv(&[0; 32]),
                    token_type: bv(&[0; 32]),
                    amount: "0".into(),
                },
                LedgerEventVariant::UnshieldedSpend,
            ),
            (
                LedgerEventAttributes::ContractUnshieldedReceive {
                    version: 1,
                    entry_point: bv(b""),
                    recipient: AddressOrContract::Contract(bv(&[0; 32])),
                    domain_sep: bv(&[0; 32]),
                    token_type: bv(&[0; 32]),
                    amount: "0".into(),
                },
                LedgerEventVariant::UnshieldedReceive,
            ),
            (
                LedgerEventAttributes::ContractUnshieldedMint {
                    version: 1,
                    entry_point: bv(b""),
                    domain_sep: bv(&[0; 32]),
                    token_type: bv(&[0; 32]),
                    amount: "0".into(),
                },
                LedgerEventVariant::UnshieldedMint,
            ),
            (
                LedgerEventAttributes::ContractUnshieldedBurn {
                    version: 1,
                    entry_point: bv(b""),
                    sender: AddressOrContract::User(bv(&[0; 32])),
                    token_type: bv(&[0; 32]),
                    amount: "0".into(),
                },
                LedgerEventVariant::UnshieldedBurn,
            ),
            (
                LedgerEventAttributes::ContractPaused {
                    version: 1,
                    entry_point: bv(b""),
                },
                LedgerEventVariant::Paused,
            ),
            (
                LedgerEventAttributes::ContractUnpaused {
                    version: 1,
                    entry_point: bv(b""),
                },
                LedgerEventVariant::Unpaused,
            ),
            (
                LedgerEventAttributes::ContractMisc {
                    version: 1,
                    entry_point: bv(b""),
                    name: bv(&[0; 32]),
                    payload: bv(&[0; 32]),
                },
                LedgerEventVariant::Misc,
            ),
        ];

        for (attrs, expected) in cases {
            let got = LedgerEventVariant::from(&attrs);
            assert_eq!(got, expected, "wrong variant for {:?}", attrs);
        }
    }

    // Sanity: existing zswap/dust mappings still work after the new arms.
    #[test]
    fn from_attributes_existing_variants_still_mapped() {
        let zi = LedgerEventVariant::from(&LedgerEventAttributes::ZswapInput {
            nullifier: bv(&[0; 32]),
        });
        let zo = LedgerEventVariant::from(&LedgerEventAttributes::ZswapOutput);
        let pc = LedgerEventVariant::from(&LedgerEventAttributes::ParamChange);
        let dsp = LedgerEventVariant::from(&LedgerEventAttributes::DustSpendProcessed {
            nullifier: bv(&[0; 32]),
            commitment: bv(&[0; 32]),
        });

        assert_eq!(zi, LedgerEventVariant::ZswapInput);
        assert_eq!(zo, LedgerEventVariant::ZswapOutput);
        assert_eq!(pc, LedgerEventVariant::ParamChange);
        assert_eq!(dsp, LedgerEventVariant::DustSpendProcessed);
    }
}

#[cfg(test)]
mod contract_event_correlation_tests {
    use super::*;
    use indexer_common::domain::ByteVec;

    fn bv(bytes: &[u8]) -> ByteVec {
        ByteVec::from(bytes.to_vec())
    }

    fn call_action(address: &[u8], entry_point: &str) -> ContractAction {
        ContractAction {
            index: 0,
            address: bv(address),
            segment: 0,
            has_guaranteed_transcript: false,
            raw_entry_point: Some(bv(entry_point.as_bytes())),
            state_key: None,
            zswap_state_key: None,
            extracted_balances: vec![],
            attributes: ContractAttributes::Call {
                entry_point: entry_point.to_string(),
            },
        }
    }

    fn deploy_action(address: &[u8]) -> ContractAction {
        ContractAction {
            index: 0,
            address: bv(address),
            segment: 0,
            has_guaranteed_transcript: false,
            raw_entry_point: None,
            state_key: None,
            zswap_state_key: None,
            extracted_balances: vec![],
            attributes: ContractAttributes::Deploy,
        }
    }

    fn contract_event(address: &[u8], entry_point: &[u8]) -> LedgerEvent {
        LedgerEvent::contract_event(
            0,
            bv(b"raw"),
            bv(address),
            None,
            LedgerEventAttributes::ContractShieldedSpend {
                version: 1,
                entry_point: bv(entry_point),
                nullifier: bv(&[0; 32]),
            },
        )
    }

    #[test]
    fn correlates_event_to_single_matching_call() {
        let actions = vec![
            call_action(&[0x01; 32], "foo"),
            call_action(&[0x02; 32], "bar"),
        ];
        let events = vec![
            contract_event(&[0x01; 32], b"foo"),
            contract_event(&[0x02; 32], b"bar"),
        ];

        let correlated = correlate_contract_action_ids(&events, &actions, &[10, 20]);
        assert_eq!(correlated, vec![Some(10), Some(20)]);
    }

    fn raw_call_action(entry_point: &[u8], display_entry_point: &str) -> ContractAction {
        indexer_common::domain::ContractAction {
            index: 0,
            address: bv(&[0x01; 32]),
            segment: 1,
            has_guaranteed_transcript: false,
            raw_entry_point: Some(bv(entry_point)),
            attributes: ContractAttributes::Call {
                entry_point: display_entry_point.to_owned(),
            },
        }
        .into()
    }

    #[test]
    fn correlates_invalid_utf8_and_nul_entry_points() {
        for raw in [b"tick\xff".as_slice(), b"tick\0"] {
            let actions = vec![raw_call_action(raw, "tick\u{fffd}")];
            let events = vec![contract_event(&[0x01; 32], raw)];

            assert_eq!(
                correlate_contract_action_ids(&events, &actions, &[10]),
                vec![Some(10)]
            );
        }
    }

    #[test]
    fn distinguishes_entry_points_with_identical_display_strings() {
        let entry_points = [
            b"tick\xff".as_slice(),
            b"tick\xfe",
            b"tick\0",
            "tick\u{fffd}".as_bytes(),
        ];
        let actions = entry_points
            .iter()
            .map(|raw| raw_call_action(raw, "tick\u{fffd}"))
            .collect::<Vec<_>>();
        let events = entry_points
            .iter()
            .rev()
            .map(|raw| contract_event(&[0x01; 32], raw))
            .collect::<Vec<_>>();

        assert_eq!(
            correlate_contract_action_ids(&events, &actions, &[10, 20, 30, 40]),
            vec![Some(40), Some(30), Some(20), Some(10)]
        );
    }

    #[test]
    fn leaves_ambiguous_match_unattributed() {
        // Two calls to the same contract address and entry point in one
        // transaction: attribution would be a guess, so it stays None.
        let actions = vec![
            call_action(&[0x01; 32], "foo"),
            call_action(&[0x01; 32], "foo"),
        ];
        let events = vec![contract_event(&[0x01; 32], b"foo")];

        let correlated = correlate_contract_action_ids(&events, &actions, &[10, 20]);
        assert_eq!(correlated, vec![None]);
    }

    #[test]
    fn same_address_different_entry_points_disambiguate() {
        let actions = vec![
            call_action(&[0x01; 32], "foo"),
            call_action(&[0x01; 32], "bar"),
        ];
        let events = vec![
            contract_event(&[0x01; 32], b"bar"),
            contract_event(&[0x01; 32], b"foo"),
        ];

        let correlated = correlate_contract_action_ids(&events, &actions, &[10, 20]);
        assert_eq!(correlated, vec![Some(20), Some(10)]);
    }

    #[test]
    fn ignores_deploy_actions_and_unmatched_addresses() {
        let actions = vec![deploy_action(&[0x01; 32])];
        let events = vec![
            contract_event(&[0x01; 32], b"foo"),
            contract_event(&[0x03; 32], b"foo"),
        ];

        let correlated = correlate_contract_action_ids(&events, &actions, &[10]);
        assert_eq!(correlated, vec![None, None]);
    }

    #[test]
    fn zswap_and_dust_events_stay_unattributed() {
        let actions = vec![call_action(&[0x01; 32], "foo")];
        let events = vec![
            LedgerEvent {
                index: 0,
                grouping: LedgerEventGrouping::Zswap,
                raw: bv(b"raw"),
                attributes: LedgerEventAttributes::ZswapInput {
                    nullifier: bv(&[0; 32]),
                },
                contract_action_id: None,
                contract_address: None,
            },
            LedgerEvent {
                index: 0,
                grouping: LedgerEventGrouping::Dust,
                raw: bv(b"raw"),
                attributes: LedgerEventAttributes::ParamChange,
                contract_action_id: None,
                contract_address: None,
            },
        ];

        let correlated = correlate_contract_action_ids(&events, &actions, &[10]);
        assert_eq!(correlated, vec![None, None]);
    }
}

#[cfg(test)]
mod contract_state_translation_tests {
    use super::{testing::storage, *};
    use crate::domain::storage::Storage as _;
    use indexer_common::infra::pool::sqlite::SqlitePool;

    fn hash(seed: u32) -> Vec<u8> {
        let mut hash = [0; 32];
        hash[..4].copy_from_slice(&seed.to_be_bytes());
        hash.to_vec()
    }

    async fn insert_block(pool: &SqlitePool, height: u32) -> i64 {
        sqlx::query_scalar(indoc! {"
            INSERT INTO blocks (
                hash,
                height,
                protocol_version,
                parent_hash,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                ledger_state_key,
                transaction_end,
                contract_action_end,
                block_event_end,
                ledger_event_end
            )
            VALUES ($1, $2, 1000000, $3, 0, X'00', X'00', X'00', 0, 0, 0, 0)
            RETURNING id
        "})
        .bind(hash(height))
        .bind(height as i64)
        .bind(hash(height.wrapping_sub(1)))
        .fetch_one(&**pool)
        .await
        .expect("insert block")
    }

    async fn insert_transaction(pool: &SqlitePool, block_id: i64, seed: u32) -> i64 {
        sqlx::query_scalar(indoc! {"
            INSERT INTO transactions (
                block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES ($1, $2, 'Regular', $3, 1000000, X'00')
            RETURNING id
        "})
        .bind(block_id)
        .bind(seed as i64)
        .bind(hash(1_000 + seed))
        .fetch_one(&**pool)
        .await
        .expect("insert transaction")
    }

    async fn insert_contract_action(
        pool: &SqlitePool,
        transaction_id: i64,
        address: &[u8],
        state_key: Option<&[u8]>,
    ) -> i64 {
        sqlx::query_scalar(indoc! {"
            INSERT INTO contract_actions (
                transaction_id,
                variant,
                address,
                attributes,
                state_key,
                zswap_state_key
            )
            VALUES ($1, 'Call', $2, '{}', $3, NULL)
            RETURNING id
        "})
        .bind(transaction_id)
        .bind(address)
        .bind(state_key)
        .fetch_one(&**pool)
        .await
        .expect("insert contract action")
    }

    async fn translation_rows(pool: &SqlitePool) -> Vec<(i64, i64, Vec<u8>)> {
        sqlx::query_as(indoc! {"
            SELECT contract_action_id, block_id, state_key
            FROM contract_action_translations
            ORDER BY contract_action_id
        "})
        .fetch_all(&**pool)
        .await
        .expect("read translations")
    }

    /// One row per address, at its highest action id.
    #[tokio::test]
    async fn latest_contract_actions_are_one_per_address_at_its_highest_id() {
        let (_dir, pool, storage) = storage().await;
        let block = insert_block(&pool, 1).await;
        let tx = insert_transaction(&pool, block, 1).await;
        let a = [1; 32];
        let b = [2; 32];
        insert_contract_action(&pool, tx, &a, Some(&[0xa1])).await;
        insert_contract_action(&pool, tx, &b, Some(&[0xb1])).await;
        let a_latest = insert_contract_action(&pool, tx, &a, Some(&[0xa2])).await;
        insert_contract_action(&pool, tx, &b, Some(&[0xb2])).await;
        let b_latest = insert_contract_action(&pool, tx, &b, None).await;

        let mut latest = storage
            .get_latest_contract_actions()
            .await
            .expect("get latest contract actions");
        latest.sort_by_key(|(id, _)| *id);

        assert_eq!(
            latest,
            vec![
                (
                    a_latest as u64,
                    LatestContractAction {
                        address: a.to_vec().into(),
                        state_key: Some(vec![0xa2].into()),
                    },
                ),
                (
                    b_latest as u64,
                    LatestContractAction {
                        address: b.to_vec().into(),
                        state_key: None,
                    },
                ),
            ]
        );
    }

    /// The roots the pinning backfill pins: every contract state key once, from the actions and
    /// their translations, and every contract zswap state key once.
    #[tokio::test]
    async fn contract_state_keys_are_every_stored_key_once() {
        let (_dir, pool, storage) = storage().await;
        let block = insert_block(&pool, 1).await;
        let tx_id = insert_transaction(&pool, block, 1).await;
        let a = insert_contract_action(&pool, tx_id, &[1; 32], Some(&[0xa1])).await;
        let b = insert_contract_action(&pool, tx_id, &[1; 32], Some(&[0xa1])).await;
        let c = insert_contract_action(&pool, tx_id, &[2; 32], None).await;
        for (action, zswap_state_key) in [(a, [0xc1]), (b, [0xc1]), (c, [0xc2])] {
            sqlx::query("UPDATE contract_actions SET zswap_state_key = $1 WHERE id = $2")
                .bind(zswap_state_key.as_slice())
                .bind(action)
                .execute(&*pool)
                .await
                .expect("set zswap state key");
        }
        let fork_block = insert_block(&pool, 2).await;
        let translations = [
            (a as u64, ContractStateTranslation(vec![0xa9].into())),
            (b as u64, ContractStateTranslation(vec![0xa1].into())),
        ];
        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(&translations, fork_block, 2, &mut tx)
            .await
            .expect("save translations");
        tx.commit().await.expect("commit");

        let (state_keys, zswap_state_keys) = storage
            .get_contract_state_keys()
            .await
            .expect("get contract state keys");
        let sorted = |keys: Vec<Vec<u8>>| {
            let mut keys = keys;
            keys.sort();
            keys
        };
        assert_eq!(
            sorted(state_keys.into_iter().map(|key| key.0.0).collect()),
            [vec![0xa1], vec![0xa9]],
            "action and translation keys, each once"
        );
        assert_eq!(
            sorted(zswap_state_keys.into_iter().map(|key| key.0.0).collect()),
            [vec![0xc1], vec![0xc2]],
            "zswap state keys, each once"
        );
    }

    /// Translations are inserted in chunks; a failed insert leaves no rows.
    #[tokio::test]
    async fn translations_are_inserted_in_chunks_and_a_shortfall_rolls_back() {
        let (_dir, pool, storage) = storage().await;
        let block = insert_block(&pool, 1).await;
        let tx_id = insert_transaction(&pool, block, 1).await;
        let mut translations = Vec::new();
        for i in 0..5u8 {
            let action = insert_contract_action(&pool, tx_id, &[i; 32], Some(&[0x60])).await;
            translations.push((
                action as u64,
                ContractStateTranslation(vec![0x80, i].into()),
            ));
        }
        let fork_block = insert_block(&pool, 2).await;

        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(&translations, fork_block, 2, &mut tx)
            .await
            .expect("insert in three chunks of 2, 2 and 1");
        tx.commit().await.expect("commit");

        let rows = translation_rows(&pool).await;
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|(_, block_id, _)| *block_id == fork_block));
        assert_eq!(rows[3].2, vec![0x80, 3]);

        // A duplicate action and block violates the primary key.
        let mut tx = storage.pool.begin().await.expect("begin");
        let result =
            save_contract_state_translations(&translations[..1], fork_block, 2, &mut tx).await;
        assert!(result.is_err(), "duplicate (action, block) must fail");
        drop(tx);

        assert_eq!(
            translation_rows(&pool).await.len(),
            5,
            "nothing else was committed"
        );

        // Nothing to record is not an error.
        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(&[], fork_block, 2, &mut tx)
            .await
            .expect("no translations");
    }
}

#[cfg(test)]
mod system_parameters_tests {
    use super::testing::storage;
    use crate::domain::storage::Storage as _;

    /// An empty database has no system parameters.
    #[tokio::test]
    async fn latest_system_parameters_are_none_when_empty() {
        let (_dir, _pool, storage) = storage().await;

        let (d_parameter, terms_and_conditions) = tokio::join!(
            storage.get_latest_d_parameter(),
            storage.get_latest_terms_and_conditions(),
        );
        assert_eq!(d_parameter.expect("get latest D-parameter"), None);
        assert_eq!(
            terms_and_conditions.expect("get latest terms and conditions"),
            None
        );
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::Storage;
    use indexer_common::infra::{
        migrations,
        pool::sqlite::{self, SqlitePool},
    };

    /// A migrated SQLite database and a `Storage` over it.
    pub(crate) async fn storage() -> (tempfile::TempDir, SqlitePool, Storage) {
        let dir = tempfile::tempdir().expect("create tempdir");
        let url = dir.path().join("indexer.sqlite").display().to_string();
        let pool = SqlitePool::new(sqlite::Config::with_url(url))
            .await
            .expect("create pool");
        migrations::sqlite::run(&pool)
            .await
            .expect("run migrations");
        let storage = Storage::new(pool.clone());
        (dir, pool, storage)
    }
}

#[cfg(test)]
mod spent_unshielded_utxos_tests {
    use super::{
        SPENT_UNSHIELDED_UTXOS_HEAD, SPENT_UNSHIELDED_UTXOS_TAIL, save_spent_unshielded_utxos,
        testing::storage,
    };
    use indexer_common::{
        domain::{ByteArray, UnshieldedUtxo},
        infra::pool::sqlite::SqlitePool,
    };
    use indoc::indoc;
    use sqlx::QueryBuilder;

    fn utxo(seed: u8) -> UnshieldedUtxo {
        UnshieldedUtxo {
            owner: ByteArray([1; 32]),
            token_type: ByteArray::default(),
            value: 1,
            intent_hash: ByteArray([seed; 32]),
            output_index: 0,
            ctime: None,
            initial_nonce: ByteArray([seed; 32]),
            registered_for_dust_generation: false,
        }
    }

    /// A block with transactions 0 and 1, transaction 0 creating UTXOs 1 to 3.
    async fn seed(pool: &SqlitePool) {
        sqlx::raw_sql(indoc! {"
            INSERT INTO blocks (
                id, hash, height, protocol_version, parent_hash, timestamp,
                zswap_merkle_tree_root, ledger_parameters, ledger_state_key,
                transaction_end, contract_action_end, block_event_end, ledger_event_end
            )
            VALUES (0, zeroblob(32), 0, 1000000, zeroblob(32), 0, X'00', X'00', X'00', 2, 0, 0, 0);

            INSERT INTO transactions (
                id, block_id, transaction_index, variant, hash, protocol_version, raw
            )
            VALUES
                (0, 0, 0, 'Regular', zeroblob(32), 1000000, X'00'),
                (1, 0, 1, 'Regular', zeroblob(32), 1000000, X'00');
        "})
        .execute(&**pool)
        .await
        .expect("seed transactions");

        for seed in 1..=3u8 {
            sqlx::query(indoc! {"
                INSERT INTO unshielded_utxos (
                    creating_transaction_id, owner, token_type, value, intent_hash, output_index,
                    initial_nonce, registered_for_dust_generation
                )
                VALUES (0, zeroblob(32), zeroblob(32), zeroblob(16), $1, 0, $1, 0)
            "})
            .bind([seed; 32].as_slice())
            .execute(&**pool)
            .await
            .expect("seed UTXO");
        }
    }

    async fn spending_transactions(pool: &SqlitePool) -> Vec<Option<i64>> {
        sqlx::query_scalar("SELECT spending_transaction_id FROM unshielded_utxos ORDER BY id")
            .fetch_all(&**pool)
            .await
            .expect("read spending transactions")
    }

    /// The update seeks the unique `(intent_hash, output_index)` index rather than scanning the
    /// unspent rows through `unshielded_spending_idx`.
    #[tokio::test]
    async fn spending_seeks_the_unique_index() {
        let (_dir, pool, _storage) = storage().await;

        let mut query = QueryBuilder::new("EXPLAIN QUERY PLAN ");
        query.push(SPENT_UNSHIELDED_UTXOS_HEAD);
        query.push_values([1u8, 2], |mut q, seed| {
            q.push_bind(0i64)
                .push_bind([seed; 32].to_vec())
                .push_bind(0i64);
        });
        query.push(SPENT_UNSHIELDED_UTXOS_TAIL);
        let plan = query
            .build_query_as::<(i64, i64, i64, String)>()
            .fetch_all(&*pool)
            .await
            .expect("explain query plan")
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect::<Vec<_>>();

        assert!(
            plan.iter().any(|detail| detail.contains(
                "SEARCH unshielded_utxos USING INDEX sqlite_autoindex_unshielded_utxos_1"
            )),
            "{plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|detail| detail.contains("unshielded_spending_idx")),
            "{plan:?}"
        );
    }

    /// UTXOs are marked spent by their own spending transaction, in one statement.
    #[tokio::test]
    async fn spent_utxos_are_marked_by_their_transaction() {
        let (_dir, pool, storage) = storage().await;
        seed(&pool).await;

        let (one, three) = (utxo(1), utxo(3));
        let mut tx = storage.pool.begin().await.expect("begin");
        save_spent_unshielded_utxos(&[(0, &one), (1, &three)], &mut tx)
            .await
            .expect("save spent UTXOs");
        tx.commit().await.expect("commit");

        assert_eq!(spending_transactions(&pool).await, [Some(0), None, Some(1)]);
    }

    /// Spending a UTXO that is unknown or already spent is an error, and nothing is marked.
    #[tokio::test]
    async fn spending_an_unknown_or_spent_utxo_is_an_error() {
        let (_dir, pool, storage) = storage().await;
        seed(&pool).await;

        let (one, unknown) = (utxo(1), utxo(9));
        let mut tx = storage.pool.begin().await.expect("begin");
        let error = save_spent_unshielded_utxos(&[(0, &one), (0, &unknown)], &mut tx).await;
        assert!(error.is_err());
        drop(tx);
        assert_eq!(spending_transactions(&pool).await, [None, None, None]);

        let mut tx = storage.pool.begin().await.expect("begin");
        save_spent_unshielded_utxos(&[(0, &one)], &mut tx)
            .await
            .expect("spend once");
        let error = save_spent_unshielded_utxos(&[(1, &one)], &mut tx).await;
        assert!(error.is_err(), "spent twice");
    }
}

#[cfg(test)]
mod key_tests {
    use super::testing::storage;
    use crate::domain::{
        Block, ContractAction, RegularTransaction, SystemTransaction, Transaction,
        keys::{self, Ends},
        node,
        storage::Storage as _,
    };
    use indexer_common::{
        domain::{
            ByteArray, ByteVec, ContractAttributes, LedgerEvent, LedgerEventAttributes,
            LedgerEventGrouping, ProtocolVersion, bridge::BridgeEvent,
        },
        infra::pool::sqlite::SqlitePool,
    };

    const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

    fn block(height: u64, event_count: u32, bridge_event_indices: &[u32]) -> Block {
        Block {
            hash: ByteArray([height as u8 + 1; 32]),
            height,
            protocol_version: PROTOCOL_VERSION,
            parent_hash: ByteArray([height as u8; 32]),
            author: None,
            timestamp: height * 6_000,
            event_count,
            dust_registration_events: vec![],
            bridge_events: bridge_event_indices
                .iter()
                .map(|index| {
                    let event = BridgeEvent::ReserveTransfer {
                        mc_tx_hash: ByteArray([*index as u8; 32]),
                        amount: 1,
                        midnight_tx_hash: ByteArray([*index as u8; 32]),
                    };
                    (*index, event)
                })
                .collect(),
            zswap_merkle_tree_root: vec![0].into(),
            ledger_parameters: vec![0].into(),
            zswap_end_index: 0,
            dust_commitment_end_index: 0,
            dust_generation_end_index: 0,
            dust_commitment_merkle_tree_root: vec![0].into(),
            dust_generation_merkle_tree_root: vec![0].into(),
        }
    }

    fn ledger_event(index: u32) -> LedgerEvent {
        LedgerEvent {
            index,
            grouping: LedgerEventGrouping::Zswap,
            raw: vec![0].into(),
            attributes: LedgerEventAttributes::ZswapOutput,
            contract_action_id: None,
            contract_address: None,
        }
    }

    fn contract_action(index: u32) -> ContractAction {
        ContractAction {
            index,
            address: ByteVec::from(vec![index as u8; 32]),
            segment: 0,
            has_guaranteed_transcript: false,
            raw_entry_point: None,
            state_key: None,
            zswap_state_key: None,
            extracted_balances: vec![],
            attributes: ContractAttributes::Deploy,
        }
    }

    /// A regular transaction with the stored contract actions and ledger events of the given
    /// indices, out of the given counts.
    fn regular(
        seed: u8,
        contract_actions: (&[u32], u32),
        ledger_events: (&[u32], u32),
    ) -> Transaction {
        let mut transaction = RegularTransaction::from(node::RegularTransaction {
            hash: ByteArray([seed; 32]),
            protocol_version: PROTOCOL_VERSION,
            raw: vec![seed].into(),
            identifiers: vec![],
            contract_actions: vec![],
        });
        transaction.zswap_merkle_tree_root = vec![0].into();
        transaction.contract_actions = contract_actions
            .0
            .iter()
            .copied()
            .map(contract_action)
            .collect();
        transaction.contract_action_count = contract_actions.1;
        transaction.ledger_events = ledger_events.0.iter().copied().map(ledger_event).collect();
        transaction.ledger_event_count = ledger_events.1;
        Transaction::Regular(Box::new(transaction))
    }

    /// A system transaction with the stored ledger events of the given indices, out of the given
    /// count.
    fn system(seed: u8, ledger_events: (&[u32], u32)) -> Transaction {
        let mut transaction = SystemTransaction::from(node::SystemTransaction {
            hash: ByteArray([seed; 32]),
            protocol_version: PROTOCOL_VERSION,
            raw: vec![seed].into(),
        });
        transaction.ledger_events = ledger_events.0.iter().copied().map(ledger_event).collect();
        transaction.ledger_event_count = ledger_events.1;
        Transaction::System(transaction)
    }

    /// Blocks with gaps of every kind: actions that did not apply, ledger events of variants not
    /// stored (block 1's last one included), Substrate events that are not bridge events, and a
    /// block without transactions.
    fn chain() -> Vec<(Block, Vec<Transaction>)> {
        vec![
            (block(0, 0, &[]), vec![regular(1, (&[], 0), (&[0, 1], 2))]),
            (
                block(1, 6, &[2, 5]),
                vec![
                    regular(2, (&[0, 2], 3), (&[0, 2], 4)),
                    system(3, (&[0], 1)),
                    regular(4, (&[], 1), (&[0], 2)),
                ],
            ),
            (block(2, 2, &[]), vec![]),
            (
                block(3, 4, &[0]),
                vec![regular(5, (&[1], 2), (&[1, 2], 3)), system(6, (&[], 0))],
            ),
        ]
    }

    /// Save the given blocks, continuing from the ends stored in the database.
    async fn save(storage: &mut super::Storage, blocks: &[(Block, Vec<Transaction>)]) {
        let mut ends = storage.get_ends().await.expect("get ends");
        for (block, transactions) in blocks {
            let (keys, next) = keys::assign(ends, block, transactions);
            storage
                .save_block(block, &keys, &next, &[], &vec![0].into(), None, &[])
                .await
                .expect("save block");
            ends = next;
        }
    }

    /// Every key, index and end, in key order.
    async fn dump(pool: &SqlitePool) -> Vec<Vec<(i64, i64, i64)>> {
        let queries = [
            "SELECT id, height, transaction_end FROM blocks ORDER BY id",
            "SELECT id, contract_action_end, block_event_end FROM blocks ORDER BY id",
            "SELECT id, ledger_event_end, 0 FROM blocks ORDER BY id",
            "SELECT id, block_id, transaction_index FROM transactions ORDER BY id",
            "SELECT id, transaction_id, 0 FROM contract_actions ORDER BY id",
            "SELECT id, transaction_id, event_index FROM ledger_events ORDER BY id",
            "SELECT id, block_id, event_index FROM protocol_bridge_events ORDER BY id",
        ];
        let mut tables = vec![];
        for query in queries {
            tables.push(
                sqlx::query_as::<_, (i64, i64, i64)>(query)
                    .fetch_all(&**pool)
                    .await
                    .expect("dump"),
            );
        }
        tables
    }

    /// The same chain gives the same keys, indices and ends in two fresh databases, and in one
    /// restarted after a block whose last ledger event was not stored, and keys count what the
    /// chain emitted.
    #[tokio::test]
    async fn keys_are_deterministic_across_databases_and_restarts() {
        let chain = chain();

        let (_a, pool_a, mut storage_a) = storage().await;
        save(&mut storage_a, &chain).await;
        let (_b, pool_b, mut storage_b) = storage().await;
        save(&mut storage_b, &chain).await;
        let (_c, pool_c, mut storage_c) = storage().await;
        save(&mut storage_c, &chain[..2]).await;
        let mut restarted = super::Storage::new(pool_c.clone());
        save(&mut restarted, &chain[2..]).await;

        let expected = dump(&pool_a).await;
        assert_eq!(dump(&pool_b).await, expected);
        assert_eq!(dump(&pool_c).await, expected);

        let [
            _,
            _,
            _,
            transactions,
            contract_actions,
            ledger_events,
            bridge_events,
        ] = expected.try_into().expect("seven tables");
        assert_eq!(
            transactions,
            [
                (0, 0, 0),
                (1, 1, 0),
                (2, 1, 1),
                (3, 1, 2),
                (4, 3, 0),
                (5, 3, 1)
            ]
        );
        // Block 1's actions start after block 0's none; transaction 3 applied none of its one.
        assert_eq!(contract_actions, [(0, 1, 0), (2, 1, 0), (5, 4, 0)]);
        // Transaction 3's second event is not stored and still counts: transaction 4 starts at 9.
        assert_eq!(
            ledger_events,
            [
                (0, 0, 0),
                (1, 0, 1),
                (2, 1, 0),
                (4, 1, 2),
                (6, 2, 0),
                (7, 3, 0),
                (10, 4, 1),
                (11, 4, 2)
            ]
        );
        // Block 1's Substrate events start at 0, as genesis has none; block 3's after block 2's.
        assert_eq!(bridge_events, [(2, 1, 2), (5, 1, 5), (8, 3, 0)]);
        assert_eq!(
            storage_a.get_ends().await.expect("get ends"),
            Ends {
                transaction: 6,
                contract_action: 6,
                block_event: 12,
                ledger_event: 12,
            }
        );
    }

    /// A table's rows for one block are split into statements within SQLite's bind limit.
    #[tokio::test]
    async fn a_block_beyond_the_bind_limit_is_saved_in_chunks() {
        // Nine values per ledger event row: 4,000 rows bind 36,000 values, over the 32,766 limit.
        let events = (0..4_000).collect::<Vec<_>>();
        let chain = vec![(
            block(0, 0, &[]),
            vec![regular(1, (&[], 0), (&events, 4_000))],
        )];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        let (count, min, max) = sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT count(*), min(id), max(id) FROM ledger_events",
        )
        .fetch_one(&*pool)
        .await
        .expect("count ledger events");
        assert_eq!((count, min, max), (4_000, 0, 3_999));
    }

    /// A DUST generation started and then updated twice in one block keeps the later dtime.
    #[tokio::test]
    async fn the_later_dtime_update_in_a_block_wins() {
        use indexer_common::domain::dust::{DustGenerationInfo, QualifiedDustOutput};

        let generation_info = |dtime| DustGenerationInfo {
            night_utxo_hash: ByteArray([7; 32]),
            value: 1,
            owner: vec![1].into(),
            nonce: ByteArray([2; 32]),
            ctime: 0,
            dtime,
        };
        let dust_event = |attributes| LedgerEvent {
            index: 0,
            grouping: LedgerEventGrouping::Dust,
            raw: vec![0].into(),
            attributes,
            contract_action_id: None,
            contract_address: None,
        };
        let with_event = |seed, attributes| {
            let mut transaction = regular(seed, (&[], 0), (&[], 1));
            let Transaction::Regular(regular) = &mut transaction else {
                unreachable!("a regular transaction")
            };
            regular.ledger_events = vec![dust_event(attributes)];
            transaction
        };
        let update = |dtime| LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info: generation_info(dtime),
            generation_index: 0,
            tree_insertion_path: vec![0].into(),
        };
        let start = LedgerEventAttributes::DustInitialUtxo {
            output: QualifiedDustOutput {
                initial_value: 1,
                owner: vec![1].into(),
                nonce: ByteArray([3; 32]),
                seq: 0,
                ctime: 0,
                backing_night: ByteArray([4; 32]),
                mt_index: 0,
            },
            generation_info: generation_info(u64::MAX),
            generation_index: 0,
        };
        let chain = vec![(
            block(0, 0, &[]),
            vec![
                with_event(1, start),
                with_event(2, update(10)),
                with_event(3, update(20)),
            ],
        )];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        let dtimes = sqlx::query_scalar::<_, Option<i64>>("SELECT dtime FROM dust_generation_info")
            .fetch_all(&*pool)
            .await
            .expect("get dtimes");
        assert_eq!(dtimes, [Some(20)]);
    }
}
