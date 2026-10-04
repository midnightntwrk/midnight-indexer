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

pub(crate) mod header;
pub mod rpc;
pub(crate) mod runtimes;

use indexer_common::{
    domain::{BlockAuthor, ProtocolVersion, ProtocolVersionError},
    error::BoxError,
};
use parity_scale_codec::Decode;
use serde::Deserialize;
use std::{num::NonZeroUsize, time::Duration};
use subxt::config::substrate::{ConsensusEngineId, DigestItem, DigestItem::PreRuntime};
use thiserror::Error;

pub(crate) const AURA_ENGINE_ID: ConsensusEngineId = *b"aura";
pub(crate) const BABE_ENGINE_ID: ConsensusEngineId = *b"BABE";

/// `spec_version` of the first runtime with `pallet-consensus-engine`, [`ACTIVATION_SPEC_VERSION`]
/// in `midnight-primitives-consensus-engine`. From this version on the pallet rejects a block whose
/// Aura and BABE pre-runtime digests are out of layout, so BABE digests are trusted.
///
/// [`ACTIVATION_SPEC_VERSION`]: https://github.com/midnightntwrk/midnight-node/blob/e1efdccc1c2f065772620f51dfec26d2aaf54dab/primitives/consensus-engine/src/lib.rs#L30
const CONSENSUS_ENGINE_ACTIVATION_SPEC_VERSION: u32 = 3_000_000;

/// Config for node connection.
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub url: String,

    #[serde(with = "humantime_serde")]
    pub reconnect_max_delay: Duration,

    /// Failed reconnect tries after which the node counts as unreachable and an error is logged;
    /// reconnecting goes on regardless.
    pub reconnect_max_attempts: usize,

    /// How long the finalized-block subscription (`chainHead_v1_follow`) may go without an event
    /// before it is renewed. Defaults to 30 seconds.
    #[serde(
        with = "humantime_serde",
        default = "default_subscription_recovery_timeout"
    )]
    pub subscription_recovery_timeout: Duration,

    /// The most heights per chunk the block sourcing pipeline sources at once. Keep it well above
    /// `application.decode_cpu_threads`, e.g. at least 8 times, so that one chunk keeps the decode
    /// threads busy. Defaults to 64.
    #[serde(default = "default_source_chunk_size")]
    pub source_chunk_size: NonZeroUsize,
    /// The most chunks in progress, and the most sourced chunks waiting to be decoded. Blocks held
    /// in memory are bounded by about twice this many chunks. Defaults to 8.
    #[serde(default = "default_source_chunks_ahead")]
    pub source_chunks_ahead: NonZeroUsize,
    /// The most calls per JSON-RPC batch. A node or proxy may reject large batches: public
    /// endpoints accept 64 over WebSocket, the transport used. At least 2. Defaults to 64.
    #[serde(default = "default_rpc_batch_size")]
    pub rpc_batch_size: NonZeroUsize,
    /// The most JSON-RPC batches in flight on the connection. Defaults to 16.
    #[serde(default = "default_rpc_batches_in_flight")]
    pub rpc_batches_in_flight: NonZeroUsize,
}

fn default_subscription_recovery_timeout() -> Duration {
    Duration::from_secs(30)
}

fn default_source_chunk_size() -> NonZeroUsize {
    NonZeroUsize::new(64).expect("64 is not zero")
}

fn default_source_chunks_ahead() -> NonZeroUsize {
    NonZeroUsize::new(8).expect("8 is not zero")
}

fn default_rpc_batch_size() -> NonZeroUsize {
    NonZeroUsize::new(64).expect("64 is not zero")
}

fn default_rpc_batches_in_flight() -> NonZeroUsize {
    NonZeroUsize::new(16).expect("16 is not zero")
}

/// Error decoding a block's runtime data.
#[derive(Debug, Error)]
pub enum SubxtNodeError {
    #[error("cannot get next extrinsic")]
    GetNextExtrinsic(#[source] Box<subxt::error::ExtrinsicDecodeErrorAt>),

    #[error("cannot decode extrinsic as call")]
    DecodeExtrinsicAsCall(#[source] Box<subxt::error::ExtrinsicError>),

    #[error("cannot get next event")]
    GetNextEvent(#[source] Box<subxt::error::EventsError>),

    #[error("cannot decode subxt event as midnight event")]
    DecodeEvent(#[source] Box<subxt::error::EventsError>),

    #[error("cannot decode bridge recipient from c2m-bridge event")]
    DecodeBridgeRecipient(#[from] indexer_common::domain::bridge::BridgeRecipientError),

    #[error("invalid BABE pre-runtime digest variant tag {0}")]
    InvalidBabePreDigestTag(u8),

    #[error("cannot get zswap state root")]
    GetZswapStateRoot(#[source] BoxError),

    #[error("cannot get ledger state root")]
    GetLedgerStateRoot(#[source] BoxError),

    #[error("cannot decode storage")]
    DecodeStorage(#[source] BoxError),

    #[error(transparent)]
    ProtocolVersion(#[from] ProtocolVersionError),

    #[error("cannot scale decode")]
    ScaleDecode(#[from] parity_scale_codec::Error),
}

/// A block-production consensus engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConsensusEngine {
    Aura,
    Babe,
}

impl From<ConsensusEngine> for &'static str {
    fn from(engine: ConsensusEngine) -> Self {
        use ConsensusEngine::*;
        match engine {
            Aura => "Aura",
            Babe => "BABE",
        }
    }
}

/// The first Aura or BABE pre-runtime digest of a block executed by the runtime of
/// `protocol_version`, naming the engine that authored the block, by the rule of the node's
/// `authoring_engine`.
///
/// Before [CONSENSUS_ENGINE_ACTIVATION_SPEC_VERSION] nothing enforced the digest layout, so BABE
/// digests are skipped and the block is Aura's. `protocol_version` comes from the block's MNSV
/// digest, which the executing runtime writes and an author cannot forge.
pub(crate) fn authoring_digest(
    logs: &[DigestItem],
    protocol_version: ProtocolVersion,
) -> Option<(ConsensusEngine, &[u8])> {
    use ConsensusEngine::*;

    let babe_pre_digest_is_authoritative =
        u32::from(protocol_version) >= CONSENSUS_ENGINE_ACTIVATION_SPEC_VERSION;
    logs.iter().find_map(|log| match log {
        PreRuntime(AURA_ENGINE_ID, pre_digest) => Some((Aura, pre_digest.as_slice())),
        PreRuntime(BABE_ENGINE_ID, pre_digest) if babe_pre_digest_is_authoritative => {
            Some((Babe, pre_digest.as_slice()))
        }
        _ => None,
    })
}

/// Determine the block author from the authoring digest of a block executed by the runtime of
/// `protocol_version` (see [authoring_digest]).
pub(crate) fn author_from_digest_logs(
    logs: &[DigestItem],
    authorities: &[[u8; 32]],
    protocol_version: ProtocolVersion,
) -> Result<Option<BlockAuthor>, SubxtNodeError> {
    if authorities.is_empty() {
        return Ok(None);
    }

    use ConsensusEngine::*;
    let author = match authoring_digest(logs, protocol_version) {
        // Aura assigns slots to authorities round-robin.
        Some((Aura, pre_digest)) => {
            let slot = runtimes::decode_slot(pre_digest, protocol_version.node_version())?;
            let index = slot % authorities.len() as u64;
            authorities.get(index as usize).copied().map(Into::into)
        }
        // BABE names the authority by index in every pre-digest variant.
        Some((Babe, pre_digest)) => babe_author(pre_digest, authorities)?,
        None => None,
    };

    Ok(author)
}

/// Determine the block author from a BABE pre-runtime digest. An out-of-range authority index
/// means the cached authority set does not match the block's epoch; report an unknown author
/// instead of failing block processing.
fn babe_author(
    pre_digest: &[u8],
    authorities: &[[u8; 32]],
) -> Result<Option<BlockAuthor>, SubxtNodeError> {
    let index = decode_babe_authority_index(pre_digest)?;

    let author = usize::try_from(index)
        .ok()
        .and_then(|index| authorities.get(index))
        .copied()
        .map(Into::into);

    Ok(author)
}

/// Extract the authority index from a BABE pre-runtime digest. All `PreDigest` variants
/// (`Primary` = 1, `SecondaryPlain` = 2, `SecondaryVRF` = 3, see `sp_consensus_babe::digests`)
/// lead with the SCALE-encoded `authority_index: u32` right after the variant tag, so only that
/// prefix is decoded and the remainder (slot, VRF signature) is ignored.
fn decode_babe_authority_index(mut pre_digest: &[u8]) -> Result<u32, SubxtNodeError> {
    let tag = u8::decode(&mut pre_digest)?;
    if !(1..=3).contains(&tag) {
        return Err(SubxtNodeError::InvalidBabePreDigestTag(tag));
    }

    Ok(u32::decode(&mut pre_digest)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtocolVersion::*;
    use parity_scale_codec::Encode;

    const AUTHORITIES: [[u8; 32]; 3] = [[1; 32], [2; 32], [3; 32]];

    /// A block executed by a runtime before `pallet-consensus-engine`.
    const BEFORE_ACTIVATION: ProtocolVersion = V2_1(2_001_999);
    /// A block executed by the first runtime with `pallet-consensus-engine`.
    const AT_ACTIVATION: ProtocolVersion = V3_0(3_000_000);
    /// A block executed by the latest supported runtime with `pallet-consensus-engine`.
    const AFTER_ACTIVATION: ProtocolVersion = V3_0(3_000_999);

    /// An Aura pre-digest: the SCALE-encoded slot.
    fn aura_pre_digest(slot: u64) -> Vec<u8> {
        slot.encode()
    }

    /// A BABE pre-digest prefix: variant tag, then the SCALE-encoded authority index, then
    /// trailing payload (slot, VRF signature) which must be ignored.
    fn babe_pre_digest(tag: u8, authority_index: u32) -> Vec<u8> {
        let mut pre_digest = vec![tag];
        pre_digest.extend(authority_index.encode());
        pre_digest.extend([0xff; 8]);
        pre_digest
    }

    #[test]
    fn author_from_aura_digest() {
        let logs = vec![PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4))];

        // Aura digests are not version-gated.
        // After the flip `pallet-consensus-engine` rejects blocks carrying one.
        for protocol_version in [
            V2_0(2_000_000),
            BEFORE_ACTIVATION,
            AT_ACTIVATION,
            AFTER_ACTIVATION,
        ] {
            let author = author_from_digest_logs(&logs, &AUTHORITIES, protocol_version)
                .expect("author can be determined");
            assert_eq!(author, Some(AUTHORITIES[1].into()), "{protocol_version:?}");
        }
    }

    #[test]
    fn babe_author_for_all_variants() {
        for tag in 1..=3 {
            let author = babe_author(&babe_pre_digest(tag, 2), &AUTHORITIES)
                .expect("author can be determined");

            assert_eq!(author, Some(AUTHORITIES[2].into()));
        }
    }

    #[test]
    fn author_from_babe_digest() {
        let logs = vec![PreRuntime(BABE_ENGINE_ID, babe_pre_digest(2, 2))];

        // Before activation the BABE digest is skipped.
        // From activation on, a BABE-only digest is the layout of every block (AFTER the flip).
        for (protocol_version, expected) in [
            (V2_0(2_000_000), None),
            (BEFORE_ACTIVATION, None),
            (AT_ACTIVATION, Some(AUTHORITIES[2].into())),
            (AFTER_ACTIVATION, Some(AUTHORITIES[2].into())),
        ] {
            let author = author_from_digest_logs(&logs, &AUTHORITIES, protocol_version)
                .expect("skipped digest is not an error");
            assert_eq!(author, expected, "{protocol_version:?}");
        }
    }

    // At the enactment block of the upgrade to the first runtime with `pallet-consensus-engine`,
    // the state already holds that runtime, but the previous runtime executed the block, so a BABE
    // digest placed ahead of the Aura one is not trusted.
    #[test]
    fn babe_first_in_a_block_executed_before_activation_is_aura() {
        let logs = vec![
            PreRuntime(BABE_ENGINE_ID, babe_pre_digest(2, 2)),
            PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4)),
        ];
        let author = author_from_digest_logs(&logs, &AUTHORITIES, BEFORE_ACTIVATION)
            .expect("author can be determined");
        assert_eq!(author, Some(AUTHORITIES[1].into()));
    }

    #[test]
    fn first_pre_runtime_digest_in_digest_order_wins() {
        // Aura first, then the BABE marker: the pre-flip layout `pallet-consensus-engine` enforces.
        let mut logs = vec![
            PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4)),
            PreRuntime(BABE_ENGINE_ID, babe_pre_digest(2, 2)),
        ];
        for protocol_version in [BEFORE_ACTIVATION, AT_ACTIVATION, AFTER_ACTIVATION] {
            let author = author_from_digest_logs(&logs, &AUTHORITIES, protocol_version)
                .expect("author can be determined");
            assert_eq!(author, Some(AUTHORITIES[1].into()), "{protocol_version:?}");
        }

        // BABE first: skipped before activation, so Aura names the author.
        // From activation on, BABE does.
        logs.reverse();
        for (protocol_version, expected) in [
            (BEFORE_ACTIVATION, AUTHORITIES[1]),
            (AT_ACTIVATION, AUTHORITIES[2]),
            (AFTER_ACTIVATION, AUTHORITIES[2]),
        ] {
            let author = author_from_digest_logs(&logs, &AUTHORITIES, protocol_version)
                .expect("author can be determined");
            assert_eq!(author, Some(expected.into()), "{protocol_version:?}");
        }
    }

    #[test]
    fn first_pre_runtime_digest_decides_without_fallback() {
        // Index 7 is outside the authority set, so the BABE digest yields no author.
        let logs = vec![
            PreRuntime(BABE_ENGINE_ID, babe_pre_digest(2, 7)),
            PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4)),
        ];
        // Before activation the BABE digest is skipped, so the Aura digest names the author.
        for (protocol_version, expected) in [
            (BEFORE_ACTIVATION, Some(AUTHORITIES[1].into())),
            (AT_ACTIVATION, None),
            (AFTER_ACTIVATION, None),
        ] {
            let author = author_from_digest_logs(&logs, &AUTHORITIES, protocol_version)
                .expect("out-of-range index is not an error");
            assert_eq!(author, expected, "{protocol_version:?}");
        }
    }

    #[test]
    fn unrecognized_engine_is_skipped() {
        let logs = vec![
            PreRuntime(*b"test", vec![0xaa]),
            PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4)),
        ];

        let author = author_from_digest_logs(&logs, &AUTHORITIES, V2_0(2_000_000))
            .expect("author can be determined");

        assert_eq!(author, Some(AUTHORITIES[1].into()));
    }

    #[test]
    fn babe_out_of_range_authority_index_yields_no_author() {
        let author = babe_author(&babe_pre_digest(2, 7), &AUTHORITIES)
            .expect("out-of-range index is not an error");

        assert_eq!(author, None);
    }

    #[test]
    fn invalid_babe_pre_digest_tag_is_an_error() {
        for tag in [0, 4] {
            let author = babe_author(&babe_pre_digest(tag, 2), &AUTHORITIES);

            assert!(matches!(
                author,
                Err(SubxtNodeError::InvalidBabePreDigestTag(t)) if t == tag
            ));
        }
    }

    #[test]
    fn truncated_babe_pre_digest_is_an_error() {
        let author = babe_author(&[1, 0xaa], &AUTHORITIES);

        assert!(matches!(author, Err(SubxtNodeError::ScaleDecode(_))));
    }

    #[test]
    fn no_pre_runtime_digest_yields_no_author() {
        let author = author_from_digest_logs(&[], &AUTHORITIES, V2_0(2_000_000))
            .expect("no digest is not an error");

        assert_eq!(author, None);
    }

    #[test]
    fn empty_authorities_yield_no_author() {
        let logs = vec![PreRuntime(AURA_ENGINE_ID, aura_pre_digest(4))];

        let author = author_from_digest_logs(&logs, &[], V2_0(2_000_000))
            .expect("empty authorities are not an error");

        assert_eq!(author, None);
    }
}
