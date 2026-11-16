//! The webhook gateway (BP-23): verifies each delivery with its connector, gives it a deduplication
//! ID, and publishes it to the events stream. Nothing else happens on the request path, so the host
//! gets its answer in milliseconds and a slow index never causes a webhook timeout.
//!
//! - `POST /webhooks/<host>`: `202 Accepted` with `{"events": n, "duplicate": bool}`; `401` when the
//!   signature or token does not verify; `400` for a malformed delivery; `404` for an unknown host;
//!   `503` when the bus is unavailable (the host retries).
//! - `GET /healthz`.
//!
//! Bodies are capped at 25 MiB, GitHub's maximum payload.

use crate::bus::Bus;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use cerag_connectors::{Connector, ConnectorError, Delivery, Headers};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Largest accepted delivery.
pub const MAX_BODY: usize = 25 << 20;

/// Gateway counters.
#[derive(Debug, Default)]
pub struct GatewayStats {
    /// Deliveries accepted (new).
    pub accepted: AtomicU64,
    /// Deliveries seen before (same ID within the window).
    pub duplicates: AtomicU64,
    /// Deliveries refused verification.
    pub refused: AtomicU64,
}

/// The gateway's state.
pub struct Gateway {
    connectors: BTreeMap<String, Arc<dyn Connector>>,
    bus: Arc<dyn Bus>,
    /// Counters.
    pub stats: GatewayStats,
}

impl std::fmt::Debug for Gateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("hosts", &self.connectors.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Publishes a verified delivery. Returns whether it was new.
pub fn publish(bus: &dyn Bus, d: &Delivery) -> Result<bool, crate::bus::BusError> {
    let data = serde_json::to_vec(d).map_err(|e| crate::bus::BusError(e.to_string()))?;
    let subject = format!("cerag.events.{}", d.host.replace('.', "_"));
    let p = bus.publish(&subject, &format!("{}:{}", d.host, d.id), &data)?;
    Ok(!p.duplicate)
}

impl Gateway {
    /// A gateway for `connectors`, publishing to `bus` (whose events stream the pipeline created).
    pub fn new(connectors: Vec<Arc<dyn Connector>>, bus: Arc<dyn Bus>) -> Arc<Self> {
        Arc::new(Self {
            connectors: connectors
                .into_iter()
                .map(|c| (c.host().to_string(), c))
                .collect(),
            bus,
            stats: GatewayStats::default(),
        })
    }

    /// Verifies and publishes one delivery: the HTTP status and a JSON body.
    pub fn receive(&self, host: &str, headers: &Headers, body: &[u8]) -> (StatusCode, serde_json::Value) {
        let Some(c) = self.connectors.get(host) else {
            return (
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "unknown host"}),
            );
        };
        let d = match c.verify(headers, body) {
            Ok(d) => d,
            Err(ConnectorError::Unauthorized(e)) => {
                self.stats.refused.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(host, error = %e, "webhook refused");
                return (
                    StatusCode::UNAUTHORIZED,
                    serde_json::json!({"error": "verification failed"}),
                );
            }
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    serde_json::json!({"error": e.to_string()}),
                );
            }
        };
        match publish(self.bus.as_ref(), &d) {
            Ok(new) => {
                if new {
                    self.stats.accepted.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.stats.duplicates.fetch_add(1, Ordering::Relaxed);
                }
                (
                    StatusCode::ACCEPTED,
                    serde_json::json!({"events": d.events.len(), "duplicate": !new}),
                )
            }
            Err(e) => {
                tracing::error!(error = %e, "webhook not published");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    serde_json::json!({"error": "bus unavailable"}),
                )
            }
        }
    }

    /// The HTTP application.
    pub fn router(self: &Arc<Self>) -> axum::Router {
        axum::Router::new()
            .route("/webhooks/{host}", axum::routing::post(webhook))
            .route("/healthz", axum::routing::get(|| async { "ok" }))
            .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
            .with_state(self.clone())
    }

    /// Serves on `listener` until `shutdown` resolves.
    pub async fn serve(
        self: Arc<Self>,
        listener: tokio::net::TcpListener,
        shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await
    }
}

async fn webhook(
    State(gw): State<Arc<Gateway>>,
    Path(host): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let h: Headers = headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_string())))
        .collect();
    // Verification and publishing block (HMAC, the bus): off the async threads.
    let result = tokio::task::spawn_blocking(move || gw.receive(&host, &h, &body)).await;
    match result {
        Ok((status, json)) => (status, axum::Json(json)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
