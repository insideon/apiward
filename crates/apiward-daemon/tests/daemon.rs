use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apiward_daemon::calllog::{CallLog, CallRecord};
use apiward_daemon::config::DaemonConfig;
use apiward_daemon::daemon::{Daemon, DaemonHandle};
use apiward_daemon::ipc::{self, ExpiryEdit, IpcError, Request, Response};
use apiward_daemon::meta_store::MetaStore;
use apiward_daemon::model::{CheckStatus, HistoryKind, KeyName, Usage};
use apiward_daemon::paths::DaemonPaths;
use apiward_daemon::platform::current_uid;
use apiward_daemon::proxy::ServiceLookup;
use apiward_daemon::secret_store::{MemoryStore, SecretStore};
use apiward_daemon::services::builtin;
use apiward_daemon::stats::ProjectCount;
use apiward_daemon::tokens::TokenStore;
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
        tokio::task::spawn_blocking(move || {
            ipc::send_checked(&sock, Some(apiward_daemon::platform::current_uid()), &req)
        })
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

/// Temp `DaemonPaths` under `root`: data in `root/data`, socket in `root/run`.
/// The run directory is created here, as the installer does in production.
fn dp(root: &Path) -> DaemonPaths {
    std::fs::create_dir_all(root.join("run")).unwrap();
    DaemonPaths {
        data_dir: root.join("data"),
        run_dir: root.join("run"),
    }
}

/// Config allowing only the given uids, with an OS-chosen proxy port.
fn cfg(allowed: Vec<u32>, port: u16) -> DaemonConfig {
    DaemonConfig {
        allowed_uids: allowed,
        port,
    }
}

/// Config allowing the current user.
fn me(port: u16) -> DaemonConfig {
    cfg(vec![current_uid()], port)
}

fn tmp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    // Use a short path because of the Unix socket path length limit (104 bytes).
    let d = PathBuf::from(format!(
        "/tmp/awd-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Points the upstream of openai (and github) at `upstream`.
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
    start_with(upstream, me(0), |_, _| {}).await
}

/// Starts a daemon after `seed` has written data into its directories and store.
async fn start_with(
    upstream: &str,
    config: DaemonConfig,
    seed: impl FnOnce(&DaemonPaths, &MemoryStore),
) -> Harness {
    start_wrapped(upstream, config, seed, |m| m).await
}

/// Like `start_with`, but the daemon sees the store returned by `wrap`
/// (which wraps the harness's `MemoryStore`).
async fn start_wrapped(
    upstream: &str,
    config: DaemonConfig,
    seed: impl FnOnce(&DaemonPaths, &MemoryStore),
    wrap: impl FnOnce(Arc<MemoryStore>) -> Arc<dyn SecretStore>,
) -> Harness {
    let dir = tmp_dir();
    let secrets = Arc::new(MemoryStore::default());
    let paths = dp(&dir);
    seed(&paths, &secrets);
    let handle = Daemon::with_paths(paths, wrap(secrets.clone()), config, services(upstream))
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
        memo: "memo".into(),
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
    assert_eq!(
        h.secrets
            .get(apiward_daemon::platform::current_uid(), &name)
            .unwrap()
            .unwrap()
            .as_str(),
        KEY
    );

    let resp = h.call(Request::List).await;
    assert!(!json(&resp).contains("sk-real"), "{}", json(&resp));
    let Response::Keys(keys) = resp else {
        panic!("{resp:?}")
    };
    assert_eq!(keys.len(), 1);
    let k = &keys[0];
    assert_eq!(k.name, name);
    assert_eq!(k.hint, "1234");
    assert_eq!(k.memo, "memo");
    assert_eq!(k.last_check.as_ref().unwrap().status, CheckStatus::Ok);
    let kinds: Vec<HistoryKind> = k.history.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [HistoryKind::Added, HistoryKind::Checked]);

    // keys.toml does not hold the value either
    let text = std::fs::read_to_string(
        h.dir
            .join(format!("data/users/{}/keys.toml", current_uid())),
    )
    .unwrap();
    assert!(!text.contains("sk-real"));

    // Registering the same name again is an error
    let Response::Error { message } = h.call(add("openai/prod", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("already registered"), "{message}");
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
    assert!(message.contains("invalid (401)"), "{message}");
    assert!(!message.contains("sk-real"), "{message}");
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    let name = KeyName::parse("openai/prod").unwrap();
    assert!(
        h.secrets
            .get(apiward_daemon::platform::current_uid(), &name)
            .unwrap()
            .is_none()
    );
    h.stop().await;
}

#[tokio::test]
async fn add_rejects_unknown_service() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let Response::Error { message } = h.call(add("nosuch/x", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("unknown service: nosuch"), "{message}");
    assert!(message.contains("not supported yet"), "{message}");

    let Response::Error { message } = h.call(add("Bad Name", KEY, true)).await else {
        panic!()
    };
    assert!(message.contains("invalid key name"), "{message}");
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
    let Response::Linked { token, created, .. } = resp else {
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

    // Show: only the first 10 characters of the token; usage and history are kept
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

    // Unlink: the token no longer works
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
        ..
    } = h.call(link()).await
    else {
        panic!()
    };
    let Response::Linked {
        token: t2,
        created: c2,
        ..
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

    // A nonexistent key cannot be linked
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

    // Just one, and a name that does not exist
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
async fn socket_is_0666_and_peer_checked() {
    let up = MockServer::start().await;
    let dir = tmp_dir();
    let paths = dp(&dir);
    // The daemon must leave the installer-owned run directory alone.
    std::fs::set_permissions(&paths.run_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let handle = Daemon::with_paths(
        paths,
        Arc::new(MemoryStore::default()),
        me(0),
        services(&up.uri()),
    )
    .spawn()
    .await
    .unwrap();
    let sock = handle.socket_path().to_path_buf();
    assert_eq!(sock, dir.join("run/aw.sock"));
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o666);
    let dir_mode = std::fs::metadata(dir.join("run"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o755, "run_dir is not chmodded by the daemon");
    let data_mode = std::fs::metadata(dir.join("data"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(data_mode, 0o700);
    // Anyone may connect, but the peer uid decides: the current user is allowed.
    let s = sock.clone();
    let resp = tokio::task::spawn_blocking(move || {
        ipc::send_checked(
            &s,
            Some(apiward_daemon::platform::current_uid()),
            &Request::List,
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(resp, Response::Keys(vec![]));
    handle.shutdown().await;
    assert!(!sock.exists(), "the socket file is removed on shutdown");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn missing_run_dir_fails_startup() {
    let dir = tmp_dir();
    let paths = DaemonPaths {
        data_dir: dir.join("data"),
        run_dir: dir.join("run"),
    };
    let r = Daemon::with_paths(
        paths,
        Arc::new(MemoryStore::default()),
        me(0),
        services("http://127.0.0.1:1"),
    )
    .spawn()
    .await;
    let err = r.err().expect("startup must fail without run_dir");
    assert!(
        matches!(err, apiward_daemon::daemon::DaemonError::RunDirMissing(_)),
        "{err:?}"
    );
    assert!(err.to_string().contains("socket directory"), "{err}");
    assert!(
        !dir.join("run").exists(),
        "the daemon does not create run_dir"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn allowed_peer_works_end_to_end() {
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
    let name = KeyName::parse("openai/prod").unwrap();
    // The key is stored for the connecting peer.
    assert!(h.secrets.get(current_uid(), &name).unwrap().is_some());

    let project = PathBuf::from("/p/e2e");
    let resp = h
        .call(Request::Link {
            name: "openai/prod".into(),
            project: project.clone(),
        })
        .await;
    let Response::Linked {
        token,
        created,
        port,
    } = resp
    else {
        panic!("{resp:?}")
    };
    assert!(created);
    // Linked reports the proxy port the daemon actually bound.
    assert_eq!(port, h.handle.as_ref().unwrap().bound_proxy_addr().port());

    let r = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{port}/openai/v1/chat/completions"
        ))
        .bearer_auth(&token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);

    let Response::Calls(calls) = h
        .call(Request::Log {
            key: None,
            project: None,
            limit: 10,
        })
        .await
    else {
        panic!()
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].owner, current_uid());
    assert_eq!(calls[0].project, project);
    h.stop().await;
}

#[tokio::test]
async fn disallowed_peer_is_refused_before_reading() {
    let up = MockServer::start().await;
    mount_check(&up, 200).await;
    let foreign = current_uid() + 1;
    let h = start_with(&up.uri(), cfg(vec![foreign], 0), |_, _| {}).await;
    let refused = Response::error("this user is not allowed to use apiward");
    let reqs = vec![
        add("openai/prod", KEY, true),
        Request::List,
        Request::Show {
            name: "openai/prod".into(),
        },
        Request::Check { name: None },
        Request::Link {
            name: "openai/prod".into(),
            project: "/p/app".into(),
        },
        Request::Unlink {
            name: "openai/prod".into(),
            project: "/p/app".into(),
        },
        Request::Log {
            key: None,
            project: None,
            limit: 10,
        },
    ];
    for req in reqs {
        let resp = h.call(req).await;
        assert_eq!(resp, refused);
        assert!(!json(&resp).contains("sk-real"));
    }
    // Even an unparseable request gets the same refusal: nothing is read.
    let sock = h.sock();
    let line = tokio::task::spawn_blocking(move || {
        let mut s = UnixStream::connect(&sock).unwrap();
        let _ = s.write_all(b"not json\n");
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        line
    })
    .await
    .unwrap();
    assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), refused);

    // Nothing was stored for anyone.
    let name = KeyName::parse("openai/prod").unwrap();
    assert!(h.secrets.get(current_uid(), &name).unwrap().is_none());
    assert!(h.secrets.get(foreign, &name).unwrap().is_none());
    assert!(!h.dir.join("data/users").exists());
    let tokens = TokenStore::open(&h.dir.join("data")).unwrap();
    assert!(tokens.for_key(current_uid(), &name).is_empty());
    h.stop().await;
}

#[tokio::test]
async fn log_and_list_are_scoped_to_peer() {
    let up = MockServer::start().await;
    let mine = current_uid();
    let foreign = mine + 1000;
    let theirs = KeyName::parse("openai/theirs").unwrap();
    let h = start_with(&up.uri(), me(0), |paths, secrets| {
        secrets.set(foreign, &theirs, "sk-foreign-9999").unwrap();
        apiward_daemon::paths::ensure_dir(&paths.data_dir).unwrap();
        let mut tokens = TokenStore::open(&paths.data_dir).unwrap();
        tokens
            .issue(foreign, &theirs, Path::new("/p/foreign"))
            .unwrap();
        std::fs::create_dir_all(paths.user_dir(foreign)).unwrap();
        let mut meta = MetaStore::open(&paths.user_dir(foreign)).unwrap();
        meta.upsert(apiward_daemon::model::KeyMeta {
            name: theirs.clone(),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: "foreign".into(),
            hint: "9999".into(),
            usages: vec![],
            history: vec![],
            last_check: None,
            old_key_pending: false,
        })
        .unwrap();
        CallLog::open(&paths.data_dir)
            .unwrap()
            .append(&CallRecord {
                at: chrono::Utc::now(),
                owner: foreign,
                token: "aw_ph_abcd".into(),
                key: "openai/theirs".into(),
                project: "/p/foreign".into(),
                method: "POST".into(),
                path: "/v1/foreign".into(),
                status: 200,
                elapsed_ms: 1,
                refused: false,
            })
            .unwrap();
    })
    .await;

    // The current user's own data.
    assert_eq!(h.call(add("openai/mine", KEY, true)).await, Response::Ok);
    let Response::Linked { token, .. } = h
        .call(Request::Link {
            name: "openai/mine".into(),
            project: "/p/mine".into(),
        })
        .await
    else {
        panic!()
    };
    let r = reqwest::Client::new()
        .post(format!("{}/openai/v1/x", h.proxy_base()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let _ = r.status();

    let Response::Keys(keys) = h.call(Request::List).await else {
        panic!()
    };
    let names: Vec<String> = keys.iter().map(|k| k.name.to_string()).collect();
    assert_eq!(names, ["openai/mine"]);

    let resp = h
        .call(Request::Show {
            name: "openai/theirs".into(),
        })
        .await;
    let Response::Error { message } = &resp else {
        panic!("{resp:?}")
    };
    assert!(message.contains("not registered"), "{message}");

    // Linking the foreign key name is refused too: it is not registered for this peer.
    assert!(matches!(
        h.call(Request::Link {
            name: "openai/theirs".into(),
            project: "/p/x".into(),
        })
        .await,
        Response::Error { .. }
    ));

    let Response::Calls(calls) = h
        .call(Request::Log {
            key: None,
            project: None,
            limit: 100,
        })
        .await
    else {
        panic!()
    };
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls.iter().all(|c| c.owner == mine));
    assert_eq!(calls[0].key, "openai/mine");
    let Response::Calls(calls) = h
        .call(Request::Log {
            key: Some("openai/theirs".into()),
            project: None,
            limit: 100,
        })
        .await
    else {
        panic!()
    };
    assert!(calls.is_empty(), "{calls:?}");

    // The foreign user's data is untouched.
    assert_eq!(
        h.secrets.get(foreign, &theirs).unwrap().unwrap().as_str(),
        "sk-foreign-9999"
    );
    let meta = MetaStore::open(&h.dir.join(format!("data/users/{foreign}"))).unwrap();
    assert_eq!(meta.list().len(), 1);
    assert!(meta.get(&KeyName::parse("openai/mine").unwrap()).is_none());
    let mode = std::fs::metadata(h.dir.join(format!("data/users/{mine}")))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
    let mode = std::fs::metadata(h.dir.join("data/users"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
    h.stop().await;
}

#[tokio::test]
async fn stale_socket_is_replaced() {
    let dir = tmp_dir();
    let paths = dp(&dir);
    // Socket file left by a dead daemon: the file exists and nobody is listening.
    drop(std::os::unix::net::UnixListener::bind(dir.join("run/aw.sock")).unwrap());
    assert!(dir.join("run/aw.sock").exists());
    let handle = Daemon::with_paths(
        paths,
        Arc::new(MemoryStore::default()),
        me(0),
        services("http://127.0.0.1:1"),
    )
    .spawn()
    .await
    .unwrap();
    let sock = handle.socket_path().to_path_buf();
    let resp = tokio::task::spawn_blocking(move || {
        ipc::send_checked(
            &sock,
            Some(apiward_daemon::platform::current_uid()),
            &Request::List,
        )
    })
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
    let missing = Path::new("/tmp/awd-missing-socket/aw.sock");
    assert!(matches!(
        ipc::send_checked(
            missing,
            Some(apiward_daemon::platform::current_uid()),
            &Request::List
        ),
        Err(IpcError::DaemonNotRunning)
    ));
    // A socket file that exists but nobody listens on -> connection refused
    let dir = tmp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("aw.sock");
    drop(std::os::unix::net::UnixListener::bind(&p).unwrap());
    assert!(matches!(
        ipc::send_checked(
            &p,
            Some(apiward_daemon::platform::current_uid()),
            &Request::List
        ),
        Err(IpcError::DaemonNotRunning)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn second_daemon_on_same_home_is_refused() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    // Same port: must report AlreadyRunning before a port conflict.
    let port = h.handle.as_ref().unwrap().bound_proxy_addr().port();
    let second = Daemon::with_paths(
        dp(&h.dir),
        Arc::new(MemoryStore::default()),
        me(port),
        services(&up.uri()),
    )
    .spawn()
    .await;
    assert!(matches!(
        second.err(),
        Some(apiward_daemon::daemon::DaemonError::AlreadyRunning(_))
    ));
    // The first daemon keeps working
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
    assert_eq!(resp, Response::error("request too long"));
    h.stop().await;
}

#[tokio::test]
async fn port_in_use_fails_without_leaving_socket() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let port = h.handle.as_ref().unwrap().bound_proxy_addr().port();
    let dir = tmp_dir();
    let r = Daemon::with_paths(
        dp(&dir),
        Arc::new(MemoryStore::default()),
        me(port),
        services(&up.uri()),
    )
    .spawn()
    .await;
    assert!(matches!(
        r.err(),
        Some(apiward_daemon::daemon::DaemonError::Bind { .. })
    ));
    assert!(!dir.join("run/aw.sock").exists());
    let _ = std::fs::remove_dir_all(&dir);
    h.stop().await;
}

#[tokio::test]
async fn unprobeable_socket_path_is_not_removed() {
    // If a directory sits where the socket should be, connect fails with an error other than refused/not-found, so it is not removed.
    let dir = tmp_dir();
    std::fs::create_dir_all(dir.join("run/aw.sock")).unwrap();
    let r = Daemon::with_paths(
        dp(&dir),
        Arc::new(MemoryStore::default()),
        me(0),
        services("http://127.0.0.1:1"),
    )
    .spawn()
    .await;
    assert!(matches!(
        r.err(),
        Some(apiward_daemon::daemon::DaemonError::Socket { .. })
    ));
    assert!(dir.join("run/aw.sock").is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Rotate ----

const OLD: &str = "sk-old-1111";
const NEW: &str = "sk-new-2222";

fn rotate(name: &str, secret: &str, skip_check: bool) -> Request {
    Request::Rotate {
        name: name.into(),
        secret: zeroize::Zeroizing::new(secret.to_string()),
        expires_at: None,
        skip_check,
    }
}

fn today() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

fn err_of(r: Response) -> String {
    match r {
        Response::Error { message } => message,
        other => panic!("expected an error, got {other:?}"),
    }
}

/// Key check for `key`: GET /v1/models answers `status`.
async fn mount_check_for(up: &MockServer, key: &str, status: u16) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {key}").as_str()))
        .respond_with(ResponseTemplate::new(status))
        .mount(up)
        .await;
}

/// POST /v1/echo answers with which key it received.
async fn mount_echo(up: &MockServer) {
    for (key, body) in [(OLD, "old"), (NEW, "new")] {
        Mock::given(method("POST"))
            .and(path("/v1/echo"))
            .and(header("authorization", format!("Bearer {key}").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(up)
            .await;
    }
}

async fn link_token(h: &Harness, name: &str) -> String {
    let resp = h
        .call(Request::Link {
            name: name.into(),
            project: "/p/app".into(),
        })
        .await;
    let Response::Linked { token, .. } = resp else {
        panic!("{resp:?}")
    };
    token
}

/// Which key the upstream received for a proxied call with `token`.
async fn proxied_key(h: &Harness, token: &str) -> String {
    reqwest::Client::new()
        .post(format!("{}/openai/v1/echo", h.proxy_base()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

async fn show_meta(h: &Harness, name: &str) -> apiward_daemon::model::KeyMeta {
    let resp = h.call(Request::Show { name: name.into() }).await;
    let Response::Key { meta, .. } = resp else {
        panic!("{resp:?}")
    };
    meta
}

fn stored(h: &Harness, name: &str) -> Option<String> {
    h.secrets
        .get(current_uid(), &KeyName::parse(name).unwrap())
        .unwrap()
        .map(|v| v.to_string())
}

#[tokio::test]
async fn rotate_replaces_key_and_keeps_tokens() {
    let up = MockServer::start().await;
    mount_check_for(&up, NEW, 200).await;
    mount_echo(&up).await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let token = link_token(&h, "openai/prod").await;
    assert_eq!(proxied_key(&h, &token).await, "old");
    assert!(!show_meta(&h, "openai/prod").await.old_key_pending);

    let resp = h.call(rotate("openai/prod", NEW, false)).await;
    assert_eq!(resp, Response::Ok);

    // Same placeholder token, new real key.
    assert_eq!(proxied_key(&h, &token).await, "new");
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(NEW));

    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.hint, "2222");
    assert_eq!(meta.issued_at, today());
    assert_eq!(meta.expires_at, None);
    assert!(meta.old_key_pending);
    assert_eq!(meta.last_check.as_ref().unwrap().status, CheckStatus::Ok);
    assert_eq!(meta.memo, "memo");
    assert_eq!(
        meta.usages,
        vec![Usage::Project {
            path: "/p/app".into()
        }]
    );
    let kinds: Vec<HistoryKind> = meta.history.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            HistoryKind::Added,
            HistoryKind::TokenIssued,
            HistoryKind::Rotated,
            HistoryKind::Checked
        ]
    );
    let rotated = meta
        .history
        .iter()
        .find(|e| e.kind == HistoryKind::Rotated)
        .unwrap();
    assert_eq!(rotated.detail, "rotated");
    let text = serde_json::to_string(&meta).unwrap();
    assert!(!text.contains(NEW) && !text.contains(OLD), "{text}");
    h.stop().await;
}

#[tokio::test]
async fn rotate_skip_check_ends_with_rotated_and_takes_given_expiry() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let mut req = add("openai/prod", OLD, true);
    if let Request::Add { expires_at, .. } = &mut req {
        *expires_at = NaiveDate::from_ymd_opt(2027, 1, 1);
    }
    assert_eq!(h.call(req).await, Response::Ok);

    // No expiry given: the old expiry is not carried over.
    assert_eq!(h.call(rotate("openai/prod", NEW, true)).await, Response::Ok);
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.expires_at, None);
    assert_eq!(meta.last_check, None);
    assert_eq!(meta.history.last().unwrap().kind, HistoryKind::Rotated);

    let expiry = NaiveDate::from_ymd_opt(2027, 6, 30);
    let req = Request::Rotate {
        name: "openai/prod".into(),
        secret: zeroize::Zeroizing::new("sk-third-3333".into()),
        expires_at: expiry,
        skip_check: true,
    };
    assert_eq!(h.call(req).await, Response::Ok);
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.expires_at, expiry);
    assert_eq!(meta.hint, "3333");
    h.stop().await;
}

#[tokio::test]
async fn rotate_check_failure_keeps_old_key() {
    let up = MockServer::start().await;
    mount_check_for(&up, NEW, 401).await;
    mount_echo(&up).await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let token = link_token(&h, "openai/prod").await;
    let before = show_meta(&h, "openai/prod").await;

    let msg = err_of(h.call(rotate("openai/prod", NEW, false)).await);
    assert!(
        msg.starts_with("key check failed, not rotated (openai/prod): "),
        "{msg}"
    );
    assert!(!msg.contains(NEW), "{msg}");

    assert_eq!(proxied_key(&h, &token).await, "old");
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(OLD));
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

/// Wraps a `MemoryStore`; `set` fails once it has succeeded `ok_sets` times.
struct FailingSetStore {
    inner: Arc<MemoryStore>,
    ok_sets: usize,
    sets: AtomicUsize,
}

impl SecretStore for FailingSetStore {
    fn get(
        &self,
        owner: u32,
        name: &KeyName,
    ) -> Result<Option<zeroize::Zeroizing<String>>, apiward_daemon::secret_store::StoreError> {
        self.inner.get(owner, name)
    }
    fn set(
        &self,
        owner: u32,
        name: &KeyName,
        value: &str,
    ) -> Result<(), apiward_daemon::secret_store::StoreError> {
        if self.sets.fetch_add(1, Ordering::SeqCst) >= self.ok_sets {
            return Err(apiward_daemon::secret_store::StoreError::Io(
                std::io::Error::other("disk full"),
            ));
        }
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

#[tokio::test]
async fn rotate_store_failure_keeps_old_key() {
    let up = MockServer::start().await;
    mount_echo(&up).await;
    let h = start_wrapped(
        &up.uri(),
        me(0),
        |_, _| {},
        |inner| {
            Arc::new(FailingSetStore {
                inner,
                ok_sets: 1,
                sets: AtomicUsize::new(0),
            })
        },
    )
    .await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let token = link_token(&h, "openai/prod").await;
    let before = show_meta(&h, "openai/prod").await;

    let msg = err_of(h.call(rotate("openai/prod", NEW, true)).await);
    assert!(msg.contains("could not store key"), "{msg}");
    assert!(!msg.contains(NEW), "{msg}");

    assert_eq!(proxied_key(&h, &token).await, "old");
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(OLD));
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

#[tokio::test]
async fn rotate_same_key_is_refused() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let before = show_meta(&h, "openai/prod").await;
    let msg = err_of(h.call(rotate("openai/prod", OLD, true)).await);
    assert_eq!(msg, "the new key is the same as the current key");
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

#[tokio::test]
async fn rotate_unknown_key_is_refused() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    let msg = err_of(h.call(rotate("openai/nope", NEW, true)).await);
    assert_eq!(msg, "key not registered: openai/nope");
    assert_eq!(stored(&h, "openai/nope"), None);
    h.stop().await;
}

#[tokio::test]
async fn rejects_key_that_cannot_be_a_header() {
    const BAD: &str = "sk-abc\ndef";
    const MSG: &str = "key contains characters that cannot be sent to the service (check for line breaks or spaces)";
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;

    let msg = err_of(h.call(add("openai/bad", BAD, true)).await);
    assert_eq!(msg, MSG);
    assert_eq!(stored(&h, "openai/bad"), None);
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));

    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let before = show_meta(&h, "openai/prod").await;
    let msg = err_of(h.call(rotate("openai/prod", BAD, true)).await);
    assert_eq!(msg, MSG);
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(OLD));
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

#[tokio::test]
async fn mark_old_key_revoked_clears_flag_once() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    assert_eq!(h.call(rotate("openai/prod", NEW, true)).await, Response::Ok);
    assert!(show_meta(&h, "openai/prod").await.old_key_pending);

    let mark = || Request::MarkOldKeyRevoked {
        name: "openai/prod".into(),
    };
    assert_eq!(h.call(mark()).await, Response::Ok);
    assert_eq!(h.call(mark()).await, Response::Ok);

    let meta = show_meta(&h, "openai/prod").await;
    assert!(!meta.old_key_pending);
    let revoked: Vec<_> = meta
        .history
        .iter()
        .filter(|e| e.kind == HistoryKind::OldKeyRevoked)
        .collect();
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].detail, "old key revoked");
    assert_eq!(
        meta.history.last().unwrap().kind,
        HistoryKind::OldKeyRevoked
    );

    let msg = err_of(
        h.call(Request::MarkOldKeyRevoked {
            name: "openai/nope".into(),
        })
        .await,
    );
    assert_eq!(msg, "key not registered: openai/nope");
    h.stop().await;
}

#[tokio::test]
async fn rotate_metadata_failure_restores_old_key() {
    let up = MockServer::start().await;
    mount_echo(&up).await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let token = link_token(&h, "openai/prod").await;
    let before = show_meta(&h, "openai/prod").await;

    // keys.toml cannot be rewritten while the user directory is read-only.
    let user_dir = h.dir.join(format!("data/users/{}", current_uid()));
    let Some(guard) = read_only(user_dir) else {
        h.stop().await;
        return;
    };
    let resp = h.call(rotate("openai/prod", NEW, true)).await;
    drop(guard);

    let msg = err_of(resp);
    assert!(!msg.contains(NEW), "{msg}");
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(OLD));
    assert_eq!(proxied_key(&h, &token).await, "old");
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

// ---- Edit ----

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn edit(
    name: &str,
    issued_at: Option<NaiveDate>,
    expires_at: ExpiryEdit,
    memo: Option<&str>,
) -> Request {
    Request::Edit {
        name: name.into(),
        issued_at,
        expires_at,
        memo: memo.map(String::from),
    }
}

fn edited_details(meta: &apiward_daemon::model::KeyMeta) -> Vec<String> {
    meta.history
        .iter()
        .filter(|e| e.kind == HistoryKind::Edited)
        .map(|e| e.detail.clone())
        .collect()
}

#[tokio::test]
async fn edit_changes_only_given_fields() {
    let h = start("http://127.0.0.1:1").await;
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);
    let resp = h
        .call(edit(
            "openai/prod",
            Some(d(2026, 11, 1)),
            ExpiryEdit::Set(d(2027, 1, 1)),
            None,
        ))
        .await;
    assert_eq!(resp, Response::Ok);
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.issued_at, d(2026, 11, 1));
    assert_eq!(meta.expires_at, Some(d(2027, 1, 1)));
    assert_eq!(meta.memo, "memo");
    assert_eq!(edited_details(&meta), ["issued_at, expires_at"]);

    // Memo only; dates stay.
    assert_eq!(
        h.call(edit(
            "openai/prod",
            None,
            ExpiryEdit::Keep,
            Some("new memo")
        ))
        .await,
        Response::Ok
    );
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.issued_at, d(2026, 11, 1));
    assert_eq!(meta.expires_at, Some(d(2027, 1, 1)));
    assert_eq!(meta.memo, "new memo");
    assert_eq!(edited_details(&meta), ["issued_at, expires_at", "memo"]);

    // Memo is counted in characters, not bytes.
    let ok = "가".repeat(1000);
    assert_eq!(
        h.call(edit("openai/prod", None, ExpiryEdit::Keep, Some(&ok)))
            .await,
        Response::Ok
    );
    let long = "가".repeat(1001);
    let e = err_of(
        h.call(edit("openai/prod", None, ExpiryEdit::Keep, Some(&long)))
            .await,
    );
    assert_eq!(e, "memo is too long (max 1000 characters)");
    assert_eq!(show_meta(&h, "openai/prod").await.memo, ok);
    h.stop().await;
}

#[tokio::test]
async fn edit_clear_expiry() {
    let h = start("http://127.0.0.1:1").await;
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);
    h.call(edit(
        "openai/prod",
        None,
        ExpiryEdit::Set(d(2027, 1, 1)),
        None,
    ))
    .await;
    assert_eq!(
        h.call(edit("openai/prod", None, ExpiryEdit::Clear, None))
            .await,
        Response::Ok
    );
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.expires_at, None);
    assert_eq!(edited_details(&meta), ["expires_at", "expires_at"]);
    h.stop().await;
}

#[tokio::test]
async fn edit_no_change_records_nothing() {
    let h = start("http://127.0.0.1:1").await;
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);
    let before = show_meta(&h, "openai/prod").await;
    // Nothing given, and values equal to the current ones.
    assert_eq!(
        h.call(edit("openai/prod", None, ExpiryEdit::Keep, None))
            .await,
        Response::Ok
    );
    assert_eq!(
        h.call(edit(
            "openai/prod",
            Some(before.issued_at),
            ExpiryEdit::Clear,
            Some("memo")
        ))
        .await,
        Response::Ok
    );
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

#[tokio::test]
async fn edit_rejects_issue_after_expiry() {
    let h = start("http://127.0.0.1:1").await;
    assert_eq!(h.call(add("openai/prod", KEY, true)).await, Response::Ok);
    h.call(edit(
        "openai/prod",
        None,
        ExpiryEdit::Set(d(2027, 1, 1)),
        None,
    ))
    .await;
    let before = show_meta(&h, "openai/prod").await;
    let msg = "the issue date is after the expiry date";
    // Issue date past the stored expiry.
    let e = err_of(
        h.call(edit(
            "openai/prod",
            Some(d(2027, 2, 1)),
            ExpiryEdit::Keep,
            None,
        ))
        .await,
    );
    assert_eq!(e, msg);
    // Expiry before the stored issue date (2026-12-03).
    let e = err_of(
        h.call(edit(
            "openai/prod",
            None,
            ExpiryEdit::Set(d(2026, 1, 1)),
            None,
        ))
        .await,
    );
    assert_eq!(e, msg);
    // Both given, inconsistent; memo is not applied either.
    let e = err_of(
        h.call(edit(
            "openai/prod",
            Some(d(2027, 5, 1)),
            ExpiryEdit::Set(d(2027, 4, 1)),
            Some("x"),
        ))
        .await,
    );
    assert_eq!(e, msg);
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    h.stop().await;
}

/// Seeds `openai/prod` for the current user with metadata written by hand.
fn seed_key(
    paths: &DaemonPaths,
    secrets: &MemoryStore,
    issued_at: NaiveDate,
    expires_at: Option<NaiveDate>,
    usages: Vec<Usage>,
) {
    let name = KeyName::parse("openai/prod").unwrap();
    secrets.set(current_uid(), &name, OLD).unwrap();
    std::fs::create_dir_all(paths.user_dir(current_uid())).unwrap();
    let mut meta = MetaStore::open(&paths.user_dir(current_uid())).unwrap();
    meta.upsert(apiward_daemon::model::KeyMeta {
        name,
        issued_at,
        expires_at,
        memo: "memo".into(),
        hint: "1111".into(),
        usages,
        history: vec![],
        last_check: None,
        old_key_pending: false,
    })
    .unwrap();
}

#[tokio::test]
async fn edit_memo_only_works_on_inconsistent_legacy_dates() {
    let h = start_with("http://127.0.0.1:1", me(0), |paths, secrets| {
        // Written before the date check existed: issued after it expired.
        seed_key(paths, secrets, d(2027, 3, 1), Some(d(2027, 1, 1)), vec![]);
    })
    .await;
    let msg = "the issue date is after the expiry date";
    // Memo only, and dates given equal to the stored ones: no date changes, no date check.
    assert_eq!(
        h.call(edit(
            "openai/prod",
            None,
            ExpiryEdit::Keep,
            Some("new memo")
        ))
        .await,
        Response::Ok
    );
    assert_eq!(
        h.call(edit(
            "openai/prod",
            Some(d(2027, 3, 1)),
            ExpiryEdit::Set(d(2027, 1, 1)),
            Some("again")
        ))
        .await,
        Response::Ok
    );
    let meta = show_meta(&h, "openai/prod").await;
    assert_eq!(meta.memo, "again");
    assert_eq!(edited_details(&meta), ["memo", "memo"]);
    // A date change that leaves them inconsistent is still refused.
    let e = err_of(
        h.call(edit(
            "openai/prod",
            None,
            ExpiryEdit::Set(d(2027, 2, 1)),
            None,
        ))
        .await,
    );
    assert_eq!(e, msg);
    // A date change that fixes them is accepted.
    assert_eq!(
        h.call(edit(
            "openai/prod",
            Some(d(2026, 12, 1)),
            ExpiryEdit::Keep,
            None
        ))
        .await,
        Response::Ok
    );
    h.stop().await;
}

#[tokio::test]
async fn add_rejects_expiry_before_issue_date() {
    let h = start("http://127.0.0.1:1").await;
    let req = |expires_at| Request::Add {
        name: "openai/prod".into(),
        secret: zeroize::Zeroizing::new(KEY.to_string()),
        issued_at: d(2026, 12, 3),
        expires_at: Some(expires_at),
        memo: String::new(),
        skip_check: true,
    };
    let e = err_of(h.call(req(d(2026, 12, 2))).await);
    assert_eq!(e, "the issue date is after the expiry date");
    assert_eq!(stored(&h, "openai/prod"), None);
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    // The same day is fine.
    assert_eq!(h.call(req(d(2026, 12, 3))).await, Response::Ok);
    h.stop().await;
}

#[tokio::test]
async fn rotate_rejects_expiry_before_today() {
    let h = start("http://127.0.0.1:1").await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let before = show_meta(&h, "openai/prod").await;
    let req = |expires_at| Request::Rotate {
        name: "openai/prod".into(),
        secret: zeroize::Zeroizing::new(NEW.to_string()),
        expires_at: Some(expires_at),
        skip_check: true,
    };
    let e = err_of(h.call(req(today() - chrono::Duration::days(1))).await);
    assert_eq!(e, "the issue date is after the expiry date");
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(OLD));
    assert_eq!(show_meta(&h, "openai/prod").await, before);
    // Expiring a year from now is fine.
    assert_eq!(
        h.call(req(today() + chrono::Duration::days(365))).await,
        Response::Ok
    );
    assert_eq!(stored(&h, "openai/prod").as_deref(), Some(NEW));
    h.stop().await;
}

#[tokio::test]
async fn edit_unknown_key_is_refused() {
    let h = start("http://127.0.0.1:1").await;
    let e = err_of(
        h.call(edit("openai/none", None, ExpiryEdit::Keep, Some("x")))
            .await,
    );
    assert!(e.contains("not registered"), "{e}");
    h.stop().await;
}

#[test]
fn edit_wire_format() {
    let req: Request =
        serde_json::from_str(r#"{"op":"edit","name":"openai/prod","issued_at":null,"memo":null}"#)
            .unwrap();
    let Request::Edit { expires_at, .. } = req else {
        panic!()
    };
    assert_eq!(expires_at, ExpiryEdit::Keep);
    for (edit, wire) in [
        (ExpiryEdit::Keep, r#""keep""#),
        (ExpiryEdit::Clear, r#""clear""#),
        (ExpiryEdit::Set(d(2027, 1, 1)), r#"{"set":"2027-01-01"}"#),
    ] {
        assert_eq!(serde_json::to_string(&edit).unwrap(), wire);
        assert_eq!(serde_json::from_str::<ExpiryEdit>(wire).unwrap(), edit);
    }
}

fn remove(name: &str) -> Request {
    Request::Remove { name: name.into() }
}

async fn status_via(h: &Harness, token: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{}/openai/v1/echo", h.proxy_base()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn remove_revokes_tokens_and_lists_projects() {
    let up = MockServer::start().await;
    mount_echo(&up).await;
    let h = start(&up.uri()).await;
    let name = KeyName::parse("openai/prod").unwrap();
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    let mut tokens = vec![];
    for p in ["/p/zeta", "/p/alpha"] {
        let Response::Linked { token, .. } = h
            .call(Request::Link {
                name: "openai/prod".into(),
                project: p.into(),
            })
            .await
        else {
            panic!()
        };
        tokens.push(token);
    }
    assert_eq!(status_via(&h, &tokens[0]).await, 200);

    let r = h.call(remove("openai/prod")).await;
    assert_eq!(
        r,
        Response::Removed {
            projects: vec!["/p/alpha".into(), "/p/zeta".into()]
        }
    );
    for t in &tokens {
        assert_eq!(status_via(&h, t).await, 401);
    }
    assert!(
        h.secrets
            .get(apiward_daemon::platform::current_uid(), &name)
            .unwrap()
            .is_none()
    );
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    // The name is free again.
    assert_eq!(h.call(add("openai/prod", NEW, true)).await, Response::Ok);
    // Removing a key whose tokens were already revoked reports no projects.
    link_token(&h, "openai/prod").await;
    h.call(Request::Unlink {
        name: "openai/prod".into(),
        project: "/p/app".into(),
    })
    .await;
    assert_eq!(
        h.call(remove("openai/prod")).await,
        Response::Removed { projects: vec![] }
    );
    h.stop().await;
}

#[tokio::test]
async fn remove_reports_usage_projects_when_tokens_are_already_gone() {
    // Shape of a retry after a failed remove: the tokens were revoked, the metadata
    // (with its usages) is still there.
    let h = start_with("http://127.0.0.1:1", me(0), |paths, secrets| {
        let usages = vec![
            Usage::Project {
                path: "/p/zeta".into(),
            },
            Usage::Note {
                text: "shared drive".into(),
            },
            Usage::Project {
                path: "/p/alpha".into(),
            },
        ];
        seed_key(paths, secrets, d(2026, 12, 3), None, usages);
    })
    .await;
    // A live token for one of them too: reported once.
    let _ = h
        .call(Request::Link {
            name: "openai/prod".into(),
            project: "/p/alpha".into(),
        })
        .await;
    assert_eq!(
        h.call(remove("openai/prod")).await,
        Response::Removed {
            projects: vec!["/p/alpha".into(), "/p/zeta".into()]
        }
    );
    assert_eq!(h.call(Request::List).await, Response::Keys(vec![]));
    h.stop().await;
}

#[tokio::test]
async fn remove_keeps_other_owner_and_other_keys() {
    let up = MockServer::start().await;
    let foreign = current_uid() + 1000;
    let theirs = KeyName::parse("openai/prod").unwrap();
    let foreign_token = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let ft = foreign_token.clone();
    let h = start_with(&up.uri(), me(0), |paths, secrets| {
        secrets.set(foreign, &theirs, "sk-foreign-9999").unwrap();
        apiward_daemon::paths::ensure_dir(&paths.data_dir).unwrap();
        let mut tokens = TokenStore::open(&paths.data_dir).unwrap();
        *ft.lock().unwrap() = tokens
            .issue(foreign, &theirs, Path::new("/p/foreign"))
            .unwrap()
            .token;
        std::fs::create_dir_all(paths.user_dir(foreign)).unwrap();
        let mut meta = MetaStore::open(&paths.user_dir(foreign)).unwrap();
        meta.upsert(apiward_daemon::model::KeyMeta {
            name: theirs.clone(),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: "foreign".into(),
            hint: "9999".into(),
            usages: vec![],
            history: vec![],
            last_check: None,
            old_key_pending: false,
        })
        .unwrap();
    })
    .await;
    assert_eq!(h.call(add("openai/prod", OLD, true)).await, Response::Ok);
    assert_eq!(h.call(add("openai/other", NEW, true)).await, Response::Ok);
    let other_token = {
        let Response::Linked { token, .. } = h
            .call(Request::Link {
                name: "openai/other".into(),
                project: "/p/other".into(),
            })
            .await
        else {
            panic!()
        };
        token
    };
    h.call(Request::Link {
        name: "openai/prod".into(),
        project: "/p/mine".into(),
    })
    .await;

    assert_eq!(
        h.call(remove("openai/prod")).await,
        Response::Removed {
            projects: vec!["/p/mine".into()]
        }
    );
    // The other key of this owner stays, with its token and value.
    let Response::Keys(keys) = h.call(Request::List).await else {
        panic!()
    };
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].name.to_string(), "openai/other");
    assert!(
        h.secrets
            .get(current_uid(), &KeyName::parse("openai/other").unwrap())
            .unwrap()
            .is_some()
    );
    assert_ne!(status_via(&h, &other_token).await, 401);
    // The foreign owner's key of the same name stays.
    assert!(h.secrets.get(foreign, &theirs).unwrap().is_some());
    let foreign_token = foreign_token.lock().unwrap().clone();
    assert_ne!(status_via(&h, &foreign_token).await, 401);
    h.stop().await;
}

#[tokio::test]
async fn remove_unknown_key_is_refused() {
    let h = start("http://127.0.0.1:1").await;
    let e = err_of(h.call(remove("openai/none")).await);
    assert!(e.contains("not registered"), "{e}");
    h.stop().await;
}

#[tokio::test]
async fn stats_are_scoped_to_peer() {
    let up = MockServer::start().await;
    let mine = current_uid();
    let foreign = mine + 1000;
    let h = start_with(&up.uri(), me(0), |paths, _secrets| {
        let log = CallLog::open(&paths.data_dir).unwrap();
        let rec = |owner: u32, key: &str, status: u16, refused: bool, project: &str| CallRecord {
            at: chrono::Utc::now(),
            owner,
            token: "aw_ph_abcd".into(),
            key: key.into(),
            project: project.into(),
            method: "POST".into(),
            path: "/v1/x".into(),
            status,
            elapsed_ms: 1,
            refused,
        };
        log.append(&rec(foreign, "openai/mine", 429, true, "/p/foreign"))
            .unwrap();
        log.append(&rec(mine, "openai/mine", 200, false, "/p/a"))
            .unwrap();
        log.append(&rec(mine, "openai/mine", 429, true, "/p/b"))
            .unwrap();
        log.append(&rec(mine, "openai/mine", 429, true, "/p/a"))
            .unwrap();
        log.append(&rec(mine, "openai/mine", 429, false, "/p/a"))
            .unwrap();
        log.append(&rec(mine, "openai/gone", 200, false, "/p/a"))
            .unwrap();
    })
    .await;
    assert_eq!(h.call(add("openai/mine", KEY, true)).await, Response::Ok);
    assert_eq!(h.call(add("anthropic/idle", KEY, true)).await, Response::Ok);

    let Response::Stats(stats) = h.call(Request::Stats { days: 3 }).await else {
        panic!()
    };
    let names: Vec<&str> = stats.iter().map(|k| k.key.as_str()).collect();
    assert_eq!(names, ["anthropic/idle", "openai/mine"]);
    assert!(stats.iter().all(|k| k.days.len() == 3));
    let today = chrono::Utc::now().date_naive();
    let m = &stats[1].days[2];
    // Allow for the date rolling over during the test.
    if m.date == today {
        assert_eq!(
            (m.calls, m.rate_limited, m.upstream_rate_limited),
            (4, 2, 1)
        );
        assert_eq!(
            m.rate_limited_projects,
            [
                ProjectCount {
                    project: "/p/a".into(),
                    count: 1
                },
                ProjectCount {
                    project: "/p/b".into(),
                    count: 1
                },
            ]
        );
    }
    assert!(stats[0].days.iter().all(|d| d.calls == 0));
    h.stop().await;
}

#[tokio::test]
async fn stats_days_out_of_range() {
    let up = MockServer::start().await;
    let h = start(&up.uri()).await;
    for days in [0, 31] {
        let resp = h.call(Request::Stats { days }).await;
        let Response::Error { message } = &resp else {
            panic!("{resp:?}")
        };
        assert_eq!(message, "days must be between 1 and 30");
    }
    assert!(matches!(
        h.call(Request::Stats { days: 30 }).await,
        Response::Stats(_)
    ));
    h.stop().await;
}

// ---- Check all ----

/// Restores a directory's mode on drop, so a failed assertion does not leave it read-only.
struct ModeGuard {
    dir: PathBuf,
    mode: u32,
}

impl Drop for ModeGuard {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(self.mode));
    }
}

/// Makes `dir` read-only until the guard drops. `None` when running as root,
/// which ignores the mode.
fn read_only(dir: PathBuf) -> Option<ModeGuard> {
    if current_uid() == 0 {
        eprintln!("skipped: root ignores directory permissions");
        return None;
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    Some(ModeGuard { dir, mode: 0o700 })
}

/// Any key check answers 200 after `delay`.
async fn mount_slow_check(up: &MockServer, delay: std::time::Duration) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_delay(delay))
        .mount(up)
        .await;
}

fn check_all() -> Request {
    Request::Check { name: None }
}

#[tokio::test]
async fn check_all_continues_after_one_save_failure() {
    let up = MockServer::start().await;
    mount_check(&up, 200).await;
    let h = start(&up.uri()).await;
    assert_eq!(h.call(add("openai/a", KEY, true)).await, Response::Ok);
    assert_eq!(h.call(add("openai/b", KEY, true)).await, Response::Ok);

    let user_dir = h.dir.join(format!("data/users/{}", current_uid()));
    let Some(guard) = read_only(user_dir) else {
        h.stop().await;
        return;
    };
    let resp = h.call(check_all()).await;
    drop(guard);

    let Response::Checked(results) = resp else {
        panic!("{resp:?}")
    };
    let names: Vec<&str> = results.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["openai/a", "openai/b"]);
    // The real result is kept; the message says it was not saved.
    for (_, r) in &results {
        assert_eq!(r.status, CheckStatus::Ok);
        assert_eq!(r.message, "ok; could not save check result");
    }
    h.stop().await;
}

#[tokio::test]
async fn check_all_skips_key_removed_midway() {
    let up = MockServer::start().await;
    mount_slow_check(&up, std::time::Duration::from_secs(2)).await;
    let h = Arc::new(start(&up.uri()).await);
    assert_eq!(h.call(add("openai/a", KEY, true)).await, Response::Ok);
    assert_eq!(h.call(add("openai/b", KEY, true)).await, Response::Ok);

    let checker = {
        let h = h.clone();
        tokio::spawn(async move { h.call(check_all()).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    // openai/a is being checked; openai/b is not reached yet.
    assert_eq!(
        h.call(remove("openai/b")).await,
        Response::Removed { projects: vec![] }
    );

    let resp = checker.await.unwrap();
    let Response::Checked(results) = resp else {
        panic!("{resp:?}")
    };
    let names: Vec<&str> = results.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["openai/a"]);
    assert_eq!(results[0].1.status, CheckStatus::Ok);
    Arc::try_unwrap(h).ok().unwrap().stop().await;
}

#[tokio::test]
async fn check_all_does_not_block_other_requests() {
    let up = MockServer::start().await;
    mount_slow_check(&up, std::time::Duration::from_secs(2)).await;
    let h = Arc::new(start(&up.uri()).await);
    for n in ["openai/a", "openai/b", "openai/c"] {
        assert_eq!(h.call(add(n, KEY, true)).await, Response::Ok);
    }

    let checker = {
        let h = h.clone();
        tokio::spawn(async move {
            let resp = h.call(check_all()).await;
            (resp, std::time::Instant::now())
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let list = tokio::time::timeout(std::time::Duration::from_secs(1), h.call(Request::List))
        .await
        .expect("List answered within 1 s");
    assert!(
        matches!(list, Response::Keys(ref k) if k.len() == 3),
        "{list:?}"
    );

    // A state-changing request waits for at most one key's check, not the whole run.
    let edited = h
        .call(edit("openai/c", None, ExpiryEdit::Keep, Some("x")))
        .await;
    let edited_at = std::time::Instant::now();
    assert_eq!(edited, Response::Ok);

    let (resp, checked_at) = checker.await.unwrap();
    assert!(
        matches!(resp, Response::Checked(ref r) if r.len() == 3),
        "{resp:?}"
    );
    assert!(edited_at < checked_at, "Edit waited for the whole check");
    Arc::try_unwrap(h).ok().unwrap().stop().await;
}
