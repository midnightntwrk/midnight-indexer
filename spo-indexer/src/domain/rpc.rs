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

use core::fmt;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt::{Display, Formatter},
};

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SidechainStatusResponse {
    pub mainchain: ChainInfo,
    pub sidechain: ChainInfo,
}

impl Display for SidechainStatusResponse {
    fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
        writeln!(f, "Sidechain Status:")?;
        writeln!(f, "  Mainchain:")?;
        writeln!(f, "{}", self.mainchain)?;
        writeln!(f, "  Sidechain:")?;
        writeln!(f, "{}", self.sidechain)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ChainInfo {
    pub epoch: u32,
    pub next_epoch_timestamp: i64,
    pub slot: u32,
}

impl Display for ChainInfo {
    fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
        writeln!(f, "    Epoch: {}", self.epoch)?;
        writeln!(f, "    Next Epoch Timestamp: {}", self.next_epoch_timestamp)?;
        writeln!(f, "    Slot: {}", self.slot)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SPORegistrationResponse {
    pub d_parameter: DParameter,
    pub permissioned_candidates: serde_json::Value,
    /// Nodes that no longer query Cardano registrations send `{}` or may omit the field.
    #[serde(default)]
    pub candidate_registrations: HashMap<String, Vec<CandidateRegistration>>,
}

impl Display for SPORegistrationResponse {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        writeln!(f, "SPO Registration Response:")?;
        writeln!(f, "  DParameter:")?;
        writeln!(f, "{}", self.d_parameter)?;
        writeln!(
            f,
            "  Permissioned Candidates: {:?}",
            self.permissioned_candidates
        )?;
        writeln!(f, "  Candidate Registrations:")?;
        for (key, registrations) in &self.candidate_registrations {
            writeln!(f, "    {}:", key)?;
            for reg in registrations {
                writeln!(f, "{}", reg)?;
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DParameter {
    pub num_permissioned_candidates: u32,
    pub num_registered_candidates: u32,
}

impl Display for DParameter {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        writeln!(
            f,
            "    Num Permissioned Candidates: {}",
            self.num_permissioned_candidates
        )?;
        writeln!(
            f,
            "    Num Registered Candidates: {}",
            self.num_registered_candidates
        )
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CandidateRegistration {
    pub sidechain_pub_key: String,
    pub sidechain_account_id: String,
    pub mainchain_pub_key: String,
    pub cross_chain_pub_key: String,
    pub keys: CandidateKeys,
    pub sidechain_signature: String,
    pub mainchain_signature: String,
    pub cross_chain_signature: String,
    pub utxo: Utxo,
    pub is_valid: bool,
    pub invalid_reasons: Option<InvalidReasons>,
}

impl CandidateRegistration {
    /// Whether this registration provably belongs to the pool it names. Anyone can submit an
    /// unsigned registration naming another pool's keys; the node only reports a stake error for
    /// a registration whose signatures already verified.
    pub fn is_attributable(&self) -> bool {
        self.is_valid
            || matches!(
                self.invalid_reasons,
                Some(InvalidReasons::StakeError { .. })
            )
    }
}

/// The node returns whatever keys the registrant put in the Cardano datum, and a registration
/// lacking `aura` or `gran` is still returned (marked invalid), so both must be optional.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CandidateKeys {
    #[serde(default)]
    pub gran: Option<String>,

    #[serde(default)]
    pub aura: Option<String>,
}

impl Display for CandidateRegistration {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        writeln!(f, "      Sidechain Pub Key: {}", self.sidechain_pub_key)?;
        writeln!(
            f,
            "      Sidechain Account ID: {}",
            self.sidechain_account_id
        )?;
        writeln!(f, "      Mainchain Pub Key: {}", self.mainchain_pub_key)?;
        writeln!(f, "      Cross Chain Pub Key: {}", self.cross_chain_pub_key)?;
        writeln!(
            f,
            "      Aura Pub Key: {}",
            self.keys.aura.as_deref().unwrap_or("<missing>")
        )?;
        writeln!(
            f,
            "      Grandpa Pub Key: {}",
            self.keys.gran.as_deref().unwrap_or("<missing>")
        )?;
        writeln!(f, "      Sidechain Signature: {}", self.sidechain_signature)?;
        writeln!(f, "      Mainchain Signature: {}", self.mainchain_signature)?;
        writeln!(
            f,
            "      Cross Chain Signature: {}",
            self.cross_chain_signature
        )?;
        writeln!(f, "      UTXO:")?;
        writeln!(f, "{}", self.utxo)?;
        writeln!(f, "      Is Valid: {}", self.is_valid)?;

        if let Some(reasons) = &self.invalid_reasons {
            writeln!(f, "      Invalid Reasons: {}", reasons)?;
        }

        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Utxo {
    pub utxo_id: String,
    pub epoch_number: u32,
    pub block_number: u32,
    pub slot_number: u64,
    pub tx_index_within_block: u32,
}

impl Display for Utxo {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        writeln!(f, "        UTXO ID: {}", self.utxo_id)?;
        writeln!(f, "        Epoch Number: {}", self.epoch_number)?;
        writeln!(f, "        Block Number: {}", self.block_number)?;
        writeln!(f, "        Slot Number: {}", self.slot_number)?;
        writeln!(
            f,
            "        Tx Index Within Block: {}",
            self.tx_index_within_block
        )
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[serde(untagged)]
pub enum InvalidReasons {
    StakeError {
        #[serde(rename = "StakeError")]
        stake_error: String,
    },

    /// Any other reason the node reports, e.g. `InvalidRegistrationData`. Kept opaque so that a
    /// reason this type does not model cannot fail decoding of the whole registrations response.
    Other(serde_json::Value),
}

impl Display for InvalidReasons {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        match self {
            InvalidReasons::StakeError { stake_error } => {
                write!(f, "Stake Error: {}", stake_error)
            }

            InvalidReasons::Other(reason) => write!(f, "{reason}"),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct EpochCommitteeResponse {
    pub sidechain_epoch: u64,
    pub committee: Vec<CommitteeMember>,
}

impl Display for EpochCommitteeResponse {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        writeln!(f, "Epoch: {}", self.sidechain_epoch)?;
        writeln!(f, "Committee Members:")?;
        for (i, member) in self.committee.iter().enumerate() {
            writeln!(f, "  {}: {}", i + 1, member.sidechain_pub_key)?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CommitteeMember {
    pub sidechain_pub_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockResponse {
    pub block: Block,

    pub justifications: Vec<Vec<Vec<u8>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    pub header: Header,

    pub extrinsics: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    pub parent_hash: String,
    pub number: String,
    pub state_root: String,
    pub extrinsics_root: String,
    pub digest: Digest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Digest {
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BodyItem {
    Timestamp(TimestampExtrinsic),

    UnknownTransaction(String),

    Object(HashMap<String, serde_json::Value>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimestampExtrinsic {
    #[serde(rename = "Timestamp")]
    pub timestamp_ms: u64,
}

#[cfg(test)]
mod tests {
    use crate::domain::rpc::{CandidateRegistration, InvalidReasons, SPORegistrationResponse};
    use serde_json::{Value, json};

    fn registration(keys: Value, invalid_reasons: Option<Value>) -> Value {
        let mut registration = json!({
            "sidechainPubKey": "0x01",
            "sidechainAccountId": "account",
            "mainchainPubKey": "0x02",
            "crossChainPubKey": "0x03",
            "keys": keys,
            "sidechainSignature": "0x06",
            "mainchainSignature": "0x07",
            "crossChainSignature": "0x08",
            "utxo": {
                "utxoId": "utxo#0",
                "epochNumber": 1,
                "blockNumber": 2,
                "slotNumber": 3,
                "txIndexWithinBlock": 0
            },
            "isValid": invalid_reasons.is_none()
        });

        // The node omits `invalidReasons` for valid registrations.
        if let Some(invalid_reasons) = invalid_reasons {
            registration["invalidReasons"] = invalid_reasons;
        }

        registration
    }

    fn deserialize(registration: Value) -> CandidateRegistration {
        serde_json::from_value(registration).expect("registration can be deserialized")
    }

    #[test]
    fn test_invalid_reasons_stake_error() {
        let keys = json!({ "gran": "0x04", "aura": "0x05" });
        let reason = json!({ "StakeError": "insufficient stake" });

        let registration = deserialize(registration(keys, Some(reason)));

        assert!(matches!(
            registration.invalid_reasons,
            Some(InvalidReasons::StakeError { stake_error }) if stake_error == "insufficient stake"
        ));
    }

    #[test]
    fn test_invalid_reasons_absent_or_null() {
        let keys = json!({ "gran": "0x04", "aura": "0x05" });

        for invalid_reasons in [None, Some(Value::Null)] {
            let registration = deserialize(registration(keys.clone(), invalid_reasons));
            assert!(registration.invalid_reasons.is_none());
        }
    }

    #[test]
    fn test_invalid_reasons_unmodeled() {
        let keys = json!({ "gran": "0x04", "aura": "0x05" });
        let reasons = [
            json!({ "InvalidRegistrationData": "invalid mainchain signature" }),
            json!({ "StakeError": 42 }),
            json!({}),
            json!("InvalidAccountKeys"),
            json!(42),
            json!(true),
            json!(["InvalidMainchainSignature", "InvalidSidechainSignature"]),
        ];

        for reason in reasons {
            let registration = deserialize(registration(keys.clone(), Some(reason.clone())));

            assert!(
                matches!(
                    &registration.invalid_reasons,
                    Some(InvalidReasons::Other(other)) if *other == reason
                ),
                "{reason} should decode as InvalidReasons::Other"
            );
        }
    }

    #[test]
    fn test_is_attributable() {
        let keys = json!({ "gran": "0x04", "aura": "0x05" });
        let cases = [
            (None, true),
            (Some(json!({ "StakeError": "InvalidStake" })), true),
            // A stake error the node did not encode as a string decodes as `Other`, so it cannot
            // vouch for the signatures.
            (Some(json!({ "StakeError": 42 })), false),
            (
                Some(json!({ "InvalidRegistrationData": "InvalidMainchainSignature" })),
                false,
            ),
            (
                Some(json!({ "InvalidRegistrationData": "InvalidAccountKeys" })),
                false,
            ),
            (Some(json!("unknown")), false),
        ];

        for (reason, expected) in cases {
            let registration = deserialize(registration(keys.clone(), reason.clone()));
            assert_eq!(registration.is_attributable(), expected, "{reason:?}");
        }
    }

    #[test]
    fn test_keys() {
        let cases = [
            (
                json!({ "gran": "0x04", "aura": "0x05" }),
                Some("0x04"),
                Some("0x05"),
            ),
            (json!({ "gran": "0x04" }), Some("0x04"), None),
            (json!({ "aura": "0x05" }), None, Some("0x05")),
            (json!({}), None, None),
            (
                json!({ "gran": "0x04", "aura": "0x05", "beef": "0x06" }),
                Some("0x04"),
                Some("0x05"),
            ),
        ];

        for (keys, gran, aura) in cases {
            let reason = json!({ "InvalidRegistrationData": "InvalidAccountKeys" });
            let registration = deserialize(registration(keys.clone(), Some(reason)));

            assert_eq!(registration.keys.gran.as_deref(), gran, "gran for {keys}");
            assert_eq!(registration.keys.aura.as_deref(), aura, "aura for {keys}");
        }
    }

    #[test]
    fn test_candidate_registrations_missing_or_empty() {
        for response in [
            json!({
                "dParameter": { "numPermissionedCandidates": 1, "numRegisteredCandidates": 0 },
                "permissionedCandidates": []
            }),
            json!({
                "dParameter": { "numPermissionedCandidates": 1, "numRegisteredCandidates": 0 },
                "permissionedCandidates": [],
                "candidateRegistrations": {}
            }),
        ] {
            let response = serde_json::from_value::<SPORegistrationResponse>(response)
                .expect("response can be deserialized");
            assert!(response.candidate_registrations.is_empty());
        }
    }
}
