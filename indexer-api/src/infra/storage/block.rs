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
    domain::{Block, BlockReference, storage::block::BlockStorage},
    infra::storage::Storage,
};
use async_stream::try_stream;
use fastrace::trace;
use futures::Stream;
use indexer_common::{
    domain::{BlockHash, ProtocolVersion},
    stream::flatten_chunks,
};
use indoc::indoc;
use sqlx::FromRow;
use std::num::NonZeroU32;

impl BlockStorage for Storage {
    #[trace]
    async fn get_latest_block(&self) -> Result<Option<Block>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        sqlx::query_as(query).fetch_optional(&*self.pool).await
    }

    #[trace]
    async fn get_latest_block_height(&self) -> Result<Option<u32>, sqlx::Error> {
        sqlx::query_scalar::<_, i64>("SELECT height FROM blocks ORDER BY height DESC LIMIT 1")
            .fetch_optional(&*self.pool)
            .await?
            .map(u32::try_from)
            .transpose()
            .map_err(|error| sqlx::Error::Decode(error.into()))
    }

    #[trace]
    async fn get_latest_protocol_version(&self) -> Result<Option<ProtocolVersion>, sqlx::Error> {
        let query = indoc! {"
            SELECT protocol_version
            FROM blocks
            ORDER BY height DESC
            LIMIT 1
        "};

        sqlx::query_as::<_, (i64,)>(query)
            .fetch_optional(&*self.pool)
            .await?
            .map(|(protocol_version,)| {
                ProtocolVersion::try_from(protocol_version)
                    .map_err(|error| sqlx::Error::Decode(error.into()))
            })
            .transpose()
    }

    async fn get_blocks_by_hashes(&self, hashes: &[BlockHash]) -> Result<Vec<Block>, sqlx::Error> {
        if hashes.is_empty() {
            return Ok(vec![]);
        }
        self.get_blocks_by_hashes(hashes).await
    }

    #[trace(properties = { "height": "{height}" })]
    async fn get_block_by_height(&self, height: u32) -> Result<Option<Block>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root
            FROM blocks
            WHERE height = $1
            LIMIT 1
        "};

        sqlx::query_as(query)
            .bind(height as i64)
            .fetch_optional(&*self.pool)
            .await
    }

    #[trace(properties = { "height": "{height}" })]
    async fn get_block_reference_by_height(
        &self,
        height: u32,
    ) -> Result<Option<BlockReference>, sqlx::Error> {
        let query = indoc! {"
            SELECT height, hash, protocol_version
            FROM blocks
            WHERE height = $1
        "};

        sqlx::query_as(query)
            .bind(height as i64)
            .fetch_optional(&*self.pool)
            .await
    }

    #[trace(properties = { "ids": "{ids:?}" })]
    async fn get_block_references_by_transaction_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<(u64, BlockReference)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(vec![]);
        }

        let block_references = self.get_block_references_by_transaction_ids(ids).await?;

        Ok(block_references
            .into_iter()
            .map(
                |TransactionBlockReference {
                     transaction_id,
                     block,
                 }| (transaction_id, block),
            )
            .collect())
    }

    fn get_blocks(
        &self,
        mut height: u32,
        batch_size: NonZeroU32,
    ) -> impl Stream<Item = Result<Block, sqlx::Error>> {
        let chunks = try_stream! {
            loop {
                let blocks = self.get_blocks(height, batch_size).await?;

                match blocks.last() {
                    Some(block) => height = block.height + 1,
                    None => break,
                }

                yield blocks;
            }
        };

        flatten_chunks(chunks)
    }
}

impl Storage {
    #[cfg(feature = "cloud")]
    async fn get_blocks_by_hashes(&self, hashes: &[BlockHash]) -> Result<Vec<Block>, sqlx::Error> {
        let hashes = hashes.iter().map(|h| h.as_ref()).collect::<Vec<_>>();

        let query = indoc! {"
            SELECT
                id,
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root
            FROM blocks
            WHERE hash = ANY($1)
        "};

        sqlx::query_as(query)
            .bind(hashes)
            .fetch_all(&*self.pool)
            .await
    }

    #[cfg(feature = "standalone")]
    async fn get_blocks_by_hashes(&self, hashes: &[BlockHash]) -> Result<Vec<Block>, sqlx::Error> {
        use sqlx::{QueryBuilder, Sqlite};

        let query = indoc! {"
            SELECT
                id,
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root
            FROM blocks
            WHERE hash IN (
        "};

        let mut query = QueryBuilder::<Sqlite>::new(query);
        let mut sep = query.separated(", ");
        for hash in hashes {
            sep.push_bind(hash.as_ref());
        }
        query.push(")");

        query.build_query_as().fetch_all(&*self.pool).await
    }

    #[cfg(feature = "cloud")]
    async fn get_block_references_by_transaction_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<TransactionBlockReference>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                transactions.id AS transaction_id,
                blocks.height,
                blocks.hash,
                blocks.protocol_version
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE transactions.id = ANY($1)
        "};

        sqlx::query_as(query)
            .bind(ids.iter().map(|id| *id as i64).collect::<Vec<_>>())
            .fetch_all(&*self.pool)
            .await
    }

    #[cfg(feature = "standalone")]
    async fn get_block_references_by_transaction_ids(
        &self,
        ids: &[u64],
    ) -> Result<Vec<TransactionBlockReference>, sqlx::Error> {
        use sqlx::{QueryBuilder, Sqlite};

        let query = indoc! {"
            SELECT
                transactions.id AS transaction_id,
                blocks.height,
                blocks.hash,
                blocks.protocol_version
            FROM transactions
            INNER JOIN blocks ON blocks.id = transactions.block_id
            WHERE transactions.id IN (
        "};

        let mut query = QueryBuilder::<Sqlite>::new(query);
        let mut ids_separated = query.separated(", ");
        for id in ids {
            ids_separated.push_bind(*id as i64);
        }
        query.push(")");

        query.build_query_as().fetch_all(&*self.pool).await
    }

    #[trace(properties = { "height": "{height}", "batch_size": "{batch_size}" })]
    async fn get_blocks(
        &self,
        height: u32,
        batch_size: NonZeroU32,
    ) -> Result<Vec<Block>, sqlx::Error> {
        let query = indoc! {"
            SELECT
                id,
                hash,
                height,
                protocol_version,
                parent_hash,
                author,
                timestamp,
                zswap_merkle_tree_root,
                ledger_parameters,
                zswap_end_index,
                dust_commitment_end_index,
                dust_generation_end_index,
                dust_commitment_merkle_tree_root,
                dust_generation_merkle_tree_root
            FROM blocks
            WHERE height >= $1
            ORDER BY height
            LIMIT $2
        "};

        sqlx::query_as(query)
            .bind(height as i64)
            .bind(batch_size.get() as i64)
            .fetch_all(&*self.pool)
            .await
    }
}

// A reference to a block with the ID of one of its transactions. sqlx decodes each tuple element
// from one column, so a `(i64, BlockReference)` tuple cannot hold the reference's columns.
#[derive(FromRow)]
struct TransactionBlockReference {
    #[sqlx(try_from = "i64")]
    transaction_id: u64,
    #[sqlx(flatten)]
    block: BlockReference,
}
