//! Daemon: holds the key store and opens the proxy (127.0.0.1) and the management socket together.
//!
//! The proxy and the management socket share one `TokenStore`, so the result of `Link` is visible to the proxy immediately.
//! Management socket responses never contain a key value.

use std::collections::HashMap;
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
use crate::config::{ConfigError, DaemonConfig, NOT_ALLOWED};
use crate::ipc::{ExpiryEdit, MAX_LINE, Request, Response, TokenBindingView};
use crate::meta_store::{MetaStore, StoreError};
use crate::model::{
    CheckRecord, CheckStatus, HistoryEvent, HistoryKind, KeyMeta, KeyName, Usage, hint_of,
};
use crate::paths::{self, DaemonPaths};
use crate::proxy::{self, ProxyState, ServiceLookup};
use crate::ratelimit::RateLimiter;
use crate::secret_store::{self, SecretStore};
use crate::services::{ServiceDef, builtin};
use crate::tokens::TokenStore;
use crate::vault::VaultStore;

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
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("cannot open vault: {0}")]
    Vault(#[source] secret_store::StoreError),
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
    #[error("socket directory does not exist ({0}); run `sudo apiward-daemon install`")]
    RunDirMissing(PathBuf),
    #[error("daemon is already running ({0})")]
    AlreadyRunning(PathBuf),
    #[error("cannot wait for shutdown signal: {0}")]
    Signal(#[source] io::Error),
}

pub struct Daemon {
    paths: DaemonPaths,
    secrets: Arc<dyn SecretStore>,
    config: DaemonConfig,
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
    paths: DaemonPaths,
    config: DaemonConfig,
    /// Proxy port actually bound (reported by `Link`).
    port: u16,
    secrets: Arc<dyn SecretStore>,
    /// Per-owner metadata stores, opened on first use.
    metas: Mutex<HashMap<u32, Arc<Mutex<MetaStore>>>>,
    tokens: Arc<RwLock<TokenStore>>,
    log: Arc<CallLog>,
    services: ServiceLookup,
    http: reqwest::Client,
    /// State-changing requests are handled one at a time (so nothing slips in between check and save).
    ops: tokio::sync::Mutex<()>,
}

impl Ctx {
    /// The owner's metadata store (`users/<uid>/keys.toml`), opened and cached on first use.
    fn meta(&self, owner: u32) -> Result<Arc<Mutex<MetaStore>>, String> {
        let mut metas = self.metas.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = metas.get(&owner) {
            return Ok(m.clone());
        }
        let users = self.paths.data_dir.join("users");
        let dir = self.paths.user_dir(owner);
        paths::ensure_dir(&users)
            .and_then(|()| paths::ensure_dir(&dir))
            .map_err(|e| format!("cannot prepare user directory ({}): {e}", dir.display()))?;
        let store = MetaStore::open(&dir).map_err(|e| e.to_string())?;
        let m = Arc::new(Mutex::new(store));
        metas.insert(owner, m.clone());
        Ok(m)
    }
}

/// std lock: never held across an `.await`.
fn lock(m: &Mutex<MetaStore>) -> MutexGuard<'_, MetaStore> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Daemon {
    /// Daemon over explicit locations. Used by `system()` and by tests (temp paths).
    pub fn with_paths(
        paths: DaemonPaths,
        secrets: Arc<dyn SecretStore>,
        config: DaemonConfig,
        services: ServiceLookup,
    ) -> Daemon {
        Daemon {
            paths,
            secrets,
            config,
            services,
        }
    }

    /// Production daemon: fixed system paths, `config.toml`, the encrypted vault, builtin services.
    pub fn system() -> Result<Daemon, DaemonError> {
        let paths = crate::platform::system_paths();
        let config = DaemonConfig::load(&paths.config())?;
        let vault =
            VaultStore::open(&paths.vault_key(), &paths.vault()).map_err(DaemonError::Vault)?;
        Ok(Daemon::with_paths(
            paths,
            Arc::new(vault),
            config,
            Arc::new(builtin),
        ))
    }

    /// Proxy port from the config (0 lets the OS choose, for tests).
    pub fn port(&self) -> u16 {
        self.config.port
    }

    pub fn socket_path(&self) -> PathBuf {
        self.paths.socket()
    }

    /// Opens the proxy and the management socket and runs them in the background.
    pub async fn spawn(self) -> Result<DaemonHandle, DaemonError> {
        let paths = self.paths;
        let port = self.config.port;
        // The installer owns the socket directory (0755); the daemon never creates or chmods it.
        if !paths.run_dir.is_dir() {
            return Err(DaemonError::RunDirMissing(paths.run_dir.clone()));
        }
        paths::ensure_dir(&paths.data_dir).map_err(|source| DaemonError::Home {
            path: paths.data_dir.clone(),
            source,
        })?;
        let tokens = Arc::new(RwLock::new(TokenStore::open(&paths.data_dir)?));
        let log = Arc::new(CallLog::open(&paths.data_dir).map_err(DaemonError::Log)?);
        let http = proxy::http_client();

        // Open the socket first: if a daemon is already running, report AlreadyRunning rather than a port conflict.
        let socket_path = paths.socket();
        let unix = bind_socket(&socket_path)?;
        let tcp = async {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
            let addr = listener.local_addr()?;
            Ok::<_, io::Error>((listener, addr))
        };
        let (listener, proxy_addr) = match tcp.await {
            Ok(v) => v,
            Err(source) => {
                drop(unix);
                let _ = std::fs::remove_file(&socket_path);
                return Err(DaemonError::Bind { port, source });
            }
        };

        let state = ProxyState {
            secrets: self.secrets.clone(),
            tokens: tokens.clone(),
            limiter: Arc::new(RateLimiter::new(PER_MINUTE, PER_DAY)),
            log: log.clone(),
            services: self.services.clone(),
            http: http.clone(),
            allowed_uids: self.config.allowed_uids.clone().into(),
            refused_log: Default::default(),
        };
        let ctx = Arc::new(Ctx {
            paths,
            config: self.config,
            port: proxy_addr.port(),
            secrets: self.secrets,
            metas: Mutex::new(HashMap::new()),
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

    /// Runs the proxy and the management socket together and stops on SIGTERM
    /// (what launchd sends) or SIGINT (Ctrl-C).
    pub async fn run(self) -> Result<(), DaemonError> {
        let stop = shutdown_signal().map_err(DaemonError::Signal)?;
        self.run_until(stop).await
    }

    /// Runs until `stop` resolves, then shuts down cleanly (the socket file is removed).
    pub async fn run_until(self, stop: impl Future<Output = ()>) -> Result<(), DaemonError> {
        let handle = self.spawn().await?;
        stop.await;
        handle.shutdown().await;
        Ok(())
    }
}

/// Resolves on the first SIGTERM or SIGINT. The handlers are installed when this
/// is called, so a signal sent after it returns is never lost.
pub fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    })
}

/// Removes a stale socket file and creates a fresh one with mode 0666.
/// Anyone may connect; each connection is authorized by the peer's uid.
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
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).map_err(err)?;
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

/// One connection: check the peer, read a line, write a line, close.
async fn serve_conn(ctx: Arc<Ctx>, mut stream: UnixStream) {
    // The owner of every operation is the kernel-reported uid of the connecting process.
    let owner = match stream.peer_cred() {
        Ok(cred) => cred.uid(),
        Err(_) => return,
    };
    if !ctx.config.is_allowed(owner) {
        // Refuse before reading anything: the request may carry a key value.
        write_response(&mut stream, &Response::error(NOT_ALLOWED)).await;
        return;
    }
    let line = match tokio::time::timeout(REQUEST_TIMEOUT, read_line(&mut stream)).await {
        Ok(Ok(line)) => line,
        _ => return,
    };
    let resp = match line {
        None => Response::error("request too long"),
        Some(line) => match serde_json::from_slice::<Request>(&line) {
            Ok(req) => {
                drop(line);
                handle(&ctx, owner, req).await
            }
            // serde error text can echo the input, so it is not exposed.
            Err(_) => Response::error("invalid request format"),
        },
    };
    write_response(&mut stream, &resp).await;
}

async fn write_response(stream: &mut UnixStream, resp: &Response) {
    let mut out = serde_json::to_vec(resp).unwrap_or_else(|_| {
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

async fn handle(ctx: &Ctx, owner: u32, req: Request) -> Response {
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
            add(ctx, owner, &name, secret, new).await
        }
        Request::List => ctx.meta(owner).map(|m| Response::Keys(lock(&m).list())),
        Request::Show { name } => show(ctx, owner, &name),
        Request::Check { name } => check(ctx, owner, name.as_deref()).await,
        Request::Link { name, project } => link(ctx, owner, &name, project).await,
        Request::Unlink { name, project } => unlink(ctx, owner, &name, project).await,
        Request::Rotate {
            name,
            secret,
            expires_at,
            skip_check,
        } => rotate(ctx, owner, &name, secret, expires_at, skip_check).await,
        Request::MarkOldKeyRevoked { name } => mark_old_key_revoked(ctx, owner, &name).await,
        Request::Edit {
            name,
            issued_at,
            expires_at,
            memo,
        } => edit(ctx, owner, &name, issued_at, expires_at, memo).await,
        Request::Remove { name } => remove(ctx, owner, &name).await,
        Request::Stats { days } => stats(ctx, owner, days).await,
        Request::Log {
            key,
            project,
            limit,
        } => {
            let log = ctx.log.clone();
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

const MAX_STATS_DAYS: u32 = 30;

/// Read-only, so it does not take `ctx.ops`.
async fn stats(ctx: &Ctx, owner: u32, days: u32) -> Outcome {
    if !(1..=MAX_STATS_DAYS).contains(&days) {
        return Err(format!("days must be between 1 and {MAX_STATS_DAYS}"));
    }
    let mut keys: Vec<String> = ctx
        .meta(owner)?
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .list()
        .iter()
        .map(|m| m.name.to_string())
        .collect();
    keys.sort();
    let today = Utc::now().date_naive();
    let since = (today - chrono::Duration::days(i64::from(days) - 1))
        .and_hms_opt(0, 0, 0)
        .expect("midnight is valid")
        .and_utc();
    let log = ctx.log.clone();
    let records = match tokio::task::spawn_blocking(move || log.read_since(owner, since)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return Err(format!("could not read call history: {e}")),
        Err(_) => return Err("could not read call history".into()),
    };
    Ok(Response::Stats(crate::stats::aggregate(
        &records, &keys, today, days,
    )))
}

fn parse_name(name: &str) -> Result<KeyName, String> {
    KeyName::parse(name).map_err(|e| e.to_string())
}

fn not_registered(name: &KeyName) -> String {
    format!("key not registered: {name}")
}

/// Whether the name is well-formed and registered for this owner.
fn registered(ctx: &Ctx, owner: u32, name: &str) -> Result<KeyName, String> {
    let name = parse_name(name)?;
    let meta = ctx.meta(owner)?;
    if lock(&meta).get(&name).is_none() {
        return Err(not_registered(&name));
    }
    Ok(name)
}

const DATE_ORDER: &str = "the issue date is after the expiry date";

/// Refuses an expiry date before the issue date.
fn dates_in_order(issued_at: NaiveDate, expires_at: Option<NaiveDate>) -> Result<(), String> {
    if expires_at.is_some_and(|e| issued_at > e) {
        return Err(DATE_ORDER.into());
    }
    Ok(())
}

struct NewKey {
    issued_at: NaiveDate,
    expires_at: Option<NaiveDate>,
    memo: String,
    skip_check: bool,
}

fn service_of(ctx: &Ctx, name: &KeyName) -> Result<ServiceDef, String> {
    (ctx.services)(&name.service).ok_or_else(|| {
        format!(
            "unknown service: {} (custom services are not supported yet)",
            name.service
        )
    })
}

/// Refuses a key the proxy could not put in the service's auth header.
fn sendable(svc: &ServiceDef, secret: &str) -> Result<(), String> {
    if svc.header_value_ok(secret) {
        Ok(())
    } else {
        Err(
            "key contains characters that cannot be sent to the service (check for line breaks or spaces)"
                .into(),
        )
    }
}

async fn add(ctx: &Ctx, owner: u32, name: &str, secret: Zeroizing<String>, new: NewKey) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = parse_name(name)?;
    let meta_store = ctx.meta(owner)?;
    let svc = service_of(ctx, &name)?;
    if lock(&meta_store).get(&name).is_some() {
        return Err(format!("already registered: {name}; use rotate"));
    }
    dates_in_order(new.issued_at, new.expires_at)?;
    sendable(&svc, &secret)?;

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
        old_key_pending: false,
    };
    let saved = {
        let mut m = lock(&meta_store);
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
        let key = name.clone();
        let _ = tokio::task::spawn_blocking(move || secrets.delete(owner, &key)).await;
        return Err(e.to_string());
    }
    Ok(Response::Ok)
}

/// Replaces the key value; tokens, usages and memo stay. The old value is restored
/// if the metadata cannot be saved.
async fn rotate(
    ctx: &Ctx,
    owner: u32,
    name: &str,
    secret: Zeroizing<String>,
    expires_at: Option<NaiveDate>,
    skip_check: bool,
) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    let meta_store = ctx.meta(owner)?;
    let svc = service_of(ctx, &name)?;
    // The rotated key's issue date is today (UTC).
    dates_in_order(Utc::now().date_naive(), expires_at)?;
    sendable(&svc, &secret)?;

    let secrets = ctx.secrets.clone();
    let key = name.clone();
    let old: Option<Zeroizing<String>> =
        match tokio::task::spawn_blocking(move || secrets.get(owner, &key)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(format!("could not read key store: {e}")),
            Err(_) => return Err("could not read key store".into()),
        };
    if old.as_ref().is_some_and(|o| o.as_str() == secret.as_str()) {
        return Err("the new key is the same as the current key".into());
    }

    let checked = if skip_check {
        None
    } else {
        let out = check_key(&ctx.http, &svc, &secret).await;
        if out.record.status != CheckStatus::Ok {
            return Err(format!(
                "key check failed, not rotated ({name}): {}",
                out.record.message
            ));
        }
        Some(out)
    };

    let hint = hint_of(&secret);
    let secrets = ctx.secrets.clone();
    let key = name.clone();
    // The key value is used and wiped inside this closure.
    match tokio::task::spawn_blocking(move || secrets.set(owner, &key, &secret)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("could not store key: {e}")),
        Err(_) => return Err("could not store key".into()),
    }

    // History events go into the same write as the fields, so the save is all or nothing.
    let saved = {
        let mut m = lock(&meta_store);
        match m.get(&name) {
            Some(mut meta) => {
                let now = Utc::now();
                meta.issued_at = now.date_naive();
                // The old expiry belongs to the old key and is not carried over.
                meta.expires_at = expires_at.or(checked.as_ref().and_then(|c| c.expires_at));
                meta.hint = hint;
                meta.last_check = checked.as_ref().map(|c| c.record.clone());
                meta.old_key_pending = true;
                meta.history.push(HistoryEvent {
                    at: now,
                    kind: HistoryKind::Rotated,
                    detail: "rotated".into(),
                });
                if let Some(c) = &checked {
                    meta.history.push(HistoryEvent {
                        at: now,
                        kind: HistoryKind::Checked,
                        detail: c.record.message.clone(),
                    });
                }
                m.upsert(meta).map_err(|e| e.to_string())
            }
            None => Err(not_registered(&name)),
        }
    };
    if let Err(e) = saved {
        // Without the new metadata, the old key stays in use.
        let secrets = ctx.secrets.clone();
        let key = name.clone();
        let restored = tokio::task::spawn_blocking(move || match &old {
            Some(old) => secrets.set(owner, &key, old),
            None => secrets.delete(owner, &key),
        })
        .await;
        return Err(match restored {
            Ok(Ok(())) => e,
            Ok(Err(re)) => format!("{e}; could not restore the previous key: {re}"),
            Err(_) => format!("{e}; could not restore the previous key"),
        });
    }
    Ok(Response::Ok)
}

/// Revokes all tokens, deletes the value, then the metadata. A failure stops at that step
/// without undoing the earlier ones: losing the tokens first is the safe order.
/// `.env` files are not touched; the response lists the projects that may still hold a
/// placeholder: those of the revoked tokens and of the key's recorded usages, so a retry
/// after a partial failure still reports them.
async fn remove(ctx: &Ctx, owner: u32, name: &str) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    let meta_store = ctx.meta(owner)?;
    let usage_projects: Vec<PathBuf> = lock(&meta_store)
        .get(&name)
        .map(|meta| {
            meta.usages
                .into_iter()
                .filter_map(|u| match u {
                    Usage::Project { path } => Some(path),
                    Usage::Note { .. } => None,
                })
                .collect()
        })
        .unwrap_or_default();

    let mut projects = ctx
        .tokens
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .revoke_all_for_key(owner, &name)
        .map_err(|e| e.to_string())?;
    projects.extend(usage_projects);
    projects.sort();
    projects.dedup();

    let secrets = ctx.secrets.clone();
    let key = name.clone();
    match tokio::task::spawn_blocking(move || secrets.delete(owner, &key)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("could not delete key: {e}")),
        Err(_) => return Err("could not delete key".into()),
    }

    lock(&meta_store).remove(&name).map_err(|e| e.to_string())?;
    Ok(Response::Removed { projects })
}

/// Clears `old_key_pending`. Recorded once: an already-cleared flag changes nothing.
async fn mark_old_key_revoked(ctx: &Ctx, owner: u32, name: &str) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    let meta_store = ctx.meta(owner)?;
    let mut m = lock(&meta_store);
    let mut meta = m.get(&name).ok_or_else(|| not_registered(&name))?;
    if !meta.old_key_pending {
        return Ok(Response::Ok);
    }
    meta.old_key_pending = false;
    meta.history.push(HistoryEvent {
        at: Utc::now(),
        kind: HistoryKind::OldKeyRevoked,
        detail: "old key revoked".into(),
    });
    m.upsert(meta).map_err(|e| e.to_string())?;
    Ok(Response::Ok)
}

const MAX_MEMO_CHARS: usize = 1000;

/// Changes dates and memo. Fields and history are saved in one write.
async fn edit(
    ctx: &Ctx,
    owner: u32,
    name: &str,
    issued_at: Option<NaiveDate>,
    expires_at: ExpiryEdit,
    memo: Option<String>,
) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    if memo
        .as_ref()
        .is_some_and(|m| m.chars().count() > MAX_MEMO_CHARS)
    {
        return Err(format!(
            "memo is too long (max {MAX_MEMO_CHARS} characters)"
        ));
    }
    let meta_store = ctx.meta(owner)?;
    let mut m = lock(&meta_store);
    let mut meta = m.get(&name).ok_or_else(|| not_registered(&name))?;

    let new_issued = issued_at.unwrap_or(meta.issued_at);
    let new_expires = match expires_at {
        ExpiryEdit::Keep => meta.expires_at,
        ExpiryEdit::Clear => None,
        ExpiryEdit::Set(d) => Some(d),
    };
    let mut changed = Vec::new();
    if new_issued != meta.issued_at {
        changed.push("issued_at");
    }
    if new_expires != meta.expires_at {
        changed.push("expires_at");
    }
    // Only a date change is checked, so a memo edit still works on dates stored
    // out of order before the check existed.
    if !changed.is_empty() {
        dates_in_order(new_issued, new_expires)?;
    }
    if memo.as_ref().is_some_and(|x| *x != meta.memo) {
        changed.push("memo");
    }
    if changed.is_empty() {
        return Ok(Response::Ok);
    }
    meta.issued_at = new_issued;
    meta.expires_at = new_expires;
    if let Some(x) = memo {
        meta.memo = x;
    }
    meta.history.push(HistoryEvent {
        at: Utc::now(),
        kind: HistoryKind::Edited,
        detail: changed.join(", "),
    });
    m.upsert(meta).map_err(|e| e.to_string())?;
    Ok(Response::Ok)
}

fn show(ctx: &Ctx, owner: u32, name: &str) -> Outcome {
    let name = parse_name(name)?;
    let store = ctx.meta(owner)?;
    let meta = lock(&store)
        .get(&name)
        .ok_or_else(|| not_registered(&name))?;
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

async fn check_one(ctx: &Ctx, owner: u32, name: &KeyName) -> CheckOutcome {
    let Some(svc) = (ctx.services)(&name.service) else {
        return error_outcome("error: unknown service");
    };
    let secrets = ctx.secrets.clone();
    let key = name.clone();
    match tokio::task::spawn_blocking(move || secrets.get(owner, &key)).await {
        Ok(Ok(Some(secret))) => check_key(&ctx.http, &svc, &secret).await,
        Ok(Ok(None)) => error_outcome("error: key not found in store"),
        _ => error_outcome("error: could not read key store"),
    }
}

/// Stores a check result and its history entry in one write. Call with `ctx.ops` held.
fn save_check(
    meta_store: &Mutex<MetaStore>,
    name: &KeyName,
    out: &CheckOutcome,
) -> Result<(), String> {
    let mut m = lock(meta_store);
    let Some(mut meta) = m.get(name) else {
        return Ok(());
    };
    meta.last_check = Some(out.record.clone());
    // The github expiry date is filled in only when the user left it empty.
    if meta.expires_at.is_none() {
        meta.expires_at = out.expires_at;
    }
    meta.history.push(HistoryEvent {
        at: Utc::now(),
        kind: HistoryKind::Checked,
        detail: out.record.message.clone(),
    });
    m.upsert(meta).map_err(|e| e.to_string())
}

async fn check(ctx: &Ctx, owner: u32, name: Option<&str>) -> Outcome {
    let Some(name) = name else {
        return check_all(ctx, owner).await;
    };
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    let meta_store = ctx.meta(owner)?;
    let out = check_one(ctx, owner, &name).await;
    save_check(&meta_store, &name, &out)?;
    Ok(Response::Checked(vec![(name.to_string(), out.record)]))
}

/// Checks every key, taking `ctx.ops` for one key at a time so other changes can run
/// in between. A key removed meanwhile is left out; a key whose result cannot be
/// saved keeps its real status, with a note in the message, and the run goes on.
async fn check_all(ctx: &Ctx, owner: u32) -> Outcome {
    let meta_store = ctx.meta(owner)?;
    let names: Vec<KeyName> = lock(&meta_store)
        .list()
        .into_iter()
        .map(|m| m.name)
        .collect();
    let mut results = Vec::with_capacity(names.len());
    for name in names {
        let _op = ctx.ops.lock().await;
        if lock(&meta_store).get(&name).is_none() {
            continue;
        }
        let out = check_one(ctx, owner, &name).await;
        let mut record = out.record.clone();
        if save_check(&meta_store, &name, &out).is_err() {
            // The check itself ran: keep its status, and say the result was not saved.
            const NOT_SAVED: &str = "could not save check result";
            record.message = if record.message.is_empty() {
                NOT_SAVED.into()
            } else {
                format!("{}; {NOT_SAVED}", record.message)
            };
        }
        results.push((name.to_string(), record));
    }
    Ok(Response::Checked(results))
}

async fn link(ctx: &Ctx, owner: u32, name: &str, project: PathBuf) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = registered(ctx, owner, name)?;
    let meta_store = ctx.meta(owner)?;
    let (token, created) = {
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
        let mut m = lock(&meta_store);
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
    Ok(Response::Linked {
        token,
        created,
        port: ctx.port,
    })
}

async fn unlink(ctx: &Ctx, owner: u32, name: &str, project: PathBuf) -> Outcome {
    let _op = ctx.ops.lock().await;
    let name = parse_name(name)?;
    let meta_store = ctx.meta(owner)?;
    let removed = ctx
        .tokens
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .revoke(owner, &name, &project)
        .map_err(|e| e.to_string())?;
    if removed {
        let mut m = lock(&meta_store);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calllog::CallRecord;
    use crate::secret_store::MemoryStore;

    const PORT: u16 = 7777;

    fn ctx(root: &Path, allowed: Vec<u32>) -> Ctx {
        let paths = DaemonPaths {
            data_dir: root.join("data"),
            run_dir: root.join("run"),
        };
        paths::ensure_dir(&paths.data_dir).unwrap();
        let tokens = TokenStore::open(&paths.data_dir).unwrap();
        let log = CallLog::open(&paths.data_dir).unwrap();
        Ctx {
            paths,
            config: DaemonConfig {
                allowed_uids: allowed,
                port: PORT,
            },
            port: PORT,
            secrets: Arc::new(MemoryStore::default()),
            metas: Mutex::new(HashMap::new()),
            tokens: Arc::new(RwLock::new(tokens)),
            log: Arc::new(log),
            services: Arc::new(builtin),
            http: proxy::http_client(),
            ops: tokio::sync::Mutex::new(()),
        }
    }

    fn add_req(name: &str, secret: &str) -> Request {
        Request::Add {
            name: name.into(),
            secret: Zeroizing::new(secret.into()),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: String::new(),
            skip_check: true,
        }
    }

    fn call(owner: u32, key: &str, project: &str) -> CallRecord {
        CallRecord {
            at: Utc::now(),
            owner,
            token: "aw_ph_xxxx".into(),
            key: key.into(),
            project: project.into(),
            method: "GET".into(),
            path: "/v1/models".into(),
            status: 200,
            elapsed_ms: 1,
            refused: false,
        }
    }

    fn err_of(r: Response) -> String {
        match r {
            Response::Error { message } => message,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// `handle` scopes every request to the owner it is given: a foreign uid
    /// sees only its own data, never the daemon process uid's, and vice versa.
    #[tokio::test]
    async fn handle_scopes_every_request_to_the_given_owner() {
        let root = tempfile::tempdir().unwrap();
        let me = crate::platform::current_uid();
        let foreign = me.wrapping_add(1000);
        let ctx = ctx(root.path(), vec![me, foreign]);
        let users = [
            (me, "openai/mine", "/p/mine"),
            (foreign, "openai/theirs", "/p/theirs"),
        ];

        for (uid, name, project) in users {
            assert_eq!(
                handle(&ctx, uid, add_req(name, &format!("sk-{uid}-secret"))).await,
                Response::Ok
            );
            let linked = handle(
                &ctx,
                uid,
                Request::Link {
                    name: name.into(),
                    project: project.into(),
                },
            )
            .await;
            assert!(matches!(linked, Response::Linked { .. }), "{linked:?}");
            ctx.log.append(&call(uid, name, project)).unwrap();
        }

        for (i, (uid, name, project)) in users.into_iter().enumerate() {
            let (_, other_name, other_project) = users[1 - i];

            // List: only the owner's key.
            match handle(&ctx, uid, Request::List).await {
                Response::Keys(keys) => {
                    let names: Vec<String> = keys.iter().map(|k| k.name.to_string()).collect();
                    assert_eq!(names, vec![name.to_string()], "uid {uid}");
                }
                other => panic!("{other:?}"),
            }

            // Show: own key with its own token; the other owner's key is unknown.
            match handle(&ctx, uid, Request::Show { name: name.into() }).await {
                Response::Key { meta, tokens } => {
                    assert_eq!(meta.name.to_string(), name);
                    let projects: Vec<PathBuf> = tokens.into_iter().map(|t| t.project).collect();
                    assert_eq!(projects, vec![PathBuf::from(project)]);
                }
                other => panic!("{other:?}"),
            }
            let shown = handle(
                &ctx,
                uid,
                Request::Show {
                    name: other_name.into(),
                },
            )
            .await;
            assert_eq!(err_of(shown), format!("key not registered: {other_name}"));

            // Log: only the owner's calls, even when filtering for the other's key or project.
            let log = |key: Option<&str>, project: Option<&str>| Request::Log {
                key: key.map(Into::into),
                project: project.map(Into::into),
                limit: 50,
            };
            match handle(&ctx, uid, log(None, None)).await {
                Response::Calls(calls) => {
                    assert_eq!(calls.len(), 1, "uid {uid}");
                    assert_eq!(calls[0].owner, uid);
                    assert_eq!(calls[0].key, name);
                }
                other => panic!("{other:?}"),
            }
            for req in [log(Some(other_name), None), log(None, Some(other_project))] {
                assert_eq!(
                    handle(&ctx, uid, req).await,
                    Response::Calls(vec![]),
                    "uid {uid}"
                );
            }

            // Link: the other owner's key cannot be linked.
            let linked = handle(
                &ctx,
                uid,
                Request::Link {
                    name: other_name.into(),
                    project: "/p/stolen".into(),
                },
            )
            .await;
            assert_eq!(err_of(linked), format!("key not registered: {other_name}"));
        }

        // Each value is stored under its own owner only.
        let mine = KeyName::parse("openai/mine").unwrap();
        let theirs = KeyName::parse("openai/theirs").unwrap();
        assert!(ctx.secrets.get(foreign, &mine).unwrap().is_none());
        assert!(ctx.secrets.get(me, &theirs).unwrap().is_none());
        assert_eq!(
            ctx.secrets.get(foreign, &theirs).unwrap().unwrap().as_str(),
            format!("sk-{foreign}-secret")
        );
        let tokens = ctx.tokens.read().unwrap();
        assert!(tokens.for_key(foreign, &mine).is_empty());
        assert!(tokens.for_key(me, &theirs).is_empty());
    }
}
