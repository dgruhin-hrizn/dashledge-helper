//! The HTTP API. Every endpoint is a `GET` that reads the latest sample; nothing here writes to
//! the machine. Before TLS, `gate` checks the caller's address and the number of open
//! connections. Order of checks for each request: the peer's address again, then the token,
//! then the rate limit, then the handler.
use crate::net::{self, Cidr};
use crate::sampler::{self, Shared};
use crate::tokens::Store;
use axum::Router;
use axum::extract::{ConnectInfo, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The largest reply the helper sends.
pub const MAX_REPLY: usize = 256 * 1024;
/// Requests handled at once; more wait their turn.
pub const MAX_IN_FLIGHT: usize = 16;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// A TLS handshake that takes longer is dropped.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct AppState {
    pub snapshot: Shared,
    pub tokens: Arc<Store>,
    pub limiter: Limiter,
    pub started: Instant,
    pub config_problem: Option<&'static str>,
    pub allow: Vec<Cidr>,
}

/// A token bucket per token (or per address, for requests without a valid token).
pub struct Limiter {
    rate: f64,
    burst: f64,
    buckets: Mutex<HashMap<String, (f64, Instant)>>,
}

const MAX_BUCKETS: usize = 4096;

impl Limiter {
    pub fn new(rate: f64, burst: f64) -> Limiter {
        Limiter {
            rate,
            burst,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn take(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap();
        if buckets.len() >= MAX_BUCKETS && !buckets.contains_key(key) {
            // Forget buckets that have refilled; failing that, start over rather than grow.
            let (rate, burst) = (self.rate, self.burst);
            buckets.retain(|_, (level, at)| {
                *level + now.duration_since(*at).as_secs_f64() * rate < burst
            });
            if buckets.len() >= MAX_BUCKETS {
                buckets.clear();
            }
        }
        let (level, at) = buckets.entry(key.to_string()).or_insert((self.burst, now));
        *level = (*level + now.duration_since(*at).as_secs_f64() * self.rate).min(self.burst);
        *at = now;
        if *level >= 1.0 {
            *level -= 1.0;
            true
        } else {
            false
        }
    }
}

pub fn error(status: StatusCode, code: &str, message: &str) -> Response {
    let mut response = (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn limited() -> Response {
    let mut response = error(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "Too many requests. Try again in a second.",
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn reply(value: &Value) -> Response {
    let Ok(body) = serde_json::to_vec(value) else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "The helper couldn't build its reply.",
        );
    };
    if body.len() > MAX_REPLY {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "The reply would be too large.",
        );
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn bearer(request: &Request) -> Option<&str> {
    let value = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
}

async fn guard(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let ip = net::normalize(peer.ip());
    if !net::allowed(ip, &state.allow) {
        return error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "This address may not use the helper.",
        );
    }
    let address_key = format!("ip:{ip}");
    let key = if request.uri().path() == "/v1/health" {
        address_key
    } else {
        match bearer(&request).and_then(|t| state.tokens.verify(t)) {
            Some(name) => format!("token:{name}"),
            None => {
                // Wrong tokens count against the address, so guessing is slow too.
                if !state.limiter.take(&address_key) {
                    return limited();
                }
                return error(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "A valid token is needed. Pair Dashledge with this helper first.",
                );
            }
        }
    };
    if !state.limiter.take(&key) {
        return limited();
    }
    next.run(request).await
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    reply(&json!({
        "status": "ok",
        "helperVersion": env!("CARGO_PKG_VERSION"),
        "apiVersion": crate::API_VERSION,
        "uptimeSeconds": state.started.elapsed().as_secs(),
        "configProblem": state.config_problem,
    }))
}

async fn system(State(state): State<Arc<AppState>>) -> Response {
    reply(&state.snapshot.read().unwrap().system)
}

#[derive(Deserialize)]
struct LiveQuery {
    fields: Option<String>,
}

async fn live(State(state): State<Arc<AppState>>, Query(query): Query<LiveQuery>) -> Response {
    let picked = sampler::pick(
        &state.snapshot.read().unwrap().live,
        query.fields.as_deref(),
    );
    reply(&picked)
}

async fn disks(State(state): State<Arc<AppState>>) -> Response {
    reply(&state.snapshot.read().unwrap().disks)
}

async fn sensors(State(state): State<Arc<AppState>>) -> Response {
    reply(&state.snapshot.read().unwrap().sensors)
}

async fn gpu(State(state): State<Arc<AppState>>) -> Response {
    reply(&state.snapshot.read().unwrap().gpu)
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "No such endpoint.")
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/system", get(system))
        .route("/v1/live", get(live))
        .route("/v1/disks", get(disks))
        .route("/v1/sensors", get(sensors))
        .route("/v1/gpu", get(gpu))
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(tower_http::limit::RequestBodyLimitLayer::new(1024))
        .layer(tower::limit::ConcurrencyLimitLayer::new(MAX_IN_FLIGHT))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .with_state(state)
}

/// The TLS settings: TLS 1.2 and 1.3 with ring's safe defaults, no client certificates.
pub fn tls_config(
    cert_pem: &str,
    key_pem: &str,
) -> std::io::Result<axum_server::tls_rustls::RustlsConfig> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let other = |e: &dyn std::fmt::Display| std::io::Error::other(e.to_string());
    let certs = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| other(&e))?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).map_err(|e| other(&e))?;
    // ring keeps the build free of C toolchains on every platform. It has no post-quantum key
    // exchange, which rustls now flags; the LAN threat model doesn't need it yet.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| other(&e))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| other(&e))?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(axum_server::tls_rustls::RustlsConfig::from_config(
        Arc::new(config),
    ))
}

/// Serves the API on `listener` until `handle` shuts it down.
pub async fn serve(
    listener: std::net::TcpListener,
    tls: axum_server::tls_rustls::RustlsConfig,
    state: Arc<AppState>,
    handle: axum_server::Handle<SocketAddr>,
) -> std::io::Result<()> {
    // The gate turns strangers away and caps open connections before any TLS work.
    let gate = crate::gate::Gate::new(state.allow.clone(), crate::gate::MAX_CONNECTIONS);
    let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(tls)
        .handshake_timeout(HANDSHAKE_TIMEOUT)
        .acceptor(gate);
    axum_server::from_tcp(listener)?
        .acceptor(acceptor)
        .handle(handle)
        .serve(router(state).into_make_service_with_connect_info::<SocketAddr>())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limiter_allows_a_burst_then_refills() {
        let limiter = Limiter::new(20.0, 40.0);
        assert!((0..40).all(|_| limiter.take("a")));
        assert!(!limiter.take("a"));
        assert!(limiter.take("b"), "buckets are per key");
        std::thread::sleep(Duration::from_millis(120));
        assert!(limiter.take("a"), "it refills at 20 a second");
    }

    #[test]
    fn the_limiter_stays_bounded() {
        let limiter = Limiter::new(20.0, 40.0);
        for i in 0..(MAX_BUCKETS * 2) {
            limiter.take(&format!("k{i}"));
        }
        assert!(limiter.buckets.lock().unwrap().len() <= MAX_BUCKETS);
    }
}
