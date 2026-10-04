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

use super::runtime_1_0_300 as runtime;
use crate::{
    domain::{
        BlockRef, DParameter, DustRegistrationEvent, TermsAndConditions,
        extrinsic::{Applied, EventIndex, Phase},
    },
    infra::subxt_node::{
        OnlineClientAtBlock, SubxtNodeError,
        runtimes::{
            AtBlock, BlockDetails, CallExt, EventExt, SystemTransaction, Transaction,
            decode_call_result, decode_storage_value, transactions,
        },
    },
};
use futures::TryStreamExt;
use indexer_common::domain::{ByteVec, DustPublicKey, TermsAndConditionsHash, TransactionHash};
use parity_scale_codec::Decode;
use runtime::runtime_types::{
    frame_system::pallet::Event::{ExtrinsicFailed, ExtrinsicSuccess},
    midnight_node_runtime::{RuntimeCall, RuntimeEvent},
    pallet_midnight::pallet::{
        Call::{send_mn_transaction, set_tx_size_weight},
        Event::{TxApplied, TxPartialSuccess},
    },
    pallet_midnight_system::pallet::{
        Call::send_mn_system_transaction, Event::SystemTransactionApplied,
    },
};
use subxt::{SubstrateConfig, client::OfflineClientAtBlockT};

pub async fn make_block_details(
    client: &AtBlock<impl OfflineClientAtBlockT<SubstrateConfig>>,
    block: BlockRef,
    extrinsics: Vec<Vec<u8>>,
    events: Vec<u8>,
) -> Result<BlockDetails, SubxtNodeError> {
    use runtime::{
        Call, Event,
        runtime_types::{
            pallet_cnight_observation::pallet::Event as CnightObservationEvent,
            pallet_partner_chains_session::pallet::Event::NewSession,
        },
    };

    let calls = client
        .extrinsics()
        .from_bytes(extrinsics)
        .await
        .iter()
        .map(|extrinsic| {
            extrinsic
                .map_err(|error| SubxtNodeError::GetNextExtrinsic(error.into()))?
                .decode_call_data_as::<Call>()
                .map_err(|error| SubxtNodeError::DecodeExtrinsicAsCall(error.into()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let events = client
        .events()
        .from_bytes(events)
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let event = event.map_err(|error| SubxtNodeError::GetNextEvent(error.into()))?;
            let phase = Phase::from(event.phase());
            let event = event
                .decode_as::<Event>()
                .map_err(|error| SubxtNodeError::DecodeEvent(error.into()))?;
            Ok((phase, index as EventIndex, event))
        })
        .collect::<Result<Vec<_>, SubxtNodeError>>()?;

    let timestamp = calls.iter().find_map(CallExt::timestamp);
    let transactions = transactions(block, calls, &events);

    let mut new_session = false;
    let mut dust_registration_events = vec![];

    for (phase, index, event) in events {
        let mut push_dust_registration =
            |event| dust_registration_events.push((phase, index, event));

        match event {
            Event::Session(NewSession { .. }) => {
                new_session = true;
            }

            // DUST registration events from NativeTokenObservation pallet.
            Event::CNightObservation(native_token_event) => match native_token_event {
                CnightObservationEvent::Registration(event) => {
                    push_dust_registration(DustRegistrationEvent::Registration {
                        cardano_stake_key: event.cardano_reward_address.0.into(),
                        dust_address: event.dust_public_key.0.0.into(),
                    });
                }

                CnightObservationEvent::Deregistration(event) => {
                    push_dust_registration(DustRegistrationEvent::Deregistration {
                        cardano_stake_key: event.cardano_reward_address.0.into(),
                        dust_address: event.dust_public_key.0.0.into(),
                    });
                }

                CnightObservationEvent::MappingAdded(event) => {
                    push_dust_registration(DustRegistrationEvent::MappingAdded {
                        cardano_stake_key: event.cardano_reward_address.0.into(),
                        dust_address: event.dust_public_key.0.0.into(),
                        utxo_id: event.utxo_tx_hash.0.as_ref().into(),
                        utxo_index: event.utxo_index.into(),
                    });
                }

                CnightObservationEvent::MappingRemoved(event) => {
                    push_dust_registration(DustRegistrationEvent::MappingRemoved {
                        cardano_stake_key: event.cardano_reward_address.0.into(),
                        dust_address: event.dust_public_key.0.0.into(),
                        utxo_id: event.utxo_tx_hash.0.as_ref().into(),
                        utxo_index: event.utxo_index.into(),
                    });
                }

                _ => {}
            },

            // The c2m-bridge pallet does not exist in node 1.0.0 metadata.
            // Decoding for `Event::C2MBridge` lives in `runtimes/v2_0_0.rs`,
            // where node 2.0.0-alpha.1 (PR #1386 et al.) added the pallet.
            _ => {}
        }
    }

    Ok(BlockDetails {
        timestamp,
        new_session,
        transactions,
        dust_registration_events,
        bridge_events: vec![],
    })
}

impl CallExt for runtime::Call {
    fn transaction(self) -> Option<Transaction> {
        use RuntimeCall::*;

        // Exhaustive, so that a new pallet or call does not compile until it is handled.
        match self {
            Midnight(send_mn_transaction { midnight_tx }) => {
                Some(Transaction::Regular(midnight_tx.into()))
            }
            MidnightSystem(send_mn_system_transaction { midnight_system_tx }) => {
                Some(Transaction::System(midnight_system_tx.into()))
            }
            Midnight(set_tx_size_weight { .. })
            | Timestamp(_)
            | CNightObservation(_)
            | System(_)
            | Grandpa(_)
            | SessionCommitteeManagement(_)
            | Preimage(_)
            | MultiBlockMigrations(_)
            | PalletSession(_)
            | Scheduler(_)
            | TxPause(_)
            | Beefy(_)
            | Bridge(_)
            | Council(_)
            | CouncilMembership(_)
            | TechnicalCommittee(_)
            | TechnicalCommitteeMembership(_)
            | FederatedAuthority(_)
            | FederatedAuthorityObservation(_)
            | SystemParameters(_) => None,
        }
    }

    fn timestamp(&self) -> Option<u64> {
        use RuntimeCall::Timestamp;

        match self {
            Timestamp(runtime::timestamp::Call::set { now }) => Some(*now),
            _ => None,
        }
    }
}

impl EventExt for runtime::Event {
    fn outcome(&self) -> Option<Result<Applied, String>> {
        use RuntimeEvent::*;

        match self {
            Midnight(TxApplied(details)) => Some(Ok(Applied::Fully {
                tx_hash: details.tx_hash.into(),
            })),
            Midnight(TxPartialSuccess(details)) => Some(Ok(Applied::Partially {
                tx_hash: details.tx_hash.into(),
            })),
            System(ExtrinsicFailed { dispatch_error, .. }) => {
                Some(Err(format!("{dispatch_error:?}")))
            }
            _ => None,
        }
    }

    fn is_success(&self) -> bool {
        matches!(self, RuntimeEvent::System(ExtrinsicSuccess { .. }))
    }
}

impl SystemTransaction for runtime::Event {
    fn transaction(&self) -> Option<(ByteVec, TransactionHash)> {
        match self {
            RuntimeEvent::MidnightSystem(SystemTransactionApplied(transaction_applied)) => Some((
                transaction_applied
                    .serialized_system_transaction
                    .clone()
                    .into(),
                transaction_applied.hash.into(),
            )),
            _ => None,
        }
    }
}

pub async fn fetch_authorities(
    block: &OnlineClientAtBlock,
) -> Result<Vec<[u8; 32]>, SubxtNodeError> {
    let authorities = block
        .storage()
        .entry(runtime::storage().aura().authorities())
        .map_err(|error| SubxtNodeError::FetchAuthorities(error.into()))?
        .fetch(())
        .await
        .map_err(|error| SubxtNodeError::FetchAuthorities(error.into()))?
        .decode()
        .map_err(|error| SubxtNodeError::DecodeAuthorities(error.into()))?;
    let authorities = authorities.0.into_iter().map(|a| a.0).collect();

    Ok(authorities)
}

pub fn decode_slot(mut slot: &[u8]) -> Result<u64, SubxtNodeError> {
    let slot = runtime::runtime_types::sp_consensus_slots::Slot::decode(&mut slot).map(|x| x.0)?;
    Ok(slot)
}

pub async fn get_d_parameter(block: &OnlineClientAtBlock) -> Result<DParameter, SubxtNodeError> {
    let get_d_param = runtime::runtime_apis()
        .system_parameters_api()
        .get_d_parameter();

    let d_parameter = block
        .runtime_apis()
        .call(get_d_param)
        .await
        .map_err(|error| SubxtNodeError::GetDParameter(error.into()))?;

    Ok(DParameter {
        num_permissioned_candidates: d_parameter.num_permissioned_candidates,
        num_registered_candidates: d_parameter.num_registered_candidates,
    })
}

pub fn decode_d_parameter(
    client: &AtBlock<impl OfflineClientAtBlockT<SubstrateConfig>>,
    result: &[u8],
) -> Result<DParameter, SubxtNodeError> {
    let get_d_param = runtime::runtime_apis()
        .system_parameters_api()
        .get_d_parameter();

    let d_parameter =
        decode_call_result(client, &get_d_param, result).map_err(SubxtNodeError::GetDParameter)?;

    Ok(DParameter {
        num_permissioned_candidates: d_parameter.num_permissioned_candidates,
        num_registered_candidates: d_parameter.num_registered_candidates,
    })
}

pub async fn fetch_genesis_cnight_registrations(
    block: &OnlineClientAtBlock,
) -> Result<Vec<DustRegistrationEvent>, SubxtNodeError> {
    let query = runtime::storage().c_night_observation().mappings();
    block
        .storage()
        .entry(query)
        .map_err(|error| SubxtNodeError::FetchGenesisCnightRegistrations(error.into()))?
        .iter(())
        .await
        .map_err(|error| SubxtNodeError::FetchGenesisCnightRegistrations(error.into()))?
        .try_collect::<Vec<_>>()
        .await
        .map_err(|error| SubxtNodeError::FetchGenesisCnightRegistrations(error.into()))?
        .into_iter()
        .try_fold(vec![], |mut events, mapping| {
            let mapping = mapping
                .value()
                .decode()
                .map_err(|error| SubxtNodeError::DecodeGenesisCnightRegistrations(error.into()))?;

            let these_events = mapping
                .first()
                .map(|mapping| {
                    let cardano_stake_key = mapping.cardano_reward_address.0.into();
                    let dust_address = DustPublicKey::from(mapping.dust_public_key.0.0.clone());
                    let utxo_id = mapping.utxo_tx_hash.0.as_ref().into();
                    let utxo_index = mapping.utxo_index.into();

                    let events = vec![
                        DustRegistrationEvent::Registration {
                            cardano_stake_key,
                            dust_address: dust_address.clone(),
                        },
                        DustRegistrationEvent::MappingAdded {
                            cardano_stake_key,
                            dust_address,
                            utxo_id,
                            utxo_index,
                        },
                    ];

                    events
                })
                .unwrap_or_default();

            events.extend(these_events);

            Ok(events)
        })
}

pub fn decode_genesis_cnight_registrations(
    client: &AtBlock<impl OfflineClientAtBlockT<SubstrateConfig>>,
    mappings: &[(Vec<u8>, Vec<u8>)],
) -> Result<Vec<DustRegistrationEvent>, SubxtNodeError> {
    let address = runtime::storage().c_night_observation().mappings();
    mappings
        .iter()
        .try_fold(vec![], |mut events, (_, mapping)| {
            let mapping = decode_storage_value(client, &address, mapping)
                .map_err(SubxtNodeError::DecodeStorage)?;

            let these_events = mapping
                .first()
                .map(|mapping| {
                    let cardano_stake_key = mapping.cardano_reward_address.0.into();
                    let dust_address = DustPublicKey::from(mapping.dust_public_key.0.0.clone());
                    let utxo_id = mapping.utxo_tx_hash.0.as_ref().into();
                    let utxo_index = mapping.utxo_index.into();

                    let events = vec![
                        DustRegistrationEvent::Registration {
                            cardano_stake_key,
                            dust_address: dust_address.clone(),
                        },
                        DustRegistrationEvent::MappingAdded {
                            cardano_stake_key,
                            dust_address,
                            utxo_id,
                            utxo_index,
                        },
                    ];

                    events
                })
                .unwrap_or_default();

            events.extend(these_events);

            Ok(events)
        })
}

pub async fn get_terms_and_conditions(
    block: &OnlineClientAtBlock,
) -> Result<Option<TermsAndConditions>, SubxtNodeError> {
    let get_tc = runtime::runtime_apis()
        .system_parameters_api()
        .get_terms_and_conditions();

    let tc = block
        .runtime_apis()
        .call(get_tc)
        .await
        .map_err(|error| SubxtNodeError::GetTermsAndConditions(error.into()))?;

    Ok(tc.map(|response| {
        let hash = TermsAndConditionsHash::from(response.hash.0);
        let url = String::from_utf8_lossy(&response.url).to_string();
        TermsAndConditions { hash, url }
    }))
}

pub fn decode_terms_and_conditions(
    client: &AtBlock<impl OfflineClientAtBlockT<SubstrateConfig>>,
    result: &[u8],
) -> Result<Option<TermsAndConditions>, SubxtNodeError> {
    let get_tc = runtime::runtime_apis()
        .system_parameters_api()
        .get_terms_and_conditions();

    let tc = decode_call_result(client, &get_tc, result)
        .map_err(SubxtNodeError::GetTermsAndConditions)?;

    Ok(tc.map(|response| {
        let hash = TermsAndConditionsHash::from(response.hash.0);
        let url = String::from_utf8_lossy(&response.url).to_string();
        TermsAndConditions { hash, url }
    }))
}
