//! Daemon: holds the key store and opens the proxy (127.0.0.1) and the management socket together.
//!
//! The proxy and the management socket share one `TokenStore`, so the result of `Link` is visible to the proxy immediately.
//! Management socket responses never contain a key value.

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
use crate::paths::{self, DaemonPaths};
use crate::proxy::{self, ProxyState, ServiceLookup};
use crate::ratelimit::RateLimiter;
use crate::secret_store::SecretStore;
use crate::services::builtin;
use crate::tokens::TokenStore;

const PER_MINUTE: u32 = 120;
const PER_DAY: u32 = 5000;
/// Time allowed to receive one request line
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Time to wait for in-flight work on shutdown
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("cannot prepare config directory ({path}): {source}")]
    Home {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("cannot open call history file: {0}")]
    Log(#[source] io::Error),
    #[error("cannot open proxy port (127.0.0.1:{port}): {source}")]
    Bind {
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("cannot open management socket ({path}): {source}")]
    Socket {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("daemon is already running ({0})")]
    AlreadyRunning(PathBuf),
    #[error("cannot wait for shutdown signal: {0}")]
    Signal(#[source] io::Error),
}

pub struct Daemon {
    paths: DaemonPaths,
    secrets: Arc<dyn SecretStore>,
    port: u16,
    services: ServiceLookup,
}

/// A running daemon. Stop it with `shutdown()`.
pub struct DaemonHandle {
    proxy_addr: SocketAddr,
    socket_path: PathBuf,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl DaemonHandle {
    /// Address the proxy actually bound to (the OS-chosen port if port is 0).
    pub fn bound_proxy_addr(&self) -> SocketAddr {
        self.proxy_addr
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Closes the proxy and the socket and removes the socket file.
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

/// Everything needed to handle management requests.
struct Ctx {
    secrets: Arc<dyn SecretStore>,
    meta: Mutex<MetaStore>,
    tokens: Arc<RwLock<TokenStore>>,
    log: Arc<CallLog>,
    services: ServiceLookup,
    http: reqwest::Client,
    /// State-changing requests are handled one at a time (so nothing slips in between check and save).
    ops: tokio::sync::Mutex<()>,
}

impl Ctx {
    /// std lock: never held across an `.await`.
    fn meta(&self) -> MutexGuard<'_, MetaStore> {
        self.meta.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Daemon {
    pub fn new(paths: DaemonPaths, secrets: Arc<dyn SecretStore>, port: u16) -> Daemon {
        Daemon::with_services(paths, secrets, port, Arc::new(builtin))
    }

    /// For tests: swaps in service definitions (upstreams).
    pub fn with_services(
        paths: DaemonPaths,
        secrets: Arc<dyn SecretStore>,
        port: u16,
        services: ServiceLookup,
    ) -> Daemon {
        Daemon {
            paths,
            secrets,
            port,
            services,
        }
    }

    /// Opens the proxy and the management socket and runs them in the background.
    pub async fn spawn(self) -> Result<DaemonHandle, DaemonError> {
        let paths = self.paths;
        for dir in [&paths.data_dir, &paths.run_dir] {
            paths::ensure_dir(dir).map_err(|source| DaemonError::Home {
                path: dir.clone(),
                source,
            })?;
        }
        let meta = MetaStore::open(&paths.data_dir)?;
        let tokens = Arc::new(RwLock::new(TokenStore::open(&paths.data_dir)?));
        let log = Arc::new(CallLog::open(&paths.data_dir).map_err(DaemonError::Log)?);
        let http = proxy::http_client();

        // Open the socket first: if a daemon is already running, report AlreadyRunning rather than a port conflict.
        let socket_path = paths.socket();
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

    /// Runs the proxy and the management socket together and stops on Ctrl-C.
    pub async fn run(self) -> Result<(), DaemonError> {
        let handle = self.spawn().await?;
        let waited = tokio::signal::ctrl_c().await;
        handle.shutdown().await;
        waited.map_err(DaemonError::Signal)
    }
}

/// Removes a stale socket file and creates a fresh one with mode 0600.
/// Does not remove it if another daemon is listening on that socket.
fn bind_socket(path: &Path) -> Result<UnixListener, DaemonError> {
    let err = |source| DaemonError::Socket {
        path: path.to_path_buf(),
        source,
    };
    if std::fs::symlink_metadata(path).is_ok() {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => return Err(DaemonError::AlreadyRunning(path.to_path_buf())),
            // Only removes stale files nobody is listening on.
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

/// One connection: read a line, write a line, close.
async fn serve_conn(ctx: Arc<Ctx>, mut stream: UnixStream) {
    let line = match tokio::time::timeout(REQUEST_TIMEOUT, read_line(&mut stream)).await {
        Ok(Ok(line)) => line,
        _ => return,
    };
    let resp = match line {
        None => Response::error("request too long"),
        Some(line) => match serde_json::from_slice::<Request>(&line) {
            Ok(req) => {
                drop(line);
                handle(&ctx, req).await
            }
            // serde error text can echo the input, so it is not exposed.
            Err(_) => Response::error("invalid request format"),
        },
    };
    let mut out = serde_json::to_vec(&resp).unwrap_or_else(|_| {
        r#"{"error":{"message":"could not build response"}}"#
            .as_bytes()
            .to_vec()
    });
    out.push(b'\n');
    let _ = stream.write_all(&out).await;
    let _ = stream.shutdown().await;
}

/// Reads up to the newline. The buffer may hold a key value, so it is a wiping type,
/// allocated at maximum size up front so reallocation leaves no copies.
/// Returns `Ok(None)` if the line is too long.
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
            // Interim owner (ruling R2): Task 5 replaces this with the connecting peer's uid.
            let owner = crate::platform::current_uid();
            let filter = LogFilter {
                owner,
                key,
                project,
            };
            match tokio::task::spawn_blocking(move || log.read(&filter, limit)).await {
                Ok(Ok(calls)) => Ok(Response::Calls(calls)),
                Ok(Err(e)) => Err(format!("could not read call history: {e}")),
                Err(_) => Err("could not read call history".into()),
            }
        }
    };
    result.unwrap_or_else(Response::error)
}

fn parse_name(name: &str) -> Result<KeyName, String> {
    KeyName::parse(name).map_err(|e| e.to_string())
}

fn not_registered(name: &KeyName) -> String {
    format!("key not registered: {name}")
}

/// Whether the name is well-formed and registered.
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
            "unknown service: {} (custom services are not supported yet)",
            name.service
        )
    })?;
    if ctx.meta().get(&name).is_some() {
        return Err(format!("already registered: {name}; use rotate"));
    }

    let checked = if new.skip_check {
        None
    } else {
        let out = check_key(&ctx.http, &svc, &secret).await;
        if out.record.status != CheckStatus::Ok {
            return Err(format!(
                "key check failed, not stored ({name}): {}",
                out.record.message
            ));
        }
        Some(out)
    };

    let hint = hint_of(&secret);
    let secrets = ctx.secrets.clone();
    // Interim owner until per-peer owners land (plan 2 tasks 4/5).
    let owner = crate::platform::current_uid();
    let key = name.clone();
    // The key value is used and wiped inside this closure.
    match tokio::task::spawn_blocking(move || secrets.set(owner, &key, &secret)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("could not store key: {e}")),
        Err(_) => return Err("could not store key".into()),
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
            m.record(&name, HistoryKind::Added, "added")?;
            if let Some(c) = &checked {
                m.record(&name, HistoryKind::Checked, &c.record.message)?;
            }
            Ok(())
        })
    };
    if let Err(e) = saved {
        // Without metadata, the key is not kept either.
        let secrets = ctx.secrets.clone();
        // Interim owner until per-peer owners land (plan 2 tasks 4/5).
        let owner = crate::platform::current_uid();
        let key = name.clone();
        let _ = tokio::task::spawn_blocking(move || secrets.delete(owner, &key)).await;
        return Err(e.to_string());
    }
    Ok(Response::Ok)
}

fn show(ctx: &Ctx, name: &str) -> Outcome {
    let name = parse_name(name)?;
    let meta = ctx.meta().get(&name).ok_or_else(|| not_registered(&name))?;
    // Interim owner (ruling R2): Task 5 replaces this with the connecting peer's uid.
    let owner = crate::platform::current_uid();
    let tokens = ctx
        .tokens
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .for_key(owner, &name)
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
        return error_outcome("error: unknown service");
    };
    let secrets = ctx.secrets.clone();
    // Interim owner until per-peer owners land (plan 2 tasks 4/5).
    let owner = crate::platform::current_uid();
    let key = name.clone();
    match tokio::task::spawn_blocking(move || secrets.get(owner, &key)).await {
        Ok(Ok(Some(secret))) => check_key(&ctx.http, &svc, &secret).await,
        Ok(Ok(None)) => error_outcome("error: key not found in store"),
        _ => error_outcome("error: could not read key store"),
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
                // The github expiry date is filled in only when the user left it empty.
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
        // Interim owner (ruling R2): Task 5 replaces this with the connecting peer's uid.
        let owner = crate::platform::current_uid();
        let mut tokens = ctx.tokens.write().unwrap_or_else(|e| e.into_inner());
        let existed = tokens
            .for_key(owner, &name)
            .iter()
            .any(|b| b.project == project);
        let binding = tokens
            .issue(owner, &name, &project)
            .map_err(|e| e.to_string())?;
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
    // Interim owner (ruling R2): Task 5 replaces this with the connecting peer's uid.
    let owner = crate::platform::current_uid();
    let removed = ctx
        .tokens
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .revoke(owner, &name, &project)
        .map_err(|e| e.to_string())?;
    if removed {
        let mut m = ctx.meta();
        let recorded = match m.get(&name) {
            // Usage = the project the token was issued for. The token is gone, so the usage is removed too.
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
            // A token left over without metadata has nowhere to be recorded.
            Ok(()) | Err(StoreError::UnknownKey(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(Response::Unlinked(removed))
}
