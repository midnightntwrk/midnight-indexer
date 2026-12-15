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
    domain::{LedgerEvent, storage::Storage},
    infra::api::{
        ApiResult, ContextExt, ResultExt,
        v4::{ledger_events::ZswapLedgerEvent, legacy_id::LegacyId},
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
    /// Subscribe to zswap ledger events starting at the given ID or at the very start if omitted.
    async fn zswap_ledger_events<'a>(
        &self,
        cx: &'a Context<'a>,
        id: Option<LegacyId>,
    ) -> impl Stream<Item = ApiResult<ZswapLedgerEvent>> {
        // From the given event on, or from the start; an identifier from here on.
        let mut id = id.and_then(Option::from).unwrap_or_default();
        let storage = cx.get_storage::<S>();
        let subscriber = cx.get_subscriber::<B>();
        let batch_size = cx.get_subscription_config().zswap_ledger_events.batch_size;
        let quotas = cx.get_subscription_quotas();
        let per_connection_counter = cx.get_per_connection_counter();

        let block_indexed_stream = subscriber.subscribe::<BlockIndexed>().await;

        try_stream! {
            let _quota_guard = quotas
                .try_acquire(per_connection_counter, None)
                .map_err_into_client_error(|| "subscription limit exceeded")?;

            debug!(id:% = LegacyId::from(id); "streaming existing events");

            let ledger_events = storage
                .get_ledger_events(LedgerEventGrouping::Zswap, id, batch_size)
                .await;
            let mut ledger_events = pin!(ledger_events);
            while let Some(ledger_event) = get_next_ledger_event(&mut ledger_events)
                .await
                .map_err_into_server_error(|| {
                    format!(
                        "get next ledger event at id {}",
                        LegacyId::from(id)
                    )
                })?
            {
                let ledger_event_id = ledger_event.id;
                id = ledger_event_id.after();
                yield ledger_event.try_into().map_err_into_server_error(|| {
                    format!(
                        "unexpected zswap ledger event with ID {}",
                        LegacyId::from(ledger_event_id)
                    )
                })?
            }

            debug!(id:% = LegacyId::from(id); "streaming live events");
            let mut block_indexed_stream = pin!(block_indexed_stream);
            while block_indexed_stream
                .try_next()
                .await
                .map_err_into_server_error(|| "get next BlockIndexed event")?
                .is_some()
            {
                debug!(id:% = LegacyId::from(id); "streaming next events");

                let ledger_events = storage
                    .get_ledger_events(LedgerEventGrouping::Zswap, id, batch_size)
                    .await;
                let mut ledger_events = pin!(ledger_events);
                while let Some(ledger_event) = get_next_ledger_event(&mut ledger_events)
                    .await
                    .map_err_into_server_error(|| {
                        format!(
                            "get next ledger event at id {}",
                            LegacyId::from(id)
                        )
                    })?
                {
                    let ledger_event_id = ledger_event.id;
                    id = ledger_event_id.after();
                    yield ledger_event.try_into().map_err_into_server_error(|| {
                        format!(
                            "unexpected zswap ledger event with ID {}",
                            LegacyId::from(ledger_event_id)
                        )
                    })?
                }
            }

            warn!("stream of BlockIndexed events completed unexpectedly");
        }
    }
}

async fn get_next_ledger_event<E>(
    ledger_events: &mut (impl Stream<Item = Result<LedgerEvent, E>> + Unpin),
) -> Result<Option<LedgerEvent>, E> {
    ledger_events
        .try_next()
        .in_span(Span::root(
            "subscription.zswap-ledger-events.get-next-ledger-event",
            SpanContext::random(),
        ))
        .await
}
