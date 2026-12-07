//! Starts the real server on 127.0.0.1 with a fresh CA and token, then calls it over HTTPS the
//! way Dashledge does: trusting only the helper's CA, with the token as a bearer header.
use dashledge_helper::{api, net::Cidr, sampler, tls, tokens};
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

struct Helper {
    base: String,
    client: reqwest::Client,
    token: String,
    data: tempfile::TempDir,
    _handle: axum_server::Handle<SocketAddr>,
}

async fn start_with(allow: Vec<Cidr>, rate: f64, burst: f64) -> Helper {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let data = tempfile::tempdir().unwrap();
    let token = tokens::add(data.path(), "test").unwrap();
    let material = tls::ensure(data.path(), tls::subject_names(None, &[], &[])).unwrap();
    let state = Arc::new(api::AppState {
        snapshot: sampler::start(),
        tokens: Arc::new(tokens::Store::open(data.path())),
        limiter: api::Limiter::new(rate, burst),
        started: Instant::now(),
        config_problem: None,
        allow,
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = axum_server::Handle::new();
    let tls_config = api::tls_config(&material.cert_pem, &material.key_pem).unwrap();
    tokio::spawn(api::serve(listener, tls_config, state, handle.clone()));
    let client = reqwest::Client::builder()
        .tls_certs_only([reqwest::Certificate::from_pem(material.ca_pem.as_bytes()).unwrap()])
        .build()
        .unwrap();
    let base = format!("https://localhost:{port}");
    for _ in 0..50 {
        if client.get(format!("{base}/v1/health")).send().await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Helper {
        base,
        client,
        token,
        data,
        _handle: handle,
    }
}

async fn start() -> Helper {
    start_with(vec![], 20.0, 40.0).await
}

impl Helper {
    async fn get(
        &self,
        path: &str,
        token: Option<&str>,
    ) -> (u16, Value, reqwest::header::HeaderMap) {
        let mut request = self.client.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        (
            status,
            response.json().await.unwrap_or(Value::Null),
            headers,
        )
    }
}

#[tokio::test]
async fn health_needs_no_token_and_says_nothing_about_the_machine() {
    let h = start().await;
    let (status, body, _) = h.get("/v1/health", None).await;
    assert_eq!(status, 200);
    assert_eq!(body["apiVersion"], 1);
    assert_eq!(body["status"], "ok");
    let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
    assert_eq!(
        keys.len(),
        5,
        "only status, versions, uptime and config problem: {keys:?}"
    );
}

#[tokio::test]
async fn every_other_endpoint_needs_the_token() {
    let h = start().await;
    for path in [
        "/v1/system",
        "/v1/live",
        "/v1/disks",
        "/v1/sensors",
        "/v1/gpu",
        "/v1/nonexistent",
        "/",
    ] {
        let (status, body, _) = h.get(path, None).await;
        assert_eq!(status, 401, "{path}");
        assert_eq!(body["code"], "unauthorized");
        let (status, _, _) = h.get(path, Some("dlh_not-a-real-token")).await;
        assert_eq!(status, 401, "{path} with a wrong token");
    }
    // Basic auth with the token as a password is not a bearer token.
    let response = h
        .client
        .get(format!("{}/v1/live", h.base))
        .basic_auth("x", Some(&h.token))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);
}

#[tokio::test]
async fn the_readings_arrive_with_the_token() {
    let h = start().await;
    let (status, system, headers) = h.get("/v1/system", Some(&h.token)).await;
    assert_eq!(status, 200);
    assert_eq!(headers["cache-control"], "no-store");
    assert!(system["cpu"]["logicalCores"].as_u64().unwrap() >= 1);
    assert!(system["memory"]["totalBytes"].as_u64().unwrap() > 0);
    assert!(system["missing"].is_array());

    let (status, live, _) = h.get("/v1/live", Some(&h.token)).await;
    assert_eq!(status, 200);
    for key in ["sampledAt", "cpu", "memory", "network", "disk"] {
        assert!(live.get(key).is_some(), "{key}");
    }
    let percent = live["cpu"]["percent"].as_f64().unwrap();
    assert!((0.0..=100.0).contains(&percent));

    let (_, trimmed, _) = h.get("/v1/live?fields=memory", Some(&h.token)).await;
    assert_eq!(
        trimmed.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["memory", "sampledAt"]
    );

    let (status, disks, _) = h.get("/v1/disks", Some(&h.token)).await;
    assert_eq!(status, 200);
    assert!(disks["volumes"].is_array());

    // Sections this platform can't read are null, never left out.
    let (status, sensors, _) = h.get("/v1/sensors", Some(&h.token)).await;
    assert_eq!(status, 200);
    for key in ["sampledAt", "temperatures", "fans", "power", "batteries"] {
        assert!(sensors.get(key).is_some(), "sensors.{key}");
    }
    let (status, gpu, _) = h.get("/v1/gpu", Some(&h.token)).await;
    assert_eq!(status, 200);
    assert!(gpu.get("gpus").is_some() && gpu["sampledAt"].as_u64().is_some());
}

#[tokio::test]
async fn a_revoked_token_stops_working() {
    let h = start().await;
    assert_eq!(h.get("/v1/live", Some(&h.token)).await.0, 200);
    tokens::revoke(h.data.path(), "test").unwrap();
    assert_eq!(h.get("/v1/live", Some(&h.token)).await.0, 401);
}

#[tokio::test]
async fn too_many_requests_are_refused_with_retry_after() {
    let h = start_with(vec![], 1.0, 3.0).await;
    let mut statuses = vec![];
    for _ in 0..5 {
        let (status, _, headers) = h.get("/v1/live", Some(&h.token)).await;
        if status == 429 {
            assert_eq!(headers["retry-after"], "1");
        }
        statuses.push(status);
    }
    assert_eq!(statuses, [200, 200, 200, 429, 429]);
}

#[tokio::test]
async fn wrong_tokens_are_rate_limited_too() {
    let h = start_with(vec![], 1.0, 3.0).await;
    // The health check in start() already spent one of this address's three.
    let statuses: Vec<u16> = guesses(&h).await;
    assert!(statuses.contains(&429), "{statuses:?}");
}

async fn guesses(h: &Helper) -> Vec<u16> {
    let mut out = vec![];
    for _ in 0..5 {
        out.push(h.get("/v1/live", Some("dlh_guess")).await.0);
    }
    out
}

#[tokio::test]
async fn the_certificate_covers_an_ip_address() {
    // Dashledge connects by address, so rustls must accept the certificate's IP names.
    let h = start().await;
    let by_ip = h.base.replace("localhost", "127.0.0.1");
    let response = h
        .client
        .get(format!("{by_ip}/v1/live"))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
}

#[tokio::test]
async fn the_connection_is_refused_without_the_helpers_ca() {
    let h = start().await;
    let stranger = reqwest::Client::builder()
        .tls_certs_only([])
        .build()
        .unwrap();
    assert!(
        stranger
            .get(format!("{}/v1/health", h.base))
            .send()
            .await
            .is_err()
    );
}
