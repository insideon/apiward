//! Local proxy: swaps a placeholder token for the real key and sends the request only to the service's pinned host.
//!
//! Order: service lookup -> token lookup -> owner allowed -> service match -> rate limit -> path check -> key fetch -> forward.
//! Error bodies produced by the proxy never contain a key value or upstream error text.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::any;
use bytes::Bytes;
use chrono::Utc;
use futures_util::{Stream, StreamExt};
use http::StatusCode;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};

use crate::calllog::{CallLog, CallRecord};
use crate::config::NOT_ALLOWED;
use crate::ratelimit::RateLimiter;
use crate::redact::Redactor;
use crate::secret_store::SecretStore;
use crate::services::ServiceDef;
use crate::tokens::TokenStore;

pub type ServiceLookup = Arc<dyn Fn(&str) -> Option<ServiceDef> + Send + Sync>;

#[derive(Clone)]
pub struct ProxyState {
    pub secrets: Arc<dyn SecretStore>,
    pub tokens: Arc<RwLock<TokenStore>>,
    pub limiter: Arc<RateLimiter>,
    pub log: Arc<CallLog>,
    pub services: ServiceLookup,
    pub http: reqwest::Client,
    /// `allowed_uids` from config.toml: tokens of any other owner are refused.
    pub allowed_uids: Arc<[u32]>,
    /// Refused-request log entries written per token in the current UTC minute.
    pub refused_log: Arc<Mutex<HashMap<String, (i64, u32)>>>,
}

/// At most this many refusals per token per UTC minute are written to the call log.
pub const REFUSED_LOG_PER_MIN: u32 = 60;

/// True while `token` is under its refused-logging budget for the UTC minute
/// of `now`; counts the entry. Entries of earlier minutes are dropped.
fn refused_log_allowed(
    budget: &Mutex<HashMap<String, (i64, u32)>>,
    token: &str,
    now: chrono::DateTime<Utc>,
) -> bool {
    let minute = now.timestamp().div_euclid(60);
    let mut map = budget.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, (m, _)| *m == minute);
    let entry = map.entry(token.to_string()).or_insert((minute, 0));
    if entry.1 >= REFUSED_LOG_PER_MIN {
        return false;
    }
    entry.1 += 1;
    true
}

/// HTTP client for the proxy.
/// Does not follow redirects: a request carrying the key must never go to another host.
/// Ignores ambient proxy settings.
/// Decompression is not enabled (upstream gets `accept-encoding: identity`).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // So that ambient HTTP(S)_PROXY/ALL_PROXY variables cannot redirect a key-bearing request elsewhere.
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .expect("build HTTP client")
}

pub fn router(state: ProxyState) -> Router {
    Router::new()
        .route("/{service}/{*rest}", any(handle))
        .with_state(state)
}

const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn error(status: StatusCode, message: &str) -> Response {
    let body = serde_json::json!({ "error": format!("apiward: {message}") }).to_string();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("fixed error response")
}

/// Removes hop-by-hop headers (and those listed in `Connection`) and `content-length`.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in listed {
        headers.remove(n);
    }
    for n in HOP_BY_HOP {
        headers.remove(n);
    }
    headers.remove(header::CONTENT_LENGTH);
}

/// Splits the original (undecoded) request path into `(service, /rest)`.
fn split_path(path: &str) -> Option<(&str, String)> {
    let (service, rest) = path.strip_prefix('/')?.split_once('/')?;
    Some((service, format!("/{rest}")))
}

fn redacted_stream<S, E>(
    upstream: S,
    redactor: Redactor,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Send + Unpin + 'static,
{
    futures_util::stream::unfold(Some((upstream, redactor)), |state| async move {
        let (mut s, mut redactor) = state?;
        loop {
            match s.next().await {
                Some(Ok(chunk)) => {
                    let out = redactor.push(&chunk);
                    if !out.is_empty() {
                        return Some((Ok(out), Some((s, redactor))));
                    }
                }
                // Upstream error text is not exposed. The held-back tail is dropped too.
                Some(Err(_)) => {
                    return Some((Err(std::io::Error::other("upstream body error")), None));
                }
                None => {
                    let out = redactor.finish();
                    return (!out.is_empty()).then_some((Ok(out), None));
                }
            }
        }
    })
}

async fn handle(State(st): State<ProxyState>, req: Request) -> Response {
    let Some((service_id, rest)) = split_path(req.uri().path()) else {
        return error(StatusCode::NOT_FOUND, "unknown service");
    };

    // 1. Service
    let Some(svc) = (st.services)(service_id) else {
        return error(StatusCode::NOT_FOUND, "unknown service");
    };

    // 2. Token (the lock is held only inside this block)
    let binding = svc.extract_token(req.headers()).and_then(|t| {
        let tokens = st.tokens.read().unwrap_or_else(|e| e.into_inner());
        tokens.lookup(&t)
    });
    let Some(binding) = binding else {
        return error(StatusCode::UNAUTHORIZED, "unregistered token");
    };

    // Builds the call-log record for this request, forwarded or refused.
    // Query strings can contain secrets, so only the path is recorded.
    let method = req.method().to_string();
    let record = |status: StatusCode, at: chrono::DateTime<Utc>, elapsed_ms: u64, refused: bool| {
        CallRecord {
            at,
            owner: binding.owner,
            token: binding.token.clone(),
            key: binding.key.to_string(),
            project: binding.project.clone(),
            method: method.clone(),
            path: rest.clone(),
            status: status.as_u16(),
            elapsed_ms,
            refused,
        }
    };
    // Refusals after the token is known are logged too (write failures are ignored),
    // marked as refused so apiward's own 429 can be told apart from the service's.
    let refuse = |status: StatusCode, message: &str| {
        let now = Utc::now();
        if refused_log_allowed(&st.refused_log, &binding.token, now) {
            let _ = st.log.append(&record(status, now, 0, true));
        }
        error(status, message)
    };

    // 2b. Owner still allowed: removing a uid from allowed_uids also stops its tokens.
    if !st.allowed_uids.contains(&binding.owner) {
        return refuse(StatusCode::FORBIDDEN, NOT_ALLOWED);
    }

    // 3. Service match
    if binding.key.service != svc.id {
        return refuse(
            StatusCode::FORBIDDEN,
            "this token belongs to a different service",
        );
    }

    // 4. Rate limit (valid tokens only)
    if !st.limiter.check(&binding.token, Utc::now()) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded");
    }

    // 5. Path check: done before fetching the key.
    let Ok(url) = svc.upstream_url(&rest, req.uri().query()) else {
        return refuse(StatusCode::BAD_REQUEST, "path not allowed");
    };

    // 6. Real key (on a blocking thread, since vault I/O can block)
    let secrets = st.secrets.clone();
    // The key is fetched for the token's owner, never for another user.
    let owner = binding.owner;
    let name = binding.key.clone();
    let key = match tokio::task::spawn_blocking(move || secrets.get(owner, &name)).await {
        Ok(Ok(Some(k))) => k,
        _ => return refuse(StatusCode::BAD_GATEWAY, "key not found in store"),
    };

    // 7. Forward
    let (parts, body) = req.into_parts();
    let mut headers = parts.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(header::HOST);
    headers.remove(header::ACCEPT_ENCODING);
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    svc.apply_key(&mut headers, &key);
    let redactor = Redactor::new(&key);
    drop(key);

    let mut upstream_req = st.http.request(parts.method.clone(), url).headers(headers);
    match body.size_hint().exact() {
        Some(0) => {}
        exact => {
            // A body with a known size keeps its Content-Length and is not sent chunked.
            if let Some(n) = exact {
                upstream_req = upstream_req.header(header::CONTENT_LENGTH, n);
            }
            upstream_req = upstream_req.body(reqwest::Body::wrap_stream(body.into_data_stream()));
        }
    }

    let at = Utc::now();
    let started = Instant::now();
    let result = upstream_req.send().await;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let upstream = match result {
        Ok(r) => r,
        Err(_) => {
            let _ = st
                .log
                .append(&record(StatusCode::BAD_GATEWAY, at, elapsed_ms, false));
            return error(StatusCode::BAD_GATEWAY, "upstream connection failed");
        }
    };

    // A compressed body cannot be redacted, so it is not forwarded.
    let status = upstream.status();
    let compressed = upstream
        .headers()
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|v| !v.as_bytes().trim_ascii().eq_ignore_ascii_case(b"identity"));
    if compressed {
        let _ = st
            .log
            .append(&record(StatusCode::BAD_GATEWAY, at, elapsed_ms, false));
        return error(
            StatusCode::BAD_GATEWAY,
            "compressed responses are not supported",
        );
    }

    // 8. Call history: recorded when the response headers arrive.
    let _ = st.log.append(&record(status, at, elapsed_ms, false));

    // 9. Response: status unchanged, header values holding the key redacted, body redacted and streamed.
    let mut resp_headers = upstream.headers().clone();
    strip_hop_by_hop(&mut resp_headers);
    for v in resp_headers.values_mut() {
        if redactor.contains_secret(v.as_bytes()) {
            *v = HeaderValue::from_static("[apiward:redacted]");
        }
    }
    let body = Body::from_stream(redacted_stream(upstream.bytes_stream(), redactor));

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = resp_headers;
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_log_budget_is_per_token_per_utc_minute() {
        let budget = Mutex::new(HashMap::new());
        let minute: chrono::DateTime<Utc> = "2026-12-04T10:00:00Z".parse().unwrap();
        let late = minute + chrono::Duration::seconds(59);
        for _ in 0..REFUSED_LOG_PER_MIN {
            assert!(refused_log_allowed(&budget, "a", minute));
        }
        assert!(!refused_log_allowed(&budget, "a", late));
        // Another token has its own budget.
        assert!(refused_log_allowed(&budget, "b", late));
        // The next UTC minute starts again.
        let next = minute + chrono::Duration::seconds(60);
        assert!(refused_log_allowed(&budget, "a", next));
    }
}
