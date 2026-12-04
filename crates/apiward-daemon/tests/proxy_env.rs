//! Checks that ambient HTTP(S)_PROXY variables cannot redirect a key-bearing request elsewhere.
//! It changes environment variables, so it lives in its own binary with a single test.

use std::path::Path;
use std::sync::{Arc, RwLock};

use apiward_daemon::calllog::CallLog;
use apiward_daemon::model::KeyName;
use apiward_daemon::proxy::{self, ProxyState};
use apiward_daemon::ratelimit::RateLimiter;
use apiward_daemon::secret_store::{MemoryStore, SecretStore};
use apiward_daemon::services::builtin;
use apiward_daemon::tokens::TokenStore;
use url::Url;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn ambient_proxy_env_is_ignored() {
    let up = MockServer::start().await;
    let fake_proxy = MockServer::start().await;
    for m in [&up, &fake_proxy] {
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(m)
            .await;
    }
    // SAFETY: This is the only test in this binary, and the variables are set before any other thread reads them.
    unsafe {
        for v in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            std::env::set_var(v, fake_proxy.uri());
        }
        for v in ["NO_PROXY", "no_proxy"] {
            std::env::remove_var(v);
        }
    }

    let dir = std::env::temp_dir().join(format!("aw-proxy-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = KeyName::parse("openai/prod").unwrap();
    let mut tokens = TokenStore::open(&dir).unwrap();
    let token = tokens
        .issue(
            apiward_daemon::platform::current_uid(),
            &key,
            Path::new("/p"),
        )
        .unwrap()
        .token;
    let secrets = MemoryStore::default();
    secrets
        .set(apiward_daemon::platform::current_uid(), &key, "sk-real")
        .unwrap();
    let upstream = Url::parse(&up.uri()).unwrap();
    let state = ProxyState {
        secrets: Arc::new(secrets),
        tokens: Arc::new(RwLock::new(tokens)),
        limiter: Arc::new(RateLimiter::new(120, 5000)),
        log: Arc::new(CallLog::open(&dir).unwrap()),
        services: Arc::new(move |id: &str| builtin(id).map(|s| s.with_upstream(upstream.clone()))),
        http: proxy::http_client(),
        allowed_uids: vec![apiward_daemon::platform::current_uid()].into(),
        refused_log: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, proxy::router(state)).await.unwrap() });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .get(format!("http://{addr}/openai/v1/models"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(up.received_requests().await.unwrap().len(), 1);
    assert!(fake_proxy.received_requests().await.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
