//! Subscriber setup.
//!
//! [`init`] installs one global subscriber with:
//!
//! - an OpenTelemetry layer, always, so every span has a trace ID that tool results can report;
//! - an OTLP/HTTP exporter when an endpoint is configured and the `otlp` feature is built;
//! - a log layer on standard error (text or JSON) when logging is on.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use std::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// How logs are written to standard error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// No log output (spans are still created).
    Off,
    /// Human-readable lines.
    Text,
    /// One JSON object per line.
    Json,
}

/// Telemetry settings.
#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    /// `service.name` on every span.
    pub service_name: String,
    /// Log output.
    pub log_format: LogFormat,
    /// `tracing` filter directive, for example `info` or `cerag_lexical=debug`.
    pub log_filter: String,
    /// OTLP/HTTP endpoint, for example `http://localhost:4318/v1/traces`.
    pub otlp_endpoint: Option<String>,
}

impl TelemetryConfig {
    /// Reads `CERAG_LOG` (`off`, `text`, `json`; default `off`), `CERAG_LOG_FILTER` (default `info`)
    /// and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT`.
    pub fn from_env(service_name: &str) -> Self {
        let log_format = match std::env::var("CERAG_LOG").as_deref() {
            Ok("text") => LogFormat::Text,
            Ok("json") => LogFormat::Json,
            _ => LogFormat::Off,
        };
        let otlp_endpoint = std::env::var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            .or_else(|_| {
                std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
                    .map(|e| format!("{}/v1/traces", e.trim_end_matches('/')))
            })
            .ok();
        Self {
            service_name: service_name.to_string(),
            log_format,
            log_filter: std::env::var("CERAG_LOG_FILTER").unwrap_or_else(|_| "info".into()),
            otlp_endpoint,
        }
    }
}

/// Telemetry could not be set up.
#[derive(Debug)]
pub struct TelemetryError(pub String);

impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "telemetry: {}", self.0)
    }
}

impl std::error::Error for TelemetryError {}

/// Flushes and shuts down exporters when dropped. Keep it alive for the life of the process.
#[must_use = "telemetry stops when the guard is dropped"]
pub struct TelemetryGuard {
    provider: SdkTracerProvider,
}

impl TelemetryGuard {
    /// The tracer provider, for tests and advanced use.
    pub fn provider(&self) -> &SdkTracerProvider {
        &self.provider
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        let _ = self.provider.force_flush();
        let _ = self.provider.shutdown();
    }
}

/// Builds the tracer provider for a configuration.
pub fn provider(cfg: &TelemetryConfig) -> Result<SdkTracerProvider, TelemetryError> {
    let resource = Resource::builder()
        .with_service_name(cfg.service_name.clone())
        .build();
    let mut builder = SdkTracerProvider::builder().with_resource(resource);
    if let Some(endpoint) = &cfg.otlp_endpoint {
        #[cfg(feature = "otlp")]
        {
            use opentelemetry_otlp::WithExportConfig;
            // Already installed (by this or another component) is fine.
            let _ = rustls::crypto::ring::default_provider().install_default();
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_endpoint(endpoint.clone())
                .build()
                .map_err(|e| TelemetryError(format!("OTLP exporter: {e}")))?;
            builder = builder.with_batch_exporter(exporter);
        }
        #[cfg(not(feature = "otlp"))]
        return Err(TelemetryError(format!(
            "an OTLP endpoint ({endpoint}) is configured but this build has no `otlp` feature"
        )));
    }
    // Spans also go to the run bundle when the flight recorder writes one (BP-57).
    builder = builder.with_simple_exporter(crate::span_file::BundleSpanExporter);
    Ok(builder.build())
}

/// Installs the global subscriber. Call once at process start.
pub fn init(cfg: &TelemetryConfig) -> Result<TelemetryGuard, TelemetryError> {
    let provider = provider(cfg)?;
    let otel = tracing_opentelemetry::layer().with_tracer(provider.tracer("cerag"));
    let filter = EnvFilter::try_new(&cfg.log_filter).map_err(|e| TelemetryError(e.to_string()))?;
    let logs = match cfg.log_format {
        LogFormat::Off => None,
        LogFormat::Text => Some(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .boxed(),
        ),
        LogFormat::Json => Some(
            tracing_subscriber::fmt::layer()
                .json()
                .with_current_span(true)
                .with_writer(std::io::stderr)
                .boxed(),
        ),
    };
    tracing_subscriber::registry()
        .with(filter)
        .with(otel)
        .with(logs)
        .try_init()
        .map_err(|e| TelemetryError(e.to_string()))?;
    // The scrape endpoint (BP-27), when asked for.
    if let Some(addr) = std::env::var("CERAG_METRICS_LISTEN")
        .ok()
        .filter(|a| !a.is_empty())
    {
        let bound =
            crate::metrics::serve(&addr).map_err(|e| TelemetryError(format!("metrics on {addr}: {e}")))?;
        tracing::info!(addr = %bound, "serving metrics");
    }
    Ok(TelemetryGuard { provider })
}

#[cfg(all(test, feature = "otlp"))]
mod otlp_tests {
    /// With the server's TLS linked, reqwest has rustls but no crypto provider; building the exporter
    /// must not panic.
    #[test]
    fn the_otlp_exporter_builds() {
        let mut cfg = super::TelemetryConfig::from_env("test");
        cfg.otlp_endpoint = Some("http://127.0.0.1:4318/v1/traces".into());
        assert!(super::provider(&cfg).is_ok());
    }
}
