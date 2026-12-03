//! 데몬: 키 저장소를 쥐고 프록시(127.0.0.1)와 관리 소켓을 함께 연다.
//!
//! 프록시와 관리 소켓은 같은 `TokenStore`를 공유하므로 `Link` 결과가 곧바로 프록시에 보인다.
//! 관리 소켓 응답에는 키 값이 절대 들어가지 않는다.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use chrono::{NaiveDate, Utc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use zeroize::{Zeroize, Zeroizing};

use crate::calllog::{CallLog, LogFilter};
use crate::check::{CheckOutcome, check_key};
use crate::ipc::{MAX_LINE, Request, Response, TokenBindingView};
use crate::meta_store::{MetaStore, StoreError};
use crate::model::{CheckRecord, CheckStatus, HistoryKind, KeyMeta, KeyName, Usage, hint_of};
use crate::paths;
use crate::proxy::{self, ProxyState, ServiceLookup};
use crate::ratelimit::RateLimiter;
use crate::secret_store::SecretStore;
use crate::services::builtin;
use crate::tokens::TokenStore;

const PER_MINUTE: u32 = 120;
const PER_DAY: u32 = 5000;
/// 요청 한 줄을 받는 데 허락하는 시간
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 종료할 때 진행 중인 작업을 기다리는 시간
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("설정 폴더를 준비할 수 없습니다 ({path}): {source}")]
    Home {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("호출 기록 파일을 열 수 없습니다: {0}")]
    Log(#[source] io::Error),
    #[error("프록시 포트를 열 수 없습니다 (127.0.0.1:{port}): {source}")]
    Bind {
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("관리 소켓을 열 수 없습니다 ({path}): {source}")]
    Socket {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("데몬이 이미 실행 중입니다 ({0})")]
    AlreadyRunning(PathBuf),
    #[error("종료 신호를 기다릴 수 없습니다: {0}")]
    Signal(#[source] io::Error),
}

pub struct Daemon {
    home: PathBuf,
    secrets: Arc<dyn SecretStore>,
    port: u16,
    services: ServiceLookup,
}

/// 실행 중인 데몬. `shutdown()`으로 멈춘다.
pub struct DaemonHandle {
    proxy_addr: SocketAddr,
    socket_path: PathBuf,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl DaemonHandle {
    /// 프록시가 실제로 연 주소 (port 0이면 OS가 고른 포트).
    pub fn bound_proxy_addr(&self) -> SocketAddr {
        self.proxy_addr
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// 프록시와 소켓을 닫고 소켓 파일을 지운다.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for mut t in self.tasks {
            if tokio::time::timeout(SHUTDOWN_GRACE, &mut t).await.is_err() {
                t.abort();
            }
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// 관리 요청을 처리하는 데 필요한 것들.
struct Ctx {
    secrets: Arc<dyn SecretStore>,
    meta: Mutex<MetaStore>,
    tokens: Arc<RwLock<TokenStore>>,
    log: Arc<CallLog>,
    services: ServiceLookup,
    http: reqwest::Client,
    /// 상태를 바꾸는 요청은 하나씩 처리한다 (확인 → 저장 사이에 끼어들지 않도록).
    ops: tokio::sync::Mutex<()>,
}

impl Ctx {
    /// std 잠금: `.await`를 넘겨 쥐지 않는다.
    fn meta(&self) -> MutexGuard<'_, MetaStore> {
        self.meta.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Daemon {
    pub fn new(home: PathBuf, secrets: Arc<dyn SecretStore>, port: u16) -> Daemon {
        Daemon::with_services(home, secrets, port, Arc::new(builtin))
    }

    /// 테스트용: 서비스 정의(업스트림)를 바꿔 끼운다.
    pub fn with_services(
        home: PathBuf,
        secrets: Arc<dyn SecretStore>,
        port: u16,
        services: ServiceLookup,
    ) -> Daemon {
        Daemon {
            home,
            secrets,
            port,
            services,
        }
    }

    /// 프록시와 관리 소켓을 열고 백그라운드에서 돌린다.
    pub async fn spawn(self) -> Result<DaemonHandle, DaemonError> {
        let home = self.home;
        paths::ensure_dir(&home).map_err(|source| DaemonError::Home {
            path: home.clone(),
            source,
        })?;
        let meta = MetaStore::open(&home)?;
        let tokens = Arc::new(RwLock::new(TokenStore::open(&home)?));
        let log = Arc::new(CallLog::open(&home).map_err(DaemonError::Log)?);
        let http = proxy::http_client();

        // 소켓을 먼저 연다: 이미 데몬이 돌고 있으면 포트 충돌보다 AlreadyRunning을 알린다.
        let socket_path = home.join("daemon.sock");
        let unix = bind_socket(&socket_path)?;
        let tcp = async {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).await?;
            let addr = listener.local_addr()?;
            Ok::<_, io::Error>((listener, addr))
        };
        let (listener, proxy_addr) = match tcp.await {
            Ok(v) => v,
            Err(source) => {
                drop(unix);
                let _ = std::fs::remove_file(&socket_path);
                return Err(DaemonError::Bind {
                    port: self.port,
                    source,
                });
            }
        };

        let state = ProxyState {
            secrets: self.secrets.clone(),
            tokens: tokens.clone(),
            limiter: Arc::new(RateLimiter::new(PER_MINUTE, PER_DAY)),
            log: log.clone(),
            services: self.services.clone(),
            http: http.clone(),
        };
        let ctx = Arc::new(Ctx {
            secrets: self.secrets,
            meta: Mutex::new(meta),
            tokens,
            log,
            services: self.services,
            http,
            ops: tokio::sync::Mutex::new(()),
        });

        let (stop, stopped) = watch::channel(false);
        let mut rx = stopped.clone();
        let proxy_task = tokio::spawn(async move {
            let _ = axum::serve(listener, proxy::router(state))
                .with_graceful_shutdown(async move {
                    let _ = rx.wait_for(|s| *s).await;
                })
                .await;
        });
        let socket_task = tokio::spawn(accept_loop(unix, ctx, stopped));

        Ok(DaemonHandle {
            proxy_addr,
            socket_path,
            stop,
            tasks: vec![proxy_task, socket_task],
        })
    }

    /// 프록시와 관리 소켓을 함께 돌리고 Ctrl-C를 받으면 끝낸다.
    pub async fn run(self) -> Result<(), DaemonError> {
        let handle = self.spawn().await?;
        let waited = tokio::signal::ctrl_c().await;
        handle.shutdown().await;
        waited.map_err(DaemonError::Signal)
    }
}

/// 낡은 소켓 파일을 지우고 새로 열어 0600으로 만든다.
/// 다른 데몬이 그 소켓에서 듣고 있으면 지우지 않는다.
fn bind_socket(path: &Path) -> Result<UnixListener, DaemonError> {
    let err = |source| DaemonError::Socket {
        path: path.to_path_buf(),
        source,
    };
    if std::fs::symlink_metadata(path).is_ok() {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => return Err(DaemonError::AlreadyRunning(path.to_path_buf())),
            // 아무도 듣지 않는 낡은 파일만 지운다.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                ) =>
            {
                std::fs::remove_file(path).map_err(err)?;
            }
            Err(e) => return Err(err(e)),
        }
    }
    let listener = UnixListener::bind(path).map_err(err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    Ok(listener)
}

async fn accept_loop(listener: UnixListener, ctx: Arc<Ctx>, mut stopped: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stopped.wait_for(|s| *s) => return,
            accepted = listener.accept() => {
                if let Ok((stream, _)) = accepted {
                    tokio::spawn(serve_conn(ctx.clone(), stream));
                }
            }
        }
    }
}

/// 연결 하나: 한 줄 읽고, 한 줄 쓰고, 닫는다.
async fn serve_conn(ctx: Arc<Ctx>, mut stream: UnixStream) {
    let line = match tokio::time::timeout(REQUEST_TIMEOUT, read_line(&mut stream)).await {
        Ok(Ok(line)) => line,
        _ => return,
    };
    let resp = match line {
        None => Response::error("요청이 너무 깁니다"),
        Some(line) => match serde_json::from_slice::<Request>(&line) {
            Ok(req) => {
                drop(line);
                handle(&ctx, req).await
            }
            // serde 에러 문구는 입력 값을 되풀이할 수 있으므로 내보내지 않는다.
            Err(_) => Response::error("요청 형식이 올바르지 않습니다"),
        },
    };
    let mut out = serde_json::to_vec(&resp).unwrap_or_else(|_| {
        r#"{"error":{"message":"응답을 만들 수 없습니다"}}"#
            .as_bytes()
            .to_vec()
    });
    out.push(b'\n');
    let _ = stream.write_all(&out).await;
    let _ = stream.shutdown().await;
}

/// 줄바꿈까지 읽는다. 키 값이 담길 수 있으므로 버퍼는 지워지는 타입이고,
/// 재할당으로 사본이 남지 않도록 처음부터 최대 크기로 잡는다.
/// 너무 길면 `Ok(None)`.
async fn read_line(stream: &mut UnixStream) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut line = Zeroizing::new(Vec::with_capacity(MAX_LINE));
    let mut chunk = [0u8; 4096];
    let result = loop {
        let n = match stream.read(&mut chunk).await {
            Ok(n) => n,
            Err(e) => break Err(e),
        };
        if n == 0 {
            break Ok(Some(()));
        }
        let data = &chunk[..n];
        let end = data.iter().position(|b| *b == b'\n');
        let take = end.unwrap_or(n);
        if line.len() + take > MAX_LINE {
            break Ok(None);
        }
        line.extend_from_slice(&data[..take]);
        if end.is_some() {
            break Ok(Some(()));
        }
    };
    chunk.zeroize();
    result.map(|r| r.map(|()| line))
}

type Outcome = Result<Response, String>;

async fn handle(ctx: &Ctx, req: Request) -> Response {
    let result = match req {
        Request::Add {
            name,
            secret,
            issued_at,
            expires_at,
            memo,
            skip_check,
        } => {
            let secret = Zeroizing::new(secret);
            let new = NewKey {
                issued_at,
                expires_at,
                memo,
                skip_check,
            };
            add(ctx, &name, secret, new).await
        }
        Request::List => Ok(Response::Keys(ctx.meta().list())),
        Request::Show { name } => show(ctx, &name),
        Request::Check { name } => check(ctx, name.as_deref()).await,
        Request::Link { name, project } => link(ctx, &name, project).await,
        Request::Unlink { name, project } => unlink(ctx, &name, project).await,
        Request::Log {
            key,
            project,
            limit,
        } => {
            let log = ctx.log.clone();
            match tokio::task::spawn_blocking(move || log.read(&LogFilter { key, project }, limit))
                .await
            {
                Ok(Ok(calls)) => Ok(Response::Calls(calls)),
                Ok(Err(e)) => Err(format!("호출 기록을 읽을 수 없습니다: {e}")),
                Err(_) => Err("호출 기록을 읽을 수 없습니다".into()),
            }
        }
    };
    result.unwrap_or_else(Response::error)
}

fn parse_name(name: &str) -> Result<KeyName, String> {
    KeyName::parse(name).map_err(|e| e.to_string())
}

fn not_registered(name: &KeyName) -> String {
    format!("등록되지 않은 키입니다: {name}")
}

/// 이름이 형식에 맞고 등록되어 있는지.
fn registered(ctx: &Ctx, name: &str) -> Result<KeyName, String> {
    let name = parse_name(name)?;
    if ctx.meta().get(&name).is_none() {
        return Err(not_registered(&name));
    }
    Ok(name)
}

struct NewKey {
    issued_at: NaiveDate,
    expires_at: Option<NaiveDate>,
    memo: String,
    skip_check: bool,
}

async fn add(ctx: &Ctx, name: &str, secret: Zeroizing<String>, new: NewKey) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = parse_name(name)?;
    let svc = (ctx.services)(&name.service).ok_or_else(|| {
        format!(
            "알 수 없는 서비스: {}, 계획 2에서 사용자 정의 서비스 지원",
            name.service
        )
    })?;
    if ctx.meta().get(&name).is_some() {
        return Err(format!("이미 등록됨: {name}, rotate를 쓰세요"));
    }

    let checked = if new.skip_check {
        None
    } else {
        let out = check_key(&ctx.http, &svc, &secret).await;
        if out.record.status != CheckStatus::Ok {
            return Err(format!(
                "키 확인에 실패해 저장하지 않았습니다 ({name}): {}",
                out.record.message
            ));
        }
        Some(out)
    };

    let hint = hint_of(&secret);
    let secrets = ctx.secrets.clone();
    let key = name.clone();
    // 키 값은 이 클로저 안에서 쓰이고 지워진다.
    match tokio::task::spawn_blocking(move || secrets.set(&key, &secret)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("키를 저장할 수 없습니다: {e}")),
        Err(_) => return Err("키를 저장할 수 없습니다".into()),
    }

    let meta = KeyMeta {
        name: name.clone(),
        issued_at: new.issued_at,
        expires_at: new
            .expires_at
            .or(checked.as_ref().and_then(|c| c.expires_at)),
        memo: new.memo,
        hint,
        usages: vec![],
        history: vec![],
        last_check: checked.as_ref().map(|c| c.record.clone()),
    };
    let saved = {
        let mut m = ctx.meta();
        m.upsert(meta).and_then(|()| {
            m.record(&name, HistoryKind::Added, "등록")?;
            if let Some(c) = &checked {
                m.record(&name, HistoryKind::Checked, &c.record.message)?;
            }
            Ok(())
        })
    };
    if let Err(e) = saved {
        // 메타데이터가 없으면 키도 남기지 않는다.
        let secrets = ctx.secrets.clone();
        let key = name.clone();
        let _ = tokio::task::spawn_blocking(move || secrets.delete(&key)).await;
        return Err(e.to_string());
    }
    Ok(Response::Ok)
}

fn show(ctx: &Ctx, name: &str) -> Outcome {
    let name = parse_name(name)?;
    let meta = ctx.meta().get(&name).ok_or_else(|| not_registered(&name))?;
    let tokens = ctx
        .tokens
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .for_key(&name)
        .into_iter()
        .map(|b| TokenBindingView {
            project: b.project,
            token_prefix: b.token.chars().take(10).collect(),
            created_at: b.created_at,
        })
        .collect();
    Ok(Response::Key { meta, tokens })
}

fn error_outcome(message: &str) -> CheckOutcome {
    CheckOutcome {
        record: CheckRecord {
            at: Utc::now(),
            status: CheckStatus::Error,
            message: message.into(),
        },
        expires_at: None,
    }
}

async fn check_one(ctx: &Ctx, name: &KeyName) -> CheckOutcome {
    let Some(svc) = (ctx.services)(&name.service) else {
        return error_outcome("오류: 알 수 없는 서비스");
    };
    let secrets = ctx.secrets.clone();
    let key = name.clone();
    match tokio::task::spawn_blocking(move || secrets.get(&key)).await {
        Ok(Ok(Some(secret))) => check_key(&ctx.http, &svc, &secret).await,
        Ok(Ok(None)) => error_outcome("오류: 저장소에 키가 없습니다"),
        _ => error_outcome("오류: 키 저장소를 읽을 수 없습니다"),
    }
}

async fn check(ctx: &Ctx, name: Option<&str>) -> Outcome {
    let _op = ctx.ops.lock().await;
    let names = match name {
        Some(n) => vec![registered(ctx, n)?],
        None => ctx.meta().list().into_iter().map(|m| m.name).collect(),
    };
    let mut results = Vec::with_capacity(names.len());
    for name in names {
        let out = check_one(ctx, &name).await;
        {
            let mut m = ctx.meta();
            if let Some(mut meta) = m.get(&name) {
                meta.last_check = Some(out.record.clone());
                // github 만료일은 사용자가 비워 둔 경우에만 채운다.
                if meta.expires_at.is_none() {
                    meta.expires_at = out.expires_at;
                }
                m.upsert(meta)
                    .and_then(|()| m.record(&name, HistoryKind::Checked, &out.record.message))
                    .map_err(|e| e.to_string())?;
            }
        }
        results.push((name.to_string(), out.record));
    }
    Ok(Response::Checked(results))
}

async fn link(ctx: &Ctx, name: &str, project: PathBuf) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, name)?;
    let (token, created) = {
        let mut tokens = ctx.tokens.write().unwrap_or_else(|e| e.into_inner());
        let existed = tokens.for_key(&name).iter().any(|b| b.project == project);
        let binding = tokens.issue(&name, &project).map_err(|e| e.to_string())?;
        (binding.token, !existed)
    };
    {
        let mut m = ctx.meta();
        m.add_usage(
            &name,
            Usage::Project {
                path: project.clone(),
            },
        )
        .map_err(|e| e.to_string())?;
        if created {
            m.record(
                &name,
                HistoryKind::TokenIssued,
                &project.display().to_string(),
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(Response::Linked { token, created })
}

async fn unlink(ctx: &Ctx, name: &str, project: PathBuf) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = parse_name(name)?;
    let removed = ctx
        .tokens
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .revoke(&name, &project)
        .map_err(|e| e.to_string())?;
    if removed {
        let mut m = ctx.meta();
        let recorded = match m.get(&name) {
            // 사용처 = 토큰이 발급된 프로젝트. 토큰을 지웠으니 사용처도 지운다.
            Some(mut meta) => {
                meta.usages
                    .retain(|u| !matches!(u, Usage::Project { path } if *path == project));
                m.upsert(meta).and_then(|()| {
                    m.record(
                        &name,
                        HistoryKind::TokenRevoked,
                        &project.display().to_string(),
                    )
                })
            }
            None => Err(StoreError::UnknownKey(name.clone())),
        };
        match recorded {
            // 메타데이터 없이 남아 있던 토큰이면 기록할 곳이 없다.
            Ok(()) | Err(StoreError::UnknownKey(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(Response::Unlinked(removed))
}
