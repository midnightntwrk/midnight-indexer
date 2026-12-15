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

//! Saving blocks whose unshielded UTXOs reuse an `(intent_hash, output_index)` identifier, on
//! both storage backends.
//!
//! A UTXO identifier is not unique over the life of the chain: once the UTXO is spent, a later
//! transaction may create a UTXO with the same identifier. Spent UTXOs are kept as history, so
//! the second lifetime must be stored next to the first, and indexing must advance past it.
//! Two unspent UTXOs with the same identifier remain an error.
//!
//! Both lifetimes also share the initial nonce, which keys the DUST generation of the backing
//! NIGHT. Its DUST rows must follow the ledger's events for that nonce.

use crate::{
    domain::{Block, RegularTransaction, Transaction, storage::Storage as _},
    infra::storage::Storage,
};
use indexer_common::domain::{
    ByteArray, IntentHash, LedgerEvent, LedgerEventAttributes, LedgerEventGrouping, Nonce,
    ProtocolVersion, TransactionHash, TransactionResult, UnshieldedUtxo,
    dust::{DustGenerationInfo, QualifiedDustOutput},
};
use std::{any::Any, collections::BTreeSet};

/// The identifier shared by both lifetimes.
const H: IntentHash = ByteArray([1; 32]);
/// An unrelated identifier.
const H_OTHER: IntentHash = ByteArray([2; 32]);
/// Protocol 2.1, ledger v9.
const PROTOCOL_VERSION: u32 = 2_001_000;

#[cfg(feature = "standalone")]
type Pool = indexer_common::infra::pool::sqlite::SqlitePool;
#[cfg(feature = "cloud")]
type Pool = indexer_common::infra::pool::postgres::PostgresPool;

/// The last migration whose schema keeps a UTXO identifier unique among spent UTXOs too.
const LAST_MIGRATION_WITH_IDENTIFIER_CONSTRAINT: i64 = 13;

/// The index backing that identifier constraint.
#[cfg(feature = "standalone")]
const IDENTIFIER_CONSTRAINT_INDEX: &str = "sqlite_autoindex_unshielded_utxos_1";
#[cfg(feature = "cloud")]
const IDENTIFIER_CONSTRAINT_INDEX: &str = "unshielded_utxos_intent_hash_output_index_key";

/// A block creating a UTXO whose identifier belongs to a spent UTXO is saved.
#[tokio::test]
async fn a_spent_utxo_identifier_recreated_by_a_later_transaction_is_saved() {
    let (_db, _pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    let result = save(&mut storage, 3, &[transaction(3, &[utxo(H)], &[])]).await;

    assert!(
        result.is_ok(),
        "block 3 recreating the spent (H, 0) must be saved: {result:?}"
    );
    assert_eq!(highest_height(&storage).await, Some(3));
}

/// Indexing advances past a block recreating a spent UTXO identifier: retrying it, as the
/// indexer does, does not leave the highest stored block behind.
#[tokio::test]
async fn indexing_advances_past_a_block_recreating_a_spent_utxo_identifier() {
    let (_db, _pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    let block_3 = [transaction(3, &[utxo(H)], &[])];
    let mut errors = Vec::new();
    for _ in 0..3 {
        match save(&mut storage, 3, &block_3).await {
            Ok(_) => break,
            Err(error) => errors.push(error.to_string()),
        }
    }

    assert_eq!(
        highest_height(&storage).await,
        Some(3),
        "block 3 not saved after {} attempts, errors: {errors:#?}",
        errors.len()
    );
}

/// The second lifetime of an identifier can be spent, and spending it leaves the first lifetime
/// as it was.
#[tokio::test]
async fn a_recreated_utxo_is_spendable_and_the_spent_one_keeps_its_history() {
    let (_db, pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    save(&mut storage, 3, &[transaction(3, &[utxo(H)], &[])])
        .await
        .expect("block 3 recreates (H, 0)");
    save(&mut storage, 4, &[transaction(4, &[], &[utxo(H)])])
        .await
        .expect("block 4 spends the recreated (H, 0)");

    let mut ids = Vec::new();
    for seed in 1..=4 {
        ids.push(transaction_id(&pool, seed).await);
    }
    assert_eq!(
        lifetimes(&pool, H).await,
        [(ids[0], Some(ids[1])), (ids[2], Some(ids[3]))],
        "each lifetime of (H, 0) is created and spent by its own transactions"
    );
}

/// A later block repeating the transaction which created a spent UTXO, hash included, recreates
/// the UTXO: the repeat is a transaction of its own, and the UTXO it creates is unspent.
#[tokio::test]
async fn a_utxo_recreated_by_a_repeated_transaction_is_unspent_and_its_own() {
    let (_db, pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    save(&mut storage, 3, &[transaction(1, &[utxo(H)], &[])])
        .await
        .expect("block 3 repeats transaction 1, recreating (H, 0)");

    let ids_1 = transaction_ids(&pool, 1).await;
    assert_eq!(
        ids_1.len(),
        2,
        "transaction 1 and its repeat are both saved"
    );
    let id_2 = transaction_id(&pool, 2).await;
    assert_eq!(
        lifetimes(&pool, H).await,
        [(ids_1[0], Some(id_2)), (ids_1[1], None)],
        "the recreated (H, 0) is created by the repeat and unspent"
    );
}

/// Two unspent UTXOs with the same identifier are an error, and the block is not saved.
#[tokio::test]
async fn an_unspent_utxo_identifier_cannot_be_created_again() {
    let (_db, pool, mut storage) = storage().await;
    save(&mut storage, 1, &[transaction(1, &[utxo(H)], &[])])
        .await
        .expect("block 1 creates (H, 0)");

    let result = save(&mut storage, 2, &[transaction(2, &[utxo(H)], &[])]).await;

    assert!(
        result.is_err(),
        "block 2 creating the unspent (H, 0) again must fail"
    );
    assert_eq!(highest_height(&storage).await, Some(1));
    let id_1 = transaction_id(&pool, 1).await;
    assert_eq!(lifetimes(&pool, H).await, [(id_1, None)]);
}

/// A block creating an unrelated identifier after a spend is saved.
#[tokio::test]
async fn a_new_utxo_identifier_after_a_spend_is_saved() {
    let (_db, pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    save(&mut storage, 3, &[transaction(3, &[utxo(H_OTHER)], &[])])
        .await
        .expect("block 3 creates (H_OTHER, 0)");

    assert_eq!(highest_height(&storage).await, Some(3));
    let id_3 = transaction_id(&pool, 3).await;
    assert_eq!(lifetimes(&pool, H_OTHER).await, [(id_3, None)]);
}

/// A block which fails part way leaves none of its rows behind: here its first transaction is
/// written and its second creates an unspent identifier again.
#[tokio::test]
async fn a_failed_block_leaves_no_rows() {
    let (_db, pool, mut storage) = storage().await;
    save(&mut storage, 1, &[transaction(1, &[utxo(H)], &[])])
        .await
        .expect("block 1 creates (H, 0)");
    let before = row_counts(&pool).await;

    let result = save(
        &mut storage,
        2,
        &[
            transaction(2, &[utxo(H_OTHER)], &[]),
            transaction(3, &[utxo(H)], &[]),
        ],
    )
    .await;

    assert!(result.is_err(), "block 2 must fail");
    assert_eq!(row_counts(&pool).await, before);
}

/// A UTXO identifier recreated after the owner registered for DUST generation: the second
/// lifetime starts the only DUST generation for the shared initial nonce, and spending it ends
/// that generation.
#[tokio::test]
async fn a_recreated_utxo_starts_and_ends_its_own_dust_generation() {
    let (_db, pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    save(
        &mut storage,
        3,
        &[dust_transaction(
            3,
            &[registered_utxo(H)],
            &[],
            [dust_initial_utxo(H, 3)],
        )],
    )
    .await
    .expect("block 3 recreates (H, 0) and starts its DUST generation");
    save(
        &mut storage,
        4,
        &[dust_transaction(
            4,
            &[],
            &[registered_utxo(H)],
            [dust_dtime_update(H, 4)],
        )],
    )
    .await
    .expect("block 4 spends the recreated (H, 0) and ends its DUST generation");

    assert_eq!(registrations(&pool, H).await, [false, true]);
    assert_eq!(generations(&pool, H).await, [(0, Some(4))]);
}

/// A UTXO identifier recreated after the owner deregistered from DUST generation: the ledger
/// starts no new generation, and spending the second lifetime updates the first lifetime's
/// generation, which the stored generation follows.
#[tokio::test]
async fn a_recreated_utxo_spend_updates_the_first_lifetimes_dust_generation() {
    let (_db, pool, mut storage) = storage().await;
    save(
        &mut storage,
        1,
        &[dust_transaction(
            1,
            &[registered_utxo(H)],
            &[],
            [dust_initial_utxo(H, 1)],
        )],
    )
    .await
    .expect("block 1 creates (H, 0) and starts its DUST generation");
    save(
        &mut storage,
        2,
        &[dust_transaction(
            2,
            &[],
            &[registered_utxo(H)],
            [dust_dtime_update(H, 2)],
        )],
    )
    .await
    .expect("block 2 spends (H, 0) and ends its DUST generation");

    save(
        &mut storage,
        3,
        &[transaction(3, &[registered_utxo(H)], &[])],
    )
    .await
    .expect("block 3 recreates (H, 0) without a DUST generation");
    save(
        &mut storage,
        4,
        &[dust_transaction(
            4,
            &[],
            &[registered_utxo(H)],
            [dust_dtime_update(H, 4)],
        )],
    )
    .await
    .expect("block 4 spends the recreated (H, 0)");

    assert_eq!(registrations(&pool, H).await, [true, true]);
    assert_eq!(generations(&pool, H).await, [(0, Some(4))]);
}

/// An identifier recurring after each spend: every lifetime is saved, and each spend marks only
/// the lifetime unspent at that point.
#[tokio::test]
async fn a_utxo_identifier_recurring_after_each_spend_keeps_every_lifetime() {
    let (_db, pool, mut storage) = storage().await;

    for seed in 1..=6 {
        let block = if seed % 2 == 1 {
            transaction(seed, &[utxo(H)], &[])
        } else {
            transaction(seed, &[], &[utxo(H)])
        };
        save(&mut storage, seed.into(), &[block])
            .await
            .unwrap_or_else(|error| panic!("block {seed} must be saved: {error}"));
    }

    let mut ids = Vec::new();
    for seed in 1..=6 {
        ids.push(transaction_id(&pool, seed).await);
    }
    assert_eq!(
        lifetimes(&pool, H).await,
        [
            (ids[0], Some(ids[1])),
            (ids[2], Some(ids[3])),
            (ids[4], Some(ids[5]))
        ],
        "each lifetime of (H, 0) is created and spent by its own transactions"
    );
}

/// UTXOs saved before identifiers became unique only among unspent UTXOs survive the migration
/// unchanged. Afterwards a spent identifier can be created again, an unspent one cannot.
#[tokio::test]
async fn existing_utxos_survive_the_migration_and_only_unspent_identifiers_stay_unique() {
    let (_db, pool) = unmigrated_pool().await;
    migrate_through(&pool, LAST_MIGRATION_WITH_IDENTIFIER_CONSTRAINT).await;
    let mut storage = Storage::new(pool.clone());
    save(
        &mut storage,
        1,
        &[transaction(1, &[utxo(H), utxo(H_OTHER)], &[])],
    )
    .await
    .expect("block 1 creates (H, 0) and (H_OTHER, 0)");
    save(&mut storage, 2, &[transaction(2, &[], &[utxo(H)])])
        .await
        .expect("block 2 spends (H, 0)");
    // Ids a copy without them would not recreate, unlike the 1 and 2 of a fresh table.
    sqlx::query("UPDATE unshielded_utxos SET id = id * 10")
        .execute(&*pool)
        .await
        .expect("spread UTXO ids");
    let before = utxo_rows(&pool).await;
    assert_eq!(before.iter().map(|row| row.0).collect::<Vec<_>>(), [10, 20]);

    migrate(&pool).await;

    assert_eq!(utxo_rows(&pool).await, before);
    save(&mut storage, 3, &[transaction(3, &[utxo(H)], &[])])
        .await
        .expect("block 3 recreates the spent (H, 0)");
    let result = save(&mut storage, 4, &[transaction(4, &[utxo(H_OTHER)], &[])]).await;
    assert!(
        result.is_err(),
        "block 4 creating the unspent (H_OTHER, 0) again must fail"
    );
    assert_eq!(highest_height(&storage).await, Some(3));
}

/// The update marking a UTXO spent can look it up by its identifier among the unspent UTXOs.
#[tokio::test]
async fn the_spend_update_uses_the_live_key() {
    let (_db, pool, mut storage) = storage().await;
    create_and_spend(&mut storage).await;

    let plan = spend_update_plan(&pool).await;

    assert!(
        plan.contains("unshielded_utxos_live_key"),
        "the spend update must use unshielded_utxos_live_key: {plan}"
    );
}

/// The migration replaces the index of the identifier constraint with
/// `unshielded_utxos_live_key` and keeps every other index.
#[tokio::test]
async fn the_migration_keeps_the_index_count() {
    let (_db, pool) = unmigrated_pool().await;
    migrate_through(&pool, LAST_MIGRATION_WITH_IDENTIFIER_CONSTRAINT).await;
    let before = index_names(&pool).await;

    migrate(&pool).await;

    let after = index_names(&pool).await;
    assert_eq!(
        before.difference(&after).collect::<Vec<_>>(),
        [IDENTIFIER_CONSTRAINT_INDEX]
    );
    assert_eq!(
        after.difference(&before).collect::<Vec<_>>(),
        ["unshielded_utxos_live_key"]
    );
}

/// A migrated database, the pool over it, and a `Storage` over the pool. The first element keeps
/// the database alive.
async fn storage() -> (Box<dyn Any>, Pool, Storage) {
    let (db, pool) = unmigrated_pool().await;
    migrate(&pool).await;
    let storage = Storage::new(pool.clone());
    (db, pool, storage)
}

/// An empty, unmigrated database and the pool over it. The first element keeps the database
/// alive.
#[cfg(feature = "standalone")]
async fn unmigrated_pool() -> (Box<dyn Any>, Pool) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let url = dir.path().join("indexer.sqlite").display().to_string();
    let pool = Pool::new(indexer_common::infra::pool::sqlite::Config::with_url(url))
        .await
        .expect("create pool");
    (Box::new(dir), pool)
}

/// An empty, unmigrated database and the pool over it. The first element keeps the database
/// alive.
#[cfg(feature = "cloud")]
async fn unmigrated_pool() -> (Box<dyn Any>, Pool) {
    let (container, pool) = indexer_common::testing::postgres_pool()
        .await
        .expect("start Postgres");
    (Box::new(container), pool)
}

/// Run all migrations.
async fn migrate(pool: &Pool) {
    #[cfg(feature = "standalone")]
    let result = indexer_common::infra::migrations::sqlite::run(pool).await;
    #[cfg(feature = "cloud")]
    let result = indexer_common::infra::migrations::postgres::run(pool).await;
    result.expect("run migrations");
}

/// Run the migrations up to and including the given version.
async fn migrate_through(pool: &Pool, version: i64) {
    #[cfg(feature = "standalone")]
    let result = indexer_common::infra::migrations::sqlite::run_through(pool, version).await;
    #[cfg(feature = "cloud")]
    let result = indexer_common::infra::migrations::postgres::run_through(pool, version).await;
    result.unwrap_or_else(|error| panic!("run migrations through {version}: {error}"));
}

/// An unshielded UTXO with the given identifier. Both lifetimes of an identifier carry the same
/// owner, value and initial nonce, as two identical claims would.
fn utxo(intent_hash: IntentHash) -> UnshieldedUtxo {
    UnshieldedUtxo {
        owner: ByteArray([3; 32]),
        token_type: Default::default(),
        value: 100,
        intent_hash,
        output_index: 0,
        ctime: Some(1),
        initial_nonce: initial_nonce(intent_hash),
        registered_for_dust_generation: false,
    }
}

/// The initial nonce of the UTXO with the given identifier.
fn initial_nonce(intent_hash: IntentHash) -> Nonce {
    ByteArray(intent_hash.0.map(|b| b ^ 0xff))
}

/// The UTXO with the given identifier, registered for DUST generation.
fn registered_utxo(intent_hash: IntentHash) -> UnshieldedUtxo {
    UnshieldedUtxo {
        registered_for_dust_generation: true,
        ..utxo(intent_hash)
    }
}

/// The DUST generation backed by the UTXO with the given identifier, at generation index 0,
/// ending at `dtime` (`u64::MAX` while generating).
fn generation_info(intent_hash: IntentHash, dtime: u64) -> DustGenerationInfo {
    DustGenerationInfo {
        night_utxo_hash: initial_nonce(intent_hash),
        value: 100,
        owner: vec![4; 32].into(),
        nonce: initial_nonce(intent_hash),
        ctime: 0,
        dtime,
    }
}

/// The ledger event starting the DUST generation backed by the UTXO with the given identifier.
fn dust_initial_utxo(intent_hash: IntentHash, ctime: u64) -> LedgerEvent {
    LedgerEvent {
        grouping: LedgerEventGrouping::Dust,
        raw: vec![5].into(),
        attributes: LedgerEventAttributes::DustInitialUtxo {
            output: QualifiedDustOutput {
                initial_value: 0,
                owner: vec![4; 32].into(),
                nonce: ByteArray([6; 32]),
                seq: 0,
                ctime,
                backing_night: initial_nonce(intent_hash),
                mt_index: 0,
            },
            generation_info: DustGenerationInfo {
                ctime,
                ..generation_info(intent_hash, u64::MAX)
            },
            generation_index: 0,
        },
        contract_action_id: None,
        contract_address: None,
    }
}

/// The ledger event ending, at `dtime`, the DUST generation backed by the UTXO with the given
/// identifier.
fn dust_dtime_update(intent_hash: IntentHash, dtime: u64) -> LedgerEvent {
    LedgerEvent {
        grouping: LedgerEventGrouping::Dust,
        raw: vec![7].into(),
        attributes: LedgerEventAttributes::DustGenerationDtimeUpdate {
            generation_info: generation_info(intent_hash, dtime),
            generation_index: 0,
            tree_insertion_path: Default::default(),
        },
        contract_action_id: None,
        contract_address: None,
    }
}

/// A transaction with the given hash seed which creates and spends the given UTXOs.
fn transaction(seed: u8, created: &[UnshieldedUtxo], spent: &[UnshieldedUtxo]) -> Transaction {
    dust_transaction(seed, created, spent, [])
}

/// A transaction with the given hash seed which creates and spends the given UTXOs and emits
/// the given DUST ledger events.
fn dust_transaction(
    seed: u8,
    created: &[UnshieldedUtxo],
    spent: &[UnshieldedUtxo],
    dust_events: impl IntoIterator<Item = LedgerEvent>,
) -> Transaction {
    let zswap_event = LedgerEvent {
        grouping: LedgerEventGrouping::Zswap,
        raw: vec![seed].into(),
        attributes: LedgerEventAttributes::ZswapOutput,
        contract_action_id: None,
        contract_address: None,
    };
    Transaction::Regular(Box::new(RegularTransaction {
        hash: transaction_hash(seed),
        protocol_version: protocol_version(),
        raw: vec![seed].into(),
        identifiers: vec![vec![seed].into()],
        contract_actions: Default::default(),
        paid_fees: 0,
        estimated_fees: 0,
        transaction_result: TransactionResult::Success,
        zswap_merkle_tree_root: Default::default(),
        zswap_start_index: 0,
        zswap_end_index: 0,
        dust_commitment_start_index: 0,
        dust_commitment_end_index: 0,
        dust_generation_start_index: 0,
        dust_generation_end_index: 0,
        created_unshielded_utxos: created.to_vec(),
        spent_unshielded_utxos: spent.to_vec(),
        ledger_events: [zswap_event].into_iter().chain(dust_events).collect(),
        bridge_claim: None,
    }))
}

fn transaction_hash(seed: u8) -> TransactionHash {
    ByteArray([seed; 32])
}

fn protocol_version() -> ProtocolVersion {
    PROTOCOL_VERSION.try_into().expect("valid protocol version")
}

/// The block at the given height, its hash and parent hash derived from the height.
fn block(height: u64) -> Block {
    let hash = |height: u64| ByteArray([height as u8 + 100; 32]);
    Block {
        hash: hash(height),
        height,
        protocol_version: protocol_version(),
        parent_hash: hash(height.saturating_sub(1)),
        author: None,
        timestamp: height * 6_000,
        dust_registration_events: Default::default(),
        bridge_events: Default::default(),
        zswap_merkle_tree_root: Default::default(),
        ledger_parameters: Default::default(),
        zswap_end_index: 0,
        dust_commitment_end_index: 0,
        dust_generation_end_index: 0,
        dust_commitment_merkle_tree_root: Default::default(),
        dust_generation_merkle_tree_root: Default::default(),
    }
}

/// Save the block at the given height with the given transactions.
async fn save(
    storage: &mut Storage,
    height: u64,
    transactions: &[Transaction],
) -> Result<Option<u64>, sqlx::Error> {
    storage
        .save_block(
            &block(height),
            transactions,
            &[],
            &Default::default(),
            None,
            &[],
        )
        .await
}

/// Blocks 1 and 2: transaction 1 creates the UTXO `(H, 0)`, transaction 2 spends it.
async fn create_and_spend(storage: &mut Storage) {
    save(storage, 1, &[transaction(1, &[utxo(H)], &[])])
        .await
        .expect("block 1 creates (H, 0)");
    save(storage, 2, &[transaction(2, &[], &[utxo(H)])])
        .await
        .expect("block 2 spends (H, 0)");
}

/// The height of the highest saved block.
async fn highest_height(storage: &Storage) -> Option<u64> {
    storage
        .get_highest_block()
        .await
        .expect("get highest block")
        .map(|(block, _, _)| block.height)
}

/// The id of the transaction with the given hash seed.
async fn transaction_id(pool: &Pool, seed: u8) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT id FROM transactions WHERE hash = $1")
        .bind(transaction_hash(seed).as_ref())
        .fetch_one(&**pool)
        .await
        .expect("get transaction id")
}

/// The ids of every transaction with the given hash seed, in insertion order.
async fn transaction_ids(pool: &Pool, seed: u8) -> Vec<i64> {
    sqlx::query_scalar::<_, i64>("SELECT id FROM transactions WHERE hash = $1 ORDER BY id")
        .bind(transaction_hash(seed).as_ref())
        .fetch_all(&**pool)
        .await
        .expect("get transaction ids")
}

/// `(creating_transaction_id, spending_transaction_id)` of every UTXO with the given
/// identifier, in insertion order.
async fn lifetimes(pool: &Pool, intent_hash: IntentHash) -> Vec<(i64, Option<i64>)> {
    let query = indoc::indoc! {"
        SELECT creating_transaction_id, spending_transaction_id
        FROM unshielded_utxos
        WHERE intent_hash = $1
        AND output_index = 0
        ORDER BY id
    "};
    sqlx::query_as::<_, (i64, Option<i64>)>(query)
        .bind(intent_hash.as_ref())
        .fetch_all(&**pool)
        .await
        .expect("get UTXO lifetimes")
}

/// `registered_for_dust_generation` of every UTXO with the given identifier, in insertion order.
async fn registrations(pool: &Pool, intent_hash: IntentHash) -> Vec<bool> {
    let query = indoc::indoc! {"
        SELECT registered_for_dust_generation
        FROM unshielded_utxos
        WHERE intent_hash = $1
        AND output_index = 0
        ORDER BY id
    "};
    sqlx::query_scalar::<_, bool>(query)
        .bind(intent_hash.as_ref())
        .fetch_all(&**pool)
        .await
        .expect("get UTXO registrations")
}

/// `(generation_index, dtime)` of every DUST generation backed by the UTXO with the given
/// identifier, in insertion order.
async fn generations(pool: &Pool, intent_hash: IntentHash) -> Vec<(i64, Option<i64>)> {
    let query = indoc::indoc! {"
        SELECT generation_index, dtime
        FROM dust_generation_info
        WHERE night_utxo_hash = $1
        ORDER BY id
    "};
    sqlx::query_as::<_, (i64, Option<i64>)>(query)
        .bind(initial_nonce(intent_hash).as_ref())
        .fetch_all(&**pool)
        .await
        .expect("get DUST generations")
}

/// Row counts of the tables a block writes to.
async fn row_counts(pool: &Pool) -> Vec<(&'static str, i64)> {
    let tables = [
        "blocks",
        "transactions",
        "regular_transactions",
        "unshielded_utxos",
        "ledger_events",
    ];
    let mut counts = Vec::with_capacity(tables.len());
    for table in tables {
        let count = sqlx::query_scalar::<_, i64>(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&**pool)
            .await
            .expect("count rows");
        counts.push((table, count));
    }
    counts
}

/// Every column of an unshielded UTXO row.
type UtxoRow = (
    i64,
    i64,
    Option<i64>,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    i64,
    Option<i64>,
    Vec<u8>,
    bool,
);

/// Every column of every unshielded UTXO, in id order.
async fn utxo_rows(pool: &Pool) -> Vec<UtxoRow> {
    let query = indoc::indoc! {"
        SELECT
            id,
            creating_transaction_id,
            spending_transaction_id,
            owner,
            token_type,
            value,
            intent_hash,
            output_index,
            ctime,
            initial_nonce,
            registered_for_dust_generation
        FROM unshielded_utxos
        ORDER BY id
    "};
    sqlx::query_as::<_, UtxoRow>(query)
        .fetch_all(&**pool)
        .await
        .expect("get UTXO rows")
}

/// The query plan of the update in `save_spent_unshielded_utxos` marking `(H, 0)` spent.
#[cfg(feature = "standalone")]
async fn spend_update_plan(pool: &Pool) -> String {
    let query = indoc::indoc! {"
        EXPLAIN QUERY PLAN
        UPDATE unshielded_utxos
        SET spending_transaction_id = $1
        WHERE intent_hash = $2
        AND output_index = $3
        AND spending_transaction_id IS NULL
    "};
    sqlx::query_as::<_, (i64, i64, i64, String)>(query)
        .bind(1_i64)
        .bind(H.as_ref())
        .bind(0_i64)
        .fetch_all(&**pool)
        .await
        .expect("explain the spend update")
        .into_iter()
        .map(|(_, _, _, detail)| detail)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The query plan of the update in `save_spent_unshielded_utxos` marking `(H, 0)` spent.
///
/// Sequential scans are disabled for the session, because the planner prefers them on a table
/// this small: the plan shows the index is usable, not that it is chosen at any table size.
#[cfg(feature = "cloud")]
async fn spend_update_plan(pool: &Pool) -> String {
    let mut connection = pool.acquire().await.expect("acquire connection");
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *connection)
        .await
        .expect("disable sequential scans");
    let query = indoc::indoc! {"
        EXPLAIN
        UPDATE unshielded_utxos
        SET spending_transaction_id = 1
        WHERE (intent_hash, output_index) IN (
            SELECT * FROM UNNEST(ARRAY[$1::BYTEA], ARRAY[0::BIGINT])
        )
        AND spending_transaction_id IS NULL
    "};
    sqlx::query_scalar::<_, String>(query)
        .bind(H.as_ref())
        .fetch_all(&mut *connection)
        .await
        .expect("explain the spend update")
        .join("\n")
}

/// The names of the indexes on `unshielded_utxos`.
async fn index_names(pool: &Pool) -> BTreeSet<String> {
    #[cfg(feature = "standalone")]
    let query = indoc::indoc! {"
        SELECT name
        FROM sqlite_master
        WHERE type = 'index'
        AND tbl_name = 'unshielded_utxos'
    "};
    #[cfg(feature = "cloud")]
    let query = indoc::indoc! {"
        SELECT indexname
        FROM pg_indexes
        WHERE tablename = 'unshielded_utxos'
    "};
    sqlx::query_scalar::<_, String>(query)
        .fetch_all(&**pool)
        .await
        .expect("get index names")
        .into_iter()
        .collect()
}
