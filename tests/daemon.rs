use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apiward::daemon::{Daemon, DaemonHandle};
use apiward::ipc::{self, IpcError, Request, Response};
use apiward::model::{CheckStatus, HistoryKind, KeyName, Usage};
use apiward::proxy::ServiceLookup;
use apiward::secret_store::{MemoryStore, SecretStore};
use apiward::services::builtin;
use chrono::NaiveDate;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "sk-real-abcd1234";

struct Harness {
    handle: Option<DaemonHandle>,
    secrets: Arc<MemoryStore>,
    dir: PathBuf,
}

impl Harness {
    fn sock(&self) -> PathBuf {
        self.handle.as_ref().unwrap().socket_path().to_path_buf()
    }
    fn proxy_base(&self) -> String {
        format!(
            "http://{}",
            self.handle.as_ref().unwrap().bound_proxy_addr()
        )
    }
    async fn call(&self, req: Request) -> Response {
        let sock = self.sock();
        tokio::task::spawn_blocking(move || ipc::send(&sock, &req))
            .await
            .unwrap()
            .unwrap()
    }
    async fn stop(mut self) {
        self.handle.take().unwrap().shutdown().await;
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn tmp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    // 유닉스 소켓 경로 길이 제한(104바이트) 때문에 짧은 경로를 쓴다.
    let d = PathBuf::from(format!(
        "/tmp/awd-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// openai(와 github)의 업스트림을 `upstream`으로 돌린다.
fn services(upstream: &str) -> ServiceLookup {
    let up = Url::parse(upstream).unwrap();
    Arc::new(move |id: &str| {
        builtin(id).map(|s| {
            if s.id == "openai" || s.id == "github" {
                s.with_upstream(up.clone())
            } else {
                s
            }
        })
    })
}

async fn start(upstream: &str) -> Harness {
    let dir = tmp_dir();
    let secrets = Arc::new(MemoryStore::default());
    let handle = Daemon::with_services(dir.clone(), secrets.clone(), 0, services(upstream))
        .spawn()
        .await
        .unwrap();
    Harness {
        handle: Some(handle),
        secrets,
        dir,
    }
}

fn add(name: &str, secret: &str, skip_check: bool) -> Request {
    Request::Add {
        name: name.into(),
        secret: zeroize::Zeroizing::new(secret.to_string()),
        issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
        expires_at: None,
        memo: "메모".into(),
        skip_check,
    }
}

async fn mount_check(up: &MockServer, status: u16) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(ResponseTemplate::new(status))
        .mount(up)
        .await;
}

fn json(r: &Response) -> String {
    serde_json::to_string(r).unwrap()
}

#[tokio::test]
async fn add_then_list_shows_meta_without_secret() {
    let up = MockServer::start().await;
    mount_check(&up, 200).await;
    let h = start(&up.uri()).await;

    assert_eq!(h.call(add("openai/prod", KEY, false)).await, Response::Ok);
    let name = KeyName::parse("openai/prod").unwrap();
    assert_eq!(h.secrets.get(&name).unwrap().unwrap().as_str(), KEY);

    let resp = h.call(Request::List).await;
    assert!(!json(&resp).contains("sk-real"), "{}", json(&resp));
    let Response::Keys(keys) = resp else {
        panic!("{resp:?}")
    };
    assert_eq!(keys.len(), 1);
    let k = &keys[0];
    assert_eq!(k.name, name);
    assert_eq!(k.hint, "1234");
    assert_eq!(k.memo, "메모");
    assert_eq!(k.last_check.as_ref().unwrap().status, CheckStatus::Ok);
    let kinds: Vec<HistoryKind> = k.history.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [HistoryKind::Added, HistoryKind::Checked]);

    // keys.toml에도 값이 없다
    let text = std::fs::read_to_string(h.dir.join("keys.toml")).unwrap();
    assert!(!text.contains("sk-real"));

    // 같은 이름 다시 등록하면 에러
    let Response::Error { message } = h.call(add("openai/prod", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("이미 등록됨"), "{message}");
    assert!(!message.contains("sk-real"));
    h.stop().await;
}

#[tokio::test]
async fn add_rejects_failing_key() {
    let up = MockServer::start().await;
    mount_check(&up, 401).await;
    let h = start(&up.uri()).await;

    let resp = h.call(add("openai/prod", KEY, false)).await;
    let Response::Error { message } = &resp else {
        panic!("{resp:?}")
    };
    assert!(message.contains("무효 (401)"), "{message}");
    assert!(!message.contains("sk-real"), "{message}");
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    let name = KeyName::parse("openai/prod").unwrap();
    assert!(h.secrets.get(&name).unwrap().is_none());
    h.stop().await;
}

#[tokio::test]
async fn add_rejects_unknown_service() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let Response::Error { message } = h.call(add("nosuch/x", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("알 수 없는 서비스: nosuch"), "{message}");
    assert!(message.contains("계획 2"), "{message}");

    let Response::Error { message } = h.call(add("Bad Name", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("키 이름 형식"), "{message}");
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    h.stop().await;
}

#[tokio::test]
async fn link_then_proxy_end_to_end() {
    let up = MockServer::start().await;
    mount_check(&up, 200).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"ok\":true}"))
        .mount(&up)
        .await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", KEY, false)).await, Response::Ok);

    let project = PathBuf::from("/p/app");
    let resp = h
        .call(Request::Link {
            name: "openai/prod".into(),
            project: project.clone(),
        })
        .await;
    let Response::Linked { token, created } = resp else {
        panic!("{resp:?}")
    };
    assert!(created);
    assert!(token.starts_with("aw_ph_"));

    let r = reqwest::Client::new()
        .post(format!("{}/openai/v1/chat/completions", h.proxy_base()))
        .bearer_auth(&token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.text().await.unwrap(), "{\"ok\":true}");

    let resp = h
        .call(Request::Log {
            key: Some("openai/prod".into()),
            project: Some(project.clone()),
            limit: 10,
        })
        .await;
    let Response::Calls(calls) = resp else {
        panic!("{resp:?}")
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/v1/chat/completions");
    assert_eq!(calls[0].status, 200);

    // Show: 토큰은 앞 10자만, 사용처와 기록이 남는다
    let resp = h
        .call(Request::Show {
            name: "openai/prod".into(),
        })
        .await;
    let text = json(&resp);
    assert!(!text.contains(&token), "{text}");
    assert!(!text.contains("sk-real"), "{text}");
    let Response::Key { meta, tokens } = resp else {
        panic!()
    };
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].token_prefix, token[..10]);
    assert_eq!(tokens[0].project, project);
    assert!(meta.usages.contains(&Usage::Project {
        path: project.clone()
    }));
    assert!(
        meta.history
            .iter()
            .any(|e| e.kind == HistoryKind::TokenIssued)
    );

    // Unlink: 토큰이 더 이상 통하지 않는다
    let unlink = Request::Unlink {
        name: "openai/prod".into(),
        project: project.clone(),
    };
    assert_eq!(h.call(unlink).await, Response::Unlinked(true));
    let Response::Key { meta, tokens } = h
        .call(Request::Show {
            name: "openai/prod".into(),
        })
        .await
    else {
        panic!()
    };
    assert!(tokens.is_empty());
    assert!(
        !meta.usages.contains(&Usage::Project {
            path: project.clone()
        }),
        "{:?}",
        meta.usages
    );
    let unlink = Request::Unlink {
        name: "openai/prod".into(),
        project: project.clone(),
    };
    assert_eq!(h.call(unlink).await, Response::Unlinked(false));
    let r = reqwest::Client::new()
        .post(format!("{}/openai/v1/chat/completions", h.proxy_base()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let Response::Key { meta, .. } = h
        .call(Request::Show {
            name: "openai/prod".into(),
        })
        .await
    else {
        panic!()
    };
    let revoked = meta
        .history
        .iter()
        .filter(|e| e.kind == HistoryKind::TokenRevoked)
        .count();
    assert_eq!(revoked, 1);
    h.stop().await;
}

#[tokio::test]
async fn link_is_idempotent() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);
    let link = || Request::Link {
        name: "openai/prod".into(),
        project: "/p/app".into(),
    };
    let Response::Linked {
        token: t1,
        created: c1,
    } = h.call(link()).await
    else {
        panic!()
    };
    let Response::Linked {
        token: t2,
        created: c2,
    } = h.call(link()).await
    else {
        panic!()
    };
    assert!(c1);
    assert!(!c2);
    assert_eq!(t1, t2);

    let Response::Key { meta, tokens } = h
        .call(Request::Show {
            name: "openai/prod".into(),
        })
        .await
    else {
        panic!()
    };
    assert_eq!(tokens.len(), 1);
    assert_eq!(meta.usages.len(), 1);
    let issued = meta
        .history
        .iter()
        .filter(|e| e.kind == HistoryKind::TokenIssued)
        .count();
    assert_eq!(issued, 1);

    // 없는 키는 연결할 수 없다
    let Response::Error { message } = h
        .call(Request::Link {
            name: "openai/none".into(),
            project: "/p/app".into(),
        })
        .await
    else {
        panic!()
    };
    assert!(message.contains("openai/none"), "{message}");
    h.stop().await;
}

#[tokio::test]
async fn check_records_result_and_fills_github_expiry() {
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).insert_header(
            "github-authentication-token-expiration",
            "2027-01-31 00:00:00 UTC",
        ))
        .mount(&up)
        .await;
    mount_check(&up, 401).await;
    let h = start(&up.uri()).await;
    assert_eq!(
        h.call(add("github/ci", "ghp_x1234", true)).await,
        Response::Ok
    );
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);

    let resp = h.call(Request::Check { name: None }).await;
    assert!(!json(&resp).contains("ghp_x1234"));
    let Response::Checked(results) = resp else {
        panic!("{resp:?}")
    };
    let statuses: Vec<(&str, CheckStatus)> = results
        .iter()
        .map(|(n, r)| (n.as_str(), r.status))
        .collect();
    assert_eq!(
        statuses,
        [
            ("github/ci", CheckStatus::Ok),
            ("openai/prod", CheckStatus::Invalid)
        ]
    );

    let Response::Keys(keys) = h.call(Request::List).await else {
        panic!()
    };
    assert_eq!(
        keys[0].expires_at,
        Some(NaiveDate::from_ymd_opt(2027, 1, 31).unwrap())
    );
    assert_eq!(keys[0].last_check.as_ref().unwrap().status, CheckStatus::Ok);
    assert_eq!(
        keys[1].last_check.as_ref().unwrap().status,
        CheckStatus::Invalid
    );
    assert!(
        keys[1]
            .history
            .iter()
            .any(|e| e.kind == HistoryKind::Checked)
    );

    // 하나만, 그리고 없는 이름
    let Response::Checked(one) = h
        .call(Request::Check {
            name: Some("openai/prod".into()),
        })
        .await
    else {
        panic!()
    };
    assert_eq!(one.len(), 1);
    assert!(matches!(
        h.call(Request::Check {
            name: Some("openai/none".into())
        })
        .await,
        Response::Error { .. }
    ));
    h.stop().await;
}

#[tokio::test]
async fn socket_is_0600() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let sock = h.sock();
    assert_eq!(sock, h.dir.join("daemon.sock"));
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let dir_mode = std::fs::metadata(&h.dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    h.stop().await;
    assert!(!sock.exists(), "종료하면 소켓 파일을 지운다");
}

#[tokio::test]
async fn stale_socket_is_replaced() {
    let dir = tmp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    // 죽은 데몬이 남긴 소켓 파일: 파일은 있고 아무도 듣지 않는다.
    drop(std::os::unix::net::UnixListener::bind(dir.join("daemon.sock")).unwrap());
    assert!(dir.join("daemon.sock").exists());
    let handle = Daemon::with_services(
        dir.clone(),
        Arc::new(MemoryStore::default()),
        0,
        services("http://127.0.0.1:1"),
    )
    .spawn()
    .await
    .unwrap();
    let sock = handle.socket_path().to_path_buf();
    let resp = tokio::task::spawn_blocking(move || ipc::send(&sock, &Request::List))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp, Response::Keys(vec![]));
    handle.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn bad_json_gets_error_without_echo() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let sock = h.sock();
    let line = tokio::task::spawn_blocking(move || {
        let mut s = UnixStream::connect(&sock).unwrap();
        s.write_all(b"{\"op\":\"add\",\"name\":5,\"secret\":\"sk-real-leak\"}\n")
            .unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        line
    })
    .await
    .unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert!(matches!(resp, Response::Error { .. }), "{line}");
    assert!(!line.contains("sk-real"), "{line}");
    h.stop().await;
}

#[test]
fn request_debug_hides_secret() {
    let s = format!("{:?}", add("openai/prod", KEY, false));
    assert!(!s.contains("sk-real"), "{s}");
    assert!(s.contains("openai/prod"), "{s}");
}

#[test]
fn request_wire_format_is_tagged() {
    let v = serde_json::to_value(Request::Check { name: None }).unwrap();
    assert_eq!(v["op"], "check");
    let v = serde_json::to_value(Request::List).unwrap();
    assert_eq!(v["op"], "list");
}

#[test]
fn send_reports_daemon_not_running() {
    let missing = Path::new("/tmp/awd-missing-socket/daemon.sock");
    assert!(matches!(
        ipc::send(missing, &Request::List),
        Err(IpcError::DaemonNotRunning)
    ));
    // 파일은 있지만 아무도 듣지 않는 소켓 → 연결 거부
    let dir = tmp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("daemon.sock");
    drop(std::os::unix::net::UnixListener::bind(&p).unwrap());
    assert!(matches!(
        ipc::send(&p, &Request::List),
        Err(IpcError::DaemonNotRunning)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn second_daemon_on_same_home_is_refused() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    // 같은 포트: 포트 충돌보다 먼저 AlreadyRunning으로 알려야 한다.
    let port = h.handle.as_ref().unwrap().bound_proxy_addr().port();
    let second = Daemon::with_services(
        h.dir.clone(),
        Arc::new(MemoryStore::default()),
        port,
        services(&up.uri()),
    )
    .spawn()
    .await;
    assert!(matches!(
        second.err(),
        Some(apiward::daemon::DaemonError::AlreadyRunning(_))
    ));
    // 첫 데몬은 계속 동작한다
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    h.stop().await;
}

#[tokio::test]
async fn oversized_request_is_rejected() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let sock = h.sock();
    let line = tokio::task::spawn_blocking(move || {
        let mut s = UnixStream::connect(&sock).unwrap();
        let mut big = vec![b'x'; ipc::MAX_LINE + 10];
        big.push(b'\n');
        let _ = s.write_all(&big);
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        line
    })
    .await
    .unwrap();
    let resp: Response = serde_json::from_str(&line).unwrap();
    assert_eq!(resp, Response::error("요청이 너무 깁니다"));
    h.stop().await;
}

#[tokio::test]
async fn port_in_use_fails_without_leaving_socket() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let port = h.handle.as_ref().unwrap().bound_proxy_addr().port();
    let dir = tmp_dir();
    let r = Daemon::with_services(
        dir.clone(),
        Arc::new(MemoryStore::default()),
        port,
        services(&up.uri()),
    )
    .spawn()
    .await;
    assert!(matches!(
        r.err(),
        Some(apiward::daemon::DaemonError::Bind { .. })
    ));
    assert!(!dir.join("daemon.sock").exists());
    let _ = std::fs::remove_dir_all(&dir);
    h.stop().await;
}

#[tokio::test]
async fn unprobeable_socket_path_is_not_removed() {
    // 소켓 자리에 폴더가 있으면 connect가 거부/없음이 아닌 오류를 내므로 지우지 않는다.
    let dir = tmp_dir();
    std::fs::create_dir_all(dir.join("daemon.sock")).unwrap();
    let r = Daemon::with_services(
        dir.clone(),
        Arc::new(MemoryStore::default()),
        0,
        services("http://127.0.0.1:1"),
    )
    .spawn()
    .await;
    assert!(matches!(
        r.err(),
        Some(apiward::daemon::DaemonError::Socket { .. })
    ));
    assert!(dir.join("daemon.sock").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}
