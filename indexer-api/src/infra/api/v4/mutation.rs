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
    domain::{WalletFrom, storage::wallet::WalletStorage},
    infra::api::{
        ApiError, ApiResult, ContextExt, OptionExt, ResultExt,
        v4::{position::TransactionPosition, session_id::SessionId, viewing_key::ViewingKey},
    },
};
use async_graphql::{Context, InputObject, Object, scalar};
use fastrace::trace;
use indexer_common::domain::ZswapIndex;
use log::debug;
use serde::{Deserialize, Serialize};
use std::marker::PhantomData;

pub struct Mutation<S> {
    _s: PhantomData<S>,
}

impl<S> Default for Mutation<S> {
    fn default() -> Self {
        Self { _s: PhantomData }
    }
}

#[Object]
impl<S: WalletStorage> Mutation<S> {
    /// Connect the wallet with the given viewing key and return a session ID.
    #[trace]
    async fn connect(
        &self,
        cx: &Context<'_>,
        #[graphql(secret)] viewing_key: ViewingKey,
        options: Option<ConnectOptions>,
    ) -> ApiResult<SessionId> {
        let from = match options.map(|o| (o.from, o.start_index)) {
            Some((Some(_), Some(_))) => {
                return Err(ApiError::client_message(
                    "`from` and `startIndex` are exclusive",
                ));
            }
            Some((Some(from), None)) => Some(WalletFrom::Position(from.into())),
            Some((None, Some(start_index))) => Some(WalletFrom::StartIndex(ZswapIndex::from(
                u64::try_from(start_index)
                    .ok()
                    .some_or_client_error(|| "startIndex must not be negative")?,
            ))),
            Some((None, None)) | None => None,
        };

        let viewing_key = viewing_key
            .try_into_domain(cx.get_network_id())
            .map_err_into_client_error(|| "invalid viewing key")?;

        let storage = cx.get_wallet_storage::<S>();

        let session_id = storage
            .connect_wallet(&viewing_key, from)
            .await
            .map_err_into_server_error(|| "connect wallet")?;

        let wallet_id = storage
            .resolve_session_id(&session_id)
            .await
            .map_err_into_server_error(|| "resolve session ID")?
            .some_or_client_error(|| "unknown or expired session ID")?;

        debug!(wallet_id:%; "wallet connected");

        Ok(session_id.into())
    }

    /// Disconnect the wallet with the given session ID.
    #[trace]
    async fn disconnect(
        &self,
        cx: &Context<'_>,
        #[graphql(secret)] session_id: SessionId,
    ) -> ApiResult<Unit> {
        let session_id = session_id
            .try_into()
            .map_err_into_client_error(|| "invalid session ID")?;

        let storage = cx.get_wallet_storage::<S>();

        let wallet_id = storage
            .resolve_session_id(&session_id)
            .await
            .map_err_into_server_error(|| "resolve session ID")?
            .some_or_client_error(|| "unknown or expired session ID")?;

        storage
            .disconnect_wallet(&session_id)
            .await
            .map_err_into_server_error(|| "disconnect wallet")?;

        debug!(wallet_id:%; "wallet disconnected");

        Ok(Unit)
    }
}

/// Options for the connect mutation.
#[derive(Debug, Clone, InputObject)]
pub struct ConnectOptions {
    /// Zswap index to start searching for relevant transactions from (inclusive): the search
    /// starts at the transaction holding that commitment, or at the next transaction indexed if
    /// that commitment is not indexed yet.
    #[graphql(deprecation = "Use `from`.")]
    start_index: Option<i64>,
    /// The position to start searching for relevant transactions from, inclusive: the first
    /// transaction at or after it. A position beyond the tip starts at the next transaction
    /// indexed, which may come before the position: transactions before it are searched too.
    from: Option<TransactionPosition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit;

scalar!(Unit);
