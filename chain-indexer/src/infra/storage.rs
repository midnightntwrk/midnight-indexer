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
    self, BlockRef, ContractAction, ContractStateTranslation, DParameter, DustRegistrationEvent,
    LatestContractAction, SystemParametersChange, TermsAndConditions,
    extrinsic::EventIndex,
    id::{Block, Next, Transaction},
};
use Statement::*;
use fastrace::trace;
use indexer_common::{
    domain::{
        BlockHash, BlockNumber, ByteVec, ContractAttributes, ContractBalance, Index, LedgerEvent,
        LedgerEventAttributes, LedgerEventGrouping, ProtocolVersion, SerializedContractAddress,
        SerializedContractStateKey, SerializedLedgerStateKey, SerializedTransactionIdentifier,
        SerializedZswapStateKey, TermsAndConditionsHash, UnshieldedUtxo,
        bridge::{BridgeClaim, BridgeEvent},
        dust::{DustGenerationInfo, QualifiedDustOutput},
        id::{
            Block as BlockId, BlockEvent as BlockEventId, ContractAction as ContractActionId,
            LedgerEvent as LedgerEventId, Transaction as TransactionId,
        },
    },
    error::BoxError,
    infra::sqlx::U128BeBytes,
    startup::{Entry, Journal, Value},
};
use indoc::indoc;
use log::debug;
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Sqlite, Type, query_builder::Separated, types::Json};
use std::{collections::HashMap, mem, num::NonZeroUsize, time::SystemTime};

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
        block: Block,
        transactions: Vec<Transaction>,
        new_protocol_version: bool,
        system_parameters_change: Option<&SystemParametersChange>,
        contract_state_translations: &[(ContractActionId, ContractStateTranslation)],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        save_block(
            block,
            transactions,
            new_protocol_version,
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
    async fn get_next_ids(&self) -> Result<Next, sqlx::Error> {
        let query = indoc! {"
            SELECT transaction_total, contract_action_total, block_event_total, ledger_event_total
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        let next = sqlx::query_as(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(
                |(transaction, contract_action, block_event, ledger_event)| Next {
                    transaction,
                    contract_action,
                    block_event,
                    ledger_event,
                },
            )
            .unwrap_or_default();

        Ok(next)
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

        sqlx::query_as::<_, (ByteVec, BlockNumber, i64, SerializedLedgerStateKey)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(hash, height, protocol_version, key)| {
                let hash = BlockHash::try_from(hash.as_ref())
                    .map_err(|error| sqlx::Error::Decode(error.into()))?;

                let block_ref = BlockRef { hash, height };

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
    ) -> Result<Vec<(ContractActionId, LatestContractAction)>, sqlx::Error> {
        let query = indoc! {"
            SELECT id, address, state_key
            FROM contract_actions
            WHERE id IN (SELECT max(id) FROM contract_actions GROUP BY address)
        "};

        let actions = sqlx::query_as::<
            _,
            (
                ContractActionId,
                SerializedContractAddress,
                Option<SerializedContractStateKey>,
            ),
        >(query)
        .fetch_all(&*self.pool)
        .await?
        .into_iter()
        .map(|(id, address, state_key)| (id, LatestContractAction { address, state_key }))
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

/// A statement binding rows as `VALUES`: an insert they end, or an update they are joined into.
enum Statement {
    /// `INSERT INTO <table> (<columns>)`, followed by the rows.
    Insert(&'static str),
    /// An update with the rows in between `head` and `tail`, which joins them as `column1`,
    /// `column2` and so on.
    Update {
        head: &'static str,
        tail: &'static str,
    },
}

/// Execute `statement` over `rows`, at most `rows_per_statement` rows per statement, binding each
/// row's values with `push_row`, and return the number of rows affected. In debug builds, a
/// statement of `rows_per_statement` rows binding as many values per row as these do must stay
/// within the bind limit, so a caller's count of binds per row cannot fall short of its rows'.
async fn execute_chunked<'a, T: Send>(
    statement: Statement,
    rows: impl IntoIterator<Item = T, IntoIter: Send>,
    rows_per_statement: usize,
    mut push_row: impl FnMut(Separated<'_, 'a, Sqlite, &'static str>, T) + Send,
    tx: &mut SqlxTransaction,
) -> Result<u64, sqlx::Error> {
    let (head, tail) = match statement {
        Insert(head) => (head, ""),
        Update { head, tail } => (head, tail),
    };

    let mut rows = rows.into_iter().peekable();
    let mut affected = 0;
    while rows.peek().is_some() {
        // Counted as the rows are pushed, for the check below.
        let mut chunk_len = 0;
        let chunk = rows
            .by_ref()
            .take(rows_per_statement.max(1))
            .inspect(|_| chunk_len += 1);
        let mut query = QueryBuilder::new(head);
        query.push_values(chunk, &mut push_row).push(tail);
        debug_assert!(
            query.sql().matches('?').count() / chunk_len * rows_per_statement <= MAX_BINDS,
            "{rows_per_statement} rows per statement exceed the bind limit: {}",
            query.sql()
        );
        affected += query.build().execute(&mut **tx).await?.rows_affected();
    }

    Ok(affected)
}

/// Save the block and everything in it, with the identifiers computed beforehand: one statement per
/// table, chunked to the bind limit, and nothing read back. Only the DUST registration events go
/// per row, as each applies to the registrations before it. Each table's writer gets only its
/// rows.
#[trace]
async fn save_block(
    block: Block,
    transactions: Vec<Transaction>,
    new_protocol_version: bool,
    contract_state_translations: &[(ContractActionId, ContractStateTranslation)],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let Block {
        id: block_id,
        mut block,
        event_start,
        next,
        ledger_state_key,
    } = block;
    let timestamp = block.timestamp;
    let protocol_version = block.protocol_version;
    let dust_registration_events = mem::take(&mut block.dust_registration_events);
    let bridge_events = mem::take(&mut block.bridge_events);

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
            transaction_total,
            contract_action_total,
            block_event_total,
            ledger_event_total
        )
    "};

    QueryBuilder::new(query)
        .push_values(
            [(block, ledger_state_key)],
            |mut q, (block, ledger_state_key)| {
                let domain::Block {
                    hash,
                    height,
                    protocol_version,
                    parent_hash,
                    author,
                    timestamp,
                    event_count: _,
                    dust_registration_events: _,
                    bridge_events: _,
                    zswap_merkle_tree_root,
                    ledger_parameters,
                    zswap_end_index,
                    dust_commitment_end_index,
                    dust_generation_end_index,
                    dust_commitment_merkle_tree_root,
                    dust_generation_merkle_tree_root,
                } = block;
                q.push_bind(block_id)
                    .push_bind(hash)
                    .push_bind(height)
                    .push_bind(protocol_version.into_i64())
                    .push_bind(parent_hash)
                    .push_bind(author)
                    .push_bind(timestamp as i64)
                    .push_bind(zswap_merkle_tree_root)
                    .push_bind(ledger_parameters)
                    .push_bind(ledger_state_key)
                    .push_bind(zswap_end_index)
                    .push_bind(dust_commitment_end_index as i64)
                    .push_bind(dust_generation_end_index as i64)
                    .push_bind(dust_commitment_merkle_tree_root)
                    .push_bind(dust_generation_merkle_tree_root)
                    .push_bind(next.transaction)
                    .push_bind(next.contract_action)
                    .push_bind(next.block_event)
                    .push_bind(next.ledger_event);
            },
        )
        .build()
        .execute(&mut **tx)
        .await?;

    // A row per run of a protocol version, at its first block.
    if new_protocol_version {
        let query = indoc! {"
            INSERT INTO protocol_versions (block_height, protocol_version, ledger_version)
            VALUES ($1, $2, $3)
        "};

        sqlx::query(query)
            .bind(block_id)
            .bind(protocol_version.into_i64())
            .bind(protocol_version.ledger_version().number() as i64)
            .execute(&mut **tx)
            .await?;
    }

    save_contract_state_translations(contract_state_translations, block_id, max_rows(3), tx)
        .await?;

    // Split each transaction into the rows of the tables its parts go to, in one pass.
    let mut stored = Vec::with_capacity(transactions.len());
    let mut contract_actions = vec![];
    let mut ledger_events = vec![];
    let mut created_utxos = vec![];
    let mut spent_utxos = vec![];
    let mut dust_generations = vec![];
    let mut dust_dtime_updates = vec![];
    let mut dust_nullifiers = vec![];
    let mut zswap_nullifiers = vec![];
    for Transaction {
        id,
        index,
        mut transaction,
        contract_action_start,
        ledger_event_start,
    } in transactions
    {
        // The parts stored in tables of their own; the rest goes to the transaction's row. System
        // transactions have no contract actions and spend no unshielded UTXOs.
        let (actions, events, created, spent) = match &mut transaction {
            domain::Transaction::Regular(transaction) => (
                mem::take(&mut transaction.contract_actions),
                mem::take(&mut transaction.ledger_events),
                mem::take(&mut transaction.created_unshielded_utxos),
                mem::take(&mut transaction.spent_unshielded_utxos),
            ),
            domain::Transaction::System(transaction) => (
                vec![],
                mem::take(&mut transaction.ledger_events),
                mem::take(&mut transaction.created_unshielded_utxos),
                vec![],
            ),
        };

        // Ledger events whose data also goes to tables of their own, copied as each event is stored
        // as a ledger event too: the DUST generations, and the DUST and zswap nullifiers revealed
        // by regular transactions.
        let regular = matches!(transaction, domain::Transaction::Regular(_));
        let dust_epoch = transaction.protocol_version().ledger_version().dust_epoch();
        for event in &events {
            use LedgerEventAttributes::*;
            match &event.attributes {
                DustInitialUtxo {
                    output,
                    generation_info,
                    generation_index,
                } => dust_generations.push((
                    id,
                    dust_epoch,
                    output.clone(),
                    generation_info.clone(),
                    *generation_index,
                )),
                DustGenerationDtimeUpdate {
                    generation_info,
                    generation_index,
                    ..
                } => {
                    dust_dtime_updates.push((dust_epoch, *generation_index, generation_info.dtime))
                }
                DustSpendProcessed {
                    nullifier,
                    commitment,
                } if regular => dust_nullifiers.push((id, nullifier.clone(), commitment.clone())),
                ZswapInput { nullifier } if regular => {
                    zswap_nullifiers.push((id, nullifier.clone()))
                }
                _ => {}
            }
        }

        // Identify the contract actions and ledger events, linking each contract event to its call.
        let action_ids = actions
            .iter()
            .map(|action| contract_action_start.at(action.index))
            .collect::<Vec<_>>();
        let correlated = correlate_contract_action_ids(&events, &actions, &action_ids);
        ledger_events.extend(
            events
                .into_iter()
                .zip(correlated)
                .map(|(event, correlated)| {
                    let contract_action_id = correlated.or(event.contract_action_id);
                    (
                        ledger_event_start.at(event.index),
                        id,
                        contract_action_id,
                        event,
                    )
                }),
        );
        contract_actions.extend(
            action_ids
                .into_iter()
                .zip(actions)
                .map(|(action_id, action)| (action_id, id, action)),
        );

        // The UTXOs and the transaction itself, under its identifier.
        created_utxos.extend(created.into_iter().map(|utxo| (id, utxo)));
        spent_utxos.extend(spent.into_iter().map(|utxo| (id, utxo)));
        stored.push((id, index, transaction));
    }

    // Identify the bridge events, each linked to the transaction its handler produced, if any: the
    // first of transactions sharing a hash, which the reversed collect inserts last.
    let transaction_ids = if bridge_events.is_empty() {
        HashMap::new()
    } else {
        stored
            .iter()
            .rev()
            .map(|(id, _, transaction)| (transaction.hash(), *id))
            .collect()
    };
    let bridge_events = bridge_events
        .into_iter()
        .map(|(event_index, event)| {
            let transaction_id = transaction_ids.get(event.midnight_tx_hash()).copied();
            (
                event_start.at(event_index),
                event_index,
                transaction_id,
                event,
            )
        })
        .collect();

    // Save each table's rows, those referenced before those referencing them.
    save_transactions(block_id, stored, tx).await?;
    save_contract_actions(contract_actions, tx).await?;
    save_created_unshielded_utxos(created_utxos, tx).await?;
    save_spent_unshielded_utxos(&spent_utxos, tx).await?;
    save_ledger_events(ledger_events, tx).await?;
    save_dust_generation_info(dust_generations, dust_dtime_updates, tx).await?;
    save_dust_nullifiers(block_id, dust_nullifiers, tx).await?;
    save_zswap_nullifiers(block_id, zswap_nullifiers, tx).await?;
    save_dust_registration_events(&dust_registration_events, block_id, timestamp, tx).await?;
    save_bridge_events(block_id, bridge_events, tx).await
}

/// Save the block's transactions to the tables of their own: the transactions, the regular ones'
/// details, their identifiers and their bridge claims.
#[trace(properties = { "block_id": "{block_id:?}" })]
async fn save_transactions(
    block_id: BlockId,
    transactions: Vec<(TransactionId, Index, domain::Transaction)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if transactions.is_empty() {
        return Ok(());
    }

    // Split each transaction into its row and, if regular, its details, and those into their
    // identifiers and bridge claim.
    let capacity = transactions.len();
    let (transactions, mut regular_transactions) = transactions.into_iter().fold(
        (Vec::with_capacity(capacity), vec![]),
        |(mut transactions, mut regular_transactions), (id, index, transaction)| {
            let variant = transaction.variant();
            let protocol_version = transaction.protocol_version();
            use domain::Transaction::*;
            match transaction {
                Regular(mut transaction) => {
                    let raw = mem::take(&mut transaction.raw);
                    transactions.push((
                        id,
                        index,
                        variant,
                        transaction.hash,
                        protocol_version,
                        raw,
                    ));
                    regular_transactions.push((id, transaction));
                }
                System(transaction) => transactions.push((
                    id,
                    index,
                    variant,
                    transaction.hash,
                    protocol_version,
                    transaction.raw,
                )),
            }
            (transactions, regular_transactions)
        },
    );
    let identifiers = regular_transactions
        .iter_mut()
        .flat_map(|(id, transaction)| {
            let id = *id;
            mem::take(&mut transaction.identifiers)
                .into_iter()
                .map(move |identifier| (id, identifier))
        })
        .collect::<Vec<_>>();
    let claims = regular_transactions
        .iter_mut()
        .filter_map(|(id, transaction)| transaction.bridge_claim.take().map(|claim| (*id, claim)))
        .collect::<Vec<_>>();

    // Every transaction, regular or system.
    const TRANSACTIONS_COLUMNS: usize = 7;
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
    execute_chunked(
        Insert(query),
        transactions,
        max_rows(TRANSACTIONS_COLUMNS),
        |mut q, (id, index, variant, hash, protocol_version, raw)| {
            q.push_bind(id)
                .push_bind(block_id)
                .push_bind(index as i64)
                .push_bind(variant)
                .push_bind(hash)
                .push_bind(protocol_version.into_i64())
                .push_bind(raw);
        },
        tx,
    )
    .await?;

    save_regular_transactions(regular_transactions, tx).await?;
    save_identifiers(identifiers, tx).await?;
    save_bridge_claims(claims, tx).await
}

/// Save the details only regular transactions have: their result, tree indices and fees.
#[trace]
async fn save_regular_transactions(
    regular_transactions: Vec<(TransactionId, Box<domain::RegularTransaction>)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const REGULAR_TRANSACTIONS_COLUMNS: usize = 11;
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
    execute_chunked(
        Insert(query),
        regular_transactions,
        max_rows(REGULAR_TRANSACTIONS_COLUMNS),
        |mut q, (id, transaction)| {
            let domain::RegularTransaction {
                transaction_result,
                zswap_merkle_tree_root,
                zswap_start_index,
                zswap_end_index,
                dust_commitment_start_index,
                dust_commitment_end_index,
                dust_generation_start_index,
                dust_generation_end_index,
                paid_fees,
                estimated_fees,
                ..
            } = *transaction;
            q.push_bind(id)
                .push_bind(Json(transaction_result))
                .push_bind(zswap_merkle_tree_root)
                .push_bind(zswap_start_index)
                .push_bind(zswap_end_index)
                .push_bind(dust_commitment_start_index as i64)
                .push_bind(dust_commitment_end_index as i64)
                .push_bind(dust_generation_start_index as i64)
                .push_bind(dust_generation_end_index as i64)
                .push_bind(U128BeBytes::from(paid_fees))
                .push_bind(U128BeBytes::from(estimated_fees));
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the given contract state translations against the block `block_id`, `chunk_size` rows per
/// statement. Fewer rows affected than given is an error.
#[trace(properties = { "block_id": "{block_id}" })]
async fn save_contract_state_translations(
    contract_state_translations: &[(ContractActionId, ContractStateTranslation)],
    block_id: BlockId,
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

    let inserted = execute_chunked(
        Insert(query),
        contract_state_translations,
        chunk_size,
        |mut q, (contract_action_id, translation)| {
            q.push_bind(*contract_action_id)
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

/// Save the given contract actions and their balances.
#[trace]
async fn save_contract_actions(
    mut contract_actions: Vec<(ContractActionId, TransactionId, ContractAction)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let balances = contract_actions
        .iter_mut()
        .flat_map(|(id, _, action)| {
            let id = *id;
            mem::take(&mut action.extracted_balances)
                .into_iter()
                .map(move |balance| (id, balance))
        })
        .collect::<Vec<_>>();

    const CONTRACT_ACTIONS_COLUMNS: usize = 7;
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
    execute_chunked(
        Insert(query),
        contract_actions,
        max_rows(CONTRACT_ACTIONS_COLUMNS),
        |mut q, (id, transaction_id, action)| {
            let ContractAction {
                address,
                state_key,
                zswap_state_key,
                attributes,
                ..
            } = action;
            q.push_bind(id)
                .push_bind(transaction_id)
                .push_bind(ContractActionVariant::from(&attributes))
                .push_bind(address)
                .push_bind(state_key)
                .push_bind(zswap_state_key)
                .push_bind(Json(attributes));
        },
        tx,
    )
    .await?;

    save_contract_balances(balances, tx).await
}

/// Save the created unshielded UTXOs, before the spent ones are marked: a UTXO may be created and
/// spent in the same block.
#[trace]
async fn save_created_unshielded_utxos(
    created: Vec<(TransactionId, UnshieldedUtxo)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if !created.is_empty() {
        debug!(utxos:? = created; "saving created unshielded UTXOs");
    }

    const UNSHIELDED_UTXOS_COLUMNS: usize = 9;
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
    execute_chunked(
        Insert(query),
        created,
        max_rows(UNSHIELDED_UTXOS_COLUMNS),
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

            q.push_bind(transaction_id)
                .push_bind(owner)
                .push_bind(token_type)
                .push_bind(U128BeBytes::from(value))
                .push_bind(intent_hash)
                .push_bind(output_index as i64)
                .push_bind(ctime.map(|n| n as i64))
                .push_bind(initial_nonce)
                .push_bind(registered_for_dust_generation);
        },
        tx,
    )
    .await?;

    Ok(())
}

/// The head of the statement marking UTXOs spent, followed by `VALUES` rows of the spending
/// transaction's identifier, the intent hash and the output index, and
/// [SPENT_UNSHIELDED_UTXOS_TAIL].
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
/// The values bound per spent row: the spending transaction's identifier, the intent hash and the
/// output index.
const SPENT_UNSHIELDED_UTXOS_COLUMNS: usize = 3;

/// Mark the given UTXOs spent by the transactions with the given identifiers, in one statement per
/// chunk.
/// Fewer rows updated than given is an error: a UTXO spent that is unknown or already spent.
#[trace]
async fn save_spent_unshielded_utxos(
    spent: &[(TransactionId, UnshieldedUtxo)],
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    if spent.is_empty() {
        return Ok(());
    }

    debug!(utxos:? = spent; "saving spent unshielded UTXOs");

    let rows_affected = execute_chunked(
        Update {
            head: SPENT_UNSHIELDED_UTXOS_HEAD,
            tail: SPENT_UNSHIELDED_UTXOS_TAIL,
        },
        spent,
        max_rows(SPENT_UNSHIELDED_UTXOS_COLUMNS),
        |mut q, (transaction_id, utxo)| {
            q.push_bind(*transaction_id)
                .push_bind(utxo.intent_hash.as_ref())
                .push_bind(utxo.output_index as i64);
        },
        tx,
    )
    .await?;

    if rows_affected != spent.len() as u64 {
        return Err(sqlx::Error::Protocol(format!(
            "expected {} spent UTXOs but updated {rows_affected}: {spent:?}",
            spent.len()
        )));
    }

    Ok(())
}

/// Save the given ledger events, contract events with the id of the emitting `ContractCall` as
/// correlated (ticket #1162), and the indexed fields of the contract events.
#[trace]
async fn save_ledger_events(
    ledger_events: Vec<(
        LedgerEventId,
        TransactionId,
        Option<ContractActionId>,
        LedgerEvent,
    )>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    let indexed_fields = ledger_events
        .iter()
        .filter(|(_, _, _, event)| matches!(event.grouping, LedgerEventGrouping::Contract))
        .flat_map(|(id, _, _, event)| {
            let id = *id;
            event
                .indexable_contract_fields()
                .into_iter()
                .map(move |(name, value)| (id, name, value))
        })
        .collect::<Vec<_>>();

    const LEDGER_EVENTS_COLUMNS: usize = 9;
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
    execute_chunked(
        Insert(query),
        ledger_events,
        max_rows(LEDGER_EVENTS_COLUMNS),
        |mut q, (id, transaction_id, contract_action_id, event)| {
            let LedgerEvent {
                index,
                grouping,
                raw,
                attributes,
                contract_address,
                ..
            } = event;
            q.push_bind(id)
                .push_bind(transaction_id)
                .push_bind(index as i64)
                .push_bind(LedgerEventVariant::from(&attributes))
                .push_bind(grouping)
                .push_bind(raw)
                .push_bind(Json(attributes))
                .push_bind(contract_address)
                .push_bind(contract_action_id);
        },
        tx,
    )
    .await?;

    save_contract_event_indexed_fields(indexed_fields, tx).await
}

/// Save the indexed fields of the given contract events, each under its ledger event's identifier.
#[trace]
async fn save_contract_event_indexed_fields(
    indexed_fields: Vec<(LedgerEventId, &'static str, ByteVec)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const CONTRACT_EVENT_INDEXED_FIELDS_COLUMNS: usize = 3;
    let query = indoc! {"
        INSERT INTO contract_event_indexed_fields (
            ledger_event_id,
            field_name,
            field_value
        )
    "};
    execute_chunked(
        Insert(query),
        indexed_fields,
        max_rows(CONTRACT_EVENT_INDEXED_FIELDS_COLUMNS),
        |mut q, (ledger_event_id, name, value)| {
            q.push_bind(ledger_event_id)
                .push_bind(name)
                .push_bind(value);
        },
        tx,
    )
    .await?;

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
    contract_action_ids: &[ContractActionId],
) -> Vec<Option<ContractActionId>> {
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

/// Save the DUST generations the block's transactions start, then apply their dtime updates, each
/// in one statement per chunk: an update can only follow the start of the generation it updates,
/// in an earlier block or earlier in this one, and the same generation can be updated twice, the
/// later update winning. An update names its generation by its leaf in the epoch's generation
/// tree, as the ledger does, and not by its NIGHT UTXO, which under ledger 8 can back two
/// generations in an epoch. An update matching no stored generation is an error; a unique index
/// rules out one matching more.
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
    generations: Vec<(
        TransactionId,
        i64,
        QualifiedDustOutput,
        DustGenerationInfo,
        u64,
    )>,
    updates: Vec<(i64, u64, u64)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const DUST_GENERATION_INFO_COLUMNS: usize = 12;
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
    execute_chunked(
        Insert(query),
        generations,
        max_rows(DUST_GENERATION_INFO_COLUMNS),
        |mut q, (transaction_id, dust_epoch, output, generation_info, generation_index)| {
            let dtime = (generation_info.dtime != u64::MAX).then_some(generation_info.dtime as i64);
            q.push_bind(generation_info.night_utxo_hash)
                .push_bind(U128BeBytes::from(generation_info.value))
                .push_bind(generation_info.owner)
                .push_bind(generation_info.nonce)
                .push_bind(generation_info.ctime as i64)
                .push_bind(output.mt_index as i64)
                .push_bind(generation_index as i64)
                .push_bind(output.backing_night)
                .push_bind(U128BeBytes::from(output.initial_value))
                .push_bind(dtime)
                .push_bind(transaction_id)
                .push_bind(dust_epoch);
        },
        tx,
    )
    .await?;

    // The last update of each generation: one updated twice in the block keeps the later dtime.
    let updates = updates
        .into_iter()
        .map(|(dust_epoch, generation_index, dtime)| ((dust_epoch, generation_index), dtime))
        .collect::<HashMap<_, _>>()
        .into_iter()
        .collect::<Vec<_>>();

    const DTIME_UPDATES_COLUMNS: usize = 3;
    let head = indoc! {"
        UPDATE dust_generation_info
        SET dtime = updated.column1
        FROM (
    "};
    let tail = indoc! {"
        ) AS updated
        WHERE dust_generation_info.dust_epoch = updated.column2
        AND dust_generation_info.generation_index = updated.column3
    "};
    let rows_affected = execute_chunked(
        Update { head, tail },
        &updates,
        max_rows(DTIME_UPDATES_COLUMNS),
        |mut q, ((dust_epoch, generation_index), dtime)| {
            q.push_bind(*dtime as i64)
                .push_bind(*dust_epoch)
                .push_bind(*generation_index as i64);
        },
        tx,
    )
    .await?;

    if rows_affected != updates.len() as u64 {
        return Err(sqlx::Error::Protocol(format!(
            "expected {} DUST generation dtime updates but updated {rows_affected}",
            updates.len()
        )));
    }

    Ok(())
}

/// Save the DUST nullifiers revealed by the block's regular transactions.
#[trace(properties = { "block_id": "{block_id:?}" })]
async fn save_dust_nullifiers(
    block_id: BlockId,
    dust_nullifiers: Vec<(TransactionId, ByteVec, ByteVec)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const DUST_NULLIFIERS_COLUMNS: usize = 4;
    let query = indoc! {"
        INSERT INTO dust_nullifiers (
            nullifier,
            commitment,
            transaction_id,
            block_id
        )
    "};
    execute_chunked(
        Insert(query),
        dust_nullifiers,
        max_rows(DUST_NULLIFIERS_COLUMNS),
        |mut q, (transaction_id, nullifier, commitment)| {
            q.push_bind(nullifier)
                .push_bind(commitment)
                .push_bind(transaction_id)
                .push_bind(block_id);
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the zswap nullifiers revealed by the block's regular transactions.
#[trace(properties = { "block_id": "{block_id:?}" })]
async fn save_zswap_nullifiers(
    block_id: BlockId,
    zswap_nullifiers: Vec<(TransactionId, ByteVec)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const ZSWAP_NULLIFIERS_COLUMNS: usize = 3;
    let query = indoc! {"
        INSERT INTO zswap_nullifiers (
            transaction_id,
            block_id,
            nullifier
        )
    "};
    execute_chunked(
        Insert(query),
        zswap_nullifiers,
        max_rows(ZSWAP_NULLIFIERS_COLUMNS),
        |mut q, (transaction_id, nullifier)| {
            q.push_bind(transaction_id)
                .push_bind(block_id)
                .push_bind(nullifier);
        },
        tx,
    )
    .await?;

    Ok(())
}

#[trace]
async fn save_contract_balances(
    balances: Vec<(ContractActionId, ContractBalance)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const CONTRACT_BALANCES_COLUMNS: usize = 3;
    let query = indoc! {"
        INSERT INTO contract_balances (
            contract_action_id,
            token_type,
            amount
        )
    "};
    execute_chunked(
        Insert(query),
        balances,
        max_rows(CONTRACT_BALANCES_COLUMNS),
        |mut q, (contract_action_id, balance)| {
            q.push_bind(contract_action_id)
                .push_bind(balance.token_type)
                .push_bind(U128BeBytes::from(balance.amount));
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the identifiers of the regular transactions.
async fn save_identifiers(
    identifiers: Vec<(TransactionId, SerializedTransactionIdentifier)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const TRANSACTION_IDENTIFIERS_COLUMNS: usize = 2;
    let query = indoc! {"
        INSERT INTO transaction_identifiers (
            transaction_id,
            identifier
        )
    "};

    execute_chunked(
        Insert(query),
        identifiers,
        max_rows(TRANSACTION_IDENTIFIERS_COLUMNS),
        |mut q, (transaction_id, identifier)| {
            q.push_bind(transaction_id).push_bind(identifier);
        },
        tx,
    )
    .await?;

    Ok(())
}

#[trace]
async fn save_dust_registration_events(
    events: &[DustRegistrationEvent],
    block_id: BlockId,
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
            .bind(change.block_height)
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
            .bind(change.block_height)
            .bind(change.block_hash.as_ref())
            .bind(change.timestamp as i64)
            .bind(terms_and_conditions.hash.as_ref())
            .bind(&terms_and_conditions.url)
            .execute(&mut **tx)
            .await?;
    }

    Ok(())
}

/// Save the bridge claims of the regular transactions that claim bridged NIGHT.
async fn save_bridge_claims(
    claims: Vec<(TransactionId, BridgeClaim)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const BRIDGE_CLAIMS_COLUMNS: usize = 3;
    let query = indoc! {"
        INSERT INTO bridge_claims (
            transaction_id,
            recipient,
            amount
        )
    "};
    execute_chunked(
        Insert(query),
        claims,
        max_rows(BRIDGE_CLAIMS_COLUMNS),
        |mut q, (transaction_id, claim)| {
            q.push_bind(transaction_id)
                .push_bind(claim.recipient)
                .push_bind(U128BeBytes::from(claim.amount));
        },
        tx,
    )
    .await?;

    Ok(())
}

/// Save the block's bridge events under their identifiers, each with its Substrate event index and
/// the system transaction its handler produced in this block, if any.
#[trace(properties = { "block_id": "{block_id:?}" })]
async fn save_bridge_events(
    block_id: BlockId,
    events: Vec<(BlockEventId, EventIndex, Option<TransactionId>, BridgeEvent)>,
    tx: &mut SqlxTransaction,
) -> Result<(), sqlx::Error> {
    const PROTOCOL_BRIDGE_EVENTS_COLUMNS: usize = 10;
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

    execute_chunked(
        Insert(query),
        &events,
        max_rows(PROTOCOL_BRIDGE_EVENTS_COLUMNS),
        |mut q, (id, event_index, transaction_id, event)| {
            let count = match event {
                BridgeEvent::SubminimalFlushTransfer { count, .. } => Some(*count as i32),
                _ => None,
            };

            q.push_bind(*id)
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

    fn ids(ids: &[u64]) -> Vec<ContractActionId> {
        ids.iter().copied().map(ContractActionId::nth).collect()
    }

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

        let correlated = correlate_contract_action_ids(&events, &actions, &ids(&[10, 20]));
        assert_eq!(
            correlated,
            vec![
                Some(ContractActionId::nth(10)),
                Some(ContractActionId::nth(20))
            ]
        );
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
                correlate_contract_action_ids(&events, &actions, &ids(&[10])),
                vec![Some(ContractActionId::nth(10))]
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
            correlate_contract_action_ids(&events, &actions, &ids(&[10, 20, 30, 40])),
            vec![
                Some(ContractActionId::nth(40)),
                Some(ContractActionId::nth(30)),
                Some(ContractActionId::nth(20)),
                Some(ContractActionId::nth(10))
            ]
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

        let correlated = correlate_contract_action_ids(&events, &actions, &ids(&[10, 20]));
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

        let correlated = correlate_contract_action_ids(&events, &actions, &ids(&[10, 20]));
        assert_eq!(
            correlated,
            vec![
                Some(ContractActionId::nth(20)),
                Some(ContractActionId::nth(10))
            ]
        );
    }

    #[test]
    fn ignores_deploy_actions_and_unmatched_addresses() {
        let actions = vec![deploy_action(&[0x01; 32])];
        let events = vec![
            contract_event(&[0x01; 32], b"foo"),
            contract_event(&[0x03; 32], b"foo"),
        ];

        let correlated = correlate_contract_action_ids(&events, &actions, &ids(&[10]));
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

        let correlated = correlate_contract_action_ids(&events, &actions, &ids(&[10]));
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
                transaction_total,
                contract_action_total,
                block_event_total,
                ledger_event_total
            )
            VALUES ($1, $2, 1000000, $3, 0, X'00', X'00', X'00', 0, 0, 0, 0)
            RETURNING id
        "})
        .bind(hash(height))
        .bind(height)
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
                    ContractActionId::nth(a_latest as u64),
                    LatestContractAction {
                        address: a.to_vec().into(),
                        state_key: Some(vec![0xa2].into()),
                    },
                ),
                (
                    ContractActionId::nth(b_latest as u64),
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
            (
                ContractActionId::nth(a as u64),
                ContractStateTranslation(vec![0xa9].into()),
            ),
            (
                ContractActionId::nth(b as u64),
                ContractStateTranslation(vec![0xa1].into()),
            ),
        ];
        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(
            &translations,
            BlockId::from(fork_block as u32),
            2,
            &mut tx,
        )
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
                ContractActionId::nth(action as u64),
                ContractStateTranslation(vec![0x80, i].into()),
            ));
        }
        let fork_block = insert_block(&pool, 2).await;

        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(
            &translations,
            BlockId::from(fork_block as u32),
            2,
            &mut tx,
        )
        .await
        .expect("insert in three chunks of 2, 2 and 1");
        tx.commit().await.expect("commit");

        let rows = translation_rows(&pool).await;
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|(_, block_id, _)| *block_id == fork_block));
        assert_eq!(rows[3].2, vec![0x80, 3]);

        // A duplicate action and block violates the primary key.
        let mut tx = storage.pool.begin().await.expect("begin");
        let result = save_contract_state_translations(
            &translations[..1],
            BlockId::from(fork_block as u32),
            2,
            &mut tx,
        )
        .await;
        assert!(result.is_err(), "duplicate (action, block) must fail");
        drop(tx);

        assert_eq!(
            translation_rows(&pool).await.len(),
            5,
            "nothing else was committed"
        );

        // Nothing to record is not an error.
        let mut tx = storage.pool.begin().await.expect("begin");
        save_contract_state_translations(&[], BlockId::from(fork_block as u32), 2, &mut tx)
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
        SPENT_UNSHIELDED_UTXOS_HEAD, SPENT_UNSHIELDED_UTXOS_TAIL, TransactionId,
        save_spent_unshielded_utxos, testing::storage,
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
                transaction_total, contract_action_total, block_event_total, ledger_event_total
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
        save_spent_unshielded_utxos(
            &[(TransactionId::nth(0), one), (TransactionId::nth(1), three)],
            &mut tx,
        )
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
        let error = save_spent_unshielded_utxos(
            &[
                (TransactionId::nth(0), one),
                (TransactionId::nth(0), unknown),
            ],
            &mut tx,
        )
        .await;
        assert!(error.is_err());
        drop(tx);
        assert_eq!(spending_transactions(&pool).await, [None, None, None]);

        let mut tx = storage.pool.begin().await.expect("begin");
        save_spent_unshielded_utxos(&[(TransactionId::nth(0), one)], &mut tx)
            .await
            .expect("spend once");
        let error = save_spent_unshielded_utxos(&[(TransactionId::nth(1), one)], &mut tx).await;
        assert!(error.is_err(), "spent twice");
    }
}

#[cfg(test)]
mod save_block_tests {
    use super::testing::storage;
    use crate::domain::{
        Block, ContractAction, RegularTransaction, SystemTransaction, Transaction,
        id::{self, Next},
        node,
        storage::Storage as _,
    };
    use indexer_common::{
        domain::{
            BlockNumber, ByteArray, ByteVec, ContractAttributes, Index, LedgerEvent,
            LedgerEventAttributes, LedgerEventGrouping, ProtocolVersion,
            bridge::BridgeEvent,
            id::{
                BlockEvent as BlockEventId, ContractAction as ContractActionId,
                LedgerEvent as LedgerEventId, Transaction as TransactionId,
            },
        },
        infra::pool::sqlite::SqlitePool,
    };

    const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V2_0(2_000_000);

    fn block(height: BlockNumber, event_count: u32, bridge_event_indices: &[u32]) -> Block {
        Block {
            hash: ByteArray([height as u8 + 1; 32]),
            height,
            protocol_version: PROTOCOL_VERSION,
            parent_hash: ByteArray([height as u8; 32]),
            author: None,
            timestamp: u64::from(height) * 6_000,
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
            zswap_end_index: Default::default(),
            dust_commitment_end_index: 0,
            dust_generation_end_index: 0,
            dust_commitment_merkle_tree_root: vec![0].into(),
            dust_generation_merkle_tree_root: vec![0].into(),
        }
    }

    fn ledger_event(index: Index) -> LedgerEvent {
        LedgerEvent {
            index,
            grouping: LedgerEventGrouping::Zswap,
            raw: vec![0].into(),
            attributes: LedgerEventAttributes::ZswapOutput,
            contract_action_id: None,
            contract_address: None,
        }
    }

    fn contract_action(index: Index) -> ContractAction {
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

    /// Save the given blocks, continuing from the next identifiers and the protocol version stored in the
    /// database, as the chain-indexer does.
    async fn save(storage: &mut super::Storage, blocks: &[(Block, Vec<Transaction>)]) {
        let mut next = storage.get_next_ids().await.expect("get next identifiers");
        let mut parent_protocol_version = storage
            .get_highest_block()
            .await
            .expect("get highest block")
            .map(|(_, protocol_version, _)| protocol_version);
        for (block, transactions) in blocks {
            let new_protocol_version = parent_protocol_version != Some(block.protocol_version);
            parent_protocol_version = Some(block.protocol_version);
            let (block, transactions) =
                id::assign(next, block.clone(), transactions.clone(), vec![0].into());
            next = block.next;
            storage
                .save_block(block, transactions, new_protocol_version, None, &[])
                .await
                .expect("save block");
        }
    }

    /// Every identifier, index and end, in identifier order.
    async fn dump(pool: &SqlitePool) -> Vec<Vec<(i64, i64, i64)>> {
        let queries = [
            "SELECT id, height, transaction_total FROM blocks ORDER BY id",
            "SELECT id, contract_action_total, block_event_total FROM blocks ORDER BY id",
            "SELECT id, ledger_event_total, 0 FROM blocks ORDER BY id",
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

    /// The same chain gives the same identifiers, indices and next identifiers in two fresh
    /// databases, and in one restarted after a block whose last ledger event was not stored, and
    /// identifiers count what the chain emitted.
    #[tokio::test]
    async fn identifiers_are_deterministic_across_databases_and_restarts() {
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
            storage_a
                .get_next_ids()
                .await
                .expect("get next identifiers"),
            Next {
                transaction: TransactionId::nth(6),
                contract_action: ContractActionId::nth(6),
                block_event: BlockEventId::nth(12),
                ledger_event: LedgerEventId::nth(12),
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

    /// A dtime update of a DUST generation that is not stored is an error.
    #[tokio::test]
    async fn a_dtime_update_of_an_unknown_generation_is_an_error() {
        let (_dir, _pool, storage) = storage().await;
        let mut tx = storage.pool.begin().await.expect("begin");
        let result = super::save_dust_generation_info(vec![], vec![(0, 0, 10)], &mut tx).await;
        assert!(
            matches!(
                &result,
                Err(sqlx::Error::Protocol(message))
                    if message == "expected 1 DUST generation dtime updates but updated 0"
            ),
            "{result:?}"
        );
    }

    /// One NIGHT UTXO can back two DUST generations in an epoch, under different owners: both are
    /// stored, and a dtime update applies to the one whose leaf it names.
    #[tokio::test]
    async fn two_generations_of_a_night_utxo_in_an_epoch_are_updated_by_their_leaf() {
        use indexer_common::domain::dust::{DustGenerationInfo, QualifiedDustOutput};

        let generation_info = |owner: u8, dtime| DustGenerationInfo {
            night_utxo_hash: ByteArray([7; 32]),
            value: 1,
            owner: vec![owner].into(),
            nonce: ByteArray([2; 32]),
            ctime: 0,
            dtime,
        };
        let start = |owner: u8, generation_index| LedgerEventAttributes::DustInitialUtxo {
            output: QualifiedDustOutput {
                initial_value: 1,
                owner: vec![owner].into(),
                nonce: ByteArray([3; 32]),
                seq: 0,
                ctime: 0,
                backing_night: ByteArray([7; 32]),
                mt_index: generation_index,
            },
            generation_info: generation_info(owner, u64::MAX),
            generation_index,
        };
        let update = LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info: generation_info(2, 10),
            generation_index: 1,
            tree_insertion_path: vec![0].into(),
        };
        let with_event = |seed, attributes| {
            let mut transaction = regular(seed, (&[], 0), (&[], 1));
            let Transaction::Regular(regular) = &mut transaction else {
                unreachable!("a regular transaction")
            };
            regular.ledger_events = vec![LedgerEvent {
                index: 0,
                grouping: LedgerEventGrouping::Dust,
                raw: vec![0].into(),
                attributes,
                contract_action_id: None,
                contract_address: None,
            }];
            transaction
        };
        let chain = vec![
            (
                block(0, 0, &[]),
                vec![with_event(1, start(1, 0)), with_event(2, start(2, 1))],
            ),
            (block(1, 0, &[]), vec![with_event(3, update)]),
        ];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        let generations = sqlx::query_as::<_, (i64, Vec<u8>, Option<i64>)>(indoc::indoc! {"
            SELECT generation_index, owner, dtime
            FROM dust_generation_info
            ORDER BY generation_index
        "})
        .fetch_all(&*pool)
        .await
        .expect("get generations");
        assert_eq!(generations, [(0, vec![1], None), (1, vec![2], Some(10))]);
    }

    /// A bridge event is linked to the transaction its handler produced, matched by hash: the first
    /// of transactions sharing that hash, and none if no transaction has it.
    #[tokio::test]
    async fn a_bridge_event_is_linked_to_the_first_transaction_with_its_hash() {
        // Bridge events at Substrate event indices 2 and 3 name transactions with hashes [2; 32]
        // and [3; 32]; two transactions have the first, none the second.
        let chain = vec![(
            block(0, 4, &[2, 3]),
            vec![
                regular(1, (&[], 0), (&[], 0)),
                system(2, (&[], 0)),
                system(2, (&[], 0)),
            ],
        )];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        let links = sqlx::query_as::<_, (i64, Option<i64>)>(
            "SELECT event_index, transaction_id FROM protocol_bridge_events ORDER BY id",
        )
        .fetch_all(&*pool)
        .await
        .expect("get bridge events");
        assert_eq!(links, [(2, Some(1)), (3, None)]);
    }

    /// A contract event is stored with the identifier of the call it correlates with, counted
    /// across the chain, so it joins to that call's stored row; an event no call matches is stored
    /// without one.
    #[tokio::test]
    async fn a_contract_event_is_stored_with_the_identifier_of_its_call() {
        let call = |transaction: &mut Transaction| {
            let Transaction::Regular(transaction) = transaction else {
                unreachable!()
            };
            let action = &mut transaction.contract_actions[0];
            action.raw_entry_point = Some(b"foo".to_vec().into());
            action.attributes = ContractAttributes::Call {
                entry_point: "foo".to_owned(),
            };
            transaction.ledger_events = [b"foo".as_slice(), b"bar"]
                .into_iter()
                .enumerate()
                .map(|(index, entry_point)| {
                    LedgerEvent::contract_event(
                        index as Index,
                        vec![0].into(),
                        action.address.clone(),
                        None,
                        LedgerEventAttributes::ContractShieldedSpend {
                            version: 1,
                            entry_point: entry_point.to_vec().into(),
                            nullifier: vec![0; 32].into(),
                        },
                    )
                })
                .collect();
            transaction.ledger_event_count = 2;
        };
        let mut transaction = regular(2, (&[0], 1), (&[], 0));
        call(&mut transaction);
        let chain = vec![(
            block(0, 0, &[]),
            vec![regular(1, (&[0], 1), (&[], 0)), transaction],
        )];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        // Each event's stored action: its transaction and the entry point it calls.
        let links = sqlx::query_as::<_, (Option<i64>, Option<String>)>(indoc::indoc! {"
            SELECT
                contract_actions.transaction_id,
                json_extract(contract_actions.attributes, '$.Call.entry_point')
            FROM ledger_events
            LEFT JOIN contract_actions ON contract_actions.id = ledger_events.contract_action_id
            ORDER BY ledger_events.id
        "})
        .fetch_all(&*pool)
        .await
        .expect("get ledger events");
        assert_eq!(links, [(Some(1), Some("foo".to_owned())), (None, None)]);
    }

    /// Leaf indices restart at the 8 -> 9 fork, which wipes DUST state: a generation of each epoch
    /// is stored at leaf 0, stamped with its transaction's epoch, and a dtime update applies to the
    /// generation of its own epoch only.
    #[tokio::test]
    async fn a_dtime_update_applies_to_the_generation_of_its_epoch() {
        use indexer_common::domain::dust::{DustGenerationInfo, QualifiedDustOutput};

        let generation_info = |owner: u8, dtime| DustGenerationInfo {
            night_utxo_hash: ByteArray([owner; 32]),
            value: 1,
            owner: vec![owner].into(),
            nonce: ByteArray([owner; 32]),
            ctime: 0,
            dtime,
        };
        let start = |owner: u8| LedgerEventAttributes::DustInitialUtxo {
            output: QualifiedDustOutput {
                initial_value: 1,
                owner: vec![owner].into(),
                nonce: ByteArray([owner; 32]),
                seq: 0,
                ctime: 0,
                backing_night: ByteArray([owner; 32]),
                mt_index: 0,
            },
            generation_info: generation_info(owner, u64::MAX),
            generation_index: 0,
        };
        let update = LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info: generation_info(2, 10),
            generation_index: 0,
            tree_insertion_path: vec![0].into(),
        };
        let with_event = |seed, protocol_version, attributes| {
            let mut transaction = regular(seed, (&[], 0), (&[], 1));
            let Transaction::Regular(regular) = &mut transaction else {
                unreachable!("a regular transaction")
            };
            regular.protocol_version = protocol_version;
            regular.ledger_events = vec![LedgerEvent {
                index: 0,
                grouping: LedgerEventGrouping::Dust,
                raw: vec![0].into(),
                attributes,
                contract_action_id: None,
                contract_address: None,
            }];
            transaction
        };
        let ledger_8 = ProtocolVersion::V1_0(1_000_000);
        let chain = vec![
            (
                Block {
                    protocol_version: ledger_8,
                    ..block(0, 0, &[])
                },
                vec![with_event(1, ledger_8, start(1))],
            ),
            (
                block(1, 0, &[]),
                vec![with_event(2, PROTOCOL_VERSION, start(2))],
            ),
            (
                block(2, 0, &[]),
                vec![with_event(3, PROTOCOL_VERSION, update)],
            ),
        ];

        let (_dir, pool, mut storage) = storage().await;
        save(&mut storage, &chain).await;

        let generations = sqlx::query_as::<_, (i64, i64, Vec<u8>, Option<i64>)>(indoc::indoc! {"
            SELECT dust_epoch, generation_index, owner, dtime
            FROM dust_generation_info
            ORDER BY dust_epoch
        "})
        .fetch_all(&*pool)
        .await
        .expect("get generations");
        assert_eq!(
            generations,
            [(0, 0, vec![1], None), (1, 0, vec![2], Some(10))]
        );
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

    /// Save blocks of the given protocol versions from genesis, and return the stored history,
    /// checking it is the same however the indexing is restarted on the way.
    async fn protocol_versions(versions: &[ProtocolVersion]) -> Vec<(i64, i64, i64)> {
        let chain = versions
            .iter()
            .enumerate()
            .map(|(height, version)| {
                let block = Block {
                    protocol_version: *version,
                    ..block(height as BlockNumber, 0, &[])
                };
                (block, vec![])
            })
            .collect::<Vec<_>>();
        let mut histories = vec![];
        for restart_at in 0..=chain.len() {
            let (_dir, pool, mut storage) = storage().await;
            save(&mut storage, &chain[..restart_at]).await;
            let mut restarted = super::Storage::new(pool.clone());
            save(&mut restarted, &chain[restart_at..]).await;
            histories.push(
                sqlx::query_as::<_, (i64, i64, i64)>(
                    "SELECT block_height, protocol_version, ledger_version FROM protocol_versions",
                )
                .fetch_all(&*pool)
                .await
                .expect("get protocol versions"),
            );
        }
        let history = histories.pop().expect("a history");
        assert!(
            histories.iter().all(|other| *other == history),
            "restarts change the history: {histories:?}"
        );
        history
    }

    /// Genesis and every block whose protocol version differs from its parent's start a run.
    #[tokio::test]
    async fn protocol_versions_record_each_run() {
        let v1 = ProtocolVersion::V1_0(1_000_000);
        let v2 = ProtocolVersion::V2_0(2_000_000);
        assert_eq!(
            protocol_versions(&[v1, v1, v2, v2]).await,
            [(0, 1_000_000, 8), (2, 2_000_000, 9)]
        );
    }

    /// A return to an earlier protocol version starts a new run.
    #[tokio::test]
    async fn protocol_versions_record_a_return_to_an_earlier_version() {
        let v2 = ProtocolVersion::V2_0(2_000_000);
        let v3 = ProtocolVersion::V3_0(3_000_000);
        assert_eq!(
            protocol_versions(&[v2, v3, v3, v2]).await,
            [(0, 2_000_000, 9), (1, 3_000_000, 10), (3, 2_000_000, 9)]
        );
    }
}
