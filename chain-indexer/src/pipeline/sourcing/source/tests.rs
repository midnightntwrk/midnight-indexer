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

use crate::pipeline::sourcing::{
    Block::*,
    Error, MetadataCache, metadata_spec_version,
    source::{authority_set, source},
    storage::{AURA_AUTHORITIES, BABE_AUTHORITIES, StorageItem},
    tests::chain::{Chain, SPEC_VERSION, SPEC_VERSION_1_0, hash, hashes, hex, node_rpc},
};
use indexer_common::domain::{BlockNumber, ByteVec};
use parity_scale_codec::Encode;
use std::{sync::Arc, time::Duration};

#[tokio::test(start_paused = true)]
async fn source_from_genesis() {
    let (chain, node) = Chain::default().node();
    let rpc = node_rpc(Arc::new(node), 64, 4);
    let metadata = MetadataCache::default();

    let chunk = source(&rpc, &metadata, 0, &hashes(0..=3), None, true)
        .await
        .expect("chunk is sourced");

    assert_eq!(chunk.len(), 4);
    let Genesis {
        hash: genesis_hash,
        state_key,
        ledger_state,
        cnight_mappings,
        ..
    } = &chunk[0]
    else {
        panic!("block 0 is genesis");
    };
    assert_eq!(*genesis_hash, hash(0));
    assert_eq!(**state_key, hash(0).0.to_vec().encode());
    assert_eq!(**ledger_state, [0xab, 0xcd]);
    assert_eq!(cnight_mappings.len(), 1);

    for (n, block) in chunk.iter().enumerate().skip(1) {
        let n = n as BlockNumber;
        let Block {
            height,
            state_key,
            parent,
            authority_set,
            extrinsics,
            events,
            ..
        } = block
        else {
            panic!("block {n} is not genesis");
        };
        assert_eq!(*height, n);
        assert_eq!(**state_key, hash(n).0.to_vec().encode());
        assert_eq!(*parent, hash(n - 1));
        // Aura's set from the parent's state, BABE's from its own.
        assert_eq!(*authority_set, authority_set_of(n - 1, n));
        assert_eq!(extrinsics.len(), 1);
        assert_eq!(*extrinsics[0], hash(n).0);
        assert_eq!(**events, hash(n).0);
    }

    // Metadata is fetched once for the whole run; `Core_version` never.
    assert_eq!(chain.calls_of("Metadata_metadata_at_version").len(), 1);
    assert!(chain.calls_of("Core_version").is_empty());
}

#[tokio::test(start_paused = true)]
async fn header_of_another_block_fails() {
    // The node answers block 101's header with a fork block's, which hashes to another hash.
    let (_, node) = Chain {
        wrong_headers: vec![101],
        ..Default::default()
    }
    .node();
    let rpc = node_rpc(Arc::new(node), 64, 4);

    let error = source(
        &rpc,
        &MetadataCache::default(),
        100,
        &hashes(100..=101),
        Some(hash(99)),
        false,
    )
    .await
    .expect_err("the header does not hash to its block's hash");

    assert!(
        matches!(&error, Error::HeaderMismatch { hash: wrong, .. } if *wrong == hash(101)),
        "{error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn system_parameters_change_only() {
    // The system parameters change at block 3 and again at block 6.
    let (chain, node) = Chain {
        system_parameters: vec![1, 1, 1, 2, 2, 2, 3],
        ..Default::default()
    }
    .node();
    let rpc = node_rpc(Arc::new(node), 64, 4);
    let metadata = MetadataCache::default();

    let first = source(&rpc, &metadata, 1, &hashes(1..=3), Some(hash(0)), true)
        .await
        .expect("first chunk is sourced");
    let second = source(&rpc, &metadata, 4, &hashes(4..=6), Some(hash(3)), false)
        .await
        .expect("second chunk is sourced");

    let (d_parameters, terms_and_conditions) = first
        .iter()
        .chain(&second)
        .map(|block| match block {
            Block {
                d_parameter,
                terms_and_conditions,
                ..
            }
            | Genesis {
                d_parameter,
                terms_and_conditions,
                ..
            } => (d_parameter.to_vec(), terms_and_conditions.is_some()),
        })
        .unzip::<_, _, Vec<_>, Vec<_>>();
    // The D-Parameter on every block.
    let d_parameter = |n: u16| (n, n).encode();
    assert_eq!(d_parameters, [1, 1, 2, 2, 2, 3].map(d_parameter).to_vec());
    // The terms and conditions at the first of the run, then at the changes at 3 and 6, also
    // across the chunk boundary; read from storage, without runtime calls.
    assert_eq!(
        terms_and_conditions,
        vec![true, false, true, false, false, true]
    );
    assert_eq!(*chain.terms_and_conditions_reads.lock(), vec![1, 3, 6]);
    assert!(
        chain
            .calls_of("SystemParametersApi_get_d_parameter")
            .is_empty()
    );
    assert!(
        chain
            .calls_of("SystemParametersApi_get_terms_and_conditions")
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn system_parameters_unset_set_and_removed() {
    // Neither item is set at block 1, both are set at 2, removed at 4 and set again at 5.
    let (chain, node) = Chain {
        system_parameters: vec![1, 0, 1, 1, 0, 2, 2],
        ..Default::default()
    }
    .node();
    let rpc = node_rpc(Arc::new(node), 64, 4);

    let blocks = source(
        &rpc,
        &MetadataCache::default(),
        1,
        &hashes(1..=6),
        Some(hash(0)),
        true,
    )
    .await
    .expect("chunk is sourced");

    let (d_parameters, terms_and_conditions) = blocks
        .iter()
        .map(|block| match block {
            Block {
                d_parameter,
                terms_and_conditions,
                ..
            }
            | Genesis {
                d_parameter,
                terms_and_conditions,
                ..
            } => (d_parameter.to_vec(), terms_and_conditions.is_some()),
        })
        .unzip::<_, _, Vec<_>, Vec<_>>();
    // An absent D-Parameter reads as (0, 0).
    let d_parameter = |n: u16| (n, n).encode();
    assert_eq!(d_parameters, [0, 1, 1, 0, 2, 2].map(d_parameter).to_vec());
    // The terms and conditions where set for the first time and set again; unset at the run's
    // first block and removed, they are absent, and a removal is no change, as on main.
    assert_eq!(
        terms_and_conditions,
        vec![false, true, false, false, true, false]
    );
    assert_eq!(*chain.terms_and_conditions_reads.lock(), vec![2, 5]);
}

#[tokio::test(start_paused = true)]
async fn authority_set_change_only() {
    // The authority set changes at block 3, the last of the first chunk, and at block 4, the
    // first of the second.
    let (chain, node) = Chain {
        authority_sets: vec![1, 1, 1, 2, 3, 3, 3],
        ..Default::default()
    }
    .node();
    let rpc = node_rpc(Arc::new(node), 64, 4);
    let metadata = MetadataCache::default();

    let first = source(&rpc, &metadata, 1, &hashes(1..=3), Some(hash(0)), true)
        .await
        .expect("first chunk is sourced");
    let second = source(&rpc, &metadata, 4, &hashes(4..=6), Some(hash(3)), false)
        .await
        .expect("second chunk is sourced");

    let authority_sets = first
        .iter()
        .chain(&second)
        .map(|block| match block {
            Block { authority_set, .. } => authority_set.clone(),
            Genesis { .. } => panic!("no genesis"),
        })
        .collect::<Vec<_>>();
    // Aura's set is the parent's, BABE's the block's own.
    let expected = [(1, 1), (1, 1), (1, 2), (2, 3), (3, 3), (3, 3)]
        .map(|(aura, babe)| authority_set_with([aura; 32], [babe; 32]));
    assert_eq!(authority_sets, expected);

    // Both items' values are read at each chunk's parent and where the set changed, never
    // elsewhere.
    let mut reads = chain.authority_set_reads.lock().clone();
    reads.sort();
    assert_eq!(reads, vec![0, 0, 3, 3, 3, 3, 4, 4]);
}

#[test]
fn block_authority_set() {
    let item = |item: StorageItem, value: u8| (item.key.to_vec().into(), vec![value].into());
    let parent: [(ByteVec, ByteVec); 2] = [item(AURA_AUTHORITIES, 1), item(BABE_AUTHORITIES, 2)];
    let own: [(ByteVec, ByteVec); 2] = [item(AURA_AUTHORITIES, 3), item(BABE_AUTHORITIES, 4)];

    // Aura's set from the parent's state, BABE's from the block's own.
    assert_eq!(
        authority_set(Some(&parent), Some(&own)),
        [item(AURA_AUTHORITIES, 1), item(BABE_AUTHORITIES, 4)]
    );
    // An item absent from its state is absent, as BABE's before node 3.0.
    assert_eq!(
        authority_set(Some(&parent[..1]), Some(&own[..1])),
        [item(AURA_AUTHORITIES, 1)]
    );
    // Without the parent's state there is no Aura set.
    assert_eq!(authority_set(None, Some(&own)), [item(BABE_AUTHORITIES, 4)]);
}

#[tokio::test(start_paused = true)]
async fn no_serial_fetch() {
    let (_, node) = Chain::default().node();
    let node = Arc::new(node.with_delay(Duration::from_millis(20)));
    let rpc = node_rpc(node.clone(), 8, 4);
    let metadata = MetadataCache::default();

    source(&rpc, &metadata, 1, &hashes(1..=32), Some(hash(0)), false)
        .await
        .expect("chunk is sourced");

    // 32 blocks at 2 entries each in batches of 8: 8 batches, 4 at a time, none waiting on
    // another block's result.
    assert_eq!(node.max_in_flight(), 4);
    assert!(node.batch_sizes().iter().all(|&size| size <= 8));
}

#[tokio::test(start_paused = true)]
async fn metadata_after_set_code_upgrade() {
    // `set_code` lands in block 5: its state already runs 2.1, but block 6 is the first one
    // executed, and stamped, by 2.1. Each block's runtime is in its parent's state.
    let versions = metadata_versions(Chain {
        stamped_2_1_from: Some(6),
        state_2_1_from: Some(5),
        ..Default::default()
    })
    .await
    .expect("chunk is sourced");

    assert_eq!(
        versions,
        vec![
            Some(SPEC_VERSION_1_0),
            Some(SPEC_VERSION),
            Some(SPEC_VERSION)
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn enactment() {
    // `set_code` lands in block 5, as at mainnet 1,774,491: block 5 is the last executed by
    // 1.0.300 and block 6 the first executed by 2.1.
    let (chain, node) = Chain {
        stamped_2_1_from: Some(6),
        state_2_1_from: Some(5),
        ..Default::default()
    }
    .node();
    let rpc = node_rpc(Arc::new(node), 64, 4);
    let chunk = source(
        &rpc,
        &MetadataCache::default(),
        5,
        &chain.hashes(5..=7),
        Some(chain.hash(4)),
        true,
    )
    .await
    .expect("chunk is sourced");

    // One metadata per runtime, each from the state of the parent of its first block.
    assert_eq!(
        chain.calls_of("Metadata_metadata_at_version"),
        vec![chain.hash(4), chain.hash(5)]
    );
    // No runtime version lookup, and the StateKey comes from each block itself, never from its
    // parent or its successor.
    assert!(chain.calls_of("Core_version").is_empty());
    let state_keys = chunk
        .iter()
        .map(|block| match block {
            Block { state_key, .. } => state_key.to_vec(),
            Genesis { .. } => panic!("no genesis"),
        })
        .collect::<Vec<_>>();
    let expected = (5..=7)
        .map(|n| chain.hash(n).0.to_vec().encode())
        .collect::<Vec<_>>();
    assert_eq!(state_keys, expected);
    assert!(
        chain
            .calls
            .lock()
            .iter()
            .all(|call| call.params.first() != Some(&hex(chain.hash(8))))
    );
}

#[tokio::test(start_paused = true)]
async fn metadata_after_switch_without_set_code() {
    // Block 6 is stamped 2.1 while its parent's state still runs 1.0.300, as on a chain that
    // switched runtimes like a hard fork: the metadata comes from block 6's own state.
    let versions = metadata_versions(Chain {
        stamped_2_1_from: Some(6),
        state_2_1_from: Some(6),
        ..Default::default()
    })
    .await
    .expect("chunk is sourced");

    assert_eq!(
        versions,
        vec![
            Some(SPEC_VERSION_1_0),
            Some(SPEC_VERSION),
            Some(SPEC_VERSION)
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn metadata_of_another_runtime_is_rejected() {
    // Every block is stamped 2.1, but no state runs it.
    let error = metadata_versions(Chain {
        state_2_1_from: Some(BlockNumber::MAX),
        ..Default::default()
    })
    .await
    .expect_err("no metadata of the stamped runtime");

    assert!(matches!(
        error,
        Error::MetadataVersion {
            spec_version: SPEC_VERSION,
            ref found,
            ..
        } if *found == vec![Some(SPEC_VERSION_1_0), Some(SPEC_VERSION_1_0)]
    ));
}

/// The metadata spec versions of the blocks of a chunk sourced at heights 5 to 7.
async fn metadata_versions(chain: Chain) -> Result<Vec<Option<u32>>, Error> {
    let (chain, node) = chain.node();
    let rpc = node_rpc(Arc::new(node), 64, 4);
    let chunk = source(
        &rpc,
        &MetadataCache::default(),
        5,
        &chain.hashes(5..=7),
        Some(chain.hash(4)),
        true,
    )
    .await?;

    Ok(chunk
        .iter()
        .map(|block| match block {
            Block { runtime, .. } | Genesis { runtime, .. } => {
                metadata_spec_version(&runtime.metadata)
            }
        })
        .collect())
}

/// A block's authority set in the fake chain: Aura's from the parent at `parent`, BABE's from
/// the block at `own`, each block's authority being its hash.
fn authority_set_of(parent: BlockNumber, own: BlockNumber) -> Vec<(ByteVec, ByteVec)> {
    authority_set_with(hash(parent).0, hash(own).0)
}

/// Authority set naming one Aura and one BABE authority.
fn authority_set_with(aura: [u8; 32], babe: [u8; 32]) -> Vec<(ByteVec, ByteVec)> {
    vec![
        (
            AURA_AUTHORITIES.key.to_vec().into(),
            vec![aura].encode().into(),
        ),
        (
            BABE_AUTHORITIES.key.to_vec().into(),
            vec![babe].encode().into(),
        ),
    ]
}
