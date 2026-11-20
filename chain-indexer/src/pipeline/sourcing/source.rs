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

//! The Source stage: the raw data of the blocks of a chunk.

use crate::{
    infra::subxt_node::{
        header::SubstrateHeaderExt,
        rpc::{self, Batch, CallResult, NodeRpc, Transport, method},
    },
    pipeline::{
        metric::{self, Timer},
        sourcing::{
            self, AURA_AUTHORITIES, BABE_AUTHORITIES, CNIGHT_MAPPINGS_ITEMS, Chunk, Error,
            Producer, block_number, call_value,
            chunk::Planned,
            decode_header, header_bytes,
            metadata::MetadataCache,
            resolve::canonical,
            storage::{
                authority_set_hashes, authority_set_items, authority_set_of, block_storage_items,
                events_of, parent_storage_items, query_storage, state_key_of, storage_query,
                system_parameter_hashes,
            },
            storage_key,
        },
    },
};
use futures::{StreamExt, TryStreamExt, future::try_join, stream};
use indexer_common::domain::{BlockHash, BlockNumber, ByteArray, ByteVec};
use metrics::counter;
use serde_json::Value;
use std::{collections::HashMap, future::Future};
use subxt::ArcMetadata;

#[cfg(test)]
mod tests;

/// The runtime API function returning the D-Parameter.
pub(super) const D_PARAMETER_FUNCTION: &str = "SystemParametersApi_get_d_parameter";
/// The runtime API function returning the terms and conditions.
pub(super) const TERMS_AND_CONDITIONS_FUNCTION: &str =
    "SystemParametersApi_get_terms_and_conditions";

impl<T: Transport> Producer<T> {
    /// Resolve and source a planned chunk.
    pub(super) fn source_planned(
        &self,
        planned: Planned,
    ) -> impl Future<Output = Result<(Planned, Chunk), Error>> + use<T> {
        let rpc = self.rpc.clone();
        let metadata = self.metadata.clone();

        async move {
            let start = *planned.spec.heights.start();
            let end = *planned.spec.heights.end();

            let resolved = async {
                match &planned.spec.hashes {
                    Some(hashes) if start == 0 => Ok((None, hashes.clone())),
                    Some(hashes) => {
                        let parent =
                            canonical(&rpc, start - 1..=start - 1, hashes.first().copied()).await?;
                        Ok((parent.first().copied(), hashes.clone()))
                    }
                    None if start == 0 => Ok((None, canonical(&rpc, 0..=end, None).await?)),
                    None => {
                        let mut hashes = canonical(&rpc, start - 1..=end, None).await?;
                        let parent = hashes.remove(0);
                        Ok((Some(parent), hashes))
                    }
                }
            };

            let chunk = match resolved.await {
                Ok((parent, hashes)) => {
                    match source(
                        &rpc,
                        &metadata,
                        start,
                        &hashes,
                        parent,
                        planned.first_of_run,
                    )
                    .await
                    {
                        // A hash at the wrong height: leave the chunk empty, so that Verify
                        // re-sources it.
                        Err(Error::HeightMismatch { .. }) => vec![],
                        chunk => chunk?,
                    }
                }
                // A near height without a block yet: leave the chunk empty, so that Verify walks
                // the parent links from the finalized tip.
                Err(Error::Unresolved(_)) if planned.spec.near => vec![],
                Err(error) => return Err(error),
            };

            Ok((planned, chunk))
        }
    }
}

/// The Source stage: the raw data of the blocks with the given consecutive hashes, the first at
/// height `start` with the parent `parent`, `None` for genesis.
///
/// One round fetches every block's header, body and storage, its StateKey included; a second
/// fetches the system parameters where due (first of a run, or changed), changed authority sets and
/// the metadata of runtimes not seen before.
pub(crate) async fn source<T: Transport>(
    rpc: &NodeRpc<T>,
    metadata: &MetadataCache,
    start: BlockNumber,
    hashes: &[BlockHash],
    parent: Option<BlockHash>,
    first_of_run: bool,
) -> Result<Chunk, Error> {
    let _timer = Timer::start(metric::SOURCE_DURATION);
    let batch = hashes.iter().fold(Batch::default(), |batch, &hash| {
        batch.header(hash).body(hash)
    });

    let block_items = block_storage_items();
    let storage = stream::iter(hashes.iter().copied())
        .map(|hash| query_storage(rpc, hash, block_items.clone()))
        .buffered(rpc.max_calls_in_flight())
        .try_collect::<Vec<_>>();
    let parent_storage = async {
        match parent {
            Some(parent) => query_storage(rpc, parent, parent_storage_items())
                .await
                .map(Some),
            None => Ok(None),
        }
    };

    let (results, (storage, parent_storage)) = try_join(
        async { rpc.batch(batch).await.map_err(Error::from) },
        try_join(storage, parent_storage),
    )
    .await?;

    let parent_authority_set = parent_storage.as_deref().map(authority_set_of);
    let mut previous_authority_set_hashes = parent_storage.as_deref().map(authority_set_hashes);
    let mut previous_system_parameters = parent_storage.as_deref().map(system_parameter_hashes);
    let mut results = results.into_iter();
    let mut sourced = Vec::with_capacity(hashes.len());

    for (i, (&hash, storage)) in hashes.iter().zip(storage).enumerate() {
        let mut next = || results.next().expect("two results per block");
        let header = header_bytes(next(), hash)?;
        let extrinsics = body(next(), hash)?;
        let state_key = state_key_of(&storage).ok_or(Error::MissingStateKey(hash))?;

        let height = start + i as BlockNumber;
        let decoded_header = decode_header(&header, hash)?;
        let header_height = block_number(decoded_header.number)?;
        if header_height != height {
            return Err(Error::HeightMismatch {
                hash,
                height,
                header_height,
            });
        }
        let protocol_version = decoded_header
            .protocol_version()
            .map_err(|error| Error::ProtocolVersion(hash, error))?
            .ok_or(Error::MissingProtocolVersion(hash))?;
        let parent_hash = ByteArray(decoded_header.parent_hash.0);

        let metadata = metadata
            .get(
                rpc,
                u32::from(protocol_version),
                hash,
                (height != 0).then_some(parent_hash),
            )
            .await?;

        let system_parameter_hashes = system_parameter_hashes(&storage);
        let system_parameters_due = (i == 0 && first_of_run)
            || height == 0
            || previous_system_parameters.as_ref() != Some(&system_parameter_hashes);
        previous_system_parameters = Some(system_parameter_hashes);

        let authority_set_hashes = authority_set_hashes(&storage);
        let authority_set_changed =
            previous_authority_set_hashes.as_ref() != Some(&authority_set_hashes);
        previous_authority_set_hashes = Some(authority_set_hashes);

        sourced.push(Block {
            hash,
            height,
            header,
            parent_hash,
            state_key,
            metadata,
            extrinsics,
            events: events_of(&storage),
            authority_set: vec![],
            authority_set_changed,
            system_parameters_due,
        });
    }

    let (mut system_parameters, mut authority_sets) = try_join(
        system_parameters(rpc, &sourced),
        changed_authority_sets(rpc, &sourced),
    )
    .await?;
    // A block's own set is read where it changed, else carried on, and is its successor's parent
    // set.
    sourced
        .iter_mut()
        .fold(parent_authority_set, |parent_authority_set, block| {
            // The block's own set, fetched only where it differs from its parent's.
            let authority_sets = authority_sets.remove(&block.hash);
            let parent = parent_authority_set.as_deref();
            // Not fetched, its set is unchanged: its parent's.
            let current = authority_sets.as_deref().or(parent);
            block.authority_set = authority_set(parent, current);
            // This block's set is the next block's parent set.
            authority_sets.or(parent_authority_set)
        });
    let genesis = match sourced.first() {
        Some(block) if block.height == 0 => Some(genesis(rpc, block.hash).await?),
        _ => None,
    };

    let chunk = sourced
        .into_iter()
        .zip(
            genesis
                .into_iter()
                .map(Some)
                .chain(std::iter::repeat_with(|| None)),
        )
        .map(|(block, genesis)| {
            let system_parameters = system_parameters.remove(&block.hash);
            block.into_block(system_parameters, genesis)
        })
        .collect::<Chunk>();
    counter!(metric::SOURCED_BLOCK_COUNT).increment(chunk.len() as u64);

    Ok(chunk)
}

/// A block as sourced, before it becomes a [sourcing::Block].
struct Block {
    hash: BlockHash,
    height: BlockNumber,
    header: ByteVec,
    parent_hash: BlockHash,
    state_key: ByteVec,
    metadata: ArcMetadata,
    extrinsics: Vec<ByteVec>,
    events: ByteVec,
    authority_set: Vec<(ByteVec, ByteVec)>,
    authority_set_changed: bool,
    system_parameters_due: bool,
}

/// The genesis block's data from the chain spec and from its cNight mapping storage.
struct Genesis {
    ledger_state: ByteVec,
    cnight_mappings: Vec<(ByteVec, ByteVec)>,
}

impl Block {
    fn into_block(
        self,
        system_parameters: Option<(ByteVec, ByteVec)>,
        genesis: Option<Genesis>,
    ) -> sourcing::Block {
        match genesis {
            Some(genesis) => sourcing::Block::Genesis {
                hash: self.hash,
                header: self.header,
                state_key: self.state_key,
                system_parameters: system_parameters.expect("system parameters are due at genesis"),
                metadata: self.metadata,
                ledger_state: genesis.ledger_state,
                cnight_mappings: genesis.cnight_mappings,
                extrinsics: self.extrinsics,
                events: self.events,
            },
            None => sourcing::Block::Block {
                hash: self.hash,
                height: self.height,
                header: self.header,
                state_key: self.state_key,
                system_parameters,
                metadata: self.metadata,
                parent: self.parent_hash,
                authority_set: self.authority_set,
                extrinsics: self.extrinsics,
                events: self.events,
            },
        }
    }
}

/// The system parameters of every block they are due for, by block hash.
async fn system_parameters<T: Transport>(
    rpc: &NodeRpc<T>,
    sourced: &[Block],
) -> Result<HashMap<BlockHash, (ByteVec, ByteVec)>, Error> {
    let due = sourced
        .iter()
        .filter(|block| block.system_parameters_due)
        .map(|block| block.hash)
        .collect::<Vec<_>>();
    if due.is_empty() {
        return Ok(HashMap::new());
    }

    let batch = due.iter().fold(Batch::default(), |batch, &hash| {
        batch
            .call(hash, D_PARAMETER_FUNCTION, &[])
            .call(hash, TERMS_AND_CONDITIONS_FUNCTION, &[])
    });
    let mut results = rpc.batch(batch).await?.into_iter();

    due.into_iter()
        .map(|hash| {
            let d_parameter = call_value(
                results.next().expect("two results per block"),
                D_PARAMETER_FUNCTION,
                hash,
            )?;
            let terms_and_conditions = call_value(
                results.next().expect("two results per block"),
                TERMS_AND_CONDITIONS_FUNCTION,
                hash,
            )?;
            Ok((hash, (d_parameter, terms_and_conditions)))
        })
        .collect()
}

/// The authority set of every block whose authority-set storage differs from its predecessor's, by
/// block hash.
async fn changed_authority_sets<T: Transport>(
    rpc: &NodeRpc<T>,
    sourced: &[Block],
) -> Result<HashMap<BlockHash, Vec<(ByteVec, ByteVec)>>, Error> {
    let changed = sourced
        .iter()
        .filter(|block| block.authority_set_changed)
        .map(|block| block.hash)
        .collect::<Vec<_>>();
    let items = authority_set_items("value").collect::<Vec<_>>();

    stream::iter(changed)
        .map(|hash| {
            let storage = query_storage(rpc, hash, items.clone());
            async move { Ok((hash, authority_set_of(&storage.await?))) }
        })
        .buffered(rpc.max_calls_in_flight())
        .try_collect()
        .await
}

/// The genesis ledger state from the chain spec, and the cNight mappings at genesis.
async fn genesis<T: Transport>(rpc: &NodeRpc<T>, hash: BlockHash) -> Result<Genesis, Error> {
    let properties = async {
        let batch = Batch::default().chain_spec_properties();
        let properties = rpc
            .batch(batch)
            .await?
            .pop()
            .expect("one result per call")
            .map_err(|source| rpc::Error::Call {
                method: method::CHAIN_SPEC_PROPERTIES,
                source,
            })?;

        let ledger_state = properties
            .get("genesis_state")
            .and_then(Value::as_str)
            .ok_or(Error::MissingGenesisLedgerState)?;
        const_hex::decode(ledger_state)
            .map(ByteVec::from)
            .map_err(|error| Error::Decode {
                what: "genesis ledger state",
                hash,
                source: error.into(),
            })
    };

    let items = CNIGHT_MAPPINGS_ITEMS
        .into_iter()
        .map(|item| storage_query(item, "descendantsValues"))
        .collect();
    let (ledger_state, mappings) = try_join(properties, query_storage(rpc, hash, items)).await?;

    let cnight_mappings = mappings
        .into_iter()
        .filter_map(|item| item.value.map(|value| (item.key, value)))
        .collect();

    Ok(Genesis {
        ledger_state,
        cnight_mappings,
    })
}

fn body(body: CallResult, hash: BlockHash) -> Result<Vec<ByteVec>, Error> {
    let body = body.map_err(|source| rpc::Error::Call {
        method: method::ARCHIVE_BODY,
        source,
    })?;
    let body = serde_json::from_value::<Option<Vec<String>>>(body)
        .map_err(|source| rpc::Error::Decode {
            method: method::ARCHIVE_BODY,
            source,
        })?
        .ok_or(Error::MissingBody(hash))?;

    body.into_iter()
        .map(|extrinsic| {
            const_hex::decode(extrinsic)
                .map(ByteVec::from)
                .map_err(|error| Error::Decode {
                    what: "body",
                    hash,
                    source: error.into(),
                })
        })
        .collect()
}

/// The authority set that can verify a block's author, as storage key and value, from the
/// items in its parent's state and in its own: Aura's from the parent's, as an Aura rotation applies
/// from the next block, and BABE's from the block's own, which holds the set of the epoch it belongs
/// to. An item absent from its state is absent.
fn authority_set(
    parent: Option<&[(ByteVec, ByteVec)]>,
    own: Option<&[(ByteVec, ByteVec)]>,
) -> Vec<(ByteVec, ByteVec)> {
    let entry = |set: &[(ByteVec, ByteVec)], item| {
        let key = storage_key(item);
        set.iter()
            .find(|(stored_key, _)| **stored_key == key)
            .cloned()
    };

    let aura = parent.and_then(|set| entry(set, AURA_AUTHORITIES));
    let babe = own.and_then(|set| entry(set, BABE_AUTHORITIES));
    aura.into_iter().chain(babe).collect()
}
