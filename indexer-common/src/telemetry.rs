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

//! # Telemetry: logging, tracing and metrics.
//!
//! ## Logging
//!
//! - Use the `log` crate with the `kv` feature for structured logging enabled.
//! - Fields are separated by comma and separated from the message by a single trailing semicolon:
//!   `info!(foo:?, bar:%, baz, qux:? = qoox; "message")`
//! - Use `:?` to use `Debug` and `:%` to use `Display` to "render" field values.
//! - For errors, include the error chain: `error!(error:% = error.as_chain(); "message")`.
//!
//! ## Tracing
//! - Use the `#[trace]` attribute to instrument functions/methods.
//! - To create a root span, use `Span::root("name", SpanContext::random())`.
//!
//! ## Metrics
//! - Metrics are exposed via Prometheus at the configured endpoint.
//! - On Linux the allocator's own statistics are published as well, see [allocator_metrics].

#[cfg(target_os = "linux")]
pub mod allocator_metrics;
pub mod component;

use fastrace::{
    collector::{ConsoleReporter, Reporter},
    prelude::SpanRecord,
};
use fastrace_opentelemetry::OpenTelemetryReporter;
use fastrace_tracing::FastraceCompatLayer;
use logforth::{
    Diagnostic, Filter,
    append::{FastraceEvent, Stdout},
    diagnostic::FastraceDiagnostic,
    filter::{FilterResult, RustLogFilter, rustlog::RustLogFilterBuilder},
    layout::{JsonLayout, TextLayout},
    record::{FilterCriteria, Level},
};
use metrics_exporter_prometheus::PrometheusBuilder;
use opentelemetry::InstrumentationScope;
use opentelemetry_otlp::{SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use serde::Deserialize;
use std::{
    borrow::Cow,
    io::{self, IsTerminal},
    net::IpAddr,
};
use tracing_subscriber::layer::SubscriberExt;

/// Telemetry (tracing, metrics) configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(rename = "tracing")]
    pub tracing_config: TracingConfig,

    #[serde(rename = "metrics")]
    pub metrics_config: MetricsConfig,
}

/// Tracing configuration.
///
/// All fields have sensible deserialization defaults.
#[derive(Debug, Clone, Deserialize)]
pub struct TracingConfig {
    pub enabled: bool,

    pub service_name: String,

    pub otlp_exporter_endpoint: String,

    /// Should only be used for testing. Defaults to false.
    #[serde(default)]
    pub console_reporter_enabled: bool,

    /// Defaults to the package name.
    #[serde(default = "package_name")]
    pub instrumentation_scope_name: String,

    /// Defaults to the package version.
    #[serde(default = "package_version")]
    pub instrumentation_scope_version: String,
}

/// Metrics configuration.
///
/// All fields have sensible deserialization defaults.
#[derive(Debug, Clone, Deserialize)]
pub struct MetricsConfig {
    pub enabled: bool,
    pub address: IpAddr,
    pub port: u16,
}

/// Initialize logging with [Logforth](https://github.com/fast/logforth).
///
/// Log levels are filtered based on the `RUST_LOG` environment variable and log records are
/// written to stdout in the format set by the `LOG_FORMAT` environment variable: `json`, the
/// default, or `text`.
/// Regardless of `RUST_LOG`, the `tungstenite` and `tokio_tungstenite` targets
/// never log below INFO, because their DEBUG and TRACE records contain WebSocket payloads, which
/// carry session IDs and viewing keys.
///
/// Records logged for a component carry its name as `component` and, from another crate's code, a
/// target prefixed by the component's crate, see [component].
///
/// If logging happens in the context of a span, log records are added to the current span as events
/// and the trace ID of the current span is added to the log records, thus correlating logs and
/// traces.
///
/// # Panics
///
/// If logging has already been initialized or `LOG_FORMAT` is set to neither `json` nor `text`.
pub fn init_logging() {
    let format = LogFormat::from_spec(std::env::var("LOG_FORMAT").ok().as_deref())
        .unwrap_or_else(|error| panic!("{error}"));
    let stdout = Stdout::default();
    use LogFormat::*;
    let stdout = match format {
        Json => stdout.with_layout(JsonLayout::default()),
        Text if io::stdout().is_terminal() => stdout.with_layout(TextLayout::default()),
        Text => stdout.with_layout(TextLayout::default().no_color()),
    };

    logforth::starter_log::builder()
        .dispatch(|dispatch| {
            dispatch
                .filter(log_filter(std::env::var("RUST_LOG").ok().as_deref()))
                .diagnostic(FastraceDiagnostic::default())
                .append(component::ComponentAppend(stdout))
                .append(FastraceEvent::default())
        })
        .apply();
}

/// How log records are written to stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogFormat {
    /// One JSON object per line, for log collection; the default.
    Json,
    /// One line of text per record, with colored levels on a terminal, for reading.
    Text,
}

impl LogFormat {
    /// The format named by the given `LOG_FORMAT` specification: `json` or `text`, `json` if
    /// unset or empty.
    fn from_spec(spec: Option<&str>) -> Result<Self, String> {
        match spec.unwrap_or_default() {
            "" | "json" => Ok(Self::Json),
            "text" => Ok(Self::Text),
            other => Err(format!("LOG_FORMAT must be json or text, not {other:?}")),
        }
    }
}

/// Log targets whose DEBUG and TRACE records contain WebSocket payloads.
const PAYLOAD_LOG_TARGETS: [&str; 2] = ["tungstenite", "tokio_tungstenite"];

/// Build the log filter from the given `RUST_LOG` specification, capping the
/// [PAYLOAD_LOG_TARGETS] at INFO.
fn log_filter(spec: Option<&str>) -> LogFilter {
    LogFilter(RustLogFilterBuilder::from_spec(spec.unwrap_or_default()).build())
}

/// A `RUST_LOG` filter which cannot enable the [PAYLOAD_LOG_TARGETS] below INFO.
///
/// This is a separate check rather than an extra directive, because in a `RUST_LOG` filter the
/// longest matching target wins, so e.g. `tungstenite::protocol=trace` would override a forced
/// `tungstenite=info`.
#[derive(Debug)]
struct LogFilter(RustLogFilter);

impl Filter for LogFilter {
    fn enabled(&self, criteria: &FilterCriteria, diags: &[Box<dyn Diagnostic>]) -> FilterResult {
        let payload_target = PAYLOAD_LOG_TARGETS.iter().any(|target| {
            criteria
                .target()
                .strip_prefix(target)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
        });

        if payload_target && criteria.level() < Level::Info {
            FilterResult::Reject
        } else {
            self.0.enabled(criteria, diags)
        }
    }
}

/// Initialize tracing with [fastrace](https://github.com/fast/fastrace).
///
/// Builds an OTLP exporter using gRPC from the given configuration.
///
/// # Panics
///
/// Panics if the OTLP exporter cannot be built.
pub fn init_tracing(config: TracingConfig) {
    if config.enabled {
        let TracingConfig {
            console_reporter_enabled,
            otlp_exporter_endpoint,
            service_name,
            instrumentation_scope_name,
            instrumentation_scope_version,
            ..
        } = config;

        let exporter = SpanExporter::builder()
            .with_tonic()
            .with_endpoint(otlp_exporter_endpoint)
            .build()
            .expect("OTLP exporter can be built");

        let resource = Resource::builder().with_service_name(service_name).build();

        let instrumentation_scope = InstrumentationScope::builder(instrumentation_scope_name)
            .with_version(instrumentation_scope_version)
            .build();

        let open_telemetry =
            OpenTelemetryReporter::new(exporter, Cow::Owned(resource), instrumentation_scope);
        let console_reporter = console_reporter_enabled.then_some(ConsoleReporter);
        let reporter = TracingReporter {
            open_telemetry,
            console_reporter,
        };

        fastrace::set_reporter(reporter, fastrace::collector::Config::default());

        let subscriber = tracing_subscriber::Registry::default().with(FastraceCompatLayer::new());
        tracing::subscriber::set_global_default(subscriber).expect("tracing subscriber can be set");
    }
}

/// Initialize metrics.
///
/// Installs a Prometheus exporter and, on Linux, starts publishing the allocator's statistics.
/// Must be called within a Tokio runtime.
///
/// # Panics
///
/// Panics if the Prometheus exporter cannot be installed.
pub fn init_metrics(config: MetricsConfig) {
    let MetricsConfig {
        enabled,
        address,
        port,
    } = config;

    if enabled {
        PrometheusBuilder::new()
            .with_http_listener((address, port))
            .install()
            .expect("Prometheus exporter can be installed");

        #[cfg(target_os = "linux")]
        match allocator_metrics::AllocatorMetrics::new() {
            Ok(metrics) => {
                tokio::spawn(metrics.run(allocator_metrics::DEFAULT_INTERVAL));
            }
            Err(error) => {
                log::error!(error:%; "cannot read allocator statistics, not publishing them")
            }
        }
    }
}

struct TracingReporter {
    open_telemetry: OpenTelemetryReporter,
    console_reporter: Option<ConsoleReporter>,
}

impl Reporter for TracingReporter {
    fn report(&mut self, spans: Vec<SpanRecord>) {
        if let Some(ref mut console_reporter) = self.console_reporter {
            console_reporter.report(spans.clone());
        }

        self.open_telemetry.report(spans);
    }
}

fn package_name() -> String {
    env!("CARGO_PKG_NAME").to_owned()
}

fn package_version() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use crate::telemetry::{LogFormat, log_filter};
    use logforth::{
        Filter,
        filter::FilterResult,
        record::{FilterCriteria, Level},
    };

    fn enabled(spec: Option<&str>, level: Level, target: &str) -> bool {
        let criteria = FilterCriteria::builder()
            .level(level)
            .target(target)
            .build();
        !matches!(
            log_filter(spec).enabled(&criteria, &[]),
            FilterResult::Reject
        )
    }

    #[test]
    fn test_log_filter_websocket_payloads_never_logged() {
        let specs = [
            Some("trace"),
            Some("info,tungstenite=trace,tokio_tungstenite=trace"),
            Some("info,tungstenite::protocol=trace,tokio_tungstenite::compat=debug"),
        ];

        for spec in specs {
            for target in [
                "tungstenite::protocol",
                "tokio_tungstenite",
                "tokio_tungstenite::compat",
            ] {
                assert!(
                    !enabled(spec, Level::Debug, target),
                    "{spec:?} enables DEBUG for {target}"
                );
                assert!(
                    !enabled(spec, Level::Trace, target),
                    "{spec:?} enables TRACE for {target}"
                );
            }
        }
    }

    #[test]
    fn test_log_filter_other_targets_unchanged() {
        assert!(enabled(None, Level::Error, "chain_indexer"));
        assert!(!enabled(None, Level::Warn, "chain_indexer"));
        assert!(!enabled(None, Level::Info, "tungstenite::protocol"));

        assert!(enabled(Some("debug"), Level::Debug, "indexer_api"));
        assert!(!enabled(Some("debug"), Level::Trace, "indexer_api"));

        assert!(enabled(
            Some("info,indexer_api=trace"),
            Level::Trace,
            "indexer_api::infra"
        ));
        assert!(!enabled(
            Some("indexer_api=trace"),
            Level::Error,
            "chain_indexer"
        ));

        assert!(!enabled(Some("warn"), Level::Info, "tungstenite::protocol"));
        assert!(enabled(Some("warn"), Level::Warn, "tungstenite::protocol"));
        assert!(enabled(Some("trace"), Level::Info, "tungstenite::protocol"));

        // Only the payload targets themselves and their submodules are capped, not other crates
        // whose names merely start the same.
        assert!(enabled(Some("debug"), Level::Debug, "tungstenite_ext"));
        assert!(enabled(
            Some("debug"),
            Level::Debug,
            "tokio_tungstenite_ext::compat"
        ));
    }

    #[test]
    fn test_log_format_from_spec() {
        assert_eq!(LogFormat::from_spec(None), Ok(LogFormat::Json));
        assert_eq!(LogFormat::from_spec(Some("")), Ok(LogFormat::Json));
        assert_eq!(LogFormat::from_spec(Some("json")), Ok(LogFormat::Json));
        assert_eq!(LogFormat::from_spec(Some("text")), Ok(LogFormat::Text));
        assert!(LogFormat::from_spec(Some("console")).is_err());
    }

    // `init_metrics` installs the global recorder, which can be done once per process, so this is
    // the only test calling it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn test_init_metrics_publishes_allocator_stats() {
        use crate::telemetry::{MetricsConfig, allocator_metrics::STATS, init_metrics};
        use std::{
            net::{Ipv4Addr, TcpListener},
            time::Duration,
        };
        use tokio::time::{sleep, timeout};

        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("free port can be found")
            .port();

        init_metrics(MetricsConfig {
            enabled: true,
            address: Ipv4Addr::LOCALHOST.into(),
            port,
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("HTTP client can be built");
        let url = format!("http://{}:{port}/metrics", Ipv4Addr::LOCALHOST);
        // Complete once the scrape has every series and the refresh task has set `allocated`.
        let complete = |body: &str| {
            let series = |stat: &str| format!("indexer_memory_allocator_bytes{{stat=\"{stat}\"}} ");
            STATS.iter().all(|stat| body.contains(&series(stat)))
                && !body.contains(&format!("{}0\n", series("allocated")))
        };
        let scrape = async {
            loop {
                if let Ok(response) = client.get(&url).send().await
                    && let Ok(body) = response.text().await
                    && complete(&body)
                {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };

        timeout(Duration::from_secs(10), scrape)
            .await
            .expect("allocator stats are served by the Prometheus endpoint");
    }
}
