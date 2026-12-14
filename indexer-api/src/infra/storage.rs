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

mod block;
mod bridge;
mod contract_action;
mod contract_event;
mod dust;
mod dust_generations;
mod ledger_events;
mod ledger_state;
mod shielded_nullifiers;
mod spo;
mod system_parameters;
mod transaction;
mod unshielded;
mod wallet;

#[cfg(test)]
mod nullifier_prefix;
#[cfg(test)]
mod positions;
#[cfg(test)]
mod transaction_identifier;
#[cfg(test)]
mod zero_based;

use crate::domain::{self, NullifierFrom};
use async_stream::try_stream;
use chacha20poly1305::ChaCha20Poly1305;
use futures::Stream;
use indexer_common::{domain::id::Transaction as TransactionId, infra::pool::sqlite::SqlitePool};
use indoc::formatdoc;
use sqlx::{FromRow, QueryBuilder, sqlite::SqliteRow};
use std::{collections::VecDeque, num::NonZeroU32};

type Db = sqlx::Sqlite;

/// Storage implementation on SQLite.
#[derive(Clone)]
pub struct Storage {
    pool: SqlitePool,
}

impl Storage {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl domain::storage::Storage for Storage {}

/// Wallet storage implementation on SQLite.
#[derive(Clone)]
pub struct WalletStorage {
    cipher: ChaCha20Poly1305,
    write: SqlitePool,
    read: SqlitePool,
}

impl WalletStorage {
    pub fn new(cipher: ChaCha20Poly1305, write: SqlitePool, read: SqlitePool) -> Self {
        Self {
            cipher,
            write,
            read,
        }
    }
}

/// Exclusive lexicographic upper bound for a byte prefix. Carry through trailing `ff`
/// bytes and truncate them: `12ff` ends at `13`. An all-`ff` (or empty) prefix has no
/// finite upper bound.
fn prefix_upper_bound(prefix: &[u8]) -> Option<Vec<u8>> {
    prefix.iter().rposition(|&b| b < u8::MAX).map(|i| {
        let mut upper = prefix[..=i].to_vec();
        // `rposition` only finds bytes below `0xff`, so this cannot overflow.
        upper[i] += 1;
        upper
    })
}

/// The prefixes a nullifier lookup has to query, in their given order. An empty prefix has no
/// upper bound and would match every row, so it is dropped to match nothing instead. A prefix
/// that repeats or extends another one is dropped too, so no row is returned twice: of equal
/// prefixes the first is kept, and overlapping prefixes are reduced to the shortest, so rows of
/// a dropped longer prefix are returned in the position of the shorter one.
fn lookup_prefixes(prefixes: &[Vec<u8>]) -> Vec<Vec<u8>> {
    prefixes
        .iter()
        .enumerate()
        .filter(|&(i, prefix)| {
            !prefix.is_empty()
                && !prefixes.iter().enumerate().any(|(j, other)| {
                    !other.is_empty()
                        && prefix.starts_with(other)
                        && (other.len() < prefix.len() || j < i)
                })
        })
        .map(|(_, prefix)| prefix.clone())
        .collect()
}

/// Append the condition that `column` starts with `prefix`, as a lexicographic range.
fn prefix_range<'a>(query: &mut QueryBuilder<'a, Db>, column: &str, prefix: &'a [u8]) {
    query.push(format!(" {column} >= ")).push_bind(prefix);
    if let Some(upper_bound) = prefix_upper_bound(prefix) {
        query
            .push(format!(" AND {column} < "))
            .push_bind(upper_bound);
    }
}

/// A nullifier table and the query selecting the columns of a match from it, up to its `WHERE`;
/// `alias` names the table in the query.
struct NullifierSource {
    table: &'static str,
    alias: &'static str,
    select: &'static str,
}

/// One read over the matches of some prefixes. A walk reads the nullifiers in chain order from
/// the start on, checking each against the prefixes; a lookup reads the one prefix's matches from
/// the nullifier index and sorts them into chain order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NullifierRead {
    prefixes: Vec<Vec<u8>>,
    walk: bool,
}

/// The reads to merge for the matches of `prefixes`, given the nullifiers stored, `total`, and
/// those after the start, `remaining`. Nullifiers are hashes, so a prefix of `n` bytes matches
/// about `total / 256^n` of them. A walk reads about `256^n` nullifiers per match, and each page
/// of a lookup reads and sorts all its prefix's matches again. So a walk serves the one-byte
/// prefixes, as that is fewer nullifiers than their matches squared once more than about a
/// million are stored, and a lookup each longer prefix, unless the nullifiers left are fewer than
/// the longer prefixes match in total: then one walk reads them all, as in the live tail.
pub(crate) fn nullifier_reads(
    prefixes: Vec<Vec<u8>>,
    total: u64,
    remaining: u64,
) -> Vec<NullifierRead> {
    let lookup_cost = prefixes
        .iter()
        .filter(|prefix| prefix.len() > 1)
        .map(|prefix| total as f64 / 256f64.powi(prefix.len().min(32) as i32))
        .sum::<f64>();
    if lookup_cost == 0.0 || remaining as f64 <= lookup_cost {
        return vec![NullifierRead {
            prefixes,
            walk: true,
        }];
    }
    let (short, long) = prefixes
        .into_iter()
        .partition::<Vec<_>, _>(|prefix| prefix.len() == 1);
    (!short.is_empty())
        .then_some(NullifierRead {
            prefixes: short,
            walk: true,
        })
        .into_iter()
        .chain(long.into_iter().map(|prefix| NullifierRead {
            prefixes: vec![prefix],
            walk: false,
        }))
        .collect()
}

/// Append the condition that a nullifier of `alias` is at or after `from`; a position needs the
/// `start` table of `push_transaction_start`.
fn push_nullifier_from(query: &mut QueryBuilder<'_, Db>, alias: &str, from: NullifierFrom) {
    match from {
        NullifierFrom::Position(_) => {
            query.push(format!(" {alias}.transaction_id >= (SELECT id FROM start)"));
        }
        NullifierFrom::After {
            transaction_id,
            nullifier_id,
        } => {
            query
                .push(format!(" ({alias}.transaction_id, {alias}.id) > ("))
                .push_bind(transaction_id)
                .push(", ")
                .push_bind(nullifier_id as i64)
                .push(")");
        }
    }
}

/// Prefix the `start` table a position needs, if `from` is one.
fn push_start(query: &mut QueryBuilder<'_, Db>, from: NullifierFrom) {
    if let NullifierFrom::Position(position) = from {
        query.push("WITH ");
        transaction::push_transaction_start(query, position);
    }
}

/// The query for the height of the latest block, the highest nullifier key of `source` and the key
/// of its first nullifier at or after `from`, if there is one. Keys follow chain order, so the two
/// keys give the nullifiers left.
fn nullifier_extent_query<'a>(
    source: &NullifierSource,
    from: NullifierFrom,
) -> QueryBuilder<'a, Db> {
    let NullifierSource { table, alias, .. } = source;
    let mut query = QueryBuilder::new("");
    push_start(&mut query, from);
    query.push(formatdoc! {"
        SELECT
            (SELECT max(height) FROM blocks),
            (SELECT max(id) FROM {table}),
            (SELECT {alias}.id FROM {table} {alias} WHERE
    "});
    push_nullifier_from(&mut query, alias, from);
    query.push(format!(
        " ORDER BY {alias}.transaction_id, {alias}.id LIMIT 1)"
    ));
    query
}

/// The query for a page of `read`: `source`'s select, followed by any of the prefixes matching
/// its nullifier, the block bound, and the range from the given start on, ordered by transaction,
/// then by nullifier. A walk disables the nullifier index with a unary `+`, so the query follows
/// the transaction index, which is in that order.
fn nullifier_page_query<'a>(
    source: &NullifierSource,
    read: &'a NullifierRead,
    from: NullifierFrom,
    to_block: u64,
    batch_size: NonZeroU32,
) -> QueryBuilder<'a, Db> {
    let NullifierSource { alias, select, .. } = source;
    let column = if read.walk {
        format!("+{alias}.nullifier")
    } else {
        format!("{alias}.nullifier")
    };
    let mut query = QueryBuilder::new("");
    push_start(&mut query, from);
    query.push(*select).push(" (");
    for (index, prefix) in read.prefixes.iter().enumerate() {
        if index > 0 {
            query.push(" OR");
        }
        query.push(" (");
        prefix_range(&mut query, &column, prefix);
        query.push(")");
    }
    query
        .push(") AND b.height <= ")
        .push_bind(to_block.min(i64::MAX as u64) as i64)
        .push(" AND");
    push_nullifier_from(&mut query, alias, from);
    query
        .push(format!(
            " ORDER BY {alias}.transaction_id, {alias}.id LIMIT "
        ))
        .push_bind(batch_size.get() as i64);
    query
}

/// The matches of `prefixes` in `source` from `from` up to `to_block`, or the latest block when
/// the read starts if that is lower, in chain order: by transaction, then by nullifier. `key`
/// gives a match's transaction identifier and nullifier key. The reads chosen by
/// `nullifier_reads` are paged with `batch_size` each and merged.
fn nullifier_matches<R>(
    pool: SqlitePool,
    source: NullifierSource,
    prefixes: &[Vec<u8>],
    from: NullifierFrom,
    to_block: u64,
    batch_size: NonZeroU32,
    key: fn(&R) -> (TransactionId, i64),
) -> impl Stream<Item = Result<R, sqlx::Error>> + Send
where
    R: for<'r> FromRow<'r, SqliteRow> + Send + Unpin + 'static,
{
    let prefixes = lookup_prefixes(prefixes);

    try_stream! {
        if prefixes.is_empty() {
            return;
        }
        let (tip, total, first) = nullifier_extent_query(&source, from)
            .build_query_as::<(Option<i64>, Option<i64>, Option<i64>)>()
            .fetch_one(&*pool)
            .await?;
        let (Some(tip), Some(total), Some(first)) = (tip, total, first) else {
            return;
        };
        // Each read pages with its own statements, so all read up to the same block: a read that
        // ended before a block was stored would otherwise miss a match in it that another read,
        // paging later, streams past.
        let to_block = to_block.min(tip as u64);
        let reads = nullifier_reads(prefixes, total as u64, (total - first + 1) as u64);
        for await row in merged_reads(pool, source, reads, from, to_block, batch_size, key) {
            yield row?;
        }
    }
}

/// The pages of each of `reads`, merged into chain order. A read is paged again only once its
/// rows are all streamed, and ends with a page short of `batch_size`.
fn merged_reads<R>(
    pool: SqlitePool,
    source: NullifierSource,
    reads: Vec<NullifierRead>,
    from: NullifierFrom,
    to_block: u64,
    batch_size: NonZeroU32,
    key: fn(&R) -> (TransactionId, i64),
) -> impl Stream<Item = Result<R, sqlx::Error>> + Send
where
    R: for<'r> FromRow<'r, SqliteRow> + Send + Unpin + 'static,
{
    try_stream! {
        // Per read: where it resumes, the rows read and not yet streamed, and whether it ended.
        let mut cursors = reads
            .iter()
            .map(|_| (from, VecDeque::<R>::new(), false))
            .collect::<Vec<_>>();
        loop {
            for (read, (from, rows, ended)) in reads.iter().zip(cursors.iter_mut()) {
                if rows.is_empty() && !*ended {
                    let page = nullifier_page_query(&source, read, *from, to_block, batch_size)
                        .build_query_as::<R>()
                        .fetch_all(&*pool)
                        .await?;
                    *ended = page.len() < batch_size.get() as usize;
                    if let Some((transaction_id, nullifier_id)) = page.last().map(key) {
                        *from = NullifierFrom::After {
                            transaction_id,
                            nullifier_id: nullifier_id as u64,
                        };
                    }
                    rows.extend(page);
                }
            }
            let next = cursors
                .iter()
                .enumerate()
                .filter_map(|(index, (_, rows, _))| rows.front().map(|row| (key(row), index)))
                .min();
            let Some((_, index)) = next else {
                break;
            };
            if let Some(row) = cursors[index].1.pop_front() {
                yield row;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NullifierRead, lookup_prefixes, nullifier_reads, prefix_upper_bound};

    #[test]
    fn carries_through_trailing_ff() {
        assert_eq!(prefix_upper_bound(&[]), None);
        assert_eq!(prefix_upper_bound(&[0x00]), Some(vec![0x01]));
        assert_eq!(prefix_upper_bound(&[0x12]), Some(vec![0x13]));
        assert_eq!(prefix_upper_bound(&[0x12, 0xfe]), Some(vec![0x12, 0xff]));
        assert_eq!(prefix_upper_bound(&[0x12, 0xff]), Some(vec![0x13]));
        assert_eq!(prefix_upper_bound(&[0x12, 0xff, 0xff]), Some(vec![0x13]));
        assert_eq!(prefix_upper_bound(&[0xff]), None);
        assert_eq!(prefix_upper_bound(&[0xff; 32]), None);
    }

    #[test]
    fn drops_empty_repeated_and_covered_prefixes() {
        let prefixes = [
            vec![0x12, 0xff],
            vec![],
            vec![0xff],
            vec![0x12],
            vec![0xff],
            vec![0x13],
            vec![0x12, 0x00, 0x01],
        ];
        assert_eq!(
            lookup_prefixes(&prefixes),
            [vec![0xff], vec![0x12], vec![0x13]]
        );
    }

    fn read(prefixes: &[&[u8]], walk: bool) -> NullifierRead {
        NullifierRead {
            prefixes: prefixes.iter().map(|prefix| prefix.to_vec()).collect(),
            walk,
        }
    }

    #[test]
    fn one_byte_prefixes_share_a_walk_and_longer_ones_are_looked_up() {
        let prefixes = || {
            vec![
                vec![0x12, 0x34],
                vec![0x01],
                vec![0x56, 0x78, 0x9a],
                vec![0x02],
            ]
        };
        assert_eq!(
            nullifier_reads(prefixes(), 10_000_000, 10_000_000),
            [
                read(&[&[0x01], &[0x02]], true),
                read(&[&[0x12, 0x34]], false),
                read(&[&[0x56, 0x78, 0x9a]], false),
            ]
        );
        assert_eq!(
            nullifier_reads(vec![vec![0x12, 0x34]], 10_000_000, 10_000_000),
            [read(&[&[0x12, 0x34]], false)],
            "without one-byte prefixes"
        );
    }

    #[test]
    fn one_walk_reads_all_when_few_nullifiers_are_left_or_only_one_byte_prefixes() {
        // Two 2-byte prefixes match about 2 * 10M / 65536 = 305 nullifiers.
        let prefixes = || vec![vec![0x12, 0x34], vec![0x01], vec![0x56, 0x78]];
        assert_eq!(
            nullifier_reads(prefixes(), 10_000_000, 300),
            [read(&[&[0x12, 0x34], &[0x01], &[0x56, 0x78]], true)],
            "the live tail"
        );
        assert_eq!(
            nullifier_reads(prefixes(), 10_000_000, 310),
            [
                read(&[&[0x01]], true),
                read(&[&[0x12, 0x34]], false),
                read(&[&[0x56, 0x78]], false),
            ]
        );
        assert_eq!(
            nullifier_reads(vec![vec![0x01], vec![0x02]], 10_000_000, 10_000_000),
            [read(&[&[0x01], &[0x02]], true)],
            "only one-byte prefixes"
        );
    }
}
