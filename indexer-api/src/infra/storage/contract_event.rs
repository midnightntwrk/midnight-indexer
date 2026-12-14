// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Storage impl for the `contractEvents` query and subscription surface (#1161). Pattern
//! follows `get_ledger_events` in `ledger_events.rs` but joins through `blocks` for
//! block-range filtering and through `contract_event_indexed_fields` for prefix lookup.

use crate::{
    domain::{
        ContractEventRow, Last, LedgerEventFrom, LedgerEventPosition, Page,
        storage::contract_event::{ContractEventFilter, ContractEventStorage},
    },
    infra::storage::{
        Storage,
        ledger_events::{ORDER_PAGE, missing_last, push_last_of_grouping, push_start, split_last},
    },
};
use async_stream::try_stream;
use fastrace::trace;
use futures::Stream;
use indexer_common::domain::{LedgerEventGrouping, id::ContractAction as ContractActionId};
use indoc::indoc;
use std::num::NonZeroU32;

type Db = sqlx::Sqlite;

impl ContractEventStorage for Storage {
    #[trace(properties = {
        "limit": "{limit}",
        "offset": "{offset}"
    })]
    async fn get_contract_events(
        &self,
        filter: &ContractEventFilter,
        limit: u32,
        offset: u32,
    ) -> Result<Page<ContractEventRow, LedgerEventPosition>, sqlx::Error> {
        let mut query_builder = page_query_builder(filter, None);
        query_builder
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(limit as i64)
            .push(" OFFSET ")
            .push_bind(offset as i64)
            .push(") SELECT * FROM page UNION ALL ");
        push_last_under_filter(&mut query_builder, filter);
        query_builder.push(ORDER_PAGE);

        split_last(query_builder.build().fetch_all(&*self.pool).await?)
    }

    async fn get_contract_events_from(
        &self,
        filter: &ContractEventFilter,
        from: LedgerEventFrom,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<(ContractEventRow, Last<LedgerEventPosition>), sqlx::Error>> + Send
    {
        try_stream! {
            let mut from = from;
            loop {
                let (rows, last) = self.get_contract_events_chunk(filter, from, batch_size).await?;
                let Some(next) = rows.last().map(|row| row.id.after()) else {
                    break;
                };
                let last = last.ok_or_else(|| missing_last("contract events"))?;
                from = LedgerEventFrom::Id(next);

                for row in rows {
                    yield (row, last);
                }
            }
        }
    }

    #[trace]
    async fn get_contract_events_by_contract_action_ids(
        &self,
        ids: &[ContractActionId],
    ) -> Result<Page<(ContractActionId, ContractEventRow), LedgerEventPosition>, sqlx::Error> {
        if ids.is_empty() {
            return Ok((vec![], None));
        }

        // Nested under a contract action, events carry the last of all contract events.
        let mut query_builder = sqlx::QueryBuilder::<Db>::new("SELECT * FROM (");
        query_builder.push(SELECT_CONTRACT_EVENTS);
        query_builder.push(indoc! {"
            WHERE ledger_events.grouping = 'Contract'
            AND ledger_events.contract_action_id IN (
        "});
        let mut separated = query_builder.separated(", ");
        for id in ids {
            separated.push_bind(*id);
        }
        query_builder.push(") ORDER BY ledger_events.id) UNION ALL ");
        push_last_of_grouping(
            &mut query_builder,
            LAST_CONTRACT_EVENT_PADDING,
            LedgerEventGrouping::Contract,
        );
        query_builder.push(ORDER_PAGE);

        let (rows, last) =
            split_last::<ContractEventRow>(query_builder.build().fetch_all(&*self.pool).await?)?;
        let rows = rows
            .into_iter()
            .filter_map(|row| row.contract_action_id.map(|id| (id, row)))
            .collect();

        Ok((rows, last))
    }
}

impl Storage {
    #[trace(properties = {
        "from": "{from:?}",
        "batch_size": "{batch_size}"
    })]
    async fn get_contract_events_chunk(
        &self,
        filter: &ContractEventFilter,
        from: LedgerEventFrom,
        batch_size: NonZeroU32,
    ) -> Result<Page<ContractEventRow, LedgerEventPosition>, sqlx::Error> {
        let position = match from {
            LedgerEventFrom::Position(position) => Some(position),
            LedgerEventFrom::Id(_) => None,
        };
        let mut query_builder = page_query_builder(filter, position);
        match from {
            LedgerEventFrom::Id(id) => query_builder
                .push(" AND ledger_events.id >= ")
                .push_bind(id),
            LedgerEventFrom::Position(_) => {
                query_builder.push(" AND ledger_events.id >= (SELECT id FROM start)")
            }
        };
        query_builder
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(batch_size.get() as i64)
            .push(") SELECT * FROM page UNION ALL ");
        push_last_under_filter(&mut query_builder, filter);
        query_builder.push(ORDER_PAGE);

        split_last(query_builder.build().fetch_all(&*self.pool).await?)
    }
}

/// Contract events with their transaction's protocol version and their position, as the rows of a
/// page.
const SELECT_CONTRACT_EVENTS: &str = indoc! {"
    SELECT
        false AS is_last,
        ledger_events.id,
        ledger_events.contract_address,
        ledger_events.transaction_id,
        ledger_events.contract_action_id,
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
/// The columns of [SELECT_CONTRACT_EVENTS] between `is_last` and the position, as a row for the
/// last event leaves them.
const LAST_CONTRACT_EVENT_PADDING: &str = concat!(
    "NULL AS id, NULL AS contract_address, NULL AS transaction_id, NULL AS contract_action_id, ",
    "NULL AS raw, NULL AS attributes, NULL AS protocol_version",
);

/// The start of a page of contract events matching the filter, from `WITH` to the filter's
/// conditions in the common table expression `page`, for the caller to complete with its range,
/// order and limit and the closing parenthesis. With a start position, the common table expression
/// `start` holds the identifier it resolves to.
fn page_query_builder<'a>(
    filter: &'a ContractEventFilter,
    from: Option<LedgerEventPosition>,
) -> sqlx::QueryBuilder<'a, Db> {
    let mut query_builder = sqlx::QueryBuilder::<Db>::new("WITH ");
    if let Some(position) = from {
        push_start(&mut query_builder, position);
        query_builder.push(", ");
    }
    // Materialized, as the row for the last event reads it too.
    query_builder.push("page AS MATERIALIZED (");
    query_builder.push(SELECT_CONTRACT_EVENTS);
    query_builder.push(indoc! {"
        INNER JOIN blocks ON blocks.id = transactions.block_id
        WHERE ledger_events.grouping = 'Contract'
    "});
    push_filter(&mut query_builder, filter);
    query_builder
}

/// Push the row for the last contract event matching the filter: its position, and as the
/// deprecated `max_id` the highest identifier of all contract events. Only for a page that is not
/// empty: an empty one, as a live stream reads on most blocks, needs no last event, and finding it
/// can take a scan of the contract's events.
fn push_last_under_filter<'a>(
    query_builder: &mut sqlx::QueryBuilder<'a, Db>,
    filter: &'a ContractEventFilter,
) {
    query_builder
        .push("SELECT * FROM (SELECT true AS is_last, ")
        .push(LAST_CONTRACT_EVENT_PADDING)
        .push(indoc! {"
            ,
                transactions.block_id AS block_height,
                transactions.transaction_index,
                ledger_events.event_index,
                (SELECT MAX(id) FROM ledger_events WHERE grouping = 'Contract') AS max_id
            FROM ledger_events
            INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE ledger_events.grouping = 'Contract'
        "});
    push_filter(query_builder, filter);
    // The limit is evaluated before any contract event is read, unlike a `WHERE` term, which
    // SQLite checks per row: an empty page's limit of 0 reads none.
    query_builder
        .push(" ORDER BY ledger_events.id DESC LIMIT (SELECT EXISTS (SELECT 1 FROM page)))");
}

/// Push the conditions of the given filter, each starting with `AND`.
fn push_filter<'a>(
    query_builder: &mut sqlx::QueryBuilder<'a, Db>,
    filter: &'a ContractEventFilter,
) {
    query_builder
        .push(" AND ledger_events.contract_address = ")
        .push_bind(filter.contract_address.as_ref());

    if !filter.variants.is_empty() {
        {
            query_builder.push(" AND ledger_events.variant IN (");
            let mut separated = query_builder.separated(", ");
            for variant in &filter.variants {
                separated.push_bind(*variant);
            }
            query_builder.push(") ");
        }
    }

    if let Some(from_block) = filter.from_block {
        query_builder
            .push(" AND blocks.height >= ")
            .push_bind(from_block as i64);
    }
    if let Some(to_block) = filter.to_block {
        query_builder
            .push(" AND blocks.height <= ")
            .push_bind(to_block as i64);
    }
    if let Some(transaction_hash) = &filter.transaction_hash {
        query_builder
            .push(" AND transactions.hash = ")
            .push_bind(transaction_hash.as_ref());
    }

    for (index, field_prefix) in filter.field_prefixes.iter().enumerate() {
        let alias = format!("cef{index}");
        query_builder
            .push(format!(
                " AND EXISTS (SELECT 1 FROM contract_event_indexed_fields {alias} "
            ))
            .push(format!(
                "WHERE {alias}.ledger_event_id = ledger_events.id AND {alias}.field_name = "
            ))
            .push_bind(&field_prefix.field_name)
            .push(format!(" AND substr({alias}.field_value, 1, "));

        query_builder.push_bind(field_prefix.prefix.len() as i64);

        query_builder
            .push(") = ")
            .push_bind(field_prefix.prefix.as_ref())
            .push(") ");
    }
}
