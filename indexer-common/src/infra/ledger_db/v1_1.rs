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

pub(crate) mod pinning;

use crate::{error::StdErrorExt, infra::pool::sqlite::SqlitePool};
use derive_more::Debug;
use futures::TryStreamExt;
use indoc::indoc;
use midnight_serialize_v1::{Deserializable, Serializable};
use midnight_storage_core_v1::{
    DefaultHasher, WellBehavedHasher,
    arena::ArenaHash,
    backend::OnDiskObject,
    db::{
        DB, DummyArbitrary,
        Update::{self, DeleteNode, InsertNode, SetRootCount},
    },
};
#[cfg(test)]
use midnight_storage_core_v1::{Storage, storable::SMALL_OBJECT_LIMIT};
use sqlx::QueryBuilder;
use std::{
    collections::{HashMap, HashSet},
    future::ready,
};
use tokio::{runtime::Handle, task::block_in_place};

// Keys per SQLite `DELETE … IN (…)`, one bind each.
const BATCH_DELETE_SIZE: usize = SQLITE_MAX_BINDS;
// Rows per SQLite `INSERT … VALUES`, two binds each.
const BATCH_INSERT_SIZE: usize = SQLITE_MAX_BINDS / 2;
// SQLite's maximum number of binds per statement.
const SQLITE_MAX_BINDS: usize = 32_766;

type SqlxTransaction = sqlx::Transaction<'static, sqlx::Sqlite>;

#[derive(Debug)]
pub struct LedgerDb {
    pool: SqlitePool,
}

impl LedgerDb {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// The number of gc roots, counted in the database rather than read back as [DB::get_roots]
    /// does.
    ///
    /// Only root counts flushed to the database are seen: unlike storage-core's backend
    /// `get_roots`, this does not apply changes still pending in its write cache, e.g. an unpersist
    /// since the last flush.
    pub fn root_count(&self) -> usize {
        block_in_place(|| {
            Handle::current().block_on(async {
                let count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ledger_db_roots")
                    .fetch_one(&*self.pool)
                    .await
                    .unwrap_or_panic("cannot count roots");

                count as usize
            })
        })
    }
}

impl DB for LedgerDb {
    type Hasher = DefaultHasher;
    type ScanResumeHandle = ArenaHash<DefaultHasher>;

    fn get_node(&self, key: &ArenaHash<Self::Hasher>) -> Option<OnDiskObject<Self::Hasher>> {
        get_node(&self.pool, key)
    }

    fn insert_node(&mut self, key: ArenaHash<Self::Hasher>, object: OnDiskObject<Self::Hasher>) {
        block_in_place(|| {
            Handle::current().block_on(async {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .unwrap_or_panic("begin transaction for insert node");

                let mut ser_object = Vec::with_capacity(object.serialized_size());
                Serializable::serialize(&object, &mut ser_object)
                    .unwrap_or_panic("cannot serialize object");

                let query = indoc! {"
                    INSERT INTO ledger_db_nodes (
                        key,
                        object
                    )
                    VALUES (
                        $1,
                        $2
                    )
                    ON CONFLICT (key) DO UPDATE
                    SET object = EXCLUDED.object
                "};

                sqlx::query(query)
                    .bind(key.0.as_slice())
                    .bind(ser_object.as_slice())
                    .execute(&mut *tx)
                    .await
                    .unwrap_or_panic("cannot insert node");

                tx.commit()
                    .await
                    .unwrap_or_panic("commit transaction for insert node");
            })
        })
    }

    fn delete_node(&mut self, key: &ArenaHash<Self::Hasher>) {
        block_in_place(|| {
            Handle::current().block_on(async {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .unwrap_or_panic("begin transaction for delete node");

                delete_node(&mut tx, key).await;

                tx.commit()
                    .await
                    .unwrap_or_panic("commit transaction for delete node");
                pinning::remove_pinned([key]);
            })
        })
    }

    fn batch_update<I>(&mut self, updates: I)
    where
        I: Iterator<Item = (ArenaHash<Self::Hasher>, Update<Self::Hasher>)>,
    {
        block_in_place(|| {
            Handle::current().block_on(async {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .unwrap_or_panic("begin transaction for batch update");

                // Consecutive inserts and consecutive deletes are each sent in batches. Flushing one
                // buffer before the other grows keeps the updates in their original order.
                let mut inserts = Vec::new();
                let mut deletes = Vec::new();
                let mut root_counts = Vec::new();
                // The pins of this flush, which leave the queue once it is committed.
                let mut pinning = pinning::Pinning::default();

                for (key, update) in updates {
                    match update {
                        InsertNode(object) => {
                            flush_deletes(&mut tx, &mut deletes).await;
                            inserts.push((key, object));
                        }
                        // A flush that deletes pins nothing as written.
                        DeleteNode => {
                            pinning.evict(&key);
                            flush_inserts(&mut tx, &mut inserts, &HashSet::new()).await;
                            deletes.push(key);
                        }
                        // Root counts live in `ledger_db_roots`, which no node insert or delete
                        // touches, so they are written together after the nodes.
                        SetRootCount(count) => root_counts.push((key, count)),
                    }
                }

                let pinned = pinning.nodes(&inserts);
                flush_inserts(&mut tx, &mut inserts, pinned).await;
                flush_deletes(&mut tx, &mut deletes).await;
                let pinned = pinning.roots(&root_counts);
                flush_root_counts(&mut tx, root_counts, pinned).await;

                tx.commit()
                    .await
                    .unwrap_or_panic("commit transaction for batch update");
                pinning.commit();
            })
        })
    }

    fn batch_get_nodes<I>(
        &self,
        keys: I,
    ) -> Vec<(ArenaHash<Self::Hasher>, Option<OnDiskObject<Self::Hasher>>)>
    where
        I: Iterator<Item = ArenaHash<Self::Hasher>>,
    {
        batch_get_nodes(&self.pool, keys)
    }

    fn get_root_count(&self, key: &ArenaHash<Self::Hasher>) -> u32 {
        block_in_place(|| {
            Handle::current()
                .block_on(get_root_count(&self.pool, key))
                .unwrap_or_panic("cannot get root count")
        })
    }

    fn set_root_count(&mut self, key: ArenaHash<Self::Hasher>, count: u32) {
        block_in_place(|| {
            Handle::current().block_on(async {
                let mut tx = self
                    .pool
                    .begin()
                    .await
                    .unwrap_or_panic("begin transaction for set root count");

                set_root_count(&mut tx, key, count).await;

                tx.commit()
                    .await
                    .unwrap_or_panic("commit transaction for set root count");
            })
        })
    }

    /// Reads every row of `ledger_db_roots` and decodes its key, so its cost grows with the number
    /// of roots. storage-core's gc calls it once per cycle. To count the roots, use
    /// [LedgerDb::root_count] instead.
    fn get_roots(&self) -> HashMap<ArenaHash<Self::Hasher>, u32> {
        get_roots(&self.pool)
    }

    fn size(&self) -> usize {
        size(&self.pool)
    }

    /// Called by storage-core's gc-v1 sweep phase (`gc.rs`): after marking
    /// reachable nodes, `gc()` scans the DB in batches, culls every scanned
    /// node not in the mark set, and uses the returned resume handle to pick
    /// up where a time-bounded pass left off. Not called by indexer code.
    ///
    /// Scans only the unpinned rows, which are all gc may cull: pinned rows are reachable from
    /// roots that are never unpersisted. That leaves them out of every scan, which is only right
    /// while gc's sweep is the sole caller; see the storage-core pin in the workspace manifest.
    fn scan(
        &self,
        resume_from: Option<Self::ScanResumeHandle>,
        batch_size: usize,
    ) -> (
        Vec<(ArenaHash<Self::Hasher>, OnDiskObject<Self::Hasher>)>,
        Option<Self::ScanResumeHandle>,
    ) {
        scan(&self.pool, resume_from, batch_size)
    }
}

impl Default for LedgerDb {
    fn default() -> Self {
        panic!("LedgerDb cannot be constructed by default");
    }
}

impl DummyArbitrary for LedgerDb {}

/// A read-only handle on the ledger DB, for a storage-core `Storage` that only loads: the reads
/// are the same as [LedgerDb]'s, and every write is unreachable. Its pool is meant to be opened
/// read-only as well, so a write would fail at SQLite if it ever got that far.
#[derive(Debug, Clone)]
pub struct LedgerDbRo {
    pub(crate) pool: SqlitePool,
}

impl LedgerDbRo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl DB for LedgerDbRo {
    type Hasher = DefaultHasher;
    type ScanResumeHandle = ArenaHash<DefaultHasher>;

    fn get_node(&self, key: &ArenaHash<Self::Hasher>) -> Option<OnDiskObject<Self::Hasher>> {
        get_node(&self.pool, key)
    }

    fn insert_node(&mut self, _key: ArenaHash<Self::Hasher>, _object: OnDiskObject<Self::Hasher>) {
        unreachable!("ledger DB is read-only")
    }

    fn delete_node(&mut self, _key: &ArenaHash<Self::Hasher>) {
        unreachable!("ledger DB is read-only")
    }

    fn batch_update<I: Iterator<Item = (ArenaHash<Self::Hasher>, Update<Self::Hasher>)>>(
        &mut self,
        _updates: I,
    ) {
        unreachable!("ledger DB is read-only")
    }

    fn batch_get_nodes<I: Iterator<Item = ArenaHash<Self::Hasher>>>(
        &self,
        keys: I,
    ) -> Vec<(ArenaHash<Self::Hasher>, Option<OnDiskObject<Self::Hasher>>)> {
        batch_get_nodes(&self.pool, keys)
    }

    fn get_root_count(&self, key: &ArenaHash<Self::Hasher>) -> u32 {
        block_in_place(|| {
            Handle::current()
                .block_on(get_root_count(&self.pool, key))
                .unwrap_or_panic("cannot get root count")
        })
    }

    fn set_root_count(&mut self, _key: ArenaHash<Self::Hasher>, _count: u32) {
        unreachable!("ledger DB is read-only")
    }

    fn get_roots(&self) -> HashMap<ArenaHash<Self::Hasher>, u32> {
        get_roots(&self.pool)
    }

    fn size(&self) -> usize {
        size(&self.pool)
    }

    fn scan(
        &self,
        resume_from: Option<Self::ScanResumeHandle>,
        batch_size: usize,
    ) -> (
        Vec<(ArenaHash<Self::Hasher>, OnDiskObject<Self::Hasher>)>,
        Option<Self::ScanResumeHandle>,
    ) {
        scan(&self.pool, resume_from, batch_size)
    }
}

impl Default for LedgerDbRo {
    fn default() -> Self {
        panic!("LedgerDbRo cannot be constructed by default");
    }
}

impl DummyArbitrary for LedgerDbRo {}

fn get_node(
    pool: &SqlitePool,
    key: &ArenaHash<DefaultHasher>,
) -> Option<OnDiskObject<DefaultHasher>> {
    block_in_place(|| {
        Handle::current().block_on(async {
            let query = indoc! {"
                SELECT object
                FROM ledger_db_nodes
                WHERE key = $1
            "};

            sqlx::query_as::<_, (Vec<u8>,)>(query)
                .bind(key.0.as_slice())
                .fetch_optional(&**pool)
                .await
                .unwrap_or_panic("cannot get node")
                .map(|(object,)| {
                    OnDiskObject::<DefaultHasher>::deserialize(&mut object.as_slice(), 0)
                })
                .transpose()
                .unwrap_or_panic("cannot deserialize node as OnDiskObject")
        })
    })
}

fn batch_get_nodes(
    pool: &SqlitePool,
    keys: impl Iterator<Item = ArenaHash<DefaultHasher>>,
) -> Vec<(
    ArenaHash<DefaultHasher>,
    Option<OnDiskObject<DefaultHasher>>,
)> {
    block_in_place(|| {
        Handle::current().block_on(async {
            let keys = keys.collect::<Vec<_>>();

            if keys.is_empty() {
                return vec![];
            }

            {
                use sqlx::QueryBuilder;

                let query = indoc! {"
                    SELECT key, object
                    FROM ledger_db_nodes
                    WHERE key IN (
                "};

                let mut query = QueryBuilder::new(query);
                let mut bindings = query.separated(", ");
                for key in &keys {
                    bindings.push_bind(key.0.as_slice());
                }
                query.push(")");

                let mut nodes = query
                    .build_query_as::<(Vec<u8>, Vec<u8>)>()
                    .fetch(&**pool)
                    .and_then(|(key, object)| {
                        let key_and_object =
                            ArenaHash::<DefaultHasher>::deserialize(&mut key.as_slice(), 0)
                                .map_err(|error| sqlx::Error::Decode(error.into()))
                                .and_then(|key| {
                                    let object = OnDiskObject::<DefaultHasher>::deserialize(
                                        &mut object.as_slice(),
                                        0,
                                    )
                                    .map_err(|error| sqlx::Error::Decode(error.into()));
                                    object.map(|object| (key, object))
                                });
                        ready(key_and_object)
                    })
                    .try_collect::<HashMap<_, _>>()
                    .await
                    .unwrap_or_panic("cannot batch get nodes");

                keys.into_iter()
                    .map(|key| {
                        let node = nodes.remove(&key);
                        (key, node)
                    })
                    .collect()
            }
        })
    })
}

/// The root count of the given key as stored in the ledger DB, `0` if it is no root. Changes not
/// yet flushed are not counted.
pub async fn get_root_count(
    pool: &SqlitePool,
    key: &ArenaHash<DefaultHasher>,
) -> Result<u32, sqlx::Error> {
    // Read the stored `count` column, not `count(1)`: the row-count aggregate is 0/1 (key is the
    // primary key) and under-reports true counts >= 2, which storage-core's flush then drives
    // negative. A missing row means count 0.
    let query = indoc! {"
        SELECT count
        FROM ledger_db_roots
        WHERE key = $1
    "};

    sqlx::query_as::<_, (i64,)>(query)
        .bind(key.0.as_slice())
        .fetch_optional(&**pool)
        .await
        .map(|count| count.map_or(0, |(count,)| count as u32))
}

fn get_roots(pool: &SqlitePool) -> HashMap<ArenaHash<DefaultHasher>, u32> {
    block_in_place(|| {
        Handle::current().block_on(async {
            let query = indoc! {"
                SELECT key, count
                FROM ledger_db_roots
            "};

            sqlx::query_as::<_, (Vec<u8>, i64)>(query)
                .fetch(&**pool)
                .and_then(|(key, count)| {
                    let key = ArenaHash::<DefaultHasher>::deserialize(&mut key.as_slice(), 0)
                        .map_err(|error| sqlx::Error::Decode(error.into()));
                    ready(key.map(|key| (key, count as u32)))
                })
                .try_collect::<HashMap<_, _>>()
                .await
                .unwrap_or_panic("cannot get roots")
        })
    })
}

fn size(pool: &SqlitePool) -> usize {
    block_in_place(|| {
        Handle::current().block_on(async {
            let query = indoc! {"
                SELECT count(1)
                FROM ledger_db_nodes
            "};

            let (count,) = sqlx::query_as::<_, (i64,)>(query)
                .fetch_one(&**pool)
                .await
                .unwrap_or_panic("cannot get size");

            count as usize
        })
    })
}

/// Called by storage-core's gc-v1 sweep phase (`gc.rs`): after marking
/// reachable nodes, `gc()` scans the DB in batches, culls every scanned
/// node not in the mark set, and uses the returned resume handle to pick
/// up where a time-bounded pass left off. Not called by indexer code.
#[allow(clippy::type_complexity)]
fn scan(
    pool: &SqlitePool,
    resume_from: Option<ArenaHash<DefaultHasher>>,
    batch_size: usize,
) -> (
    Vec<(ArenaHash<DefaultHasher>, OnDiskObject<DefaultHasher>)>,
    Option<ArenaHash<DefaultHasher>>,
) {
    block_in_place(|| {
        Handle::current().block_on(async {
            let mut query =
                QueryBuilder::new("SELECT key, object FROM ledger_db_nodes WHERE NOT pinned");
            if let Some(handle) = resume_from.as_ref() {
                query.push(" AND key > ");
                query.push_bind(handle.0.as_slice());
            }
            query.push(" ORDER BY key LIMIT ");
            query.push_bind(batch_size as i64);

            let raw = query
                .build_query_as::<(Vec<u8>, Vec<u8>)>()
                .fetch_all(&**pool)
                .await
                .unwrap_or_panic("cannot scan ledger_db_nodes");

            let batch = raw
                .into_iter()
                .map(|(key, object)| {
                    let key = ArenaHash::<DefaultHasher>::deserialize(&mut key.as_slice(), 0)
                        .unwrap_or_panic("cannot deserialize key as ArenaHash");
                    let object =
                        OnDiskObject::<DefaultHasher>::deserialize(&mut object.as_slice(), 0)
                            .unwrap_or_panic("cannot deserialize node as OnDiskObject");
                    (key, object)
                })
                .collect::<Vec<_>>();

            let next_handle = batch.last().map(|(k, _)| k.clone());

            (batch, next_handle)
        })
    })
}

trait ResultExt<T> {
    fn unwrap_or_panic(self, msg: &'static str) -> T;
}

impl<T, E> ResultExt<T> for Result<T, E>
where
    E: std::error::Error,
{
    fn unwrap_or_panic(self, msg: &'static str) -> T {
        self.unwrap_or_else(|error| panic!("{msg}: {}", error.as_chain()))
    }
}

// SQLite has no array parameters, so nodes are bound in chunks. Nodes in `pinned` are inserted
// pinned, and a stored node stays pinned.
async fn flush_inserts<Hasher: WellBehavedHasher>(
    tx: &mut SqlxTransaction,
    inserts: &mut Vec<(ArenaHash<Hasher>, OnDiskObject<Hasher>)>,
    pinned: &HashSet<ArenaHash<Hasher>>,
) {
    for chunk in inserts.chunks(BATCH_INSERT_SIZE) {
        QueryBuilder::new("INSERT INTO ledger_db_nodes (key, object, pinned) ")
            .push_values(chunk, |mut q, (key, object)| {
                let ser_object = serialize_object(object);
                q.push_bind(key.0.as_slice())
                    .push_bind(ser_object)
                    .push(if pinned.contains(key) {
                        "TRUE"
                    } else {
                        "FALSE"
                    });
            })
            .push(indoc! {"
                 ON CONFLICT (key) DO UPDATE
                SET object = EXCLUDED.object, pinned = ledger_db_nodes.pinned OR EXCLUDED.pinned
            "})
            .build()
            .execute(&mut **tx)
            .await
            .unwrap_or_panic("cannot batch insert nodes");
    }

    inserts.clear();
}

fn serialize_object<Hasher: WellBehavedHasher>(object: &OnDiskObject<Hasher>) -> Vec<u8> {
    let mut serialized = Vec::with_capacity(object.serialized_size());
    Serializable::serialize(object, &mut serialized).unwrap_or_panic("cannot serialize object");
    serialized
}

async fn flush_deletes<Hasher: WellBehavedHasher>(
    tx: &mut SqlxTransaction,
    deletes: &mut Vec<ArenaHash<Hasher>>,
) {
    let keys = deletes
        .iter()
        .map(|key| key.0.as_slice())
        .collect::<Vec<_>>();
    delete_keys(tx, "ledger_db_nodes", &keys).await;
    deletes.clear();
}

// SQLite has no array parameters, so keys are bound one each in chunks.
async fn delete_keys(tx: &mut SqlxTransaction, table: &'static str, keys: &[&[u8]]) {
    for chunk in keys.chunks(BATCH_DELETE_SIZE) {
        let mut query = QueryBuilder::new(format!("DELETE FROM {table} WHERE key IN ("));
        let mut keys = query.separated(", ");
        chunk.iter().for_each(|key| {
            keys.push_bind(*key);
        });
        keys.push_unseparated(")");

        query
            .build()
            .execute(&mut **tx)
            .await
            .unwrap_or_panic("cannot batch delete keys");
    }
}

// Roots in `pinned` are written pinned with their counts, and a stored root stays pinned.
async fn flush_root_counts<Hasher: WellBehavedHasher>(
    tx: &mut SqlxTransaction,
    root_counts: Vec<(ArenaHash<Hasher>, u32)>,
    pinned: &HashSet<ArenaHash<Hasher>>,
) {
    // Collecting into a map keeps the last count per key, as applying the counts in order would. A
    // count of zero means the key is no longer a root.
    let (set, cleared) = root_counts
        .into_iter()
        .collect::<HashMap<_, _>>()
        .into_iter()
        .partition::<Vec<_>, _>(|(_, count)| *count > 0);

    let cleared = cleared
        .iter()
        .map(|(key, _)| key.0.as_slice())
        .collect::<Vec<_>>();
    delete_keys(tx, "ledger_db_roots", &cleared).await;

    let set = set
        .iter()
        .map(|(key, count)| (key.0.as_slice(), *count as i64, pinned.contains(key)))
        .collect::<Vec<_>>();
    upsert_root_counts(tx, &set).await;
}

// SQLite has no array parameters, so root counts are bound in chunks.
async fn upsert_root_counts(tx: &mut SqlxTransaction, root_counts: &[(&[u8], i64, bool)]) {
    for chunk in root_counts.chunks(BATCH_INSERT_SIZE) {
        QueryBuilder::new("INSERT INTO ledger_db_roots (key, count, pinned) ")
            .push_values(chunk, |mut q, (key, count, pinned)| {
                q.push_bind(*key)
                    .push_bind(*count)
                    .push(if *pinned { "TRUE" } else { "FALSE" });
            })
            .push(indoc! {"
                 ON CONFLICT (key) DO UPDATE
                SET count = EXCLUDED.count, pinned = ledger_db_roots.pinned OR EXCLUDED.pinned
            "})
            .build()
            .execute(&mut **tx)
            .await
            .unwrap_or_panic("cannot batch set root counts");
    }
}

async fn delete_node<H>(tx: &mut SqlxTransaction, key: &ArenaHash<H>)
where
    H: WellBehavedHasher,
{
    let query = indoc! {"
        DELETE FROM ledger_db_nodes
        WHERE key = $1
    "};

    sqlx::query(query)
        .bind(key.0.as_slice())
        .execute(&mut **tx)
        .await
        .unwrap_or_panic("cannot delete node");
}

async fn set_root_count<H>(tx: &mut SqlxTransaction, key: ArenaHash<H>, count: u32)
where
    H: WellBehavedHasher,
{
    if count > 0 {
        let query = indoc! {"
            INSERT INTO ledger_db_roots (key, count)
            VALUES ($1, $2)
            ON CONFLICT (key)
            DO UPDATE SET count = $2
        "};

        sqlx::query(query)
            .bind(key.0.as_slice())
            .bind(count as i64)
            .execute(&mut **tx)
            .await
            .unwrap_or_panic("cannot set root count");
    } else {
        let query = indoc! {"
            DELETE FROM ledger_db_roots
            WHERE key = $1
        "};

        sqlx::query(query)
            .bind(key.0.as_slice())
            .execute(&mut **tx)
            .await
            .unwrap_or_panic("cannot set root count");
    }
}

#[cfg(test)]
pub(crate) fn arena_hash(bytes: [u8; 32]) -> ArenaHash<DefaultHasher> {
    ArenaHash::deserialize(&mut bytes.as_slice(), 0).expect("32 bytes are an ArenaHash")
}

// Persists `count` roots, flushes their nodes to the database and reads them back.
#[cfg(test)]
fn persist_nodes(
    storage: &Storage<LedgerDb>,
    db: &mut LedgerDb,
    count: usize,
) -> Vec<(ArenaHash<DefaultHasher>, OnDiskObject<DefaultHasher>)> {
    // Each array of `SMALL_OBJECT_LIMIT / 4` `u32`s holds `SMALL_OBJECT_LIMIT` bytes, which with its
    // header exceeds the inline limit, so it is stored as its own node. A distinct `u32` per array
    // gives each node its own key.
    let _roots = (0..count as u32)
        .map(|value| {
            let mut root = storage.alloc([value; SMALL_OBJECT_LIMIT / 4]);
            root.persist();
            root
        })
        .collect::<Vec<_>>();
    storage.with_backend(|backend| backend.flush_all_changes_to_db());

    let (nodes, _) = db.scan(None, 2 * count);
    assert_eq!(nodes.len(), count);
    nodes
}

// `batch_update` inserts in chunks, storing every node as given, and accepts a key inserted twice
// in one batch. Shared by both suites, like `assert_get_root_count_reads_stored_count`.
#[cfg(test)]
fn assert_batch_update_inserts_in_chunks(storage: &Storage<LedgerDb>, db: &mut LedgerDb) {
    // Inserting every node spans several insert chunks.
    const NODES: usize = 2 * BATCH_INSERT_SIZE + 1;

    let nodes = persist_nodes(storage, db, NODES);

    // Deletes every node, then inserts them all again in one batch, the first node twice in the
    // same chunk.
    db.batch_update(nodes.iter().map(|(key, _)| (key.clone(), DeleteNode)));
    assert!(db.scan(None, 1).0.is_empty(), "every node is deleted");
    db.batch_update(
        nodes
            .first()
            .into_iter()
            .chain(&nodes)
            .map(|(key, object)| (key.clone(), InsertNode(object.clone()))),
    );

    // Compares serialized bytes, as `OnDiskObject` has no `PartialEq`.
    let serialized = |nodes: &[(ArenaHash<_>, _)]| {
        nodes
            .iter()
            .map(|(key, object)| (key.clone(), serialize_object(object)))
            .collect::<Vec<_>>()
    };
    let (inserted, _) = db.scan(None, 2 * NODES);
    assert!(
        serialized(&inserted) == serialized(&nodes),
        "inserted nodes match the originals"
    );
}

// `batch_update` deletes in chunks, removing exactly the deleted keys, and applies inserts, deletes
// and root counts of the same key in their original order. Shared by both suites, like
// `assert_get_root_count_reads_stored_count`.
#[cfg(test)]
fn assert_batch_update_deletes_in_chunks_and_keeps_update_order(
    storage: &Storage<LedgerDb>,
    db: &mut LedgerDb,
) {
    // Inserting every node spans several insert chunks, and deleting every other node spans two
    // delete chunks.
    const NODES: usize = 2 * BATCH_DELETE_SIZE + 2;

    let nodes = persist_nodes(storage, db, NODES);

    // Deletes every other node in one batch.
    let (deleted, kept) = nodes
        .into_iter()
        .enumerate()
        .partition::<Vec<_>, _>(|(index, _)| index % 2 == 0);
    db.batch_update(
        deleted
            .iter()
            .map(|(_, (key, _))| (key.clone(), DeleteNode)),
    );

    let (remaining, _) = db.scan(None, 2 * NODES);
    assert_eq!(
        remaining.iter().map(|(key, _)| key).collect::<Vec<_>>(),
        kept.iter().map(|(_, (key, _))| key).collect::<Vec<_>>()
    );

    // A delete then an insert of a present key leaves it, and an insert then a delete of an absent
    // key leaves it absent. Root counts set between the node updates are still written.
    let (_, (present, present_object)) = kept.into_iter().next().expect("kept node");
    let (_, (absent, absent_object)) = deleted.into_iter().next().expect("deleted node");
    db.batch_update(
        [
            (present.clone(), DeleteNode),
            (present.clone(), SetRootCount(3)),
            (present.clone(), InsertNode(present_object)),
            (absent.clone(), InsertNode(absent_object)),
            (absent.clone(), SetRootCount(0)),
            (absent.clone(), DeleteNode),
        ]
        .into_iter(),
    );
    assert!(
        db.get_node(&present).is_some(),
        "re-inserted node is present"
    );
    assert!(db.get_node(&absent).is_none(), "deleted node is absent");
    assert_eq!(db.get_root_count(&present), 3);
    assert_eq!(db.get_root_count(&absent), 0);
}

// `batch_update` writes root counts in chunks: a count above zero is stored, zero removes the root,
// and a later count for the same key replaces an earlier one. Shared by both suites, like
// `assert_get_root_count_reads_stored_count`.
#[cfg(test)]
fn assert_batch_update_sets_root_counts(db: &mut LedgerDb) {
    // Setting every root count spans two upsert chunks.
    const ROOTS: usize = BATCH_INSERT_SIZE + 1;

    let [first, second, third, absent] =
        [0xa1, 0xa2, 0xa3, 0xa4].map(|byte| arena_hash([byte; 32]));

    db.batch_update(
        [
            (first.clone(), SetRootCount(1)),
            (second.clone(), SetRootCount(2)),
            (third.clone(), SetRootCount(3)),
        ]
        .into_iter(),
    );
    assert_eq!(
        db.get_roots(),
        HashMap::from([(first.clone(), 1), (second.clone(), 2), (third.clone(), 3)])
    );

    db.batch_update(
        [
            (first.clone(), SetRootCount(5)),
            (second.clone(), SetRootCount(0)),
            (third.clone(), SetRootCount(4)),
            (third.clone(), SetRootCount(7)),
            (absent.clone(), SetRootCount(0)),
        ]
        .into_iter(),
    );

    assert_eq!(db.get_root_count(&first), 5);
    assert_eq!(db.get_root_count(&second), 0);
    assert_eq!(db.get_root_count(&third), 7);
    assert_eq!(db.get_root_count(&absent), 0);
    assert_eq!(
        db.get_roots(),
        HashMap::from([(first.clone(), 5), (third.clone(), 7)])
    );
    assert_eq!(db.root_count(), 2);

    // Sets then clears `ROOTS` root counts, each in one batch.
    let roots = (0..ROOTS as u32)
        .map(|index| {
            let mut bytes = [0; 32];
            bytes[..4].copy_from_slice(&index.to_be_bytes());
            arena_hash(bytes)
        })
        .collect::<Vec<_>>();
    db.batch_update(roots.iter().map(|root| (root.clone(), SetRootCount(1))));
    assert_eq!(db.root_count(), ROOTS + 2);
    db.batch_update(roots.iter().map(|root| (root.clone(), SetRootCount(0))));
    assert_eq!(db.get_roots(), HashMap::from([(first, 5), (third, 7)]));
    assert_eq!(db.root_count(), 2);
}

/// `get_root_count` must return the stored count, not the number of matching rows: `key` is the
/// primary key, so a row-count aggregate can only ever be 0 or 1.
#[cfg(test)]
fn assert_get_root_count_reads_stored_count(db: &mut LedgerDb) {
    let key = arena_hash([0xaa; 32]);
    let other_key = arena_hash([0xbb; 32]);

    assert_eq!(db.get_root_count(&key), 0, "missing key is not a root");

    db.set_root_count(key.clone(), 7);
    db.set_root_count(other_key.clone(), 1);
    assert_eq!(db.get_root_count(&key), 7);
    assert_eq!(db.get_root_count(&other_key), 1);

    db.set_root_count(key.clone(), 0);
    assert_eq!(db.get_root_count(&key), 0, "count 0 deletes the row");
    assert_eq!(db.get_root_count(&other_key), 1);
}

#[cfg(test)]
pub(crate) mod sqlite_tests {
    use super::{
        SQLITE_MAX_BINDS, assert_batch_update_deletes_in_chunks_and_keeps_update_order,
        assert_batch_update_inserts_in_chunks, assert_batch_update_sets_root_counts,
        assert_get_root_count_reads_stored_count,
    };
    use crate::infra::{
        ledger_db::v1_1::{LedgerDb, LedgerDbRo},
        migrations::sqlite::run_for_ledger_db,
        pool::sqlite::{Config, SqlitePool},
    };
    use anyhow::Context;
    use indoc::indoc;
    use midnight_serialize_v1::Serializable;
    use midnight_storage_core_v1::{
        DefaultHasher, Storage, arena::ArenaHash, backend::OnDiskObject, db::DB,
    };
    use sqlx::{QueryBuilder, Sqlite};
    use std::error::Error as StdError;

    /// Number of times a root is persisted before it is unpersisted again; stands in for the
    /// retention window (a ledger state root is persisted once per block and unpersisted once
    /// the block leaves the window). Any value >= 3 exposes the read bug.
    const PERSISTS: u32 = 5;

    pub(crate) async fn setup_pool() -> Result<SqlitePool, Box<dyn StdError>> {
        let pool = SqlitePool::new(Config::default())
            .await
            .context("create sqlite pool")?;
        run_for_ledger_db(&pool)
            .await
            .context("run ledger_db migrations")?;

        Ok(pool)
    }

    /// The stored root count for `key`, read with plain SQL so assertions do not go through the
    /// code under test. `None` means there is no row, i.e. the key is not a root.
    pub(crate) async fn stored_root_count(
        pool: &SqlitePool,
        key: &ArenaHash<DefaultHasher>,
    ) -> Result<Option<i64>, Box<dyn StdError>> {
        let query = indoc! {"
            SELECT count
            FROM ledger_db_roots
            WHERE key = $1
        "};

        let count = sqlx::query_as::<_, (i64,)>(query)
            .bind(key.0.as_slice())
            .fetch_optional(&**pool)
            .await
            .context("select stored root count")?
            .map(|(count,)| count);

        Ok(count)
    }

    // See `assert_batch_update_sets_root_counts`.
    #[tokio::test(flavor = "multi_thread")]
    async fn batch_update_sets_root_counts() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let mut db = LedgerDb::new(pool);
        assert_batch_update_sets_root_counts(&mut db);
        Ok(())
    }

    // See `assert_batch_update_deletes_in_chunks_and_keeps_update_order`.
    #[tokio::test(flavor = "multi_thread")]
    async fn batch_update_deletes_in_chunks_and_keeps_update_order() -> Result<(), Box<dyn StdError>>
    {
        let pool = setup_pool().await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));
        let mut db = LedgerDb::new(pool);
        assert_batch_update_deletes_in_chunks_and_keeps_update_order(&storage, &mut db);
        Ok(())
    }

    // See `assert_batch_update_inserts_in_chunks`.
    #[tokio::test(flavor = "multi_thread")]
    async fn batch_update_inserts_in_chunks() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));
        let mut db = LedgerDb::new(pool);
        assert_batch_update_inserts_in_chunks(&storage, &mut db);
        Ok(())
    }

    #[tokio::test]
    async fn scan_empty_db_returns_no_rows_and_no_handle() -> Result<(), Box<dyn StdError>> {
        let pool = SqlitePool::new(Config::default())
            .await
            .context("create sqlite pool")?;
        run_for_ledger_db(&pool)
            .await
            .context("run ledger_db migrations")?;

        let db = LedgerDb::new(pool);

        let (batch, handle) = tokio::task::spawn_blocking(move || {
            // scan() uses block_in_place internally, which requires being on a
            // multi-thread runtime; spawn_blocking is a clean way to satisfy that.
            db.scan(None, 100)
        })
        .await
        .context("await scan")?;

        assert!(batch.is_empty());
        assert!(handle.is_none());

        Ok(())
    }

    #[tokio::test]
    async fn scan_with_resume_on_empty_db_still_returns_no_rows() -> Result<(), Box<dyn StdError>> {
        let pool = SqlitePool::new(Config::default())
            .await
            .context("create sqlite pool")?;
        run_for_ledger_db(&pool)
            .await
            .context("run ledger_db migrations")?;

        let db = LedgerDb::new(pool);
        let fake_resume: ArenaHash<DefaultHasher> = ArenaHash::default();

        let (batch, handle) = tokio::task::spawn_blocking(move || db.scan(Some(fake_resume), 50))
            .await
            .context("await scan")?;

        assert!(batch.is_empty());
        assert!(handle.is_none());

        Ok(())
    }

    /// `get_root_count` must return the stored count, not the number of matching rows: `key` is
    /// the primary key, so a row-count aggregate can only ever be 0 or 1.
    #[tokio::test(flavor = "multi_thread")]
    async fn get_root_count_returns_stored_count_not_row_count() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let mut db = LedgerDb::new(pool);

        assert_get_root_count_reads_stored_count(&mut db);

        Ok(())
    }

    /// Root counts must accumulate across persists: storage-core's flush computes
    /// `stored count + delta`, so an under-reading `get_root_count` writes back a count that is
    /// too low. With a read saturating at 1 every persist stores `1 + 1`, and the count caps at
    /// 2 however many blocks reference the root.
    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_persist_accumulates_stored_root_count() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));

        let mut root = storage.alloc(42u32);
        for _ in 0..PERSISTS {
            root.persist();
            storage.with_backend(|backend| backend.flush_all_changes_to_db());
        }

        assert_eq!(
            stored_root_count(&pool, &root.hash()).await?,
            Some(PERSISTS.into())
        );

        Ok(())
    }

    /// Balanced persist/unpersist must bring the root count back to zero. Under-read counts make
    /// storage-core's flush compute a negative count and panic ("roots counts can't be negative"),
    /// which is what takes the chain-indexer down once a root leaves the retention window.
    #[tokio::test(flavor = "multi_thread")]
    async fn balanced_unpersist_returns_root_count_to_zero() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));

        let mut root = storage.alloc(42u32);
        for _ in 0..PERSISTS {
            root.persist();
            storage.with_backend(|backend| backend.flush_all_changes_to_db());
        }

        for _ in 0..PERSISTS {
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

    // `SQLITE_MAX_BINDS` is the linked SQLite's limit: a statement with that many binds runs, and
    // one with a bind more fails.
    #[tokio::test]
    async fn sqlite_max_binds_is_the_linked_limit() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let query = |binds: usize| {
            let mut query = QueryBuilder::<Sqlite>::new("SELECT 1 WHERE 1 IN (");
            let mut values = query.separated(", ");
            (0..binds as i64).for_each(|value| {
                values.push_bind(value);
            });
            values.push_unseparated(")");
            query
        };

        query(SQLITE_MAX_BINDS)
            .build()
            .execute(&*pool)
            .await
            .context("run statement with SQLITE_MAX_BINDS binds")?;

        let error = query(SQLITE_MAX_BINDS + 1)
            .build()
            .execute(&*pool)
            .await
            .expect_err("statement with more than SQLITE_MAX_BINDS binds fails");
        assert!(
            error.to_string().contains("too many SQL variables"),
            "unexpected error: {error}"
        );

        Ok(())
    }

    /// The read-only handle sees the nodes and roots the writer persisted.
    #[tokio::test(flavor = "multi_thread")]
    async fn ledger_db_ro_reads_what_ledger_db_wrote() -> Result<(), Box<dyn StdError>> {
        let pool = setup_pool().await?;
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));
        let mut root = storage.alloc(42u32);
        root.persist();
        storage.with_backend(|backend| backend.flush_all_changes_to_db());
        let key = root.hash();

        let writer = LedgerDb::new(pool.clone());
        let reader = LedgerDbRo::new(pool);

        let written = writer.get_node(&key).context("node written")?;
        let read = reader.get_node(&key).context("node read")?;
        assert_eq!(serialized(&read), serialized(&written));

        let (written_scan, _) = writer.scan(None, 100);
        let (read_scan, _) = reader.scan(None, 100);
        assert!(!read_scan.is_empty());
        assert_eq!(
            read_scan.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            written_scan.iter().map(|(key, _)| key).collect::<Vec<_>>()
        );

        assert_eq!(reader.get_root_count(&key), 1);

        Ok(())
    }

    /// The read-only handle refuses writes.
    #[tokio::test(flavor = "multi_thread")]
    #[should_panic(expected = "ledger DB is read-only")]
    async fn ledger_db_ro_insert_node_panics() {
        let pool = setup_pool().await.expect("set up pool");
        let storage = Storage::new(16, LedgerDb::new(pool.clone()));
        let mut root = storage.alloc(42u32);
        root.persist();
        storage.with_backend(|backend| backend.flush_all_changes_to_db());
        let key = root.hash();
        let object = LedgerDb::new(pool.clone())
            .get_node(&key)
            .expect("node written");

        LedgerDbRo::new(pool).insert_node(key, object);
    }

    fn serialized(object: &OnDiskObject<DefaultHasher>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(object.serialized_size());
        Serializable::serialize(object, &mut bytes).expect("serialize object");
        bytes
    }
}
