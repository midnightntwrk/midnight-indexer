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

// The deprecated ids (`LegacyId`) are part of this module's API, until they are removed.
#![allow(deprecated)]

use crate::{
    domain::{Last, LedgerEvent, LedgerEventFrom, LedgerEventPosition, storage::Storage},
    infra::api::{
        ApiError, ApiResult, ContextExt, ResultExt,
        v4::{ledger_events::ZswapLedgerEvent, legacy_id::LegacyId, position},
    },
};
use async_graphql::{Context, Subscription};
use async_stream::try_stream;
use fastrace::{Span, future::FutureExt, prelude::SpanContext};
use futures::{Stream, TryStreamExt};
use indexer_common::domain::{BlockIndexed, LedgerEventGrouping, Subscriber};
use log::{debug, warn};
use std::{marker::PhantomData, pin::pin};

pub struct ZswapLedgerEventsSubscription<S, B> {
    _s: PhantomData<S>,
    _b: PhantomData<B>,
}

impl<S, B> Default for ZswapLedgerEventsSubscription<S, B> {
    fn default() -> Self {
        Self {
            _s: PhantomData,
            _b: PhantomData,
        }
    }
}

#[Subscription]
impl<S, B> ZswapLedgerEventsSubscription<S, B>
where
    S: Storage,
    B: Subscriber,
{
    /// Subscribe to zswap ledger events from the given position on, or from the given ID on, or
    /// from the very start if both are omitted. `from` and `id` are exclusive.
    async fn zswap_ledger_events<'a>(
        &self,
        cx: &'a Context<'a>,
        #[graphql(deprecation = "Use `from`.")] id: Option<LegacyId>,
        from: Option<position::LedgerEventPosition>,
    ) -> Result<impl Stream<Item = ApiResult<ZswapLedgerEvent>> + use<'a, S, B>, ApiError> {
        let mut from = match (from, id) {
            (Some(_), Some(_)) => {
                return Err(ApiError::client_message("`from` and `id` are exclusive"));
            }
            (Some(from), None) => LedgerEventFrom::Position(from.into()),
            (None, id) => LedgerEventFrom::Id(id.and_then(Option::from).unwrap_or_default()),
        };
        let storage = cx.get_storage::<S>();
        let subscriber = cx.get_subscriber::<B>();
        let batch_size = cx.get_subscription_config().zswap_ledger_events.batch_size;
        let quotas = cx.get_subscription_quotas();
        let per_connection_counter = cx.get_per_connection_counter();

        let block_indexed_stream = subscriber.subscribe::<BlockIndexed>().await;

        let ledger_events = try_stream! {
            let _quota_guard = quotas
                .try_acquire(per_connection_counter, None)
                .map_err_into_client_error(|| "subscription limit exceeded")?;

            debug!(from:?; "streaming existing events");
            let ledger_events = storage
                .get_ledger_events(LedgerEventGrouping::Zswap, from, batch_size)
                .await;
            let mut ledger_events = pin!(ledger_events);
            while let Some(ledger_event) = get_next_ledger_event(&mut ledger_events)
                .await
                .map_err_into_server_error(|| format!("get next ledger event from {from:?}"))?
            {
                let ledger_event_id = ledger_event.0.id;
                from = LedgerEventFrom::Id(ledger_event_id.after());
                yield ledger_event.try_into().map_err_into_server_error(|| {
                    format!(
                        "unexpected zswap ledger event with ID {}",
                        LegacyId::from(ledger_event_id)
                    )
                })?;
            }

            // Until an event is streamed, a position is resolved again with each block: it may
            // be past the tip.
            debug!(from:?; "streaming live events");
            let mut block_indexed_stream = pin!(block_indexed_stream);
            while block_indexed_stream
                .try_next()
                .await
                .map_err_into_server_error(|| "get next BlockIndexed event")?
                .is_some()
            {
                debug!(from:?; "streaming next events");

                let ledger_events = storage
                    .get_ledger_events(LedgerEventGrouping::Zswap, from, batch_size)
                    .await;
                let mut ledger_events = pin!(ledger_events);
                while let Some(ledger_event) = get_next_ledger_event(&mut ledger_events)
                    .await
                    .map_err_into_server_error(|| format!("get next ledger event from {from:?}"))?
                {
                    let ledger_event_id = ledger_event.0.id;
                    from = LedgerEventFrom::Id(ledger_event_id.after());
                    yield ledger_event.try_into().map_err_into_server_error(|| {
                        format!(
                            "unexpected zswap ledger event with ID {}",
                            LegacyId::from(ledger_event_id)
                        )
                    })?;
                }
            }

            warn!("stream of BlockIndexed events completed unexpectedly");
        };

        Ok(ledger_events)
    }
}

async fn get_next_ledger_event<E>(
    ledger_events: &mut (
             impl Stream<Item = Result<(LedgerEvent, Last<LedgerEventPosition>), E>> + Unpin
         ),
) -> Result<Option<(LedgerEvent, Last<LedgerEventPosition>)>, E> {
    ledger_events
        .try_next()
        .in_span(Span::root(
            "subscription.zswap-ledger-events.get-next-ledger-event",
            SpanContext::random(),
        ))
        .await
}
