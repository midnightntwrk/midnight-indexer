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
    domain::{
        BlockRef, DParameter, DustRegistrationEvent, TermsAndConditions,
        node::{self, Node},
    },
    infra::subxt_node::{
        AURA_ENGINE_ID, BABE_ENGINE_ID, Config,
        ConsensusEngine::*,
        SubxtNode,
        header::SubstrateHeaderExt,
        rpc::{NodeRpc, ReconnectPolicy, WsTransport},
        runtimes,
    },
    pipeline::{
        decode::{
            AuthoritySetError, CpuPool, block_authorities, chunks_in_decode, decode,
            decode_d_parameter, decode_terms_and_conditions,
        },
        sourcing::{
            self, MetadataCache, Runtime, metadata_spec_version, resolve,
            storage::{AURA_AUTHORITIES, BABE_AUTHORITIES},
        },
    },
};
use futures::{FutureExt, StreamExt, TryStreamExt, stream};
use indexer_common::domain::{BlockHash, BlockNumber, ByteArray, ByteVec, ProtocolVersion};
use parity_scale_codec::{Decode, Encode};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    env, fs,
    num::NonZeroUsize,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subxt::{
    Metadata,
    config::{
        Hasher,
        substrate::{BlakeTwo256, Digest, DigestItem, SubstrateHeader},
    },
    utils::H256,
};

/// Records decode fixtures: for each `label=height` in `FIXTURE_HEIGHTS`, the block at that
/// height as the block sourcing pipeline sources it, and the [node::Block] the subxt-based node
/// adapter makes from the same block. Metadata missing from `.node` is saved alongside.
#[tokio::test]
#[ignore = "records fixtures from the node at NODE_URL"]
async fn record_decode_fixtures() {
    let url = env::var("NODE_URL").expect("NODE_URL");
    let name = env::var("FIXTURE_NAME").expect("FIXTURE_NAME");
    let heights = env::var("FIXTURE_HEIGHTS").expect("FIXTURE_HEIGHTS");
    // Only the scheme, host and port: a provider's URL may carry an API key.
    let node_url = url
        .parse::<http::Uri>()
        .ok()
        .and_then(|uri| {
            let authority = uri.authority()?.as_str().rsplit('@').next()?.to_owned();
            Some(format!("{}://{authority}", uri.scheme_str()?))
        })
        .expect("NODE_URL has a scheme and host");

    let transport = WsTransport::new(url.as_str(), Default::default())
        .await
        .expect("node can be reached");
    let rpc = NodeRpc::new(
        transport,
        NonZeroUsize::new(64).unwrap(),
        NonZeroUsize::new(4).unwrap(),
        ReconnectPolicy {
            max_delay: Duration::from_secs(1),
            max_attempts: 3,
        },
    );
    let metadata = MetadataCache::default();
    let mut node = SubxtNode::new(Config {
        url: url.clone(),
        reconnect_max_delay: Duration::from_secs(1),
        reconnect_max_attempts: 3,
        subscription_recovery_timeout: Duration::from_secs(30),
        source_chunk_size: NonZeroUsize::new(64).unwrap(),
        source_chunks_ahead: NonZeroUsize::new(8).unwrap(),
        rpc_batch_size: NonZeroUsize::new(64).unwrap(),
        rpc_batches_in_flight: NonZeroUsize::new(16).unwrap(),
    })
    .await
    .expect("node adapter connects");
    let genesis_hash = resolve(&rpc, 0..=0).await.expect("genesis resolves")[0];

    fs::create_dir_all(fixtures_dir().join("metadata")).expect("fixtures dir");

    for label_height in heights.split(',') {
        let (label, height) = label_height.split_once('=').expect("label=height");
        let height = height.trim().parse::<BlockNumber>().expect("height");

        let (parent, hash) = if height == 0 {
            (None, genesis_hash)
        } else {
            let hashes = resolve(&rpc, height - 1..=height)
                .await
                .expect("hashes resolve");
            (Some(hashes[0]), hashes[1])
        };

        let sourced = sourcing::source(&rpc, &metadata, height, &[hash], parent, true)
            .await
            .expect("block is sourced")
            .pop()
            .expect("one block");
        let made = {
            let after = parent.map(|parent| BlockRef {
                hash: parent,
                height: u64::from(height - 1),
            });
            let blocks = node.finalized_blocks(after);
            let mut blocks = pin!(blocks);
            blocks
                .try_next()
                .await
                .expect("node adapter makes block")
                .expect("one block")
        };
        assert_eq!(made.hash, hash);

        use sourcing::Block::*;
        let sourced_metadata = match &sourced {
            Genesis { runtime, .. } | Block { runtime, .. } => runtime.metadata.clone(),
        };
        let metadata_hash = hex(sourced_metadata.hasher().hash());
        if std::panic::catch_unwind(|| metadata_with_hash(&metadata_hash)).is_err() {
            // Not in `.node`: keep the node's metadata with the fixtures.
            let bytes = fetch_metadata_bytes(&rpc, hash).await;
            let file = format!("{}.scale", metadata_hash.as_str().unwrap());
            fs::write(fixtures_dir().join("metadata").join(file), bytes)
                .expect("metadata can be written");
        }

        let recorded_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time after epoch")
            .as_secs();
        let fixture = json!({
            "provenance": {
                "node_url": node_url,
                "genesis_hash": hex(genesis_hash),
                "height": height,
                "recorded_at": recorded_at,
            },
            "sourced": sourced_json(&sourced),
            "made": render(&made),
        });
        let path = fixtures_dir().join(format!("{name}-{label}.json"));
        fs::write(&path, serde_json::to_string(&fixture).unwrap()).expect("fixture can be written");
        println!("recorded {}", path.display());
    }
}

#[test]
fn decode_round_trip() {
    let fixtures = fixtures();
    assert!(!fixtures.is_empty(), "decode fixtures are present");

    for (name, fixture) in fixtures {
        let decoded = node::Block::try_from(sourced_of(&fixture["sourced"]))
            .unwrap_or_else(|error| panic!("{name}: cannot decode: {error:?}"));
        let decoded = render(&decoded);
        let made = &fixture["made"];

        for (field, expected) in made.as_object().expect("made fields") {
            assert_eq!(decoded[field], *expected, "{name}: {field}");
        }
    }
}

#[test]
fn fixture_headers_hash_to_their_blocks() {
    for (name, fixture) in fixtures() {
        let sourced = &fixture["sourced"];
        let header = bytes(&sourced["header"]);
        let header_hash = ByteArray(BlakeTwo256.hash(&header).0);
        assert_eq!(header_hash, block_hash(&sourced["hash"]), "{name}");
        // Recorded from the decoded header, re-encoded: the same bytes.
        let decoded = SubstrateHeader::<H256>::decode(&mut &header[..]).expect("header decodes");
        assert_eq!(decoded.encode(), header.as_ref(), "{name}");
    }
}

#[test]
fn unseen_runtime() {
    // A 2.1 spec version without a `.node` entry decodes with the metadata the block carries.
    let block = restamped(fixture_block("preview-2.1"), 2_001_001);
    let decoded = node::Block::try_from(block).expect("in-range spec version decodes");
    assert_eq!(
        decoded.protocol_version,
        ProtocolVersion::try_from(2_001_001_u32).unwrap()
    );
}

#[test]
fn d_parameter_from_storage() {
    assert_eq!(
        decode_d_parameter(&(3u16, 5u16).encode()).expect("D-Parameter decodes"),
        DParameter {
            num_permissioned_candidates: 3,
            num_registered_candidates: 5,
        }
    );
    assert!(decode_d_parameter(&[3]).is_err(), "too short");
    let value = [(3u16, 5u16).encode(), vec![0]].concat();
    assert!(decode_d_parameter(&value).is_err(), "too long");
}

#[test]
fn terms_and_conditions_from_storage() {
    let value = ([9u8; 32], b"https://example.com".to_vec()).encode();
    assert_eq!(
        decode_terms_and_conditions(&value).expect("terms and conditions decode"),
        TermsAndConditions {
            hash: ByteArray([9; 32]),
            url: "https://example.com".to_owned(),
        }
    );
    assert!(decode_terms_and_conditions(&value[..32]).is_err(), "no URL");
    let value = [value, vec![0]].concat();
    assert!(decode_terms_and_conditions(&value).is_err(), "too long");
}

#[test]
fn authorities_by_engine() {
    let (aura_only, babe_trusted) = protocol_versions();

    // An Aura digest picks the Aura set.
    let aura = vec![aura_pre_digest()];
    assert_eq!(
        authorities(aura.clone(), aura_only),
        Some(vec![[1; 32], [2; 32]])
    );
    assert_eq!(
        authorities(aura, babe_trusted),
        Some(vec![[1; 32], [2; 32]])
    );

    // A BABE digest picks the BABE set, once BABE digests are trusted; before that no author.
    let babe = vec![babe_pre_digest(1)];
    assert_eq!(
        authorities(babe.clone(), babe_trusted),
        Some(vec![[6; 32], [7; 32]])
    );
    assert_eq!(authorities(babe, aura_only), None);

    // The first authoring digest decides, without falling back.
    let mixed = vec![babe_pre_digest(1), aura_pre_digest()];
    assert_eq!(
        authorities(mixed.clone(), babe_trusted),
        Some(vec![[6; 32], [7; 32]])
    );
    assert_eq!(authorities(mixed, aura_only), Some(vec![[1; 32], [2; 32]]));

    assert_eq!(authorities(vec![], babe_trusted), None);
}

#[test]
fn authority_set_guard() {
    let (aura_only, babe_trusted) = protocol_versions();

    // A runtime without the digest engine's authority set storage fails, naming it: 2.1 has no
    // Babe.Authorities.
    let babe = header_with(vec![babe_pre_digest(1)]);
    let error = block_authorities(
        &babe,
        babe_trusted,
        &authority_set(),
        &metadata_of(aura_only),
    )
    .expect_err("no BABE storage");
    assert!(matches!(
        error,
        AuthoritySetError::Missing {
            engine: Babe,
            item: BABE_AUTHORITIES
        }
    ));

    // A present but empty set gives no author.
    let aura = header_with(vec![aura_pre_digest()]);
    let empty = vec![(
        AURA_AUTHORITIES.key.to_vec().into(),
        Vec::<[u8; 32]>::new().encode().into(),
    )];
    let authorities = block_authorities(&aura, babe_trusted, &empty, &metadata_of(babe_trusted))
        .expect("authority set");
    assert_eq!(authorities, Some(vec![]));
}

#[test]
fn cpu_pool_chunks_in_decode() {
    assert_eq!(chunks_in_decode(15, 512), 2);
    assert_eq!(chunks_in_decode(15, 120), 2);
    assert_eq!(chunks_in_decode(32, 16), 3);
    assert_eq!(chunks_in_decode(32, 8), 5);
}

#[tokio::test]
async fn cpu_pool_bounds_chunks_in_decode() {
    // Chunks of one block, so that the chunks pulled from the input and not yet yielded are the
    // chunks in decode.
    let blocks = fixtures()
        .into_iter()
        .filter(|(name, _)| name == "preview-2.1" || name == "preview-upgrade-first-2.1")
        .map(|(_, fixture)| fixture)
        .collect::<Vec<_>>();
    let chunks = (0..5)
        .flat_map(|_| &blocks)
        .map(|fixture| Ok(vec![sourced_of(&fixture["sourced"])]))
        .collect::<Vec<_>>();
    let (threads, chunk_size) = (4, 1);
    let bound = chunks_in_decode(threads, chunk_size);

    let pulled = Arc::new(AtomicUsize::new(0));
    let in_decode = stream::iter(chunks).inspect({
        let pulled = pulled.clone();
        move |_| {
            pulled.fetch_add(1, Ordering::SeqCst);
        }
    });
    let pool = Arc::new(CpuPool::new(NonZeroUsize::new(threads).unwrap()).unwrap());
    let most = decode(in_decode, pool, NonZeroUsize::new(chunk_size).unwrap())
        .try_fold((0, 0), |(yielded, most), _| {
            let pulled = pulled.load(Ordering::SeqCst);
            async move { Ok((yielded + 1, most.max(pulled - yielded))) }
        })
        .await
        .expect("blocks decode")
        .1;

    assert!(most <= bound, "{most} chunks in decode, at most {bound}");
}

#[tokio::test]
async fn cpu_pool_decode_in_height_order() {
    let blocks = fixtures()
        .into_iter()
        .filter(|(name, _)| name.starts_with("preview-"))
        .map(|(_, fixture)| fixture)
        .collect::<Vec<_>>();
    let expected = blocks
        .iter()
        .map(|fixture| fixture["made"]["hash"].clone())
        .collect::<Vec<_>>();
    let chunks = blocks
        .iter()
        .map(|fixture| Ok(vec![sourced_of(&fixture["sourced"])]))
        .collect::<Vec<_>>();

    let pool = Arc::new(CpuPool::new(NonZeroUsize::new(2).unwrap()).unwrap());
    let decoded = decode(stream::iter(chunks), pool, NonZeroUsize::new(1).unwrap())
        .map_ok(|block| hex(block.hash))
        .try_collect::<Vec<_>>()
        .await
        .expect("blocks decode");

    assert_eq!(decoded, expected);
}

#[tokio::test]
async fn pool_runs_a_job_on_its_threads() {
    let pool = CpuPool::new(NonZeroUsize::MIN).unwrap();

    let thread = pool
        .run(|| thread::current().name().map(str::to_owned))
        .await;

    assert_eq!(thread.as_deref(), Some("decode-0"));
}

#[tokio::test]
async fn pool_job_panic_is_raised_in_the_caller() {
    let pool = CpuPool::new(NonZeroUsize::MIN).unwrap();

    let panic = AssertUnwindSafe(pool.run::<()>(|| panic!("job panicked")))
        .catch_unwind()
        .await
        .expect_err("the job's panic is raised");

    assert_eq!(panic.downcast_ref::<&str>(), Some(&"job panicked"));
    assert_eq!(pool.run(|| 1).await, 1, "the pool runs the next job");
}

fn aura_pre_digest() -> DigestItem {
    DigestItem::PreRuntime(AURA_ENGINE_ID, 4u64.encode())
}

fn authorities(logs: Vec<DigestItem>, protocol_version: ProtocolVersion) -> Option<Vec<[u8; 32]>> {
    block_authorities(
        &header_with(logs),
        protocol_version,
        &authority_set(),
        &metadata_of(protocol_version),
    )
    .expect("authority set")
}

/// Authority-set items: Aura's `[1; 32], [2; 32]` and BABE's `[6; 32], [7; 32]`.
fn authority_set() -> Vec<(ByteVec, ByteVec)> {
    vec![
        (
            AURA_AUTHORITIES.key.to_vec().into(),
            vec![[1u8; 32], [2; 32]].encode().into(),
        ),
        (
            BABE_AUTHORITIES.key.to_vec().into(),
            vec![([6u8; 32], 1u64), ([7; 32], 1)].encode().into(),
        ),
    ]
}

fn babe_pre_digest(authority_index: u32) -> DigestItem {
    let mut pre_digest = vec![2];
    pre_digest.extend(authority_index.encode());
    DigestItem::PreRuntime(BABE_ENGINE_ID, pre_digest)
}

fn block_hash(value: &Value) -> BlockHash {
    ByteArray(bytes(value).to_vec().try_into().expect("32 bytes"))
}

fn bytes(value: &Value) -> ByteVec {
    const_hex::decode(value.as_str().expect("hex string"))
        .expect("hex")
        .into()
}

/// The SCALE-encoded `RuntimeMetadataPrefixed` the node serves at the given block.
async fn fetch_metadata_bytes(rpc: &NodeRpc<WsTransport>, at: BlockHash) -> Vec<u8> {
    use crate::infra::subxt_node::rpc::Batch;

    let batch = Batch::default().call(at, "Metadata_metadata_at_version", &15u32.encode());
    let result = rpc
        .batch(batch)
        .await
        .expect("metadata call")
        .pop()
        .unwrap();
    let value = result.expect("metadata call succeeds")["value"]
        .as_str()
        .expect("value")
        .to_owned();
    let bytes = const_hex::decode(value).expect("hex");
    Option::<Vec<u8>>::decode(&mut &bytes[..])
        .expect("optional metadata")
        .expect("metadata v15")
}

fn fixture_block(name: &str) -> sourcing::Block {
    let (_, fixture) = fixtures()
        .into_iter()
        .find(|(fixture, _)| fixture == name)
        .unwrap_or_else(|| panic!("fixture {name}"));
    sourced_of(&fixture["sourced"])
}

fn fixtures() -> Vec<(String, Value)> {
    let mut fixtures = fs::read_dir(fixtures_dir())
        .expect("fixtures can be read")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "json").then_some(path)
        })
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let fixture = serde_json::from_slice(&fs::read(&path).expect("fixture can be read"))
                .expect("fixture is JSON");
            (name, fixture)
        })
        .collect::<Vec<_>>();
    fixtures.sort_by(|(a, _), (b, _)| a.cmp(b));
    fixtures
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/decode")
}

fn header_with(logs: Vec<DigestItem>) -> SubstrateHeader<H256> {
    SubstrateHeader {
        parent_hash: H256::zero(),
        number: 1,
        state_root: H256::zero(),
        extrinsics_root: H256::zero(),
        digest: Digest { logs },
    }
}

fn hex(bytes: impl AsRef<[u8]>) -> Value {
    const_hex::encode_prefixed(bytes).into()
}

/// The metadata of the `.node` runtime declaring the protocol version's spec version.
fn metadata_of(protocol_version: ProtocolVersion) -> Metadata {
    let spec_version = u32::from(protocol_version);
    fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node"))
        .expect(".node can be read")
        .filter_map(|entry| fs::read(entry.ok()?.path().join("metadata.scale")).ok())
        .map(|bytes| Metadata::decode(&mut &bytes[..]).expect("metadata can be decoded"))
        .find(|metadata| metadata_spec_version(metadata) == Some(spec_version))
        .unwrap_or_else(|| panic!("no runtime with spec version {spec_version}"))
}

/// The metadata with the given hash: from the `.node` directory, else from the fixtures.
fn metadata_with_hash(hash: &Value) -> Metadata {
    let node_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.node");
    let node_metadata = fs::read_dir(&node_dir)
        .expect(".node can be read")
        .filter_map(|entry| fs::read(entry.ok()?.path().join("metadata.scale")).ok());
    let fixture_metadata = fs::read_dir(fixtures_dir().join("metadata"))
        .into_iter()
        .flatten()
        .filter_map(|entry| fs::read(entry.ok()?.path()).ok());

    node_metadata
        .chain(fixture_metadata)
        .map(|bytes| Metadata::decode(&mut &bytes[..]).expect("metadata can be decoded"))
        .find(|metadata| hex(metadata.hasher().hash()) == *hash)
        .unwrap_or_else(|| panic!("no metadata with hash {hash}"))
}

fn pairs(pairs: &[(ByteVec, ByteVec)]) -> Value {
    pairs
        .iter()
        .map(|(key, value)| json!([hex(key), hex(value)]))
        .collect()
}

fn pairs_of(value: &Value) -> Vec<(ByteVec, ByteVec)> {
    value
        .as_array()
        .expect("pairs")
        .iter()
        .map(|pair| (bytes(&pair[0]), bytes(&pair[1])))
        .collect()
}

/// A protocol version before BABE digests are trusted, and one from then on.
fn protocol_versions() -> (ProtocolVersion, ProtocolVersion) {
    (
        ProtocolVersion::try_from(2_001_000_u32).unwrap(),
        ProtocolVersion::try_from(3_000_000_u32).unwrap(),
    )
}

/// A [node::Block], every byte field in full, except transactions: their SHA-256 hashes.
fn render(block: &node::Block) -> Value {
    use runtimes::Transaction::*;
    let transactions = block
        .transactions
        .iter()
        .map(|(_, transaction, _)| match transaction {
            Regular(bytes) => json!({ "regular": hex(Sha256::digest(bytes)) }),
            System(bytes) => json!({ "system": hex(Sha256::digest(bytes)) }),
        })
        .collect::<Vec<_>>();

    let outcomes = block
        .transactions
        .iter()
        .map(|(phase, _, outcome)| json!([format!("{phase:?}"), format!("{outcome:?}")]))
        .collect::<Vec<_>>();

    use DustRegistrationEvent::*;
    let dust_registration_events = block
        .dust_registration_events
        .iter()
        .map(|(_, _, event)| match event {
            Registration {
                cardano_stake_key,
                dust_address,
            } => json!({ "registration": [hex(cardano_stake_key), hex(dust_address)] }),
            Deregistration {
                cardano_stake_key,
                dust_address,
            } => json!({ "deregistration": [hex(cardano_stake_key), hex(dust_address)] }),
            MappingAdded {
                cardano_stake_key,
                dust_address,
                utxo_id,
                utxo_index,
            } => json!({
                "mapping_added": [hex(cardano_stake_key), hex(dust_address), hex(utxo_id), utxo_index]
            }),
            MappingRemoved {
                cardano_stake_key,
                dust_address,
                utxo_id,
                utxo_index,
            } => json!({
                "mapping_removed": [hex(cardano_stake_key), hex(dust_address), hex(utxo_id), utxo_index]
            }),
        })
        .collect::<Vec<_>>();

    let bridge_events = block
        .bridge_events
        .iter()
        .map(|(_, _, event)| event)
        .collect::<Vec<_>>();

    json!({
        "hash": hex(block.hash),
        "height": block.height,
        "protocol_version": u32::from(block.protocol_version),
        "parent_hash": hex(block.parent_hash),
        "author": block.author.map(hex),
        "timestamp": block.timestamp,
        "state_key": hex(&block.state_key),
        "transactions": transactions,
        "outcomes": outcomes,
        "dust_registration_events": dust_registration_events,
        "bridge_events": serde_json::to_value(&bridge_events).expect("bridge events serialize"),
        "d_parameter": block.d_parameter.as_ref().map(|d_parameter| json!([
            d_parameter.num_permissioned_candidates,
            d_parameter.num_registered_candidates,
        ])),
        "terms_and_conditions": block
            .terms_and_conditions
            .as_ref()
            .map(|terms| json!([hex(terms.hash), terms.url])),
    })
}

/// The block with its header's `MNSV` stamp replaced.
fn restamped(block: sourcing::Block, spec_version: u32) -> sourcing::Block {
    let sourcing::Block::Block {
        hash,
        height,
        header: (mut header, _),
        state_key,
        d_parameter,
        terms_and_conditions,
        runtime,
        parent,
        authority_set,
        extrinsics,
        events,
    } = block
    else {
        panic!("not genesis");
    };
    for log in header.digest.logs.iter_mut() {
        if let DigestItem::Consensus(engine, data) = log
            && engine == b"MNSV"
        {
            *data = spec_version.encode();
        }
    }

    sourcing::Block::Block {
        hash,
        height,
        header: (
            header,
            ProtocolVersion::try_from(spec_version).expect("supported spec version"),
        ),
        state_key,
        d_parameter,
        terms_and_conditions,
        runtime,
        parent,
        authority_set,
        extrinsics,
        events,
    }
}

/// A [sourcing::Block] as fixture JSON; its metadata by hash.
fn sourced_json(block: &sourcing::Block) -> Value {
    use sourcing::Block::*;
    match block {
        Genesis {
            hash,
            header,
            state_key,
            d_parameter,
            terms_and_conditions,
            runtime,
            ledger_state: _,
            cnight_mappings,
            extrinsics,
            events,
        } => json!({
            "kind": "genesis",
            "extrinsics": extrinsics.iter().map(hex).collect::<Vec<_>>(),
            "events": hex(events),
            "hash": hex(hash),
            "header": hex(header.0.encode()),
            "state_key": hex(state_key),
            "d_parameter": hex(d_parameter),
            "terms_and_conditions": terms_and_conditions.as_ref().map(hex),
            "metadata_hash": hex(runtime.metadata.hasher().hash()),
            "cnight_mappings": pairs(cnight_mappings),
        }),
        Block {
            hash,
            height,
            header,
            state_key,
            d_parameter,
            terms_and_conditions,
            runtime,
            parent,
            authority_set,
            extrinsics,
            events,
        } => json!({
            "kind": "block",
            "hash": hex(hash),
            "height": height,
            "header": hex(header.0.encode()),
            "state_key": hex(state_key),
            "d_parameter": hex(d_parameter),
            "terms_and_conditions": terms_and_conditions.as_ref().map(hex),
            "metadata_hash": hex(runtime.metadata.hasher().hash()),
            "parent": { "hash": hex(parent) },
            "authority_set": pairs(authority_set),
            "extrinsics": extrinsics.iter().map(hex).collect::<Vec<_>>(),
            "events": hex(events),
        }),
    }
}

fn sourced_of(sourced: &Value) -> sourcing::Block {
    let metadata = metadata_with_hash(&sourced["metadata_hash"]);
    let spec_version =
        metadata_spec_version(&metadata).expect("metadata declares its spec version");
    let runtime = Runtime::new(spec_version, Arc::new(metadata));
    let header = SubstrateHeader::<H256>::decode(&mut &bytes(&sourced["header"])[..])
        .expect("header decodes");
    let protocol_version = header
        .protocol_version()
        .expect("supported protocol version")
        .expect("protocol version");
    let d_parameter = bytes(&sourced["d_parameter"]);
    let terms_and_conditions = (!sourced["terms_and_conditions"].is_null())
        .then(|| bytes(&sourced["terms_and_conditions"]));

    match sourced["kind"].as_str() {
        Some("genesis") => sourcing::Block::Genesis {
            hash: block_hash(&sourced["hash"]),
            header: (header, protocol_version),
            state_key: bytes(&sourced["state_key"]),
            d_parameter,
            terms_and_conditions,
            runtime,
            ledger_state: vec![0xab].into(),
            cnight_mappings: pairs_of(&sourced["cnight_mappings"]),
            extrinsics: sourced["extrinsics"]
                .as_array()
                .expect("extrinsics")
                .iter()
                .map(bytes)
                .collect(),
            events: bytes(&sourced["events"]),
        },
        _ => sourcing::Block::Block {
            hash: block_hash(&sourced["hash"]),
            height: BlockNumber::try_from(sourced["height"].as_u64().expect("height"))
                .expect("height is a block number"),
            header: (header, protocol_version),
            state_key: bytes(&sourced["state_key"]),
            d_parameter,
            terms_and_conditions,
            runtime,
            parent: block_hash(&sourced["parent"]["hash"]),
            authority_set: pairs_of(&sourced["authority_set"]),
            extrinsics: sourced["extrinsics"]
                .as_array()
                .expect("extrinsics")
                .iter()
                .map(bytes)
                .collect(),
            events: bytes(&sourced["events"]),
        },
    }
}
