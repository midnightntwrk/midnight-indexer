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

use indexer_common::domain::BlockNumber;
use sqlx::FromRow;

/// The first block of a run of blocks with the same protocol version.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ProtocolVersion {
    #[sqlx(try_from = "i64")]
    pub protocol_version: u32,
    #[sqlx(try_from = "i64")]
    pub ledger_version: u32,
    #[sqlx(try_from = "i64")]
    pub block_height: BlockNumber,
}
