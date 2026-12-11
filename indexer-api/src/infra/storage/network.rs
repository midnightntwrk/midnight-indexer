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
    domain::{network::ProtocolVersion, storage::network::NetworkStorage},
    infra::storage::Storage,
};
use fastrace::trace;
use indoc::indoc;

impl NetworkStorage for Storage {
    #[trace]
    async fn get_protocol_versions(&self) -> Result<Vec<ProtocolVersion>, sqlx::Error> {
        let query = indoc! {"
            SELECT protocol_version, ledger_version, block_height
            FROM protocol_versions
            ORDER BY block_height
        "};

        sqlx::query_as::<_, ProtocolVersion>(query)
            .fetch_all(&*self.pool)
            .await
    }
}
