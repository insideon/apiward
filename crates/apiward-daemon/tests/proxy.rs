use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use apiward_daemon::calllog::CallLog;
use apiward_daemon::model::KeyName;
use apiward_daemon::proxy::{self, ProxyState};
use apiward_daemon::ratelimit::RateLimiter;
use apiward_daemon::secret_store::{MemoryStore, SecretStore};
use apiward_daemon::services::builtin;
use apiward_daemon::tokens::TokenStore;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-real";

/// A store that counts `get` calls.
struct CountingStore {
    inner: MemoryStore,
    gets: Arc<AtomicUsize>,
}

impl SecretStore for CountingStore {
    fn get(
        &self,
        owner: u32,
        name: &KeyName,
    ) -> Result<Option<zeroize::Zeroizing<String>>, apiward_daemon::secret_store::StoreError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(owner, name)
    }
    fn set(
        &self,
        owner: u32,
        name: &KeyName,
        value: &str,
    ) -> Result<(), apiward_daemon::secret_store::StoreError> {
        self.inner.set(owner, name, value)
    }
    fn delete(
        &self,
        owner: u32,
        name: &KeyName,
    ) -> Result<(), apiward_daemon::secret_store::StoreError> {
        self.inner.delete(owner, name)
    }
}

struct Harness {
    secret_gets: Arc<AtomicUsize>,
    base: String,
    openai_token: String,
    anthropic_token: String,
    github_token: String,
    /// A token bound to a key (`openai/gone`) that has no value in the store
    gone_token: String,
    dir: PathBuf,
    client: reqwest::Client,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn tmp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "aw-proxy-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn start(upstream: &str, limiter: RateLimiter) -> Harness {
    let dir = tmp_dir();
    let mut tokens = TokenStore::open(&dir).unwrap();
    let openai = KeyName::parse("openai/prod").unwrap();
    let anthropic = KeyName::parse("anthropic/x").unwrap();
    let openai_token = tokens
        .issue(
            apiward_daemon::platform::current_uid(),
            &openai,
            Path::new("/p"),
        )
        .unwrap()
        .token;
    let anthropic_token = tokens
        .issue(
            apiward_daemon::platform::current_uid(),
            &anthropic,
            Path::new("/p"),
        )
        .unwrap()
        .token;
    let github = KeyName::parse("github/x").unwrap();
    let github_token = tokens
        .issue(
            apiward_daemon::platform::current_uid(),
            &github,
            Path::new("/p"),
        )
        .unwrap()
        .token;
    let gone = KeyName::parse("openai/gone").unwrap();
    let gone_token = tokens
        .issue(
            apiward_daemon::platform::current_uid(),
            &gone,
            Path::new("/p"),
        )
        .unwrap()
        .token;

    let secret_gets = Arc::new(AtomicUsize::new(0));
    let secrets = CountingStore {
        inner: MemoryStore::default(),
        gets: secret_gets.clone(),
    };
    secrets
        .set(apiward_daemon::platform::current_uid(), &openai, KEY)
        .unwrap();
    secrets
        .set(
            apiward_daemon::platform::current_uid(),
            &anthropic,
            "sk-ant-real",
        )
        .unwrap();
    secrets
        .set(apiward_daemon::platform::current_uid(), &github, "ghp_real")
        .unwrap();

    let upstream = Url::parse(upstream).unwrap();
    let state = ProxyState {
        secrets: Arc::new(secrets),
        tokens: Arc::new(RwLock::new(tokens)),
        limiter: Arc::new(limiter),
        log: Arc::new(CallLog::open(&dir).unwrap()),
        services: Arc::new(move |id: &str| {
            builtin(id).map(|s| {
                if s.id == "openai" || s.id == "github" {
                    s.with_upstream(upstream.clone())
                } else {
                    s
                }
            })
        }),
        http: proxy::http_client(),
        allowed_uids: vec![apiward_daemon::platform::current_uid()].into(),
        refused_log: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, proxy::router(state)).await.unwrap();
    });
    Harness {
        secret_gets,
        base: format!("http://{addr}"),
        openai_token,
        anthropic_token,
        github_token,
        gone_token,
        dir,
        client: reqwest::Client::new(),
    }
}

fn default_limiter() -> RateLimiter {
    RateLimiter::new(120, 5000)
}

async fn error_of(resp: reqwest::Response) -> (u16, String) {
    let status = resp.status().as_u16();
    (status, resp.text().await.unwrap())
}

#[tokio::test]
async fn forwards_with_real_key() {
    let up = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-real"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-upstream", "yes")
                .set_body_string("{\"ok\":true}"),
        )
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .post(format!("{}/openai/v1/chat/completions", h.base))
        .bearer_auth(&h.openai_token)
        .body("{\"model\":\"x\"}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-upstream"], "yes");
    assert_eq!(resp.text().await.unwrap(), "{\"ok\":true}");

    let reqs = up.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].body, b"{\"model\":\"x\"}");
    // The placeholder token never reaches upstream.
    for (_, v) in reqs[0].headers.iter() {
        assert!(!v.to_str().unwrap_or("").contains("aw_ph_"));
    }
}

#[tokio::test]
async fn query_string_is_forwarded() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(wiremock::matchers::query_param("a", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_string("q"))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models?a=1", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "q");
}

#[tokio::test]
async fn unknown_service_404() {
    let h = start("http://127.0.0.1:9/", default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/nope/v1/x", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        error_of(resp).await,
        (404, r#"{"error":"apiward: unknown service"}"#.to_string())
    );
}

#[tokio::test]
async fn unknown_token_401() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth("aw_ph_00000000000000000000000000000000")
        .send()
        .await
        .unwrap();
    assert_eq!(
        error_of(resp).await,
        (
            401,
            r#"{"error":"apiward: unregistered token"}"#.to_string()
        )
    );
    // Even with no token at all: 401
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn token_for_other_service_403() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.anthropic_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        error_of(resp).await,
        (
            403,
            r#"{"error":"apiward: this token belongs to a different service"}"#.to_string()
        )
    );
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rate_limit_429() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), RateLimiter::new(1, 10)).await;
    let call = || {
        h.client
            .get(format!("{}/openai/v1/models", h.base))
            .bearer_auth(&h.openai_token)
            .send()
    };
    assert_eq!(call().await.unwrap().status(), 200);
    assert_eq!(
        error_of(call().await.unwrap()).await,
        (
            429,
            r#"{"error":"apiward: rate limit exceeded"}"#.to_string()
        )
    );
    assert_eq!(up.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn missing_secret_502() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.gone_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        error_of(resp).await,
        (
            502,
            r#"{"error":"apiward: key not found in store"}"#.to_string()
        )
    );
    assert!(up.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn forces_identity_encoding_upstream() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("accept-encoding", "identity"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .header("accept-encoding", "gzip, br")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let reqs = up.received_requests().await.unwrap();
    let values: Vec<_> = reqs[0].headers.get_all("accept-encoding").iter().collect();
    assert_eq!(values, ["identity"]);
    // A GET without a body is sent without a chunked body.
    assert!(reqs[0].headers.get("transfer-encoding").is_none());
    assert!(reqs[0].body.is_empty());
}

#[tokio::test]
async fn strips_hop_by_hop_and_host_headers() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    h.client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .header("connection", "x-drop-me")
        .header("x-drop-me", "1")
        .header("proxy-authorization", "Basic abc")
        .header("x-keep", "1")
        .send()
        .await
        .unwrap();
    let reqs = up.received_requests().await.unwrap();
    let hd = &reqs[0].headers;
    assert!(hd.get("x-drop-me").is_none());
    assert!(hd.get("proxy-authorization").is_none());
    assert_eq!(hd["x-keep"], "1");
    // Host must be the upstream address (not the proxy address)
    let up_host = Url::parse(&up.uri()).unwrap();
    let expected = format!(
        "{}:{}",
        up_host.host_str().unwrap(),
        up_host.port().unwrap()
    );
    assert_eq!(hd["host"], expected.as_str());
}

#[tokio::test]
async fn does_not_follow_redirects() {
    let up = MockServer::start().await;
    let other = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", format!("{}/steal", other.uri())),
        )
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 302);
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejects_bad_path_without_forwarding() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/a%2fb", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        error_of(resp).await,
        (400, r#"{"error":"apiward: path not allowed"}"#.to_string())
    );
    assert!(up.received_requests().await.unwrap().is_empty());
    // The path check happens before the key is fetched.
    assert_eq!(h.secret_gets.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn compressed_upstream_response_is_refused() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip")
                .set_body_bytes(b"\x1f\x8b fake gzip sk-real bytes".to_vec()),
        )
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert!(resp.headers().get("content-encoding").is_none());
    let (status, body) = error_of(resp).await;
    assert_eq!(status, 502);
    assert_eq!(
        body,
        r#"{"error":"apiward: compressed responses are not supported"}"#
    );
    let text = std::fs::read_to_string(h.dir.join("calls.jsonl")).unwrap();
    let rec: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(rec["status"], 502);
}

#[tokio::test]
async fn identity_content_encoding_is_allowed() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "identity")
                .set_body_string("plain sk-real"),
        )
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "plain [apiward:redacted]");
}

#[tokio::test]
async fn redacts_key_in_response_headers() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-echo", "got Bearer sk-real here")
                .insert_header("x-other", "fine"),
        )
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-echo"], "[apiward:redacted]");
    assert_eq!(resp.headers()["x-other"], "fine");
    for (_, v) in resp.headers() {
        assert!(!String::from_utf8_lossy(v.as_bytes()).contains(KEY));
    }
}

#[tokio::test]
async fn upstream_connect_error_502_without_details() {
    // Closed port: connection failure
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let up = format!("http://127.0.0.1:{port}/");
    let h = start(&up, default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models?secret=q", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    let (status, body) = error_of(resp).await;
    assert_eq!(status, 502);
    assert_eq!(body, r#"{"error":"apiward: upstream connection failed"}"#);
    assert!(!body.contains(KEY) && !body.contains("127.0.0.1"));

    // Pins the assumption that reqwest error text contains only the URL and no headers (key).
    let err = proxy::http_client()
        .get(format!("{up}v1/models"))
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap_err();
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains(KEY), "{shown}");
}

#[tokio::test]
async fn sse_chunks_arrive_before_upstream_finishes() {
    use axum::body::Body;
    use axum::routing::post;
    use futures_util::stream;

    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let s = stream::unfold(0u8, |n| async move {
                match n {
                    0 => Some((Ok::<_, std::io::Error>("data: one\n\n"), 1)),
                    1 => {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        Some((Ok("data: two\n\n"), 2))
                    }
                    _ => None,
                }
            });
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(s))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let h = start(&format!("http://{addr}/"), default_limiter()).await;
    let t0 = Instant::now();
    let mut resp = h
        .client
        .post(format!("{}/openai/v1/chat/completions", h.base))
        .bearer_auth(&h.openai_token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let first = tokio::time::timeout(Duration::from_millis(500), resp.chunk())
        .await
        .expect("first chunk must arrive within 500ms")
        .unwrap()
        .unwrap();
    assert!(t0.elapsed() < Duration::from_millis(500));
    assert_eq!(&first[..], b"data: one\n\n");
    let mut rest = Vec::new();
    while let Some(c) = resp.chunk().await.unwrap() {
        rest.extend_from_slice(&c);
    }
    assert_eq!(rest, b"data: two\n\n");
    assert!(t0.elapsed() >= Duration::from_millis(1500));
}

#[tokio::test]
async fn redacts_key_in_response_body() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad key sk-real... (sk-real)"))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("sk-real"), "{body}");
    assert_eq!(body, "bad key [apiward:redacted]... ([apiward:redacted])");
}

#[tokio::test]
async fn records_call_without_body_or_headers() {
    let up = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(201).set_body_string("RESPONSE-BODY-abc"))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .post(format!(
            "{}/openai/v1/chat/completions?q=QUERY-SECRET",
            h.base
        ))
        .bearer_auth(&h.openai_token)
        .header("x-custom", "HEADER-VALUE-xyz")
        .body("REQUEST-BODY-xyz")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    resp.text().await.unwrap();

    let text = std::fs::read_to_string(h.dir.join("calls.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    for forbidden in [
        KEY,
        "REQUEST-BODY-xyz",
        "RESPONSE-BODY-abc",
        "HEADER-VALUE-xyz",
        "QUERY-SECRET",
        h.openai_token.as_str(),
    ] {
        assert!(!text.contains(forbidden), "{forbidden} in {text}");
    }
    let rec: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(rec["key"], "openai/prod");
    assert_eq!(rec["method"], "POST");
    assert_eq!(rec["path"], "/v1/chat/completions");
    assert_eq!(rec["status"], 201);
    assert_eq!(rec["project"], "/p");
}

#[tokio::test]
async fn github_token_scheme_is_rewritten_to_bearer() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .and(header("authorization", "Bearer ghp_real"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/github/user", h.base))
        .header("authorization", format!("token {}", h.github_token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn small_post_keeps_content_length_upstream() {
    let up = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/x"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .post(format!("{}/openai/v1/x", h.base))
        .header("authorization", format!("Bearer {}", h.openai_token))
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let reqs = up.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0]
            .headers
            .get("content-length")
            .map(|v| v.to_str().unwrap()),
        Some("5")
    );
    assert!(reqs[0].headers.get("transfer-encoding").is_none());
}

#[tokio::test]
async fn owners_are_isolated() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;

    let dir = tmp_dir();
    let name = KeyName::parse("openai/prod").unwrap();
    // Owners differ from the test process's uid, so the result cannot come from current_uid().
    let me = apiward_daemon::platform::current_uid();
    let owner = me.wrapping_add(1000);
    let secrets = MemoryStore::default();
    secrets.set(owner, &name, "sk-owner-main").unwrap();
    secrets.set(owner + 1, &name, "sk-owner-other").unwrap();
    secrets.set(me, &name, "sk-owner-decoy").unwrap();
    let mut tokens = TokenStore::open(&dir).unwrap();
    let token = tokens.issue(owner, &name, Path::new("/p")).unwrap().token;

    let upstream = Url::parse(&up.uri()).unwrap();
    let state = ProxyState {
        secrets: Arc::new(secrets),
        tokens: Arc::new(RwLock::new(tokens)),
        limiter: Arc::new(default_limiter()),
        log: Arc::new(CallLog::open(&dir).unwrap()),
        services: Arc::new(move |id: &str| builtin(id).map(|s| s.with_upstream(upstream.clone()))),
        http: proxy::http_client(),
        allowed_uids: vec![owner, owner + 1].into(),
        refused_log: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, proxy::router(state)).await.unwrap();
    });

    let resp = reqwest::Client::new()
        .get(format!("http://{addr}/openai/v1/models"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let reqs = up.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].headers["authorization"].to_str().unwrap(),
        "Bearer sk-owner-main"
    );
    for (_, v) in reqs[0].headers.iter() {
        let v = v.to_str().unwrap_or("");
        assert!(!v.contains("sk-owner-other") && !v.contains("sk-owner-decoy"));
    }
    // The call record carries the token's owner.
    let text = std::fs::read_to_string(dir.join("calls.jsonl")).unwrap();
    assert!(text.contains(&format!("\"owner\":{owner}")), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tokens_of_owners_no_longer_allowed_are_refused() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;

    let dir = tmp_dir();
    let name = KeyName::parse("openai/prod").unwrap();
    let me = apiward_daemon::platform::current_uid();
    // `removed` held a token, then was taken out of allowed_uids.
    let removed = me.wrapping_add(1000);
    let gets = Arc::new(AtomicUsize::new(0));
    let secrets = CountingStore {
        inner: MemoryStore::default(),
        gets: gets.clone(),
    };
    secrets.set(removed, &name, "sk-removed-user").unwrap();
    secrets.set(me, &name, KEY).unwrap();
    let mut tokens = TokenStore::open(&dir).unwrap();
    let stale = tokens.issue(removed, &name, Path::new("/p")).unwrap().token;
    let mine = tokens.issue(me, &name, Path::new("/p")).unwrap().token;

    let upstream = Url::parse(&up.uri()).unwrap();
    let state = ProxyState {
        secrets: Arc::new(secrets),
        tokens: Arc::new(RwLock::new(tokens)),
        limiter: Arc::new(default_limiter()),
        log: Arc::new(CallLog::open(&dir).unwrap()),
        services: Arc::new(move |id: &str| builtin(id).map(|s| s.with_upstream(upstream.clone()))),
        http: proxy::http_client(),
        allowed_uids: vec![me].into(),
        refused_log: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, proxy::router(state)).await.unwrap();
    });
    let client = reqwest::Client::new();
    let get = |token: String| {
        client
            .get(format!("http://{addr}/openai/v1/models"))
            .bearer_auth(token)
            .send()
    };

    let (status, body) = error_of(get(stale).await.unwrap()).await;
    assert_eq!(status, 403);
    assert_eq!(
        body,
        r#"{"error":"apiward: this user is not allowed to use apiward"}"#
    );
    // The refusal is logged under the removed owner.
    let text = std::fs::read_to_string(dir.join("calls.jsonl")).unwrap();
    assert!(text.contains(&format!("\"owner\":{removed}")), "{text}");
    assert!(text.contains("\"status\":403"), "{text}");
    // Refused before the key was read or anything was sent upstream.
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    assert!(up.received_requests().await.unwrap().is_empty());

    // An allowed owner's token still works.
    assert_eq!(get(mine).await.unwrap().status(), 200);
    let _ = std::fs::remove_dir_all(&dir);
}

fn logged(h: &Harness) -> Vec<serde_json::Value> {
    match std::fs::read_to_string(h.dir.join("calls.jsonl")) {
        Ok(text) => text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[tokio::test]
async fn rate_limited_requests_are_logged() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), RateLimiter::new(1, 10)).await;
    for _ in 0..2 {
        h.client
            .get(format!("{}/openai/v1/models?q=QUERY-SECRET", h.base))
            .bearer_auth(&h.openai_token)
            .send()
            .await
            .unwrap();
    }
    let recs = logged(&h);
    assert_eq!(recs.len(), 2, "{recs:?}");
    assert_eq!(recs[0]["status"], 200);
    assert_eq!(recs[0]["refused"], false);
    assert_eq!(recs[1]["status"], 429);
    // apiward's own limit, not the service's.
    assert_eq!(recs[1]["refused"], true);
    assert_eq!(recs[1]["key"], "openai/prod");
    assert_eq!(recs[1]["method"], "GET");
    assert_eq!(recs[1]["path"], "/v1/models");
    assert_eq!(recs[1]["project"], "/p");
    assert_eq!(recs[1]["owner"], apiward_daemon::platform::current_uid());
    let text = std::fs::read_to_string(h.dir.join("calls.jsonl")).unwrap();
    assert!(!text.contains("QUERY-SECRET"), "{text}");
    assert!(!text.contains(h.openai_token.as_str()), "{text}");
}

#[tokio::test]
async fn upstream_429_is_logged_as_forwarded() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&up)
        .await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
    let recs = logged(&h);
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["status"], 429);
    assert_eq!(recs[0]["refused"], false);
}

#[tokio::test]
async fn wrong_service_token_is_logged() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.anthropic_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
    let recs = logged(&h);
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["status"], 403);
    assert_eq!(recs[0]["refused"], true);
    assert_eq!(recs[0]["key"], "anthropic/x");
    assert_eq!(recs[0]["path"], "/v1/models");
}

#[tokio::test]
async fn bad_path_is_logged() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/a%2fb?q=QUERY-SECRET", h.base))
        .bearer_auth(&h.openai_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let recs = logged(&h);
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["status"], 400);
    assert_eq!(recs[0]["key"], "openai/prod");
    let text = std::fs::read_to_string(h.dir.join("calls.jsonl")).unwrap();
    assert!(!text.contains("QUERY-SECRET"), "{text}");
}

#[tokio::test]
async fn missing_secret_is_logged() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth(&h.gone_token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    let recs = logged(&h);
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["status"], 502);
    assert_eq!(recs[0]["key"], "openai/gone");
}

#[tokio::test]
async fn unregistered_token_is_not_logged() {
    let up = MockServer::start().await;
    let h = start(&up.uri(), default_limiter()).await;
    let resp = h
        .client
        .get(format!("{}/openai/v1/models", h.base))
        .bearer_auth("aw_ph_00000000000000000000000000000000")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    assert!(logged(&h).is_empty());
}

#[tokio::test]
async fn refused_logging_is_capped_per_token() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let h = start(&up.uri(), RateLimiter::new(1, 1000)).await;
    let mut statuses = Vec::new();
    for _ in 0..70 {
        let r = h
            .client
            .get(format!("{}/openai/v1/models", h.base))
            .bearer_auth(&h.openai_token)
            .send()
            .await
            .unwrap();
        statuses.push(r.status().as_u16());
    }
    assert_eq!(statuses[0], 200);
    assert!(statuses[1..].iter().all(|s| *s == 429), "{statuses:?}");
    // 69 refusals: 60 are logged when they fall in one UTC minute, up to all 69
    // when they straddle a minute boundary. The exact per-minute cap is tested
    // with an injected time in proxy.rs.
    let refused = logged(&h).iter().filter(|r| r["refused"] == true).count();
    assert!((60..=69).contains(&refused), "{refused}");
}
