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
        DParameter, DustRegistrationEvent, TermsAndConditions,
        extrinsic::{Applied, Phase},
        node,
    },
    infra::subxt_node::{
        AURA_ENGINE_ID, BABE_ENGINE_ID, ConsensusEngine::*, header::SubstrateHeaderExt, runtimes,
    },
    pipeline::{
        decode::{
            AuthoritySetError, CpuPool, Decoder, Error, TEST_STACK_SIZE, block_authorities,
            chunks_in_decode, decode, decode_d_parameter, decode_terms_and_conditions,
            deserialize::deserialize,
        },
        sourcing::{
            self, Runtime, metadata_spec_version,
            storage::{AURA_AUTHORITIES, BABE_AUTHORITIES},
        },
    },
};
use futures::{FutureExt, StreamExt, TryStreamExt, stream};
use indexer_common::domain::{
    BlockHash, BlockNumber, ByteArray, ByteVec, ContractAttributes, LedgerVersion, ProtocolVersion,
};
use parity_scale_codec::{Compact, Decode, Encode};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::{
    env, fs,
    hint::black_box,
    num::NonZeroUsize,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};
use subxt::{
    Metadata,
    config::{
        Hasher,
        substrate::{BlakeTwo256, Digest, DigestItem, SubstrateHeader},
    },
    utils::H256,
};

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

/// The event count is the length of `System.Events`, a SCALE vector, at genesis too.
#[test]
fn event_count_is_the_length_of_system_events() {
    for (name, fixture) in fixtures() {
        let events = bytes(&fixture["sourced"]["events"]);
        let expected = Compact::<u32>::decode(&mut events.as_ref())
            .expect("events start with their length")
            .0;

        let decoded = node::Block::try_from(sourced_of(&fixture["sourced"]))
            .unwrap_or_else(|error| panic!("{name}: cannot decode: {error:?}"));

        assert_eq!(decoded.event_count, expected, "{name}");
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
    let pool =
        Arc::new(CpuPool::new(NonZeroUsize::new(threads).unwrap(), TEST_STACK_SIZE).unwrap());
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

    let pool = Arc::new(CpuPool::new(NonZeroUsize::new(2).unwrap(), TEST_STACK_SIZE).unwrap());
    let decoded = decode(stream::iter(chunks), pool, NonZeroUsize::new(1).unwrap())
        .map_ok(|block| hex(block.hash))
        .try_collect::<Vec<_>>()
        .await
        .expect("blocks decode");

    assert_eq!(decoded, expected);
}

#[tokio::test]
async fn pool_runs_a_job_on_its_threads() {
    let pool = CpuPool::new(NonZeroUsize::MIN, TEST_STACK_SIZE).unwrap();

    let thread = pool
        .run(|| thread::current().name().map(str::to_owned))
        .await;

    assert_eq!(thread.as_deref(), Some("decode-0"));
}

#[tokio::test]
async fn pool_job_panic_is_raised_in_the_caller() {
    let pool = CpuPool::new(NonZeroUsize::MIN, TEST_STACK_SIZE).unwrap();

    let panic = AssertUnwindSafe(pool.run::<()>(|| panic!("job panicked")))
        .catch_unwind()
        .await
        .expect_err("the job's panic is raised");

    assert_eq!(panic.downcast_ref::<&str>(), Some(&"job panicked"));
    assert_eq!(pool.run(|| 1).await, 1, "the pool runs the next job");
}

/// A pool thread gets the stack size it is built with: a job holding 4 MiB on its stack overflows a
/// thread with Rust's default 2 MiB stack, which aborts the test process.
#[test]
fn pool_threads_get_the_stack_size() {
    const ON_STACK: usize = 4 * 1024 * 1024;

    // A default stack as large as the job's would let it pass without the pool's stack size.
    let default_stack = env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|size| size.parse::<usize>().ok());
    assert!(
        default_stack.is_none_or(|size| size < ON_STACK),
        "RUST_MIN_STACK is at least {ON_STACK} bytes"
    );

    let pool = CpuPool::new(NonZeroUsize::MIN, TEST_STACK_SIZE).expect("pool builds");
    let sum = pool.0.install(|| {
        let on_stack = black_box([1u8; ON_STACK]);
        on_stack.iter().map(|byte| *byte as usize).sum::<usize>()
    });

    assert_eq!(sum, ON_STACK);
}

#[test]
fn deserialization_on_threads() {
    let transactions = regular_transactions();
    let on = |threads| {
        CpuPool::new(NonZeroUsize::new(threads).unwrap(), TEST_STACK_SIZE)
            .expect("pool builds")
            .0
            .install(|| {
                // Many times over, so that every thread deserializes every transaction.
                (0..16)
                    .into_par_iter()
                    .flat_map_iter(|_| transactions.iter())
                    .map(|(bytes, ledger_version)| deserialize(bytes, *ledger_version))
                    .collect::<Result<Vec<_>, _>>()
                    .expect("transactions deserialize")
            })
    };

    let one = on(1);
    let four = on(4);
    assert_eq!(four, one);
    assert!(
        one.iter()
            .any(|deserialized| !deserialized.contract_actions.is_empty())
    );
}

#[test]
fn deploy_deserializes_in_the_threads_storage() {
    let transactions = regular_transactions();
    for ledger_version in LedgerVersion::ALL {
        let deploys = transactions
            .iter()
            .filter(|(_, version)| *version == ledger_version)
            .map(|(bytes, ledger_version)| deserialize(bytes, *ledger_version))
            .collect::<Result<Vec<_>, _>>()
            .expect("transactions deserialize")
            .into_iter()
            .flat_map(|deserialized| deserialized.contract_actions)
            .filter(|action| matches!(action.attributes, ContractAttributes::Deploy))
            .count();

        assert!(deploys > 0, "a {ledger_version} fixture deploys a contract");
    }
}

#[test]
fn corrupt_transaction_fails_its_block() {
    let sourcing::Block::Block {
        hash,
        height,
        header: (header, protocol_version),
        runtime,
        ..
    } = fixture_block("preview-2.1")
    else {
        panic!("preview-2.1 is not genesis");
    };
    let decoder =
        Decoder::new(hash, height, header, protocol_version, runtime).expect("decoder is built");
    let (valid, _) = regular_transactions()
        .into_iter()
        .find(|(_, ledger_version)| *ledger_version == LedgerVersion::V9)
        .expect("a V9 transaction");

    let applied = Ok(Applied::Fully {
        tx_hash: ByteArray([0; 32]),
    });
    let transactions = vec![
        (
            Phase::ApplyExtrinsic(1),
            runtimes::Transaction::Regular(valid.into()),
            applied.clone(),
        ),
        (
            Phase::ApplyExtrinsic(2),
            runtimes::Transaction::Regular(vec![0xff; 8].into()),
            applied,
        ),
    ];
    let error = decoder
        .transactions(transactions)
        .expect_err("a corrupt transaction fails");

    assert!(matches!(
        error,
        Error::Transaction {
            hash: error_hash,
            height: error_height,
            phase: Phase::ApplyExtrinsic(2),
            ..
        } if error_hash == hash && error_height == height
    ));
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

/// Regular transaction fixtures in indexer-common, with their ledger versions.
fn regular_transactions() -> Vec<(Vec<u8>, LedgerVersion)> {
    [
        ("block_128537_tx.raw", LedgerVersion::V8),
        ("block_164460_tx.raw", LedgerVersion::V8),
        ("block_1788980_tx.raw", LedgerVersion::V8),
        ("v8_regular_tx_deploy_undeployed.raw", LedgerVersion::V8),
        ("v10_regular_tx_deploy_undeployed.raw", LedgerVersion::V10),
        ("tx_1_2_2.raw", LedgerVersion::V10),
        ("tx_1_2_3.raw", LedgerVersion::V10),
        ("v9_regular_tx_devnet_182048.raw", LedgerVersion::V9),
        ("v9_regular_tx_devnet_210505.raw", LedgerVersion::V9),
    ]
    .into_iter()
    .map(|(file, ledger_version)| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../indexer-common/tests")
            .join(file);
        (fs::read(path).expect("fixture can be read"), ledger_version)
    })
    .collect()
}

/// A [node::Block], every byte field in full, except transactions: their hashes.
fn render(block: &node::Block) -> Value {
    use node::Transaction::*;
    let transactions = block
        .transactions
        .iter()
        .map(|(_, transaction, _)| match transaction {
            Regular(transaction) => json!({ "regular": hex(transaction.hash) }),
            System(transaction) => json!({ "system": hex(transaction.hash) }),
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
