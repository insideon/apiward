//! 로컬 프록시: 가짜 토큰을 진짜 키로 바꿔 서비스의 고정 호스트로만 보낸다.
//!
//! 순서: 서비스 확인 → 토큰 확인 → 서비스 일치 → 호출 한도 → 경로 검사 → 키 꺼내기 → 전달.
//! 프록시가 만드는 에러 본문에는 키 값도, 업스트림 에러 문구도 넣지 않는다.

use std::sync::{Arc, RwLock};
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
}

/// 프록시용 HTTP 클라이언트.
/// 리다이렉트를 따라가지 않는다: 키가 실린 요청이 다른 호스트로 가면 안 된다.
/// 주변 프록시 설정을 따르지 않는다.
/// 압축 해제 기능은 켜지 않는다(업스트림에는 `accept-encoding: identity`를 보낸다).
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // 주변 HTTP(S)_PROXY/ALL_PROXY 환경변수로 키가 실린 요청이 다른 곳으로 가지 않도록.
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .expect("HTTP 클라이언트 생성")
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
        .expect("고정된 에러 응답")
}

/// hop-by-hop 헤더(및 `Connection`에 나열된 헤더)와 `content-length`를 지운다.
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

/// 원래(디코딩하지 않은) 요청 경로를 `(서비스, /나머지)`로 나눈다.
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
                // 업스트림 에러 문구는 내보내지 않는다. 붙잡아 둔 꼬리도 버린다.
                Some(Err(_)) => {
                    return Some((Err(std::io::Error::other("업스트림 본문 오류")), None));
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
        return error(StatusCode::NOT_FOUND, "알 수 없는 서비스");
    };

    // 1. 서비스
    let Some(svc) = (st.services)(service_id) else {
        return error(StatusCode::NOT_FOUND, "알 수 없는 서비스");
    };

    // 2. 토큰 (잠금은 이 블록 안에서만 잡는다)
    let binding = svc.extract_token(req.headers()).and_then(|t| {
        let tokens = st.tokens.read().unwrap_or_else(|e| e.into_inner());
        tokens.lookup(&t)
    });
    let Some(binding) = binding else {
        return error(StatusCode::UNAUTHORIZED, "등록되지 않은 토큰");
    };

    // 3. 서비스 일치
    if binding.key.service != svc.id {
        return error(StatusCode::FORBIDDEN, "이 토큰은 다른 서비스용입니다");
    }

    // 4. 호출 한도 (유효한 토큰에만)
    if !st.limiter.check(&binding.token, Utc::now()) {
        return error(StatusCode::TOO_MANY_REQUESTS, "호출 한도 초과");
    }

    // 5. 경로 검사: 키를 꺼내기 전에 한다.
    let Ok(url) = svc.upstream_url(&rest, req.uri().query()) else {
        return error(StatusCode::BAD_REQUEST, "허용되지 않는 경로입니다");
    };

    // 6. 진짜 키 (Keychain은 막힐 수 있으므로 블로킹 스레드에서)
    let secrets = st.secrets.clone();
    let name = binding.key.clone();
    let key = match tokio::task::spawn_blocking(move || secrets.get(&name)).await {
        Ok(Ok(Some(k))) => k,
        _ => return error(StatusCode::BAD_GATEWAY, "키가 저장소에 없습니다"),
    };

    // 7. 전달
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
            // 크기를 아는 본문은 Content-Length를 유지해 chunked로 보내지 않는다.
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

    let record = |status: u16| CallRecord {
        at,
        token: binding.token.clone(),
        key: binding.key.to_string(),
        project: binding.project.clone(),
        method: parts.method.to_string(),
        // 쿼리 문자열은 비밀을 담을 수 있으므로 남기지 않는다.
        path: rest.clone(),
        status,
        elapsed_ms,
    };

    let upstream = match result {
        Ok(r) => r,
        Err(_) => {
            let _ = st.log.append(&record(StatusCode::BAD_GATEWAY.as_u16()));
            return error(StatusCode::BAD_GATEWAY, "업스트림 연결 실패");
        }
    };

    // 압축된 본문은 키를 가릴 수 없으므로 전달하지 않는다.
    let status = upstream.status();
    let compressed = upstream
        .headers()
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|v| !v.as_bytes().trim_ascii().eq_ignore_ascii_case(b"identity"));
    if compressed {
        let _ = st.log.append(&record(StatusCode::BAD_GATEWAY.as_u16()));
        return error(StatusCode::BAD_GATEWAY, "압축된 응답은 지원하지 않습니다");
    }

    // 8. 호출 기록: 응답 헤더를 받은 시점에 남긴다.
    let _ = st.log.append(&record(status.as_u16()));

    // 9. 응답: 상태는 그대로, 헤더는 키가 든 값을 가리고, 본문은 키를 가려서 스트림으로.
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
