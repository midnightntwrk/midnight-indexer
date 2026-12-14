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

pub mod block;
pub mod bridge;
pub mod contract;
pub mod contract_action;
pub mod contract_event;
pub mod dataloader;
pub mod directives;
pub mod dust;
pub mod dust_generations;
pub mod ledger_events;
pub mod legacy_id;
pub mod merkle_tree_collapsed_update;
pub mod mutation;
pub mod position;
pub mod query;
pub mod session_id;
pub mod spo;
pub mod subscription;
pub mod system_parameters;
pub mod transaction;
pub mod unshielded;
pub mod viewing_key;
pub mod ws_deflate;

use crate::{
    domain::{
        LedgerStateCache,
        storage::{NoopStorage, Storage, wallet::WalletStorage},
    },
    infra::api::{
        ApiResult, ContextExt, Metrics, OptionExt, ResultExt, SubscriptionConfig,
        contract_state_cache::ContractStateCache,
        ledger_query_limit::LedgerQueryLimiter,
        progress_cache::ProgressCache,
        quota::{PerConnectionCounter, SubscriptionQuotas},
        v4::{
            block::BlockOffset,
            dataloader::{
                BlockByHashLoader, BlockReferenceByTransactionIdLoader,
                ContractActionsByTransactionIdLoader, ContractEventsByContractActionIdLoader,
                TransactionByIdLoader, TransactionsByBlockIdLoader,
            },
            mutation::Mutation,
            query::Query,
            subscription::Subscription,
            transaction::Transaction,
        },
    },
};
use async_graphql::{
    Context, Data, SDLExportOptions, Schema, SchemaBuilder, dataloader::DataLoader,
    http::ALL_WEBSOCKET_PROTOCOLS, scalar,
};
use async_graphql_axum::{GraphQLProtocol, GraphQLRequest, GraphQLResponse, GraphQLWebSocket};
use axum::{
    Extension, Router,
    extract::WebSocketUpgrade,
    response::Response,
    routing::{get, post},
};
use bech32::{Bech32, Bech32m, Hrp};
use const_hex::FromHexError;
use derive_more::{AsRef, Debug, Display};
use indexer_common::domain::{
    ByteVec, CardanoRewardAddress as DomainCardanoRewardAddress, NetworkId, NoopSubscriber,
    Subscriber, UnshieldedAddress, id::Transaction as TransactionId, ledger::Leases,
};
use indexer_common::telemetry::component;
use serde::{Deserialize, Serialize};
use std::{
    any::type_name,
    sync::{Arc, atomic::AtomicBool},
};
use thiserror::Error;

/// The client error when the ledger state read for a request is no longer persisted as its walk
/// starts: the writer moved past its retention window in between.
pub(crate) const LEDGER_STATE_UNAVAILABLE: &str = "ledger state is no longer available, retry";

/// Wrapper around hex-encoded bytes.
#[derive(Debug, Display, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, AsRef)]
#[debug("{_0}")]
#[as_ref(str)]
pub struct HexEncoded(String);

// `session_id::SessionId` registers the same GraphQL scalar. async-graphql keeps whichever type
// registers first and does not check that the two agree, so keep both definitions identical.
scalar!(HexEncoded);

impl HexEncoded {
    /// Hex-decode this [HexEncoded] into some type that can be made from bytes.
    pub fn hex_decode<T>(&self) -> Result<T, HexDecodeError>
    where
        T: TryFrom<ByteVec>,
    {
        let bytes = ByteVec::from(const_hex::decode(&self.0)?);
        let decoded = bytes
            .try_into()
            .map_err(|_| HexDecodeError::Convert(type_name::<T>()))?;
        Ok(decoded)
    }
}

#[derive(Debug, Error)]
pub enum HexDecodeError {
    #[error("cannot hex-decode")]
    Decode(#[from] FromHexError),

    #[error("cannot convert to {0}")]
    Convert(&'static str),
}

impl TryFrom<String> for HexEncoded {
    type Error = FromHexError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        const_hex::decode(&s)?;
        Ok(Self(s))
    }
}

impl TryFrom<&str> for HexEncoded {
    type Error = FromHexError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        const_hex::decode(s)?;
        Ok(Self(s.to_owned()))
    }
}

pub trait HexEncodable
where
    Self: AsRef<[u8]>,
{
    /// Hex-encode these bytes.
    fn hex_encode(&self) -> HexEncoded {
        HexEncoded(const_hex::encode(self.as_ref()))
    }
}

impl<T> HexEncodable for T where T: AsRef<[u8]> {}

/// A Midnight address type.
pub enum AddressType {
    Unshielded,
    SecretEncryptionKey,
    Dust,
}

impl AddressType {
    fn hrp(&self, network_id: &NetworkId) -> String {
        let prefix = self.hrp_prefix();

        if network_id.eq_ignore_ascii_case("mainnet") {
            prefix.to_string()
        } else {
            format!("{prefix}_{network_id}")
        }
    }

    fn hrp_prefix(&self) -> &'static str {
        match self {
            AddressType::Unshielded => "mn_addr",
            AddressType::SecretEncryptionKey => "mn_shield-esk",
            AddressType::Dust => "mn_dust",
        }
    }
}

#[derive(Debug, Error)]
pub enum DecodeAddressError {
    #[error("cannot bech32m-decode address")]
    Decode(#[from] bech32::DecodeError),

    #[error("expected HRP {expected_hrp}, but was {hrp}")]
    InvalidHrp { expected_hrp: String, hrp: String },
}

#[derive(Debug, Error)]
pub enum EncodeAddressError {
    #[error("cannot bech32m-encode address")]
    Encode(#[from] bech32::EncodeError),

    #[error("expected HRP {expected_hrp}, but was {hrp}")]
    InvalidHrp { expected_hrp: String, hrp: String },
}

/// Bech32m-decode the given address string as a byte vector, thereby validate the given address
/// type and the given network ID.
pub fn decode_address(
    address: impl AsRef<str>,
    address_type: AddressType,
    network_id: &NetworkId,
) -> Result<ByteVec, DecodeAddressError> {
    let (hrp, bytes) = bech32::decode(address.as_ref())?;

    let expected_hrp = address_type.hrp(network_id);
    if hrp.as_str() != expected_hrp {
        let hrp = hrp.to_string();
        return Err(DecodeAddressError::InvalidHrp { expected_hrp, hrp });
    }

    Ok(bytes.into())
}

/// Bech32m-encode the given address bytes as a string for the given address type and network ID.
pub fn encode_address(
    address: impl AsRef<[u8]>,
    address_type: AddressType,
    network_id: &NetworkId,
) -> String {
    let hrp = Hrp::parse(&address_type.hrp(network_id)).expect("HRP for address can be parsed");
    bech32::encode::<Bech32m>(hrp, address.as_ref())
        .expect("bytes for unshielded address can be Bech32m-encoded")
}

/// Wrapper around a Bech32-encoded Cardano reward address.
#[derive(Debug, Display, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, AsRef)]
#[debug("{_0}")]
#[as_ref(str)]
pub struct CardanoRewardAddress(String);

scalar!(CardanoRewardAddress);

impl CardanoRewardAddress {
    /// Decode this Bech32 Cardano reward address into a CardanoRewardAddress.
    pub fn decode(&self) -> Result<DomainCardanoRewardAddress, DecodeCardanoRewardAddressError> {
        decode_cardano_reward_address(&self.0)
    }

    /// Decode this Bech32 Cardano reward address, validating it matches the expected network.
    pub fn decode_for_network(
        &self,
        expected_network: CardanoNetworkId,
    ) -> Result<DomainCardanoRewardAddress, DecodeCardanoRewardAddressError> {
        decode_cardano_reward_address_for_network(&self.0, expected_network)
    }
}

impl TryFrom<String> for CardanoRewardAddress {
    type Error = DecodeCardanoRewardAddressError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        // Validate by attempting to decode.
        decode_cardano_reward_address(&s)?;
        Ok(Self(s))
    }
}

impl TryFrom<&str> for CardanoRewardAddress {
    type Error = DecodeCardanoRewardAddressError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        s.to_owned().try_into()
    }
}

#[derive(Debug, Error)]
pub enum DecodeCardanoRewardAddressError {
    #[error("cannot bech32-decode Cardano reward address")]
    Decode(#[from] bech32::DecodeError),

    #[error("invalid HRP for Cardano reward address: {0}")]
    InvalidHrp(String),

    #[error("invalid Cardano reward address length: expected 29 bytes, was {0}")]
    InvalidLength(usize),

    #[error("wrong Cardano network: expected {expected}, was {actual}")]
    WrongNetwork {
        expected: &'static str,
        actual: &'static str,
    },
}

/// Bech32-decode a Cardano reward address string to a 29-byte CardanoRewardAddress.
/// Supports both mainnet ("stake") and testnet ("stake_test") addresses.
pub fn decode_cardano_reward_address(
    address: impl AsRef<str>,
) -> Result<DomainCardanoRewardAddress, DecodeCardanoRewardAddressError> {
    let (_, reward_address) = decode_cardano_reward_address_with_network(address)?;
    Ok(reward_address)
}

/// Bech32-decode a Cardano reward address string to a 29-byte CardanoRewardAddress,
/// also returning the network ID derived from the HRP.
pub fn decode_cardano_reward_address_with_network(
    address: impl AsRef<str>,
) -> Result<(CardanoNetworkId, DomainCardanoRewardAddress), DecodeCardanoRewardAddressError> {
    let (hrp, bytes) = bech32::decode(address.as_ref())?;

    // Validate HRP is a valid Cardano reward address.
    let network_id = CardanoNetworkId::from_hrp(hrp.as_str())
        .ok_or_else(|| DecodeCardanoRewardAddressError::InvalidHrp(hrp.to_string()))?;

    let reward_address = <[u8; 29]>::try_from(bytes.as_slice())
        .map_err(|_| DecodeCardanoRewardAddressError::InvalidLength(bytes.len()))?;

    Ok((network_id, DomainCardanoRewardAddress::from(reward_address)))
}

/// Bech32-decode a Cardano reward address string, validating that it matches the expected network.
pub fn decode_cardano_reward_address_for_network(
    address: impl AsRef<str>,
    expected_network: CardanoNetworkId,
) -> Result<DomainCardanoRewardAddress, DecodeCardanoRewardAddressError> {
    let (actual_network, reward_address) = decode_cardano_reward_address_with_network(address)?;

    if actual_network != expected_network {
        return Err(DecodeCardanoRewardAddressError::WrongNetwork {
            expected: expected_network.hrp(),
            actual: actual_network.hrp(),
        });
    }

    Ok(reward_address)
}

/// Bech32-encode a 29-byte CardanoRewardAddress to a Cardano reward address string.
pub fn encode_cardano_reward_address(
    reward_address: DomainCardanoRewardAddress,
    network: CardanoNetworkId,
) -> String {
    let hrp = Hrp::parse(network.hrp()).expect("HRP for Cardano reward address can be parsed");
    bech32::encode::<Bech32>(hrp, reward_address.as_ref())
        .expect("bytes for Cardano reward address can be Bech32-encoded")
}

/// Cardano network ID for reward addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardanoNetworkId {
    Mainnet,
    Testnet,
}

impl CardanoNetworkId {
    fn hrp(&self) -> &'static str {
        match self {
            CardanoNetworkId::Mainnet => "stake",
            CardanoNetworkId::Testnet => "stake_test",
        }
    }

    fn from_hrp(hrp: &str) -> Option<Self> {
        match hrp {
            "stake" => Some(CardanoNetworkId::Mainnet),
            "stake_test" => Some(CardanoNetworkId::Testnet),
            _ => None,
        }
    }
}

impl From<&NetworkId> for CardanoNetworkId {
    fn from(network_id: &NetworkId) -> Self {
        if network_id.eq_ignore_ascii_case("mainnet") {
            CardanoNetworkId::Mainnet
        } else {
            CardanoNetworkId::Testnet
        }
    }
}

/// Export the GraphQL schema in SDL format.
pub fn export_schema() -> String {
    // Once traits with async functions are object safe, `NoopStorage` can be replaced with
    // `<Box<dyn Storage>`.
    // `@specifiedBy` names where a custom scalar's format is specified, such as the positions'.
    schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>()
        .finish()
        .sdl_with_options(SDLExportOptions::new().include_specified_by())
}

#[allow(clippy::too_many_arguments)]
pub fn make_app<S, W: WalletStorage, B>(
    network_id: NetworkId,
    ledger_state_cache: LedgerStateCache,
    storage: S,
    wallet_storage: W,
    subscriber: B,
    ledger_query_limiter: LedgerQueryLimiter,
    leases: Leases,
    max_complexity: usize,
    max_depth: usize,
    subscription_config: SubscriptionConfig,
    quotas: SubscriptionQuotas,
    progress_cache: ProgressCache,
    contract_state_cache: ContractStateCache,
) -> Router<Arc<AtomicBool>>
where
    S: Storage,
    B: Subscriber,
{
    let metrics = Metrics::default();

    let schema = schema_builder::<S, W, B>()
        .data(network_id)
        .data(ledger_state_cache)
        .data(ledger_query_limiter)
        .data(leases)
        .data(DataLoader::new(
            BlockByHashLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(DataLoader::new(
            TransactionByIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(DataLoader::new(
            BlockReferenceByTransactionIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(DataLoader::new(
            TransactionsByBlockIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(DataLoader::new(
            ContractActionsByTransactionIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(DataLoader::new(
            ContractEventsByContractActionIdLoader::new(storage.clone()),
            tokio::spawn,
        ))
        .data(storage)
        .data(wallet_storage)
        .data(subscriber)
        .data(metrics)
        .data(subscription_config)
        .data(quotas)
        .data(progress_cache)
        .data(contract_state_cache)
        .limit_complexity(max_complexity)
        .limit_depth(max_depth)
        .limit_recursive_depth(max_depth)
        .finish();

    Router::new()
        .route("/graphql", post(graphql_no_batch::<S, W, B>))
        .route("/graphql/ws", get(graphql_ws::<S, W, B>))
        .layer(Extension(schema))
}

/// Custom WebSocket handler that wires `on_connection_init` to attach a [`PerConnectionCounter`]
/// to each connection's async-graphql `Data`. The default `GraphQLSubscription` axum service does
/// not expose `on_connection_init`, so we open the WebSocket directly via `GraphQLWebSocket`.
///
/// In addition to the standard GraphQL WebSocket subprotocols this handler offers the opt-in
/// [`ws_deflate::GRAPHQL_TRANSPORT_WS_DEFLATE`] subprotocol: clients selecting it exchange
/// zlib-compressed payloads as binary frames (see [`ws_deflate`] for the wire format), all other
/// clients never receive compressed frames. The message format always follows the subprotocol
/// selected here, not the order of the client's offer.
#[allow(clippy::type_complexity)]
async fn graphql_ws<S, W: WalletStorage, B>(
    Extension(schema): Extension<Schema<Query<S>, Mutation<W>, Subscription<S, W, B>>>,
    ws_deflate::DeflateGraphQLProtocol(protocol): ws_deflate::DeflateGraphQLProtocol,
    upgrade: WebSocketUpgrade,
) -> Response
where
    S: Storage,
    B: Subscriber,
{
    // The upgraded connection is served in a task of its own, which would lose the tag.
    let component = component::current();

    upgrade
        .protocols(
            std::iter::once(ws_deflate::GRAPHQL_TRANSPORT_WS_DEFLATE)
                .chain(ALL_WEBSOCKET_PROTOCOLS.iter().copied()),
        )
        .on_upgrade(move |stream| {
            component::with(component, async move {
                let deflate = stream.protocol().is_some_and(|p| {
                    p.as_bytes() == ws_deflate::GRAPHQL_TRANSPORT_WS_DEFLATE.as_bytes()
                });

                if deflate {
                    let stream = ws_deflate::DeflateWebSocket::new(stream);
                    serve_graphql_ws(stream, schema, protocol).await
                } else {
                    serve_graphql_ws(stream, schema, protocol).await
                }
            })
        })
}

/// Runs the GraphQL-over-WebSocket protocol on the given (possibly compression-wrapped) socket,
/// attaching a fresh [`PerConnectionCounter`] on connection init.
async fn serve_graphql_ws<St, S, W: WalletStorage, B>(
    stream: St,
    schema: Schema<Query<S>, Mutation<W>, Subscription<S, W, B>>,
    protocol: GraphQLProtocol,
) where
    St: futures::Stream<Item = Result<axum::extract::ws::Message, axum::Error>>
        + futures::Sink<axum::extract::ws::Message, Error = axum::Error>,
    S: Storage,
    B: Subscriber,
{
    GraphQLWebSocket::new(stream, schema, protocol)
        .on_connection_init(|_payload: serde_json::Value| async move {
            let mut data = Data::default();
            data.insert(PerConnectionCounter::default());
            Ok(data)
        })
        .serve()
        .await
}

// This prevents batch requests, because `GraphQLRequest` only accepts single requests.
#[allow(clippy::type_complexity)]
async fn graphql_no_batch<S, W: WalletStorage, B>(
    Extension(schema): Extension<Schema<Query<S>, Mutation<W>, Subscription<S, W, B>>>,
    request: GraphQLRequest,
) -> GraphQLResponse
where
    S: Storage,
    B: Subscriber,
{
    schema.execute(request.into_inner()).await.into()
}

fn schema_builder<S, W: WalletStorage, B>()
-> SchemaBuilder<Query<S>, Mutation<W>, Subscription<S, W, B>>
where
    S: Storage,
    B: Subscriber,
{
    Schema::build(
        Query::<S>::default(),
        Mutation::<W>::default(),
        Subscription::<S, W, B>::default(),
    )
    .extension(async_graphql::extensions::Tracing)
}

/// The transaction with the given identifier, loaded via the DataLoader.
// Its messages name the transaction by its deprecated id, which clients know.
#[allow(deprecated)]
async fn get_transaction_by_id<S: Storage>(
    id: TransactionId,
    cx: &Context<'_>,
) -> ApiResult<Transaction<S>> {
    use legacy_id::LegacyId;

    let transaction = cx
        .get_transaction_by_id_loader::<S>()
        .load_one(id)
        .await
        .map_err_into_server_error(|| format!("get transaction by id {}", LegacyId::from(id)))?
        .some_or_server_error(|| format!("transaction with id {} not found", LegacyId::from(id)))?;

    Ok(transaction.into())
}

/// Resolve the block height for the given optional block offset. If it is a block height, it is
/// simple, if it is a hash, the block is loaded via the DataLoader and its height returned. If the
/// block offset is omitted, the last block is loaded and its height returned.
async fn resolve_height<S: Storage>(
    offset: Option<BlockOffset>,
    cx: &Context<'_>,
) -> ApiResult<u32> {
    match offset {
        Some(offset) => match offset {
            BlockOffset::Hash(hash) => {
                let hash = hash
                    .hex_decode()
                    .map_err_into_client_error(|| "invalid block hash")?;

                let block = cx
                    .get_block_by_hash_loader::<S>()
                    .load_one(hash)
                    .await
                    .map_err_into_server_error(|| format!("get block by hash {hash}"))?
                    .some_or_client_error(|| format!("block with hash {hash} not found"))?;

                Ok(block.height)
            }

            BlockOffset::Height(height) => {
                cx.get_storage::<S>()
                    .get_block_by_height(height)
                    .await
                    .map_err_into_server_error(|| "get block by height")?
                    .some_or_client_error(|| format!("block with height {height} not found"))?;

                Ok(height)
            }
        },

        None => {
            let latest_block = cx
                .get_storage::<S>()
                .get_latest_block()
                .await
                .map_err_into_server_error(|| "get latest block")?;
            let height = latest_block.map(|block| block.height).unwrap_or_default();

            Ok(height)
        }
    }
}

/// The bridge balance the given address can still claim, per the latest ledger state; 0 before
/// there is one. Holds no ledger query permit, which is the caller's.
async fn claimable_bridge_balance<S: Storage>(
    storage: &S,
    ledger_state_cache: &LedgerStateCache,
    address: UnshieldedAddress,
) -> ApiResult<u128> {
    let Some((height, protocol_version, key)) = storage
        .get_highest_ledger_state()
        .await
        .map_err_into_server_error(|| "get highest ledger state")?
    else {
        return Ok(0);
    };

    let (ledger_state, _protocol_version, _lease) = ledger_state_cache
        .at_least(height, &key, protocol_version)
        .await
        .map_err_into_server_error(|| "load ledger state")?
        .some_or_client_error(|| LEDGER_STATE_UNAVAILABLE)?;

    Ok(tokio::task::block_in_place(|| {
        ledger_state.bridge_receiving(address)
    }))
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::storage::NoopStorage,
        infra::api::{
            Metrics,
            quota::{PerConnectionCounter, QuotaConfig, SubscriptionQuotas},
            v4::{export_schema, schema_builder},
        },
    };
    use async_graphql::{
        Positioned, Request, ServerResult, Variables,
        extensions::{Extension, ExtensionContext, ExtensionFactory, NextParseQuery},
        parser::{
            parse_schema,
            types::{
                BaseType, ConstDirective, ExecutableDocument, InputObjectType,
                InputValueDefinition, InterfaceType, ObjectType, Type, TypeKind,
                TypeSystemDefinition,
            },
        },
    };
    use futures::StreamExt;
    use indexer_common::domain::{NetworkId, NoopSubscriber};
    use indoc::indoc;
    use parking_lot::Mutex;
    use std::{
        num::{NonZeroU32, NonZeroUsize},
        sync::Arc,
    };

    const MARKER: &str = "deadbeefdeadbeefdeadbeefdeadbeef";

    /// Captures the executable document as rendered for telemetry by the `Tracing` extension.
    #[derive(Default, Clone)]
    struct CaptureExecuteDoc(Arc<Mutex<Vec<String>>>);

    impl ExtensionFactory for CaptureExecuteDoc {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(self.clone())
        }
    }

    #[async_graphql::async_trait::async_trait]
    impl Extension for CaptureExecuteDoc {
        async fn parse_query(
            &self,
            ctx: &ExtensionContext<'_>,
            query: &str,
            variables: &Variables,
            next: NextParseQuery<'_>,
        ) -> ServerResult<ExecutableDocument> {
            let doc = next.run(ctx, query, variables).await?;
            self.0
                .lock()
                .push(ctx.stringify_execute_doc(&doc, variables));
            Ok(doc)
        }
    }

    #[tokio::test]
    async fn test_wallet_secrets_not_in_telemetry() {
        let capture = CaptureExecuteDoc::default();
        let schema = schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>()
            .extension(capture.clone())
            .data(Metrics::default())
            .data(NetworkId::try_from("undeployed").expect("network ID is valid"))
            .finish();

        let requests = [
            Request::new(format!(r#"mutation {{ connect(viewingKey: "{MARKER}") }}"#)),
            Request::new(format!(
                r#"mutation {{ disconnect(sessionId: "{MARKER}") }}"#
            )),
            Request::new("mutation($key: ViewingKey!) { connect(viewingKey: $key) }")
                .variables(Variables::from_json(serde_json::json!({ "key": MARKER }))),
            Request::new("mutation($id: HexEncoded!) { disconnect(sessionId: $id) }")
                .variables(Variables::from_json(serde_json::json!({ "id": MARKER }))),
        ];
        for request in requests {
            // Errors from the resolvers are irrelevant: parsing runs first.
            let _ = schema.execute(request).await;
        }

        // The session ID is too short, so the subscription fails before reaching storage.
        let subscriptions = [
            Request::new(format!(
                r#"subscription {{ shieldedTransactions(sessionId: "{MARKER}") {{ __typename }} }}"#
            )),
            Request::new(
                "subscription($id: HexEncoded!) { shieldedTransactions(sessionId: $id) { __typename } }",
            )
            .variables(Variables::from_json(serde_json::json!({ "id": MARKER }))),
        ];
        for subscription in subscriptions {
            let _ = schema.execute_stream(subscription).next().await;
        }

        let captured = capture.0.lock().clone();
        assert_eq!(captured.len(), 6);
        captured.iter().for_each(|doc| {
            assert!(!doc.contains(MARKER), "secret in telemetry: {doc}");
        });
    }

    /// A subscription's `from` excludes its deprecated cursor and, for contract events, the
    /// filter's `fromBlock`; and a position is only taken in its canonical form.
    #[tokio::test]
    async fn test_from_conflicts_and_invalid_positions_are_client_errors() {
        let schema = schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>()
            .data(NoopStorage)
            .data(Metrics::default())
            .data(NetworkId::try_from("undeployed").expect("network ID is valid"))
            .finish();
        let address = "00".repeat(32);

        let cases = [
            (
                r#"subscription { dustLedgerEvents(id: 1, from: "1003GT90") { __typename } }"#
                    .to_owned(),
                "`from` and `id` are exclusive",
            ),
            (
                r#"subscription { zswapLedgerEvents(id: 1, from: "1003GT90") { __typename } }"#
                    .to_owned(),
                "`from` and `id` are exclusive",
            ),
            (
                format!(
                    r#"subscription {{ contractEvents(filter: {{ contractAddress: "{address}" }}, id: 1, from: "1003GT90") {{ __typename }} }}"#
                ),
                "`from` and `id` are exclusive",
            ),
            (
                format!(
                    r#"subscription {{ contractEvents(filter: {{ contractAddress: "{address}", fromBlock: 3 }}, from: "1003GT90") {{ __typename }} }}"#
                ),
                "`from` and `filter.fromBlock` are exclusive",
            ),
            (
                r#"subscription { dustLedgerEvents(from: "1003gt90") { __typename } }"#.to_owned(),
                "invalid position digit",
            ),
            (
                r#"subscription { unshieldedTransactions(address: "x", transactionId: 1, from: "1003GT90") { __typename } }"#
                    .to_owned(),
                "`from` and `transactionId` are exclusive",
            ),
            (
                r#"subscription { shieldedNullifierTransactions(nullifierPrefixes: ["ab"], fromBlock: 1, from: "1003GT90") { __typename } }"#
                    .to_owned(),
                "`from` and `fromBlock` are exclusive",
            ),
            (
                r#"subscription { dustNullifierTransactions(nullifierLeBytesPrefixes: ["ab"], fromBlock: 1, from: "1003GT90") { __typename } }"#
                    .to_owned(),
                "`from` and `fromBlock` are exclusive",
            ),
            (
                r#"subscription { zswapLedgerEvents(from: "100000000000005") { __typename } }"#
                    .to_owned(),
                "is not one this argument takes",
            ),
        ];

        let response = schema
            .execute(
                r#"mutation { connect(viewingKey: "x", options: { startIndex: 1, from: "1003GT90" }) }"#,
            )
            .await;
        assert!(
            response.errors.iter().any(|error| error
                .message
                .contains("`from` and `startIndex` are exclusive")),
            "{:?}",
            response.errors
        );

        for (query, expected) in cases {
            let response = schema
                .execute_stream(Request::new(&query).data(PerConnectionCounter::default()))
                .next()
                .await
                .expect("subscription yields a response");

            let messages = response
                .errors
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>();
            assert!(
                messages.iter().any(|message| message.contains(expected)),
                "{query}: {messages:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_unknown_session_does_not_consume_quota() {
        let quota_config = QuotaConfig {
            max_concurrent_per_connection: NonZeroUsize::new(10).expect("10 is non-zero"),
            max_session_subscriptions_per_minute: NonZeroU32::new(1).expect("1 is non-zero"),
        };
        let schema = schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>()
            .data(NoopStorage)
            .data(Metrics::default())
            .data(NetworkId::try_from("undeployed").expect("network ID is valid"))
            .data(SubscriptionQuotas::new(quota_config))
            .finish();

        // A well-formed session ID that no wallet has. With one subscription per minute allowed,
        // a second attempt would exceed the rate limit if unknown sessions consumed quota.
        let session_id = "00".repeat(32);
        for attempt in 1..=2 {
            let request = Request::new(format!(
                r#"subscription {{ shieldedTransactions(sessionId: "{session_id}") {{ __typename }} }}"#
            ))
            .data(PerConnectionCounter::default());
            let response = schema
                .execute_stream(request)
                .next()
                .await
                .expect("subscription yields a response");

            let messages = response
                .errors
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>();
            assert!(
                messages
                    .iter()
                    .any(|message| message.starts_with("unknown or expired session ID")),
                "attempt {attempt}: {messages:?}"
            );
        }
    }

    /// `Int` fields and arguments named like ids that are no indexer keys: the chain numbers
    /// segments.
    const CHAIN_IDS: &[&str] = &["Segment.id"];
    /// The deprecated indexer ids, as `Type.field` or `Type.field(argument)`: the only indexer ids
    /// the schema may contain, each deprecated. No new one may be added.
    const DEPRECATED_IDS: &[&str] = &[
        "BridgeClaimTransaction.id",
        "BridgeEvent.id",
        "BridgeInvalidTransfer.id",
        "BridgeReserveTransfer.id",
        "BridgeSubminimalFlushTransfer.id",
        "BridgeUnapprovedTransfer.id",
        "BridgeUserTransfer.id",
        "ContractEvent.id",
        "ContractEvent.maxId",
        "ContractEvent.transactionId",
        "DustGenerationDtimeUpdate.id",
        "DustGenerationDtimeUpdate.maxId",
        "DustGenerationDtimeUpdateItem.transactionId",
        "DustGenerationsItem.transactionId",
        "DustInitialUtxo.id",
        "DustInitialUtxo.maxId",
        "DustLedgerEvent.id",
        "DustLedgerEvent.maxId",
        "DustNullifierTransaction.transactionId",
        "DustSpendProcessed.id",
        "DustSpendProcessed.maxId",
        "MiscContractEvent.id",
        "MiscContractEvent.maxId",
        "MiscContractEvent.transactionId",
        "ParamChange.id",
        "ParamChange.maxId",
        "PausedEvent.id",
        "PausedEvent.maxId",
        "PausedEvent.transactionId",
        "RegularTransaction.id",
        "ShieldedBurnEvent.id",
        "ShieldedBurnEvent.maxId",
        "ShieldedBurnEvent.transactionId",
        "ShieldedMintEvent.id",
        "ShieldedMintEvent.maxId",
        "ShieldedMintEvent.transactionId",
        "ShieldedNullifierTransaction.transactionId",
        "ShieldedReceiveEvent.id",
        "ShieldedReceiveEvent.maxId",
        "ShieldedReceiveEvent.transactionId",
        "ShieldedSpendEvent.id",
        "ShieldedSpendEvent.maxId",
        "ShieldedSpendEvent.transactionId",
        "Subscription.contractEvents(id)",
        "Subscription.dustLedgerEvents(id)",
        "Subscription.unshieldedTransactions(transactionId)",
        "Subscription.zswapLedgerEvents(id)",
        "SystemTransaction.id",
        "Transaction.id",
        "UnpausedEvent.id",
        "UnpausedEvent.maxId",
        "UnpausedEvent.transactionId",
        "UnshieldedBurnEvent.id",
        "UnshieldedBurnEvent.maxId",
        "UnshieldedBurnEvent.transactionId",
        "UnshieldedMintEvent.id",
        "UnshieldedMintEvent.maxId",
        "UnshieldedMintEvent.transactionId",
        "UnshieldedReceiveEvent.id",
        "UnshieldedReceiveEvent.maxId",
        "UnshieldedReceiveEvent.transactionId",
        "UnshieldedSpendEvent.id",
        "UnshieldedSpendEvent.maxId",
        "UnshieldedSpendEvent.transactionId",
        "UnshieldedTransactionsProgress.highestTransactionId",
        "ZswapLedgerEvent.id",
        "ZswapLedgerEvent.maxId",
    ];

    /// The `Int` fields and arguments named `id` or `…Id`, as `Type.field` or
    /// `Type.field(argument)`, that are neither in [CHAIN_IDS] nor both in `deprecated_ids` and
    /// deprecated.
    fn unexpected_ids(sdl: &str, deprecated_ids: &[&str]) -> Vec<String> {
        let document = parse_schema(sdl).expect("schema parses");
        let is_id = |name: &str, ty: &Type| {
            (name == "id" || name.ends_with("Id")) && base_name(ty) == "Int"
        };
        let is_deprecated = |directives: &[Positioned<ConstDirective>]| {
            directives
                .iter()
                .any(|directive| directive.node.name.node == "deprecated")
        };
        let unexpected = |path: &str, directives: &[Positioned<ConstDirective>]| {
            !CHAIN_IDS.contains(&path)
                && !(deprecated_ids.contains(&path) && is_deprecated(directives))
        };
        document
            .definitions
            .iter()
            .filter_map(|definition| match definition {
                TypeSystemDefinition::Type(definition) => Some(&definition.node),
                _ => None,
            })
            .flat_map(|definition| {
                let type_name = definition.name.node.as_str();
                let inputs = |values: &[Positioned<InputValueDefinition>],
                              path: &dyn Fn(&str) -> String| {
                    values
                        .iter()
                        .map(|value| &value.node)
                        .filter(|value| is_id(&value.name.node, &value.ty.node))
                        .map(|value| (path(&value.name.node), &value.directives))
                        .filter(|(path, directives)| unexpected(path, directives))
                        .map(|(path, _)| path)
                        .collect::<Vec<_>>()
                };
                match &definition.kind {
                    TypeKind::Object(ObjectType { fields, .. })
                    | TypeKind::Interface(InterfaceType { fields, .. }) => fields
                        .iter()
                        .map(|field| &field.node)
                        .flat_map(|field| {
                            let name = format!("{type_name}.{}", field.name.node);
                            let arguments =
                                inputs(&field.arguments, &|argument| format!("{name}({argument})"));
                            (is_id(&field.name.node, &field.ty.node)
                                && unexpected(&name, &field.directives))
                            .then_some(name.clone())
                            .into_iter()
                            .chain(arguments)
                            .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>(),
                    TypeKind::InputObject(InputObjectType { fields }) => {
                        inputs(fields, &|field| format!("{type_name}.{field}"))
                    }
                    _ => vec![],
                }
            })
            .collect()
    }

    fn base_name(ty: &Type) -> &str {
        match &ty.base {
            BaseType::Named(name) => name.as_str(),
            BaseType::List(ty) => base_name(ty),
        }
    }

    #[test]
    fn schema_deprecates_every_indexer_id() {
        assert_eq!(
            unexpected_ids(&export_schema(), DEPRECATED_IDS),
            Vec::<String>::new()
        );
    }

    /// Flagged: an indexer id that is not deprecated, one deprecated but not on the list, and one
    /// on the list but not deprecated.
    #[test]
    fn schema_guard_flags_unexpected_ids() {
        let sdl = indoc! {"
            type Query {
                a(id: Int @deprecated, fooId: Int @deprecated, other: Int): Item!
            }
            type Item {
                id: Int!
                bazId: Int! @deprecated
                hash: String!
                quxId: String!
            }
            interface Event {
                eventId: Int
            }
            input Filter {
                startId: Int @deprecated
            }
            type Segment {
                id: Int!
            }
        "};
        assert_eq!(
            unexpected_ids(sdl, &["Query.a(id)", "Item.id", "Item.bazId"]),
            vec![
                "Query.a(fooId)",
                "Item.id",
                "Event.eventId",
                "Filter.startId"
            ]
        );
    }
}
