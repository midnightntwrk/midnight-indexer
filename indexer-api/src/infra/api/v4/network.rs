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
    domain::{self, storage::Storage},
    infra::api::{ApiResult, ContextExt, ResultExt},
};
use async_graphql::{ComplexObject, Context, SimpleObject};
use indexer_common::domain::{BlockNumber, id};
use std::marker::PhantomData;

/// The network the indexer serves.
#[derive(Debug, SimpleObject)]
#[graphql(complex)]
pub struct Network<S: Storage> {
    /// The network id, such as `preview`, `preprod` or `mainnet`.
    id: String,
    /// The version of the numbering of contract action, ledger event and bridge event ids. Ids
    /// and cursors stored under another version name other items: discard them and resync.
    /// Indexers without this field number them as version 1.
    identifier_version: u32,
    #[graphql(skip)]
    _s: PhantomData<S>,
}

impl<S: Storage> Network<S> {
    pub fn new(id: String) -> Self {
        Self {
            id,
            identifier_version: id::VERSION,
            _s: PhantomData,
        }
    }
}

#[ComplexObject]
impl<S: Storage> Network<S> {
    /// The history of protocol versions, in height order: one entry for the first block of each
    /// run of a version, genesis included. A version appears again if the chain returns to it, so
    /// neither protocol nor ledger versions are certain to rise.
    async fn protocol_versions(&self, cx: &Context<'_>) -> ApiResult<Vec<ProtocolVersion>> {
        let protocol_versions = cx
            .get_storage::<S>()
            .get_protocol_versions()
            .await
            .map_err_into_server_error(|| "get protocol versions")?;

        Ok(protocol_versions.into_iter().map(Into::into).collect())
    }
}

/// A protocol version, from the block it took effect at.
#[derive(Debug, SimpleObject)]
pub struct ProtocolVersion {
    /// The protocol version: the runtime spec version.
    protocol_version: u32,
    /// The ledger version the protocol version runs.
    ledger_version: u32,
    /// The height of the first block run by this protocol version.
    block_height: BlockNumber,
}

impl From<domain::network::ProtocolVersion> for ProtocolVersion {
    fn from(protocol_version: domain::network::ProtocolVersion) -> Self {
        let domain::network::ProtocolVersion {
            protocol_version,
            ledger_version,
            block_height,
        } = protocol_version;
        Self {
            protocol_version,
            ledger_version,
            block_height,
        }
    }
}
