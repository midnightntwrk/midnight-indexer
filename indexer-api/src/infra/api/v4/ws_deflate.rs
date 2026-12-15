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

//! Opt-in deflate compression for GraphQL subscription WebSockets.
//!
//! Wire format for the `graphql-transport-ws+deflate` subprotocol:
//!
//! - Server to client: graphql-transport-ws JSON messages of at least `MIN_COMPRESS_LEN` (256)
//!   bytes are sent as binary frames containing the zlib-compressed (RFC 1950) UTF-8 JSON, which
//!   browsers decompress with the built-in `DecompressionStream('deflate')`. Smaller messages
//!   remain plain text frames, so clients must handle both frame types.
//! - Client to server: text frames carry plain JSON as usual; binary frames are treated as
//!   zlib-compressed JSON and are inflated subject to the configured request body limit.
//! - Control frames (ping/pong/close) are never compressed.
//!
//! Clients may offer `graphql-transport-ws+deflate` alone or alongside the standard protocols.
//! The deflate variant uses the `graphql-transport-ws` message format. Clients that do not offer
//! the deflate variant never receive compressed frames.
//!
//! The server selects the first protocol it supports among those offered, in the order
//! `graphql-transport-ws+deflate`, `graphql-transport-ws`, `graphql-ws`, whatever the order of the
//! client's offer, and speaks the message format of the protocol it selected.
//!
//! Compression uses a fresh context per message, so there is no per-connection compressor state
//! and no shared-window memory cost per connection.

use async_graphql_axum::GraphQLProtocol;
use axum::{
    extract::{FromRequestParts, ws::Message},
    http::{HeaderValue, Request, StatusCode, header::SEC_WEBSOCKET_PROTOCOL, request::Parts},
};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use futures::{Sink, Stream};
use std::{
    io::{Read, Write},
    pin::Pin,
    task::{Context, Poll},
};

/// The subprotocol identifier for compressed `graphql-transport-ws` messages.
pub const GRAPHQL_TRANSPORT_WS_DEFLATE: &str = "graphql-transport-ws+deflate";

/// The standard subprotocol whose message format the deflate variant uses.
const GRAPHQL_TRANSPORT_WS: &str = "graphql-transport-ws";

/// GraphQL protocol extraction that agrees with the subprotocol [`WebSocketUpgrade`] selects.
///
/// [`WebSocketUpgrade::protocols`] prefers `graphql-transport-ws+deflate`, then
/// `graphql-transport-ws`, then `graphql-ws`, whatever the order of the client's offer.
/// async-graphql instead takes the first protocol the client lists, so on its own it would speak
/// `graphql-ws` to a client that was told `graphql-transport-ws` was selected.
///
/// [`WebSocketUpgrade`]: axum::extract::ws::WebSocketUpgrade
/// [`WebSocketUpgrade::protocols`]: axum::extract::ws::WebSocketUpgrade::protocols
pub(super) struct DeflateGraphQLProtocol(pub GraphQLProtocol);

impl<S: Send + Sync> FromRequestParts<S> for DeflateGraphQLProtocol {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        // Read the offers exactly like axum::extract::ws::WebSocketUpgrade does, so that both
        // agree on what is offered, even next to values that are not valid UTF-8.
        let graphql_transport_ws_offered = parts
            .headers
            .get_all(SEC_WEBSOCKET_PROTOCOL)
            .iter()
            .flat_map(|value| value.as_bytes().split(|&byte| byte == b','))
            .map(<[u8]>::trim_ascii)
            .any(|offer| {
                [GRAPHQL_TRANSPORT_WS_DEFLATE, GRAPHQL_TRANSPORT_WS]
                    .iter()
                    .any(|protocol| offer == protocol.as_bytes())
            });

        if !graphql_transport_ws_offered {
            return GraphQLProtocol::from_request_parts(parts, state)
                .await
                .map(Self);
        }

        // WebSocketUpgrade selects deflate or `graphql-transport-ws`, which share a message
        // format. async-graphql does not know deflate and may prefer `graphql-ws`, so ask it
        // about a stand-in request offering just that format. The original stays intact for
        // WebSocketUpgrade to negotiate the wire format.
        let (mut graphql_parts, ()) = Request::new(()).into_parts();
        graphql_parts.headers.insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(GRAPHQL_TRANSPORT_WS),
        );

        GraphQLProtocol::from_request_parts(&mut graphql_parts, state)
            .await
            .map(Self)
    }
}

/// Outbound messages shorter than this are left uncompressed: at this size the deflate overhead
/// outweighs the gain and the wire format permits mixing text and binary frames.
const MIN_COMPRESS_LEN: usize = 256;

/// Wraps a WebSocket such that outbound text messages are zlib-compressed into binary frames and
/// inbound binary frames are inflated back into text messages.
pub struct DeflateWebSocket<S> {
    inner: S,
    /// Upper bound for inflated client-to-server payloads (decompression bomb guard).
    max_inflated_len: usize,
}

impl<S> DeflateWebSocket<S> {
    pub fn new(inner: S, max_inflated_len: usize) -> Self {
        Self {
            inner,
            max_inflated_len,
        }
    }
}

impl<S> Stream for DeflateWebSocket<S>
where
    S: Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    type Item = Result<Message, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(Message::Binary(data)))) => Poll::Ready(Some(
                inflate_capped(&data, self.max_inflated_len)
                    .map(|text| Message::Text(text.into()))
                    .map_err(axum::Error::new),
            )),

            other => other,
        }
    }
}

impl<S> Sink<Message> for DeflateWebSocket<S>
where
    S: Sink<Message, Error = axum::Error> + Unpin,
{
    type Error = axum::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        let message = match message {
            Message::Text(text) if text.len() >= MIN_COMPRESS_LEN => {
                let compressed = compress(text.as_bytes()).map_err(axum::Error::new)?;
                Message::Binary(compressed.into())
            }

            other => other,
        };

        Pin::new(&mut self.inner).start_send(message)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

#[derive(Debug, thiserror::Error)]
enum InflateError {
    #[error("cannot inflate WebSocket payload")]
    Inflate(#[from] std::io::Error),

    #[error("inflated WebSocket payload exceeds {0} bytes")]
    TooLarge(usize),

    #[error("inflated WebSocket payload is not valid UTF-8")]
    Utf8(#[from] std::string::FromUtf8Error),
}

fn compress(payload: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(
        Vec::with_capacity(payload.len() / 4),
        Compression::default(),
    );
    encoder.write_all(payload)?;
    encoder.finish()
}

fn inflate_capped(payload: &[u8], max_len: usize) -> Result<String, InflateError> {
    let mut inflated = Vec::new();
    ZlibDecoder::new(payload)
        .take((max_len as u64).saturating_add(1))
        .read_to_end(&mut inflated)?;

    if inflated.len() > max_len {
        return Err(InflateError::TooLarge(max_len));
    }

    Ok(String::from_utf8(inflated)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::storage::NoopStorage,
        infra::api::v4::{WebSocketLimits, graphql_ws, schema_builder},
    };
    use axum::{Extension, Router, routing::get};
    use futures::{SinkExt, StreamExt, stream};
    use indexer_common::domain::NoopSubscriber;
    use std::{
        net::{Ipv4Addr, SocketAddr},
        time::Duration,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{
            self,
            Message::{Binary, Text},
            client::IntoClientRequest,
            handshake::client::Response,
            protocol::Role,
        },
    };

    // The default request body limit, which also bounds inflated payloads.
    const MAX_INFLATED_LEN: usize = 1024 * 1024;
    // How long a test waits for the server, so that a silent server fails the test at once.
    const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
    // The sample nonce of RFC 6455; any base64-encoded 16 bytes would do.
    const SEC_WEBSOCKET_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    #[tokio::test]
    async fn accepts_deflate_without_a_plain_protocol_offer() {
        // A proxy may forward only the negotiated deflate protocol.
        let actual = extract(&[HeaderValue::from_static(GRAPHQL_TRANSPORT_WS_DEFLATE)]).await;
        assert_eq!(actual, graphql_transport_ws().await);
    }

    #[tokio::test]
    async fn deflate_uses_the_modern_graphql_protocol_for_combined_offers() {
        for offer in [
            "graphql-transport-ws+deflate, graphql-transport-ws",
            "graphql-transport-ws, graphql-transport-ws+deflate",
            "graphql-ws, graphql-transport-ws+deflate",
        ] {
            let actual = extract(&[HeaderValue::from_static(offer)]).await;
            assert_eq!(actual, graphql_transport_ws().await, "offer: {offer}");
        }
    }

    #[tokio::test]
    async fn accepts_deflate_in_a_repeated_protocol_header() {
        let actual = extract(&[
            HeaderValue::from_static("graphql-ws"),
            HeaderValue::from_static(GRAPHQL_TRANSPORT_WS_DEFLATE),
        ])
        .await;
        assert_eq!(actual, graphql_transport_ws().await);
    }

    /// WebSocketUpgrade prefers `graphql-transport-ws` over `graphql-ws` whatever the order of
    /// the offer, so the message format must not follow the order of the offer either.
    #[tokio::test]
    async fn standard_offers_use_the_modern_graphql_protocol_in_any_order() {
        let offers: [&[HeaderValue]; 3] = [
            &[HeaderValue::from_static("graphql-ws, graphql-transport-ws")],
            &[HeaderValue::from_static("graphql-transport-ws, graphql-ws")],
            &[
                HeaderValue::from_static("graphql-ws"),
                HeaderValue::from_static("graphql-transport-ws"),
            ],
        ];
        for offer in offers {
            let actual = extract(offer).await;
            assert_eq!(actual, graphql_transport_ws().await, "offer: {offer:?}");
        }
    }

    #[tokio::test]
    async fn standard_and_invalid_protocol_offers_keep_their_behavior() {
        for offer in [
            None,
            Some("graphql-transport-ws"),
            Some("graphql-ws"),
            Some("unknown"),
        ] {
            let offers = offer
                .map(HeaderValue::from_static)
                .into_iter()
                .collect::<Vec<_>>();
            let actual = extract(&offers).await;
            assert_eq!(actual, extract_standard(&offers).await, "offer: {offer:?}");
        }
    }

    #[test]
    fn compress_inflate_roundtrip() {
        let payload =
            r#"{"type":"next","id":"1","payload":{"data":{"blocks":{"height":42}}}}"#.repeat(10);
        let compressed = compress(payload.as_bytes()).unwrap();
        assert!(compressed.len() < payload.len());
        assert_eq!(
            inflate_capped(&compressed, MAX_INFLATED_LEN).unwrap(),
            payload
        );
    }

    #[test]
    fn inflate_accepts_payload_at_the_limit() {
        let payload = "x".repeat(MAX_INFLATED_LEN);
        let compressed = compress(payload.as_bytes()).unwrap();
        assert_eq!(
            inflate_capped(&compressed, MAX_INFLATED_LEN).unwrap(),
            payload
        );
        assert_eq!(inflate_capped(&compressed, usize::MAX).unwrap(), payload);
    }

    #[test]
    fn inflate_rejects_oversized_payload() {
        let bomb = compress(&vec![0u8; MAX_INFLATED_LEN + 1]).unwrap();
        assert!(matches!(
            inflate_capped(&bomb, MAX_INFLATED_LEN),
            Err(InflateError::TooLarge(MAX_INFLATED_LEN))
        ));
    }

    #[test]
    fn inflate_rejects_garbage() {
        assert!(matches!(
            inflate_capped(b"not zlib data", MAX_INFLATED_LEN),
            Err(InflateError::Inflate(_))
        ));
    }

    #[test]
    fn inflate_rejects_invalid_utf8() {
        let compressed = compress(&[0xff, 0xfe, 0xfd]).unwrap();
        assert!(matches!(
            inflate_capped(&compressed, MAX_INFLATED_LEN),
            Err(InflateError::Utf8(_))
        ));
    }

    #[tokio::test]
    async fn sink_compresses_large_text_only() {
        let mut messages = Vec::new();
        {
            let sink = futures::sink::unfold((), |(), message: Message| {
                messages.push(message);
                async move { Ok::<_, axum::Error>(()) }
            });
            futures::pin_mut!(sink);

            let large = "x".repeat(MIN_COMPRESS_LEN);
            let small = "y".repeat(MIN_COMPRESS_LEN - 1);
            // DeflateWebSocket requires Unpin, the pinned unfold sink is used via &mut.
            let mut socket = DeflateWebSocket::new(&mut sink, MAX_INFLATED_LEN);
            socket
                .send(Message::Text(large.clone().into()))
                .await
                .unwrap();
            socket
                .send(Message::Text(small.clone().into()))
                .await
                .unwrap();

            let [first, second] = &messages[..] else {
                panic!("expected two messages");
            };
            match first {
                Message::Binary(data) => {
                    assert_eq!(inflate_capped(data, MAX_INFLATED_LEN).unwrap(), large)
                }
                other => panic!("expected binary frame, got {other:?}"),
            }
            assert!(matches!(second, Message::Text(text) if text.as_str() == small));
        }
    }

    #[tokio::test]
    async fn stream_inflates_binary_and_passes_text_through() {
        let compressed = compress(b"inflated payload").unwrap();
        let inner = stream::iter([
            Ok::<_, axum::Error>(Message::Binary(compressed.into())),
            Ok(Message::Text("plain".into())),
        ]);
        futures::pin_mut!(inner);

        let mut socket = DeflateWebSocket::new(&mut inner, MAX_INFLATED_LEN);

        let first = socket.next().await.unwrap().unwrap();
        assert!(matches!(first, Message::Text(text) if text.as_str() == "inflated payload"));

        let second = socket.next().await.unwrap().unwrap();
        assert!(matches!(second, Message::Text(text) if text.as_str() == "plain"));
    }

    /// A proxy may forward only the subprotocol the server selected, so a handshake offering
    /// nothing but the deflate variant must be upgraded and must speak compressed
    /// `graphql-transport-ws`.
    #[tokio::test]
    async fn deflate_only_offer_is_upgraded_and_compressed() {
        let address = serve_graphql_ws_route().await;
        let (mut socket, response) = connect(address, Some(GRAPHQL_TRANSPORT_WS_DEFLATE))
            .await
            .expect("deflate-only offer is upgraded");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(
            response.headers().get(SEC_WEBSOCKET_PROTOCOL),
            Some(&HeaderValue::from_static(GRAPHQL_TRANSPORT_WS_DEFLATE))
        );

        // Client-to-server: a compressed binary frame is inflated and understood as
        // `graphql-transport-ws`; the short acknowledgement stays an uncompressed text frame.
        let mut encoder = ZlibEncoder::new(vec![], Compression::default());
        encoder
            .write_all(br#"{"type":"connection_init"}"#)
            .expect("payload can be compressed");
        let connection_init = encoder.finish().expect("payload can be compressed");
        socket
            .send(Binary(connection_init.into()))
            .await
            .expect("connection_init can be sent");
        let ack = next_message(&mut socket).await;
        assert_eq!(ack, Text(r#"{"type":"connection_ack"}"#.into()));

        // Server-to-client: a response above the compression threshold arrives as a compressed
        // binary frame.
        let subscribe = serde_json::json!({
            "id": "1",
            "type": "subscribe",
            "payload": { "query": "{ __schema { types { name } } }" },
        });
        socket
            .send(Text(subscribe.to_string().into()))
            .await
            .expect("subscribe can be sent");
        let next = next_message(&mut socket).await;
        let Binary(compressed) = next else {
            panic!("expected a compressed binary frame, got {next:?}");
        };
        let mut inflated = String::new();
        ZlibDecoder::new(compressed.as_ref())
            .read_to_string(&mut inflated)
            .expect("frame is zlib-compressed UTF-8");
        let next =
            serde_json::from_str::<serde_json::Value>(&inflated).expect("inflated frame is JSON");
        assert_eq!(next["type"], "next");
        assert_eq!(next["id"], "1");
        assert!(next["payload"]["data"]["__schema"]["types"].is_array());
    }

    #[tokio::test]
    async fn accepts_deflate_next_to_an_unknown_protocol() {
        for offer in [
            "unknown, graphql-transport-ws+deflate",
            "graphql-transport-ws+deflate, unknown",
        ] {
            let actual = extract(&[HeaderValue::from_static(offer)]).await;
            assert_eq!(actual, graphql_transport_ws().await, "offer: {offer}");
        }
    }

    #[tokio::test]
    async fn near_misses_of_the_deflate_protocol_are_not_rewritten() {
        for offer in [
            "graphql-transport-ws+deflate2",
            "graphql-transport-ws+",
            "GRAPHQL-TRANSPORT-WS+DEFLATE",
            "graphql-ws, graphql-transport-ws+deflate2",
        ] {
            let offers = [HeaderValue::from_static(offer)];
            let actual = extract(&offers).await;
            assert_eq!(actual, extract_standard(&offers).await, "offer: {offer}");
        }
    }

    /// WebSocketUpgrade selects deflate even when it is offered next to opaque bytes, so the
    /// message format must follow.
    #[tokio::test]
    async fn accepts_deflate_next_to_a_non_utf8_protocol() {
        let opaque = HeaderValue::from_bytes(b"graphql-transport-ws+deflate, \xff")
            .expect("opaque bytes are a valid header value");
        let offers: [&[HeaderValue]; 2] = [
            std::slice::from_ref(&opaque),
            &[HeaderValue::from_static("graphql-ws"), opaque.clone()],
        ];
        for offer in offers {
            let actual = extract(offer).await;
            assert_eq!(actual, graphql_transport_ws().await, "offer: {offer:?}");
        }
    }

    /// Whatever else is offered, deflate is selected and speaks `graphql-transport-ws`.
    #[tokio::test]
    async fn deflate_offers_select_deflate_and_the_modern_protocol() {
        let address = serve_graphql_ws_route().await;

        for offer in [
            "graphql-transport-ws+deflate",
            "graphql-transport-ws+deflate, graphql-transport-ws",
            "graphql-transport-ws, graphql-transport-ws+deflate",
            "graphql-ws, graphql-transport-ws+deflate",
            "unknown, graphql-transport-ws+deflate",
        ] {
            let (mut socket, response) = connect(address, Some(offer))
                .await
                .unwrap_or_else(|error| panic!("offer {offer} is upgraded: {error}"));
            assert_eq!(
                response.headers().get(SEC_WEBSOCKET_PROTOCOL),
                Some(&HeaderValue::from_static(GRAPHQL_TRANSPORT_WS_DEFLATE)),
                "offer: {offer}"
            );
            assert_speaks_graphql_transport_ws(&mut socket).await;
        }
    }

    /// The same for offers the client used by the other tests cannot send: deflate in a header
    /// of its own, and next to bytes that are not valid UTF-8.
    #[tokio::test]
    async fn deflate_in_separate_or_opaque_protocol_headers_is_selected() {
        let address = serve_graphql_ws_route().await;

        let offers: [&[&[u8]]; 3] = [
            &[b"graphql-ws", b"graphql-transport-ws+deflate"],
            &[b"graphql-transport-ws+deflate, \xff"],
            &[b"graphql-ws", b"graphql-transport-ws+deflate, \xff"],
        ];
        for offer in offers {
            let mut socket = connect_raw_selecting_deflate(address, offer).await;
            assert_speaks_graphql_transport_ws(&mut socket).await;
        }
    }

    #[tokio::test]
    async fn standard_offers_keep_their_protocol() {
        let address = serve_graphql_ws_route().await;

        for offer in ["graphql-transport-ws", "graphql-ws"] {
            let (_, response) = connect(address, Some(offer))
                .await
                .unwrap_or_else(|error| panic!("offer {offer} is upgraded: {error}"));
            assert_eq!(
                response.headers().get(SEC_WEBSOCKET_PROTOCOL),
                Some(&HeaderValue::from_static(offer))
            );
        }
    }

    /// A client offering both standard protocols is told `graphql-transport-ws` is selected,
    /// even when it lists the legacy `graphql-ws` first, so that is what must be spoken.
    #[tokio::test]
    async fn combined_standard_offers_select_and_speak_the_modern_protocol() {
        let address = serve_graphql_ws_route().await;

        for offer in [
            "graphql-ws, graphql-transport-ws",
            "graphql-transport-ws, graphql-ws",
        ] {
            let (mut socket, response) = connect(address, Some(offer))
                .await
                .unwrap_or_else(|error| panic!("offer {offer} is upgraded: {error}"));
            assert_eq!(
                response.headers().get(SEC_WEBSOCKET_PROTOCOL),
                Some(&HeaderValue::from_static("graphql-transport-ws")),
                "offer: {offer}"
            );
            assert_speaks_graphql_transport_ws(&mut socket).await;
        }
    }

    /// Near misses of the deflate identifier are not deflate, and an offer without any known
    /// protocol is still a bad request.
    #[tokio::test]
    async fn offers_without_a_known_protocol_are_rejected() {
        let address = serve_graphql_ws_route().await;

        for offer in [
            None,
            Some("unknown"),
            Some("graphql-transport-ws+deflate2"),
            Some("graphql-transport-ws+"),
            Some("GRAPHQL-TRANSPORT-WS+DEFLATE"),
        ] {
            let error = connect(address, offer)
                .await
                .expect_err("offer without a known protocol is rejected");
            let tungstenite::Error::Http(response) = error else {
                panic!("offer {offer:?}: expected an HTTP error, got {error}");
            };
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "offer: {offer:?}"
            );
        }
    }

    /// Serves the GraphQL WebSocket route and returns its address.
    async fn serve_graphql_ws_route() -> SocketAddr {
        let schema = schema_builder::<NoopStorage, NoopStorage, NoopSubscriber>().finish();
        let app = Router::new()
            .route(
                "/graphql/ws",
                get(graphql_ws::<NoopStorage, NoopStorage, NoopSubscriber>),
            )
            .layer(Extension(schema))
            .layer(Extension(WebSocketLimits {
                max_message_size: MAX_INFLATED_LEN,
            }));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("listener can be bound");
        let address = listener.local_addr().expect("listener has a local address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }

    /// Opens a WebSocket, offering the given `Sec-WebSocket-Protocol` if any.
    async fn connect(
        address: SocketAddr,
        offer: Option<&'static str>,
    ) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), tungstenite::Error> {
        let mut request = format!("ws://{address}/graphql/ws")
            .into_client_request()
            .expect("request is valid");
        if let Some(offer) = offer {
            request
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(offer));
        }
        timeout(REPLY_TIMEOUT, connect_async(request))
            .await
            .expect("server answers the handshake in time")
    }

    /// The next message from the server.
    async fn next_message<S>(socket: &mut WebSocketStream<S>) -> tungstenite::Message
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        timeout(REPLY_TIMEOUT, socket.next())
            .await
            .expect("server replies in time")
            .expect("connection is open")
            .expect("reply is a valid message")
    }

    /// A request offering one `Sec-WebSocket-Protocol` header per given value.
    fn parts(offers: &[HeaderValue]) -> Parts {
        let (mut parts, ()) = Request::new(()).into_parts();
        parts.headers.extend(
            offers
                .iter()
                .cloned()
                .map(|offer| (SEC_WEBSOCKET_PROTOCOL, offer)),
        );
        parts
    }

    /// The protocol extracted for the given offers, checking that the request is left intact
    /// for WebSocketUpgrade.
    async fn extract(offers: &[HeaderValue]) -> Result<GraphQLProtocol, StatusCode> {
        let mut parts = parts(offers);
        let original = parts.headers.clone();
        let protocol = DeflateGraphQLProtocol::from_request_parts(&mut parts, &())
            .await
            .map(|protocol| protocol.0);
        assert_eq!(parts.headers, original);
        protocol
    }

    /// The protocol async-graphql itself extracts for the given offers.
    async fn extract_standard(offers: &[HeaderValue]) -> Result<GraphQLProtocol, StatusCode> {
        GraphQLProtocol::from_request_parts(&mut parts(offers), &()).await
    }

    /// The protocol whose message format deflate uses.
    async fn graphql_transport_ws() -> Result<GraphQLProtocol, StatusCode> {
        let protocol = extract_standard(&[HeaderValue::from_static("graphql-transport-ws")]).await;
        assert!(protocol.is_ok());
        protocol
    }

    /// Upgrades by hand, sending one `Sec-WebSocket-Protocol` header per given value, and checks
    /// that deflate is selected.
    async fn connect_raw_selecting_deflate(
        address: SocketAddr,
        offers: &[&[u8]],
    ) -> WebSocketStream<BufReader<TcpStream>> {
        let head = format!(
            "GET /graphql/ws HTTP/1.1\r\n\
             Host: {address}\r\n\
             Connection: Upgrade\r\n\
             Upgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {SEC_WEBSOCKET_KEY}\r\n"
        );
        let request = std::iter::once(head.as_bytes())
            .chain(
                offers
                    .iter()
                    .flat_map(|offer| [b"Sec-WebSocket-Protocol: ".as_slice(), offer, b"\r\n"]),
            )
            .chain(std::iter::once(b"\r\n".as_slice()))
            .collect::<Vec<_>>()
            .concat();

        let mut stream = TcpStream::connect(address)
            .await
            .expect("server accepts connections");
        stream
            .write_all(&request)
            .await
            .expect("request can be sent");

        let mut reader = BufReader::new(stream);
        let mut head = vec![];
        timeout(REPLY_TIMEOUT, async {
            while !head.ends_with(b"\r\n\r\n") {
                let read = reader
                    .read_until(b'\n', &mut head)
                    .await
                    .expect("response head can be read");
                assert_ne!(read, 0, "connection closed before the response head ended");
            }
        })
        .await
        .expect("server answers the handshake in time");
        let head = String::from_utf8(head)
            .expect("response head is UTF-8")
            .to_ascii_lowercase();
        assert!(head.starts_with("http/1.1 101"), "{head}");
        assert!(
            head.contains(&format!(
                "sec-websocket-protocol: {GRAPHQL_TRANSPORT_WS_DEFLATE}\r\n"
            )),
            "{head}"
        );

        WebSocketStream::from_raw_socket(reader, Role::Client, None).await
    }

    /// Runs a query the `graphql-transport-ws` way. The legacy `graphql-ws` format starts
    /// operations with `start` and answers with `data`, so it never produces the `next` asserted
    /// here.
    async fn assert_speaks_graphql_transport_ws<S>(socket: &mut WebSocketStream<S>)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        socket
            .send(Text(r#"{"type":"connection_init"}"#.into()))
            .await
            .expect("connection_init can be sent");
        let ack = next_message(socket).await;
        assert_eq!(ack, Text(r#"{"type":"connection_ack"}"#.into()));

        let subscribe = serde_json::json!({
            "id": "1",
            "type": "subscribe",
            "payload": { "query": "{ __typename }" },
        });
        socket
            .send(Text(subscribe.to_string().into()))
            .await
            .expect("subscribe can be sent");
        let next = next_message(socket).await;
        let next = next.into_text().expect("short reply is a text frame");
        let next = serde_json::from_str::<serde_json::Value>(&next).expect("reply is JSON");
        assert_eq!(next["type"], "next", "{next}");
    }
}
