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
        Last, LedgerEvent, LedgerEventFrom, LedgerEventPosition, Page,
        storage::ledger_events::LedgerEventStorage,
    },
    infra::storage::Storage,
};
use async_stream::try_stream;
use fastrace::trace;
use futures::Stream;
use indexer_common::domain::{LedgerEventGrouping, id::Transaction as TransactionId};
use indoc::indoc;
use sqlx::{FromRow, QueryBuilder, Row, Sqlite, sqlite::SqliteRow};
use std::num::NonZeroU32;

impl LedgerEventStorage for Storage {
    async fn get_ledger_events(
        &self,
        grouping: LedgerEventGrouping,
        from: LedgerEventFrom,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<(LedgerEvent, Last<LedgerEventPosition>), sqlx::Error>> + Send
    {
        try_stream! {
            let mut from = from;
            loop {
                let (ledger_events, last) =
                    self.get_ledger_events(grouping, from, batch_size).await?;
                let Some(next) = ledger_events.last().map(|ledger_event| ledger_event.id.after())
                else {
                    break;
                };
                let last = last.ok_or_else(|| missing_last("ledger events"))?;
                from = LedgerEventFrom::Id(next);

                for ledger_event in ledger_events {
                    yield (ledger_event, last);
                }
            }
        }
    }

    async fn get_ledger_events_by_transaction_id(
        &self,
        grouping: LedgerEventGrouping,
        transaction_id: TransactionId,
    ) -> Result<Page<LedgerEvent, LedgerEventPosition>, sqlx::Error> {
        let mut query = QueryBuilder::new("SELECT * FROM (");
        query.push(SELECT_LEDGER_EVENTS);
        query
            .push(" WHERE ledger_events.grouping = ")
            .push_bind(grouping)
            .push(" AND ledger_events.transaction_id = ")
            .push_bind(transaction_id)
            .push(" ORDER BY ledger_events.id) UNION ALL ");
        push_last_of_grouping(&mut query, LAST_LEDGER_EVENT_PADDING, grouping);
        query.push(ORDER_PAGE);

        split_last(query.build().fetch_all(&*self.pool).await?)
    }
}

impl Storage {
    #[trace(properties = {
        "grouping": "{grouping:?}",
        "from": "{from:?}",
        "batch_size": "{batch_size}"
    })]
    async fn get_ledger_events(
        &self,
        grouping: LedgerEventGrouping,
        from: LedgerEventFrom,
        batch_size: NonZeroU32,
    ) -> Result<Page<LedgerEvent, LedgerEventPosition>, sqlx::Error> {
        let mut query = QueryBuilder::new("");
        if let LedgerEventFrom::Position(position) = from {
            query.push("WITH ");
            push_start(&mut query, position);
        }
        query.push("SELECT * FROM (");
        query.push(SELECT_LEDGER_EVENTS);
        query
            .push(" WHERE ledger_events.grouping = ")
            .push_bind(grouping);
        match from {
            LedgerEventFrom::Id(id) => query.push(" AND ledger_events.id >= ").push_bind(id),
            LedgerEventFrom::Position(_) => {
                query.push(" AND ledger_events.id >= (SELECT id FROM start)")
            }
        };
        query
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(batch_size.get() as i64)
            .push(") UNION ALL ");
        push_last_of_grouping(&mut query, LAST_LEDGER_EVENT_PADDING, grouping);
        query.push(ORDER_PAGE);

        split_last(query.build().fetch_all(&*self.pool).await?)
    }
}

/// Ledger events with their transaction's protocol version and their position, as the rows of a
/// page; see [split_last].
const SELECT_LEDGER_EVENTS: &str = indoc! {"
    SELECT
        false AS is_last,
        ledger_events.id,
        ledger_events.raw,
        ledger_events.attributes,
        transactions.protocol_version,
        -- A block's identifier is its height.
        transactions.block_id AS block_height,
        transactions.transaction_index,
        ledger_events.event_index,
        NULL AS max_id
    FROM ledger_events
    INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
"};
/// Orders the rows of `page UNION ALL last` by identifier, the last item's row after them: a
/// compound select does not keep the order of its parts.
pub(super) const ORDER_PAGE: &str = " ORDER BY is_last, id";
/// The columns of [SELECT_LEDGER_EVENTS] between `is_last` and the position, as a row for the last
/// event leaves them.
const LAST_LEDGER_EVENT_PADDING: &str =
    "NULL AS id, NULL AS raw, NULL AS attributes, NULL AS protocol_version";

/// Push the row for the last ledger event of the given grouping: its position, and its identifier
/// as the deprecated `max_id`. `padding` fills the page's columns before the position.
pub(super) fn push_last_of_grouping<'a>(
    query: &mut QueryBuilder<'a, Sqlite>,
    padding: &str,
    grouping: LedgerEventGrouping,
) {
    query
        .push("SELECT * FROM (SELECT true AS is_last, ")
        .push(padding)
        .push(indoc! {"
            ,
                transactions.block_id AS block_height,
                transactions.transaction_index,
                ledger_events.event_index,
                ledger_events.id AS max_id
            FROM ledger_events
            INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
            WHERE ledger_events.grouping =
        "})
        .push_bind(grouping)
        .push(" ORDER BY ledger_events.id DESC LIMIT 1)");
}

/// Split the rows of a page, selected with a trailing row for its last item (`is_last`), into the
/// items and that last item.
///
/// The page and its last item come from one statement, `page UNION ALL last`, so both read the
/// same snapshot and the last item is never behind the page. Two statements in one call would
/// return them as separate result sets, but sqlx deprecates bound multi-statement queries
/// (launchbadge/sqlx#3108, still so in 0.9); with SQLite as the only store, a driver that runs two
/// prepared statements in one read transaction on one connection could replace this.
pub(super) fn split_last<T>(
    rows: Vec<SqliteRow>,
) -> Result<Page<T, LedgerEventPosition>, sqlx::Error>
where
    T: for<'r> FromRow<'r, SqliteRow>,
{
    let mut items = Vec::with_capacity(rows.len());
    let mut last = None;
    for row in rows {
        if row.try_get::<bool, _>("is_last")? {
            last = Some(Last {
                position: LedgerEventPosition::from_row(&row)?,
                max_id: row.try_get::<i64, _>("max_id")? as u64,
            });
        } else {
            items.push(T::from_row(&row)?);
        }
    }
    Ok((items, last))
}

/// The error for a page of items without the row for its last item, which always comes with them.
pub(super) fn missing_last(items: &str) -> sqlx::Error {
    sqlx::Error::Protocol(format!("a page of {items} without its last item"))
}

/// Push the common table expression `start`: the identifier of the first ledger event at or after
/// the given position, of any grouping, or `NULL` if there is none yet. That is the position's
/// event if there is one; else the next event of the position's transaction; else the first event
/// of a later transaction, as an event index past the end of a transaction names no event in it.
/// The start of a block is the position of its transaction 0's event 0.
///
/// Identifiers rise in chain order, so the events of a grouping at or after the position are those
/// with this identifier or a higher one. Each lookup seeks a unique position index.
pub(super) fn push_start<'a>(query: &mut QueryBuilder<'a, Sqlite>, position: LedgerEventPosition) {
    let (height, transaction_index, event_index) = position.components();
    let (height, transaction_index, event_index) =
        (height as i64, transaction_index as i64, event_index as i64);

    query
        .push(indoc! {"
            start AS (
                SELECT COALESCE(
                    (
                        SELECT ledger_events.id
                        FROM transactions
                        INNER JOIN ledger_events ON ledger_events.transaction_id = transactions.id
                        WHERE transactions.block_id =
        "})
        .push_bind(height)
        .push(" AND transactions.transaction_index = ")
        .push_bind(transaction_index)
        .push(" AND ledger_events.event_index >= ")
        .push_bind(event_index)
        .push(indoc! {"
                        ORDER BY ledger_events.event_index
                        LIMIT 1
                    ),
                    (
                        SELECT ledger_events.id
                        FROM ledger_events
                        WHERE ledger_events.transaction_id >= COALESCE(
                            (
                                SELECT id
                                FROM transactions
                                WHERE block_id =
        "})
        .push_bind(height)
        .push(" AND transaction_index > ")
        .push_bind(transaction_index)
        .push(indoc! {"
                                ORDER BY transaction_index
                                LIMIT 1
                            ),
                            (
                                SELECT id
                                FROM transactions
                                WHERE block_id >
        "})
        .push_bind(height)
        .push(indoc! {"
                                ORDER BY block_id, transaction_index
                                LIMIT 1
                            )
                        )
                        ORDER BY ledger_events.transaction_id, ledger_events.event_index
                        LIMIT 1
                    )
                ) AS id
            )
        "});
}
