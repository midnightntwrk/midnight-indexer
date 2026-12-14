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
        LedgerEvent, LedgerEventPoint, LedgerEventStart, storage::ledger_events::LedgerEventStorage,
    },
    infra::storage::Storage,
};
use async_stream::try_stream;
use fastrace::trace;
use futures::Stream;
use indexer_common::{
    domain::{LedgerEventGrouping, id::Transaction as TransactionId},
    stream::flatten_chunks,
};
use indoc::indoc;
use sqlx::{QueryBuilder, Sqlite};
use std::num::NonZeroU32;

impl LedgerEventStorage for Storage {
    async fn get_ledger_events(
        &self,
        grouping: LedgerEventGrouping,
        start: LedgerEventStart,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<LedgerEvent, sqlx::Error>> + Send {
        let chunks = try_stream! {
            let mut start = start;
            loop {
                let ledger_events = self.get_ledger_events(grouping, start, batch_size).await?;

                match ledger_events.last() {
                    Some(ledger_event) => start = LedgerEventStart::Id(ledger_event.id.after()),
                    None => break,
                }

                yield ledger_events;
            }
        };

        flatten_chunks(chunks)
    }

    async fn get_ledger_events_by_transaction_id(
        &self,
        grouping: LedgerEventGrouping,
        transaction_id: TransactionId,
    ) -> Result<Vec<LedgerEvent>, sqlx::Error> {
        let mut query = QueryBuilder::new("WITH ");
        push_last(&mut query, grouping);
        query.push(SELECT_LEDGER_EVENTS);
        query
            .push(" WHERE ledger_events.grouping = ")
            .push_bind(grouping)
            .push(" AND ledger_events.transaction_id = ")
            .push_bind(transaction_id)
            .push(" ORDER BY ledger_events.id");

        query.build_query_as().fetch_all(&*self.pool).await
    }
}

impl Storage {
    #[trace(properties = {
        "grouping": "{grouping:?}",
        "start": "{start:?}",
        "batch_size": "{batch_size}"
    })]
    async fn get_ledger_events(
        &self,
        grouping: LedgerEventGrouping,
        start: LedgerEventStart,
        batch_size: NonZeroU32,
    ) -> Result<Vec<LedgerEvent>, sqlx::Error> {
        let mut query = QueryBuilder::new("WITH ");
        if let LedgerEventStart::Point(point) = start {
            push_start(&mut query, point);
            query.push(", ");
        }
        push_last(&mut query, grouping);
        query.push(SELECT_LEDGER_EVENTS);
        query
            .push(" WHERE ledger_events.grouping = ")
            .push_bind(grouping);
        match start {
            LedgerEventStart::Id(id) => query.push(" AND ledger_events.id >= ").push_bind(id),
            LedgerEventStart::Point(_) => {
                query.push(" AND ledger_events.id >= (SELECT id FROM start)")
            }
        };
        query
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(batch_size.get() as i64);

        query.build_query_as().fetch_all(&*self.pool).await
    }
}

/// Ledger events with their transaction's protocol version, their position and the tip of their
/// grouping, `last`; the deprecated `max_id` is the tip's identifier.
const SELECT_LEDGER_EVENTS: &str = indoc! {"
    SELECT
        ledger_events.id,
        ledger_events.raw,
        ledger_events.attributes,
        last.last_id AS max_id,
        transactions.protocol_version,
        -- A block's identifier is its height.
        transactions.block_id AS block_height,
        transactions.transaction_index,
        ledger_events.event_index,
        last.last_block_height,
        last.last_transaction_index,
        last.last_event_index
    FROM ledger_events
    INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
    CROSS JOIN last
"};

/// Push the common table expression `last`: the identifier and position of the last ledger event of
/// the given grouping.
pub(super) fn push_last<'a>(query: &mut QueryBuilder<'a, Sqlite>, grouping: LedgerEventGrouping) {
    query
        .push(indoc! {"
            last AS (
                SELECT
                    ledger_events.id AS last_id,
                    transactions.block_id AS last_block_height,
                    transactions.transaction_index AS last_transaction_index,
                    ledger_events.event_index AS last_event_index
                FROM ledger_events
                INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
                WHERE ledger_events.grouping =
        "})
        .push_bind(grouping)
        .push(" ORDER BY ledger_events.id DESC LIMIT 1) ");
}

/// Push the common table expression `start`: the identifier of the first ledger event at or after
/// the given point, of any grouping, or `NULL` if there is none yet. That is the point's event if
/// there is one; else the next event of the point's transaction; else the first event of a later
/// transaction, as an event index past the end of a transaction names no event in it.
///
/// Identifiers rise in chain order, so the events of a grouping at or after the point are those
/// with this identifier or a higher one. Each lookup seeks a unique position index.
pub(super) fn push_start<'a>(query: &mut QueryBuilder<'a, Sqlite>, point: LedgerEventPoint) {
    let LedgerEventPoint {
        height,
        transaction_index,
        event_index,
    } = point;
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
