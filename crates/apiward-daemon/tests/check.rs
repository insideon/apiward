use apiward_daemon::check::check_key;
use apiward_daemon::model::CheckStatus;
use apiward_daemon::proxy::http_client;
use apiward_daemon::services::builtin;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn svc(id: &str, server: &MockServer) -> apiward_daemon::services::ServiceDef {
    builtin(id)
        .unwrap()
        .with_upstream(Url::parse(&server.uri()).unwrap())
}

/// A service pointing at a port (1) nobody listens on.
fn dead_svc() -> apiward_daemon::services::ServiceDef {
    builtin("openai")
        .unwrap()
        .with_upstream(Url::parse("http://127.0.0.1:1/").unwrap())
}

#[tokio::test]
async fn ok_on_200() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer sk-real"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("openai", &s), "sk-real").await;
    assert_eq!(out.record.status, CheckStatus::Ok);
    assert_eq!(out.record.message, "ok");
    assert!(out.expires_at.is_none());
}

#[tokio::test]
async fn invalid_on_401_and_403() {
    for code in [401u16, 403] {
        let s = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(code))
            .mount(&s)
            .await;
        let out = check_key(&http_client(), &svc("openai", &s), "k").await;
        assert_eq!(out.record.status, CheckStatus::Invalid);
        assert_eq!(out.record.message, format!("invalid ({code})"));
    }
}

#[tokio::test]
async fn server_error_is_error() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("openai", &s), "k").await;
    assert_eq!(out.record.status, CheckStatus::Error);
    assert_eq!(out.record.message, "error: upstream status 500");
}

#[tokio::test]
async fn connection_failure_is_error() {
    let svc = dead_svc();
    let out = check_key(&http_client(), &svc, "k").await;
    assert_eq!(out.record.status, CheckStatus::Error);
    assert_eq!(out.record.message, "error: connection failed");
}

#[tokio::test]
async fn anthropic_sends_version_header() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("x-api-key", "k"))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("anthropic", &s), "k").await;
    assert_eq!(out.record.status, CheckStatus::Ok);
}

#[tokio::test]
async fn slack_ok_false_is_invalid() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/auth.test"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"ok":false,"error":"invalid_auth"}"#),
        )
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("slack", &s), "xoxb-1").await;
    assert_eq!(out.record.status, CheckStatus::Invalid);
    assert!(!out.record.message.contains("invalid_auth"));
}

#[tokio::test]
async fn slack_ok_true_and_garbage() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"ok":true}"#))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("slack", &s), "x").await;
    assert_eq!(out.record.status, CheckStatus::Ok);

    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("slack", &s), "x").await;
    assert_eq!(out.record.status, CheckStatus::Error);
}

#[tokio::test]
async fn github_expiry_header_parsed() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).insert_header(
            "github-authentication-token-expiration",
            "2027-01-15 10:00:00 UTC",
        ))
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("github", &s), "ghp_x").await;
    assert_eq!(out.record.status, CheckStatus::Ok);
    assert_eq!(
        out.expires_at,
        Some(chrono::NaiveDate::from_ymd_opt(2027, 1, 15).unwrap())
    );
}

#[tokio::test]
async fn github_bad_expiry_header_is_ignored() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("github-authentication-token-expiration", "soon"),
        )
        .mount(&s)
        .await;
    let out = check_key(&http_client(), &svc("github", &s), "ghp_x").await;
    assert_eq!(out.record.status, CheckStatus::Ok);
    assert!(out.expires_at.is_none());
}

#[tokio::test]
async fn message_never_contains_key() {
    let key = "sk-SECRET-1234567890";
    for (code, body) in [(200u16, key), (401, key), (500, key)] {
        let s = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(code).set_body_string(format!("echo {body}")))
            .mount(&s)
            .await;
        let out = check_key(&http_client(), &svc("openai", &s), key).await;
        assert!(!out.record.message.contains(key));
        assert!(!out.record.message.contains("echo"));
    }
    // The connection failure message contains no key or URL either.
    let sv = dead_svc();
    let out = check_key(&http_client(), &sv, key).await;
    assert!(!out.record.message.contains(key));
    assert!(!out.record.message.contains("127.0.0.1"));
}
