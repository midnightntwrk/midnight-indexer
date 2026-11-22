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

//! A transport adding a round trip to each request, to source as if from a distant node.

use chain_indexer::infra::subxt_node::rpc::{
    Call, CallResult, Subscription, Transport, TransportError, WsTransport,
};
use serde_json::Value;
use std::time::Duration;
use tokio::time::sleep;

/// [WsTransport] waiting `latency`, if any, before each batch and subscription.
pub(super) struct Delayed {
    pub(super) transport: WsTransport,
    pub(super) latency: Duration,
}

impl Delayed {
    /// Wait `latency`; not at all when it is zero, as a zero sleep still waits a timer tick.
    async fn delay(&self) {
        if !self.latency.is_zero() {
            sleep(self.latency).await;
        }
    }
}

impl Transport for Delayed {
    async fn batch(&self, calls: Vec<Call>) -> Result<Vec<CallResult>, TransportError> {
        self.delay().await;
        self.transport.batch(calls).await
    }

    async fn subscribe(
        &self,
        method: &'static str,
        params: Vec<Value>,
        unsubscribe: &'static str,
    ) -> Result<Subscription, TransportError> {
        self.delay().await;
        self.transport.subscribe(method, params, unsubscribe).await
    }

    async fn reconnect(&self) -> Result<(), TransportError> {
        self.transport.reconnect().await
    }
}
