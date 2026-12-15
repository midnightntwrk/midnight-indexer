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

pub mod contract_state_cache;
pub mod ledger_query_limit;
pub mod progress_cache;
pub mod quota;
pub mod v4;

use crate::{
    domain::{
        Api, LedgerStateCache,
        storage::{Storage, wallet::WalletStorage},
    },
    infra::api::{
        contract_state_cache::{ContractStateCache, ContractStateCacheConfig},
        ledger_query_limit::LedgerQueryLimiter,
        progress_cache::{ProgressCache, ProgressCacheConfig},
        quota::{PerConnectionCounter, QuotaConfig, SubscriptionQuotas},
        v4::dataloader::{
            BlockByHashLoader, BlockReferenceByTransactionIdLoader,
            ContractActionsByTransactionIdLoader, ContractEventsByContractActionIdLoader,
            TransactionByIdLoader, TransactionsByBlockIdLoader,
        },
    },
};
use async_graphql::{Context, dataloader::DataLoader};
use axum::{
    Router,
    body::Body,
    extract::{OriginalUri, Request, State},
    http::{StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{any, get},
};
use derive_more::Debug;
use fastrace_axum::FastraceLayer;
use indexer_common::{
    domain::{NetworkId, Subscriber, ledger::Leases},
    error::StdErrorExt,
    telemetry::component,
};
use log::{error, info, warn};
use metrics::{Gauge, gauge};
use serde::Deserialize;
use std::{
    convert::Infallible,
    error::Error as StdError,
    fmt::{self, Display},
    io,
    net::IpAddr,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use thiserror::Error;
use tokio::{
    net::TcpListener,
    signal::unix::{SignalKind, signal},
};
use tower::ServiceBuilder;
use tower_http::{compression::CompressionLayer, cors::CorsLayer, limit::RequestBodyLimitLayer};

/// Attention: This could change if the used libraries change!
/// See https://docs.rs/http-body-util/0.1.2/src/http_body_util/limited.rs.html#93.
const LENGTH_LIMIT_EXCEEDED_BODY: &[u8] =
    b"Io(Custom { kind: Other, error: \"length limit exceeded\" })";

pub struct AxumApi<S, W, B> {
    config: Config,
    storage: S,
    wallet_storage: W,
    subscriber: B,
    ledger_query_limiter: LedgerQueryLimiter,
    leases: Leases,
}

impl<S, W, B> AxumApi<S, W, B> {
    pub fn new(
        config: Config,
        storage: S,
        wallet_storage: W,
        subscriber: B,
        ledger_query_limiter: LedgerQueryLimiter,
        leases: Leases,
    ) -> Self {
        Self {
            config,
            storage,
            wallet_storage,
            subscriber,
            ledger_query_limiter,
            leases,
        }
    }
}

impl<S, W: WalletStorage, B> Api for AxumApi<S, W, B>
where
    S: Storage,
    B: Subscriber,
{
    type Error = AxumApiError;

    /// Serve the API.
    async fn serve(
        self,
        network_id: NetworkId,
        caught_up: Arc<AtomicBool>,
    ) -> Result<(), Self::Error> {
        let Config {
            address,
            port,
            request_body_limit,
            max_complexity,
            max_depth,
            subscription_config,
            quota_config,
            contract_state_cache_config,
        } = self.config;

        let app = make_app(
            caught_up,
            network_id,
            self.storage,
            self.wallet_storage,
            self.subscriber,
            self.ledger_query_limiter,
            self.leases,
            request_body_limit as usize,
            max_complexity,
            max_depth,
            subscription_config,
            quota_config,
            contract_state_cache_config,
        );

        let listener = TcpListener::bind((address, port))
            .await
            .map_err(AxumApiError::Bind)?;
        info!(address:?, port; "listening to TCP connections");

        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(AxumApiError::Serve)
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Config {
    pub address: IpAddr,

    pub port: u16,
    #[serde(with = "byte_unit_serde")]
    pub request_body_limit: u64,

    pub max_complexity: usize,

    pub max_depth: usize,

    #[serde(rename = "subscription")]
    pub subscription_config: SubscriptionConfig,

    #[serde(rename = "quota")]
    pub quota_config: QuotaConfig,

    #[serde(rename = "contract_state_cache")]
    pub contract_state_cache_config: ContractStateCacheConfig,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct SubscriptionConfig {
    blocks: BlocksSubscriptionConfig,
    contract_actions: ContractActionsSubscriptionConfig,
    contract_events: ContractEventsSubscriptionConfig,
    pub dust_generations: DustGenerationsSubscriptionConfig,
    dust_ledger_events: DustLedgerEventsSubscriptionConfig,
    pub dust_nullifier_transactions: DustNullifierTransactionsSubscriptionConfig,
    progress_cache: ProgressCacheConfig,
    pub shielded_nullifier_transactions: ShieldedNullifierTransactionsSubscriptionConfig,
    shielded_transactions: ShieldedTransactionsSubscriptionConfig,
    unshielded_transactions: UnshieldedTransactionsSubscriptionConfig,
    zswap_ledger_events: ZswapLedgerEventsSubscriptionConfig,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct BlocksSubscriptionConfig {
    batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ContractActionsSubscriptionConfig {
    batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ContractEventsSubscriptionConfig {
    batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DustGenerationsSubscriptionConfig {
    pub batch_size: NonZeroU32,

    /// Maximum age in blocks of the snapshot `block_hash`; older ones are rejected with a
    /// re-subscribe hint. Must stay well below chain-indexer's ledger_state_retention, which
    /// bounds how long a block's ledger state remains loadable.
    #[serde(default = "max_snapshot_age_default")]
    pub max_snapshot_age: u32,
}

fn max_snapshot_age_default() -> u32 {
    500
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DustLedgerEventsSubscriptionConfig {
    batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DustNullifierTransactionsSubscriptionConfig {
    pub batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ShieldedNullifierTransactionsSubscriptionConfig {
    pub batch_size: NonZeroU32,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ShieldedTransactionsSubscriptionConfig {
    batch_size: NonZeroU32,

    #[serde(with = "humantime_serde")]
    progress_update_interval: Duration,

    #[serde(with = "humantime_serde")]
    keep_wallet_alive_interval: Duration,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct UnshieldedTransactionsSubscriptionConfig {
    batch_size: NonZeroU32,

    #[serde(with = "humantime_serde")]
    progress_update_interval: Duration,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ZswapLedgerEventsSubscriptionConfig {
    batch_size: NonZeroU32,
}

#[derive(Debug, Error)]
pub enum AxumApiError {
    #[error("cannot bind tcp listener")]
    Bind(#[source] io::Error),

    #[error("cannot serve API")]
    Serve(#[source] io::Error),
}

/// API related metrics.
struct Metrics {
    /// Number of currently connected wallets via the wallet subscription. Incremented when a
    /// wallet subscription starts, decremented when it ends.
    wallets_connected: Gauge,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            wallets_connected: gauge!("indexer_wallets_connected"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_app<S, W: WalletStorage, B>(
    caught_up: Arc<AtomicBool>,
    network_id: NetworkId,
    storage: S,
    wallet_storage: W,
    subscriber: B,
    ledger_query_limiter: LedgerQueryLimiter,
    leases: Leases,
    request_body_limit: usize,
    max_complexity: usize,
    max_depth: usize,
    subscription_config: SubscriptionConfig,
    quota_config: QuotaConfig,
    contract_state_cache_config: ContractStateCacheConfig,
) -> Router
where
    S: Storage,
    B: Subscriber,
{
    let ledger_state_cache = LedgerStateCache::new(leases.clone());
    let quotas = SubscriptionQuotas::new(quota_config);
    let progress_cache = ProgressCache::new(subscription_config.progress_cache);
    let contract_state_cache = ContractStateCache::new(contract_state_cache_config);

    let v4_app = v4::make_app(
        network_id,
        ledger_state_cache,
        storage,
        wallet_storage,
        subscriber,
        ledger_query_limiter,
        leases,
        request_body_limit,
        max_complexity,
        max_depth,
        subscription_config,
        quotas,
        progress_cache,
        contract_state_cache,
    );

    let component = component::current();

    // For some reason the FastraceLayer and RequestBodyLimitLayer cannot be put into a
    // ServiceBuilder together, so we use `Router::layer` with the inverted (bottom to top) order.
    Router::new()
        .route("/live", get(live))
        .route("/ready", get(ready))
        .nest("/api/v3", v4_app.clone()) // v3 is an alias to v4 for backwards compatibility.
        .nest("/api/v4", v4_app)
        .route("/api/{*rest}", any(redirect_api_to_latest))
        .with_state(caught_up)
        .layer(FastraceLayer::default())
        .layer(
            ServiceBuilder::new()
                .layer(RequestBodyLimitLayer::new(request_body_limit))
                .and_then(transform_lentgh_limit_exceeded),
        )
        .layer(CorsLayer::permissive())
        .layer(CompressionLayer::new())
        // axum serves each connection in a task of its own, which does not inherit the component, so
        // the requests' logs would lose it. Outermost, so that the other layers' logs keep it too.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            component::with(component, next.run(request))
        }))
}

// Returns 200 when reachable. If the runtime is parked (e.g. storage-core deadlock during
// `creating dust generations collapsed update`), this handler does not run; kubelet's
// liveness probe times out and the pod is terminated and recreated.
async fn live() -> impl IntoResponse {
    StatusCode::OK.into_response()
}

async fn ready(State(caught_up): State<Arc<AtomicBool>>) -> impl IntoResponse {
    if !caught_up.load(Ordering::Acquire) {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "indexer has not yet caught up with the node",
        )
            .into_response()
    } else {
        StatusCode::OK.into_response()
    }
}

async fn redirect_api_to_latest(OriginalUri(uri): OriginalUri) -> Response {
    // Avoid redirecting paths already under a known API version, otherwise the redirect prepends
    // `/api/v4` again and the client follows itself into an infinite loop. Unrecognised paths
    // under a known version should 404 like any other unknown route.
    let path = uri.path();
    if path.starts_with("/api/v3/") || path.starts_with("/api/v4/") {
        return StatusCode::NOT_FOUND.into_response();
    }

    redirect_to_latest(uri, "/api").into_response()
}

fn redirect_to_latest(uri: Uri, target: &str) -> Redirect {
    let mut path = uri.path().replacen(target, "/api/v4", 1);

    if let Some(query) = uri.query() {
        path.push('?');
        path.push_str(query);
    }

    Redirect::permanent(&path)
}

/// This is a workaround for async-graphql swallowing `LengthLimitError`s returned by the
/// `RequestBodyLimitLayer` for requests that are too large but do not expose that via the
/// `Content-Length` header which results in responses with status code 400 instead of 413.
async fn transform_lentgh_limit_exceeded(response: Response<Body>) -> Result<Response, Infallible> {
    if response.status() == StatusCode::BAD_REQUEST {
        let (mut head, body) = response.into_parts();

        let Ok(bytes) = axum::body::to_bytes(body, LENGTH_LIMIT_EXCEEDED_BODY.len()).await else {
            warn!("cannot consume response body");
            return Ok(Response::from_parts(head, Body::empty()));
        };

        if &*bytes == LENGTH_LIMIT_EXCEEDED_BODY {
            head.status = StatusCode::PAYLOAD_TOO_LARGE;
            Ok(Response::from_parts(
                head,
                Body::from("length limit exceeded"),
            ))
        } else {
            Ok(Response::from_parts(head, Body::from(bytes)))
        }
    } else {
        Ok::<_, Infallible>(response)
    }
}

async fn shutdown_signal() {
    signal(SignalKind::terminate())
        .expect("SIGTERM handler can be registered")
        .recv()
        .await;
}

trait ContextExt {
    fn get_network_id(&self) -> &NetworkId;

    fn get_storage<S>(&self) -> &S
    where
        S: Storage;

    fn get_wallet_storage<W: WalletStorage>(&self) -> &W;

    fn get_block_by_hash_loader<S>(&self) -> &DataLoader<BlockByHashLoader<S>>
    where
        S: Storage;

    fn get_transaction_by_id_loader<S>(&self) -> &DataLoader<TransactionByIdLoader<S>>
    where
        S: Storage;

    fn get_block_reference_by_transaction_id_loader<S>(
        &self,
    ) -> &DataLoader<BlockReferenceByTransactionIdLoader<S>>
    where
        S: Storage;

    fn get_transactions_by_block_id_loader<S>(&self) -> &DataLoader<TransactionsByBlockIdLoader<S>>
    where
        S: Storage;

    fn get_contract_actions_by_transaction_id_loader<S>(
        &self,
    ) -> &DataLoader<ContractActionsByTransactionIdLoader<S>>
    where
        S: Storage;

    fn get_contract_events_by_contract_action_id_loader<S>(
        &self,
    ) -> &DataLoader<ContractEventsByContractActionIdLoader<S>>
    where
        S: Storage;

    fn get_subscriber<B>(&self) -> &B
    where
        B: Subscriber;

    fn get_ledger_state_cache(&self) -> &LedgerStateCache;

    fn get_contract_state_cache(&self) -> &ContractStateCache;

    fn get_metrics(&self) -> &Metrics;

    fn get_subscription_config(&self) -> &SubscriptionConfig;

    fn get_subscription_quotas(&self) -> &SubscriptionQuotas;

    fn get_progress_cache(&self) -> &ProgressCache;

    fn get_per_connection_counter(&self) -> &Arc<AtomicUsize>;

    fn get_ledger_query_limiter(&self) -> &LedgerQueryLimiter;

    fn get_leases(&self) -> &Leases;
}

impl ContextExt for Context<'_> {
    fn get_network_id(&self) -> &NetworkId {
        self.data::<NetworkId>()
            .expect("NetworkId is stored in Context")
    }

    fn get_storage<S>(&self) -> &S
    where
        S: Storage,
    {
        self.data::<S>().expect("Storage is stored in Context")
    }

    fn get_wallet_storage<W: WalletStorage>(&self) -> &W {
        self.data::<W>()
            .expect("WalletStorage is stored in Context")
    }

    fn get_block_by_hash_loader<S>(&self) -> &DataLoader<BlockByHashLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<BlockByHashLoader<S>>>()
            .expect("BlockByHashLoader is stored in Context")
    }

    fn get_transaction_by_id_loader<S>(&self) -> &DataLoader<TransactionByIdLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<TransactionByIdLoader<S>>>()
            .expect("TransactionByIdLoader is stored in Context")
    }

    fn get_block_reference_by_transaction_id_loader<S>(
        &self,
    ) -> &DataLoader<BlockReferenceByTransactionIdLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<BlockReferenceByTransactionIdLoader<S>>>()
            .expect("BlockReferenceByTransactionIdLoader is stored in Context")
    }

    fn get_transactions_by_block_id_loader<S>(&self) -> &DataLoader<TransactionsByBlockIdLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<TransactionsByBlockIdLoader<S>>>()
            .expect("TransactionsByBlockIdLoader is stored in Context")
    }

    fn get_contract_actions_by_transaction_id_loader<S>(
        &self,
    ) -> &DataLoader<ContractActionsByTransactionIdLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<ContractActionsByTransactionIdLoader<S>>>()
            .expect("ContractActionsByTransactionIdLoader is stored in Context")
    }

    fn get_contract_events_by_contract_action_id_loader<S>(
        &self,
    ) -> &DataLoader<ContractEventsByContractActionIdLoader<S>>
    where
        S: Storage,
    {
        self.data::<DataLoader<ContractEventsByContractActionIdLoader<S>>>()
            .expect("ContractEventsByContractActionIdLoader is stored in Context")
    }

    fn get_subscriber<B>(&self) -> &B
    where
        B: Subscriber,
    {
        self.data::<B>().expect("Subscriber is stored in Context")
    }

    fn get_ledger_state_cache(&self) -> &LedgerStateCache {
        self.data::<LedgerStateCache>()
            .expect("LedgerStateCache is stored in Context")
    }

    fn get_metrics(&self) -> &Metrics {
        self.data::<Metrics>()
            .expect("Metrics is stored in Context")
    }

    fn get_subscription_config(&self) -> &SubscriptionConfig {
        self.data::<SubscriptionConfig>()
            .expect("SubscriptionConfig is stored in Context")
    }

    fn get_subscription_quotas(&self) -> &SubscriptionQuotas {
        self.data::<SubscriptionQuotas>()
            .expect("SubscriptionQuotas is stored in Context")
    }

    fn get_progress_cache(&self) -> &ProgressCache {
        self.data::<ProgressCache>()
            .expect("ProgressCache is stored in Context")
    }

    fn get_contract_state_cache(&self) -> &ContractStateCache {
        self.data::<ContractStateCache>()
            .expect("ContractStateCache is stored in Context")
    }

    fn get_per_connection_counter(&self) -> &Arc<AtomicUsize> {
        &self
            .data::<PerConnectionCounter>()
            .expect("PerConnectionCounter is stored in per-connection Data via on_connection_init")
            .0
    }

    fn get_ledger_query_limiter(&self) -> &LedgerQueryLimiter {
        self.data::<LedgerQueryLimiter>()
            .expect("LedgerQueryLimiter is stored in Context")
    }

    fn get_leases(&self) -> &Leases {
        self.data::<Leases>().expect("Leases is stored in Context")
    }
}

trait ResultExt<T> {
    fn map_err_into_client_error<S>(self, message: impl Fn() -> S) -> ApiResult<T>
    where
        S: ToString;

    fn map_err_into_server_error<S>(self, message: impl Fn() -> S) -> ApiResult<T>
    where
        S: ToString;
}

impl<T, E> ResultExt<T> for Result<T, E>
where
    E: StdError + Send + Sync + 'static,
{
    fn map_err_into_client_error<S>(self, message: impl Fn() -> S) -> ApiResult<T>
    where
        S: ToString,
    {
        self.map_err(|error| ApiError::client(message(), error))
    }

    fn map_err_into_server_error<S>(self, message: impl Fn() -> S) -> ApiResult<T>
    where
        S: ToString,
    {
        self.map_err(|error| ApiError::server(message(), error))
    }
}

trait OptionExt<T> {
    fn some_or_server_error<S>(self, message: impl Fn() -> S) -> Result<T, ApiError>
    where
        S: ToString;

    fn some_or_client_error<S>(self, message: impl Fn() -> S) -> Result<T, ApiError>
    where
        S: ToString;
}

impl<T> OptionExt<T> for Option<T> {
    fn some_or_server_error<S>(self, message: impl Fn() -> S) -> Result<T, ApiError>
    where
        S: ToString,
    {
        self.ok_or_else(|| ApiError::Server(InnerApiError(message().to_string(), None)))
    }

    fn some_or_client_error<S>(self, message: impl Fn() -> S) -> Result<T, ApiError>
    where
        S: ToString,
    {
        self.ok_or_else(|| ApiError::Client(InnerApiError(message().to_string(), None)))
    }
}

type ApiResult<T> = Result<T, ApiError>;

/// The error type all API handlers must return.
#[derive(Debug, Clone)]
pub enum ApiError {
    /// A client error, caused by invalid input.
    Client(InnerApiError),

    /// An internal server error.
    Server(InnerApiError),
}

impl ApiError {
    fn client(message: impl ToString, error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Client(InnerApiError(message.to_string(), Some(Arc::new(error))))
    }

    fn server(message: impl ToString, error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Server(InnerApiError(message.to_string(), Some(Arc::new(error))))
    }
}

/// For client errors, write the full error chain and for server errors, log the full error chain
/// and write "Internal Server Error".
impl Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Client(error) => write!(f, "{}", error.as_chain()),

            ApiError::Server(error) => {
                error!(error = error.as_chain(); "internal server error");
                write!(f, "Internal Server Error")
            }
        }
    }
}

impl StdError for ApiError {}

#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct InnerApiError(String, #[source] Option<Arc<dyn StdError + Send + Sync>>);

#[cfg(test)]
mod tests {
    use crate::{
        domain::storage::NoopStorage,
        infra::api::{
            ledger_query_limit::LedgerQueryLimiter,
            make_app, redirect_api_to_latest,
            v4::{
                extensions::{
                    MAX_DOCUMENT_DEPTH,
                    tests::{depth_error, nested_list, nested_selection},
                },
                ws_deflate::GRAPHQL_TRANSPORT_WS_DEFLATE,
            },
        },
    };
    use axum::{
        Router,
        body::Body,
        extract::OriginalUri,
        http::{
            HeaderValue, Request, StatusCode, Uri, header,
            header::{CONTENT_TYPE, SEC_WEBSOCKET_PROTOCOL},
        },
    };
    use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
    use futures::{SinkExt, StreamExt};
    use indexer_common::{
        domain::{NetworkId, NoopSubscriber, ledger::Leases},
        infra::pool::sqlite::SqlitePool,
    };
    use serde_json::{Value, json};
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddr},
        num::NonZeroUsize,
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };
    use tokio::{
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{
            Message,
            client::IntoClientRequest,
            protocol::frame::{
                Frame,
                coding::{Data, OpCode},
            },
        },
    };
    use tower::ServiceExt;

    const GRAPHQL_TRANSPORT_WS: &str = "graphql-transport-ws";
    // How long a test waits for the server, so that a silent server fails the test at once.
    const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
    /// Small enough to keep the size tests fast.
    const REQUEST_BODY_LIMIT: usize = 64 * 1024;
    const SHAPES: [(Shape, Transport); 3] = [
        (Shape::SingleFrame, Transport::Plain),
        (Shape::Fragmented, Transport::Plain),
        (Shape::Compressed, Transport::DeflateBinary),
    ];

    type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

    /// How a WebSocket client sends its messages.
    #[derive(Clone, Copy, Debug)]
    enum Transport {
        DeflateBinary,
        DeflateText,
        Plain,
    }

    impl Transport {
        fn protocol(self) -> &'static str {
            use Transport::*;

            match self {
                Plain => GRAPHQL_TRANSPORT_WS,
                DeflateText | DeflateBinary => GRAPHQL_TRANSPORT_WS_DEFLATE,
            }
        }
    }

    /// The full router with the default configuration, apart from the request body limit.
    async fn test_app(request_body_limit: usize) -> Router {
        let subscription_config = serde_json::from_value(json!({
            "blocks": { "batch_size": 20 },
            "contract_actions": { "batch_size": 20 },
            "contract_events": { "batch_size": 20 },
            "dust_generations": { "batch_size": 20, "max_snapshot_age": 500 },
            "dust_ledger_events": { "batch_size": 20 },
            "dust_nullifier_transactions": { "batch_size": 20 },
            "shielded_nullifier_transactions": { "batch_size": 20 },
            "shielded_transactions": {
                "batch_size": 20,
                "progress_update_interval": "30s",
                "keep_wallet_alive_interval": "10m"
            },
            "unshielded_transactions": { "batch_size": 20, "progress_update_interval": "30s" },
            "zswap_ledger_events": { "batch_size": 20 },
            "progress_cache": { "max_capacity": 10000, "time_to_live": "5s" }
        }))
        .expect("subscription config is valid");
        let quota_config = serde_json::from_value(json!({
            "max_concurrent_per_connection": 20,
            "max_session_subscriptions_per_minute": 10
        }))
        .expect("quota config is valid");
        let contract_state_cache_config = serde_json::from_value(json!({
            "max_capacity": "512MiB",
            "time_to_idle": "10m",
            "max_concurrent_loads": 6
        }))
        .expect("contract state cache config is valid");
        let pool = SqlitePool::new(Default::default())
            .await
            .expect("in-memory pool can be created");

        make_app(
            Arc::new(AtomicBool::new(true)),
            NetworkId::try_from("undeployed").expect("network ID is valid"),
            NoopStorage,
            NoopStorage,
            NoopSubscriber,
            LedgerQueryLimiter::new(NonZeroUsize::new(6).expect("6 is non-zero")),
            Leases::new(pool),
            request_body_limit,
            200,
            15,
            subscription_config,
            quota_config,
            contract_state_cache_config,
        )
    }

    /// Serves the given router and returns its address.
    async fn serve(app: Router) -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("listener can be bound");
        let address = listener.local_addr().expect("listener has a local address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }

    async fn post_graphql(app: &Router, path: &str, query: &str) -> Value {
        let request = Request::post(path)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "query": query }).to_string()))
            .expect("request is valid");
        let response = app
            .clone()
            .oneshot(request)
            .await
            .expect("router is infallible");
        assert_eq!(response.status(), StatusCode::OK, "{path}");

        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body can be read");
        serde_json::from_slice(&body).expect("body is JSON")
    }

    fn compress(payload: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(vec![], Compression::default());
        encoder
            .write_all(payload)
            .expect("payload can be compressed");
        encoder.finish().expect("payload can be compressed")
    }

    async fn connect(address: SocketAddr, path: &str, protocol: &'static str) -> Socket {
        let mut request = format!("ws://{address}{path}")
            .into_client_request()
            .expect("request is valid");
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(protocol));
        let (socket, _) = timeout(REPLY_TIMEOUT, connect_async(request))
            .await
            .expect("server answers the handshake in time")
            .expect("connection is upgraded");
        socket
    }

    async fn send(socket: &mut Socket, transport: Transport, message: Value) {
        use Transport::*;

        let message = match transport {
            Plain | DeflateText => Message::Text(message.to_string().into()),
            DeflateBinary => Message::Binary(compress(message.to_string().as_bytes()).into()),
        };
        socket.send(message).await.expect("message can be sent");
    }

    /// The next message from the server as JSON, inflating compressed binary frames.
    async fn receive(socket: &mut Socket) -> Value {
        loop {
            let message = timeout(REPLY_TIMEOUT, socket.next())
                .await
                .expect("server replies in time")
                .expect("connection is open")
                .expect("reply is a valid message");
            match message {
                Message::Text(text) => return serde_json::from_str(&text).expect("reply is JSON"),
                Message::Binary(compressed) => {
                    let mut inflated = String::new();
                    ZlibDecoder::new(compressed.as_ref())
                        .read_to_string(&mut inflated)
                        .expect("binary reply is zlib-compressed UTF-8");
                    return serde_json::from_str(&inflated).expect("reply is JSON");
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("unexpected message: {other:?}"),
            }
        }
    }

    /// Connects and completes `connection_init`.
    async fn connect_initialised(address: SocketAddr, path: &str, transport: Transport) -> Socket {
        let mut socket = connect(address, path, transport.protocol()).await;
        send(&mut socket, transport, json!({ "type": "connection_init" })).await;
        assert_eq!(
            receive(&mut socket).await,
            json!({ "type": "connection_ack" })
        );
        socket
    }

    fn subscribe(id: &str, query: &str) -> Value {
        json!({ "id": id, "type": "subscribe", "payload": { "query": query } })
    }

    /// The server's replies for operation `id`, up to and including its `complete`. Replies for
    /// other operations are skipped.
    async fn replies(socket: &mut Socket, id: &str) -> Vec<Value> {
        let mut replies = Vec::new();
        while replies
            .last()
            .is_none_or(|reply: &Value| reply["type"] != "complete")
        {
            let reply = receive(socket).await;
            if reply["id"] == id {
                replies.push(reply);
            }
        }
        replies
    }

    /// The replies to a `query { __typename … }` subscription with operation `id`.
    fn typename_replies(id: &str) -> [Value; 2] {
        [
            json!({ "id": id, "type": "next", "payload": { "data": { "__typename": "Query" } } }),
            json!({ "id": id, "type": "complete" }),
        ]
    }

    /// Sends documents nested beyond the limit, expects the depth error for each, and expects
    /// the connection to keep serving, including a document nested exactly at the limit.
    async fn assert_websocket_rejects_nested_documents(path: &str, transport: Transport) {
        let address = serve(test_app(REQUEST_BODY_LIMIT).await).await;

        for document in [
            nested_selection(MAX_DOCUMENT_DEPTH + 1),
            nested_list(MAX_DOCUMENT_DEPTH + 1),
        ] {
            let mut socket = connect_initialised(address, path, transport).await;

            send(&mut socket, transport, subscribe("1", &document)).await;
            let next = receive(&mut socket).await;
            assert_eq!(next["type"], "next", "{transport:?} {path}: {next}");
            assert_eq!(next["id"], "1", "{transport:?} {path}: {next}");
            assert_eq!(
                next["payload"]["errors"][0]["message"],
                depth_error(),
                "{transport:?} {path}: {next}"
            );

            send(
                &mut socket,
                transport,
                subscribe("2", &nested_list(MAX_DOCUMENT_DEPTH)),
            )
            .await;
            assert_eq!(
                replies(&mut socket, "2").await,
                typename_replies("2"),
                "{transport:?} {path}"
            );
        }
    }

    /// Asserts that the server ended the connection: the next read yields nothing, an error or a
    /// close frame.
    async fn assert_connection_ended(socket: &mut Socket, case: &str) {
        loop {
            match timeout(REPLY_TIMEOUT, socket.next())
                .await
                .unwrap_or_else(|_| panic!("{case}: connection ends in time"))
            {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(other)) => panic!("{case}: unexpected message {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn http_rejects_documents_nested_beyond_the_limit() {
        let app = test_app(REQUEST_BODY_LIMIT).await;

        for path in ["/api/v4/graphql", "/api/v3/graphql"] {
            for document in [
                nested_selection(MAX_DOCUMENT_DEPTH + 1),
                nested_list(MAX_DOCUMENT_DEPTH + 1),
            ] {
                let response = post_graphql(&app, path, &document).await;
                assert_eq!(
                    response["errors"][0]["message"],
                    depth_error(),
                    "{path}: {response}"
                );

                let response = post_graphql(&app, path, &nested_list(MAX_DOCUMENT_DEPTH)).await;
                assert_eq!(
                    response,
                    json!({ "data": { "__typename": "Query" } }),
                    "{path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn websocket_rejects_documents_nested_beyond_the_limit() {
        for path in ["/api/v4/graphql/ws", "/api/v3/graphql/ws"] {
            assert_websocket_rejects_nested_documents(path, Transport::Plain).await;
        }
    }

    #[tokio::test]
    async fn deflate_text_rejects_documents_nested_beyond_the_limit() {
        assert_websocket_rejects_nested_documents("/api/v4/graphql/ws", Transport::DeflateText)
            .await;
    }

    #[tokio::test]
    async fn deflate_binary_rejects_documents_nested_beyond_the_limit() {
        assert_websocket_rejects_nested_documents("/api/v4/graphql/ws", Transport::DeflateBinary)
            .await;
    }

    /// How a size test sends one WebSocket message.
    #[derive(Clone, Copy, Debug)]
    enum Shape {
        Compressed,
        Fragmented,
        SingleFrame,
    }

    impl Shape {
        /// The frames that carry `message`.
        fn frames(self, message: &str) -> Vec<Message> {
            use Shape::*;

            match self {
                SingleFrame => vec![Message::Text(message.into())],
                Fragmented => {
                    let (first, second) = message.split_at(message.len() / 2);
                    vec![
                        Message::Frame(Frame::message(
                            first.as_bytes().to_vec(),
                            OpCode::Data(Data::Text),
                            false,
                        )),
                        Message::Frame(Frame::message(
                            second.as_bytes().to_vec(),
                            OpCode::Data(Data::Continue),
                            true,
                        )),
                    ]
                }
                Compressed => vec![Message::Binary(compress(message.as_bytes()).into())],
            }
        }
    }

    /// A valid `subscribe` for `query { __typename }`, padded to `len` bytes.
    fn padded_subscribe(id: &str, len: usize) -> String {
        let subscribe = subscribe(id, "query { __typename }").to_string();
        let padding = " ".repeat(len - subscribe.len());
        let padded = subscribe.replacen(" }", &format!("{padding} }}"), 1);
        assert_eq!(padded.len(), len);
        padded
    }

    #[tokio::test]
    async fn websocket_messages_at_the_request_body_limit_are_answered() {
        let address = serve(test_app(REQUEST_BODY_LIMIT).await).await;
        let message = padded_subscribe("1", REQUEST_BODY_LIMIT);

        for (shape, transport) in SHAPES {
            let mut socket = connect_initialised(address, "/api/v4/graphql/ws", transport).await;
            for frame in shape.frames(&message) {
                socket.send(frame).await.expect("message can be sent");
            }
            assert_eq!(
                replies(&mut socket, "1").await,
                typename_replies("1"),
                "{shape:?}"
            );
        }
    }

    #[tokio::test]
    async fn websocket_messages_beyond_the_request_body_limit_end_the_connection() {
        let address = serve(test_app(REQUEST_BODY_LIMIT).await).await;
        let path = "/api/v4/graphql/ws";
        // A valid `subscribe` one byte over the limit, which the server would answer if it
        // accepted the message.
        let oversized = padded_subscribe("1", REQUEST_BODY_LIMIT + 1);

        for (shape, transport) in SHAPES {
            let case = format!("{shape:?}");
            let case = case.as_str();
            let mut socket = connect_initialised(address, path, transport).await;
            for message in shape.frames(&oversized) {
                // The server may close the connection before the client finishes sending.
                if socket.send(message).await.is_err() {
                    break;
                }
            }
            assert_connection_ended(&mut socket, case).await;

            // The server keeps serving new connections.
            connect_initialised(address, path, transport).await;
        }
    }

    /// Regression for #1085, an unrecognised path under `/api/v4` must not redirect to a
    /// `/api/v4/v4/...` URL (which would loop indefinitely). Same guard applies to `/api/v3`.
    #[tokio::test]
    async fn unknown_versioned_paths_return_404() {
        for path in ["/api/v4/schema", "/api/v3/schema"] {
            let uri: Uri = path.parse().unwrap();
            let response = redirect_api_to_latest(OriginalUri(uri)).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }

    /// Unversioned `/api/...` paths still get the existing redirect to the latest version.
    #[tokio::test]
    async fn unversioned_api_path_redirects_to_latest() {
        let uri: Uri = "/api/foo".parse().unwrap();
        let response = redirect_api_to_latest(OriginalUri(uri)).await;
        assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            "/api/v4/foo"
        );
    }
}
