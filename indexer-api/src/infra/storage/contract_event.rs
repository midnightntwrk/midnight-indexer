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
        ContractEventRow, LedgerEventPoint, LedgerEventStart,
        storage::contract_event::{ContractEventFilter, ContractEventStorage},
    },
    infra::storage::{
        Storage,
        ledger_events::{push_last, push_start},
    },
};
use async_stream::try_stream;
use fastrace::trace;
use futures::Stream;
use indexer_common::{
    domain::{LedgerEventGrouping, id::ContractAction as ContractActionId},
    stream::flatten_chunks,
};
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
    ) -> Result<Vec<ContractEventRow>, sqlx::Error> {
        let mut query_builder = base_query_builder(filter, None);
        query_builder
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(limit as i64)
            .push(" OFFSET ")
            .push_bind(offset as i64);

        query_builder
            .build_query_as::<ContractEventRow>()
            .fetch_all(&*self.pool)
            .await
    }

    async fn get_contract_events_from(
        &self,
        filter: &ContractEventFilter,
        start: LedgerEventStart,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<ContractEventRow, sqlx::Error>> + Send {
        let chunks = try_stream! {
            let mut start = start;
            loop {
                let rows = self.get_contract_events_chunk(filter, start, batch_size).await?;

                match rows.last() {
                    Some(last) => start = LedgerEventStart::Id(last.id.after()),
                    None => break,
                }

                yield rows;
            }
        };

        flatten_chunks(chunks)
    }

    #[trace]
    async fn get_contract_events_by_contract_action_ids(
        &self,
        ids: &[ContractActionId],
    ) -> Result<Vec<(ContractActionId, ContractEventRow)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(vec![]);
        }

        let rows = {
            // Nested under a contract action, events carry the tip of all contract events.
            let mut query_builder = sqlx::QueryBuilder::<Db>::new("WITH ");
            push_last(&mut query_builder, LedgerEventGrouping::Contract);
            query_builder.push(SELECT_CONTRACT_EVENTS);
            query_builder.push(indoc! {"
                WHERE ledger_events.grouping = 'Contract'
                AND ledger_events.contract_action_id IN (
            "});

            let mut separated = query_builder.separated(", ");
            for id in ids {
                separated.push_bind(*id);
            }
            query_builder.push(") ORDER BY ledger_events.id");

            query_builder
                .build_query_as::<ContractEventRow>()
                .fetch_all(&*self.pool)
                .await?
        };

        Ok(rows
            .into_iter()
            .filter_map(|row| row.contract_action_id.map(|id| (id, row)))
            .collect())
    }
}

impl Storage {
    #[trace(properties = {
        "start": "{start:?}",
        "batch_size": "{batch_size}"
    })]
    async fn get_contract_events_chunk(
        &self,
        filter: &ContractEventFilter,
        start: LedgerEventStart,
        batch_size: NonZeroU32,
    ) -> Result<Vec<ContractEventRow>, sqlx::Error> {
        let point = match start {
            LedgerEventStart::Point(point) => Some(point),
            LedgerEventStart::Id(_) => None,
        };
        let mut query_builder = base_query_builder(filter, point);
        match start {
            LedgerEventStart::Id(id) => query_builder
                .push(" AND ledger_events.id >= ")
                .push_bind(id),
            LedgerEventStart::Point(_) => {
                query_builder.push(" AND ledger_events.id >= (SELECT id FROM start)")
            }
        };
        query_builder
            .push(" ORDER BY ledger_events.id LIMIT ")
            .push_bind(batch_size.get() as i64);

        query_builder
            .build_query_as::<ContractEventRow>()
            .fetch_all(&*self.pool)
            .await
    }
}

/// Contract events with their transaction's protocol version, their position and the position of
/// the common table expression `last`; the deprecated `max_id` is the highest contract event
/// identifier.
const SELECT_CONTRACT_EVENTS: &str = indoc! {"
    SELECT
        ledger_events.id,
        ledger_events.contract_address,
        ledger_events.transaction_id,
        ledger_events.contract_action_id,
        ledger_events.raw,
        ledger_events.attributes,
        (SELECT MAX(id) FROM ledger_events WHERE grouping = 'Contract') AS max_id,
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

/// Shared SELECT + WHERE construction for both the query and subscription paths; the caller
/// appends ORDER/LIMIT/OFFSET as appropriate. Every row carries the position of the last event
/// matching the filter, `last`, computed in the same statement. With a start point, the common
/// table expression `start` holds the identifier it resolves to.
fn base_query_builder<'a>(
    filter: &'a ContractEventFilter,
    start: Option<LedgerEventPoint>,
) -> sqlx::QueryBuilder<'a, Db> {
    let mut query_builder = sqlx::QueryBuilder::<Db>::new("WITH ");
    if let Some(point) = start {
        push_start(&mut query_builder, point);
        query_builder.push(", ");
    }

    query_builder.push(indoc! {"
        last AS (
            SELECT
                transactions.block_id AS last_block_height,
                transactions.transaction_index AS last_transaction_index,
                ledger_events.event_index AS last_event_index
            FROM ledger_events
            INNER JOIN transactions ON transactions.id = ledger_events.transaction_id
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE ledger_events.grouping = 'Contract'
    "});
    push_filter(&mut query_builder, filter);
    query_builder.push(" ORDER BY ledger_events.id DESC LIMIT 1) ");

    query_builder.push(SELECT_CONTRACT_EVENTS);
    query_builder.push(indoc! {"
        INNER JOIN blocks ON blocks.id = transactions.block_id
        WHERE ledger_events.grouping = 'Contract'
    "});
    push_filter(&mut query_builder, filter);

    query_builder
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
