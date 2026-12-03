//! 주변 HTTP(S)_PROXY 환경변수가 키를 실은 요청을 다른 곳으로 보내지 못하는지 확인한다.
//! 환경변수를 바꾸므로 테스트 하나만 있는 별도 바이너리로 둔다.

use std::path::Path;
use std::sync::{Arc, RwLock};

use apiward::calllog::CallLog;
use apiward::model::KeyName;
use apiward::proxy::{self, ProxyState};
use apiward::ratelimit::RateLimiter;
use apiward::secret_store::{MemoryStore, SecretStore};
use apiward::services::builtin;
use apiward::tokens::TokenStore;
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
    // SAFETY: 이 바이너리의 유일한 테스트이고, 다른 스레드가 환경변수를 읽기 전에 설정한다.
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
    let token = tokens.issue(&key, Path::new("/p")).unwrap().token;
    let secrets = MemoryStore::default();
    secrets.set(&key, "sk-real").unwrap();
    let upstream = Url::parse(&up.uri()).unwrap();
    let state = ProxyState {
        secrets: Arc::new(secrets),
        tokens: Arc::new(RwLock::new(tokens)),
        limiter: Arc::new(RateLimiter::new(120, 5000)),
        log: Arc::new(CallLog::open(&dir).unwrap()),
        services: Arc::new(move |id: &str| builtin(id).map(|s| s.with_upstream(upstream.clone()))),
        http: proxy::http_client(),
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
