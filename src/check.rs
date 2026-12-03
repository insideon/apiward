//! 키 확인: 서비스의 무료 읽기 전용 엔드포인트를 호출해 키가 살아 있는지 본다.
//! message에는 키, 응답 본문, reqwest 에러 문구(URL 포함 가능)를 넣지 않는다.

use std::time::Duration;

use chrono::{NaiveDate, Utc};

use crate::model::{CheckRecord, CheckStatus};
use crate::services::ServiceDef;

#[derive(Debug, Clone)]
pub struct CheckOutcome {
    pub record: CheckRecord,
    pub expires_at: Option<NaiveDate>,
}

const EXPIRY_HEADER: &str = "github-authentication-token-expiration";

fn outcome(status: CheckStatus, message: String, expires_at: Option<NaiveDate>) -> CheckOutcome {
    CheckOutcome {
        record: CheckRecord {
            at: Utc::now(),
            status,
            message,
        },
        expires_at,
    }
}

fn parse_expiry(v: &str) -> Option<NaiveDate> {
    let date: String = v.trim().chars().take(10).collect();
    NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok()
}

pub async fn check_key(http: &reqwest::Client, svc: &ServiceDef, key: &str) -> CheckOutcome {
    let Ok(url) = svc.upstream_url(svc.check.path, None) else {
        return outcome(CheckStatus::Error, "오류: 잘못된 확인 경로".into(), None);
    };
    let mut headers = svc.check_headers();
    svc.apply_key(&mut headers, key);
    let resp = http
        .request(svc.check.method.clone(), url)
        .headers(headers)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return outcome(CheckStatus::Error, "오류: 시간 초과".into(), None);
        }
        Err(_) => return outcome(CheckStatus::Error, "오류: 연결 실패".into(), None),
    };
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return outcome(
            CheckStatus::Invalid,
            format!("무효 ({})", status.as_u16()),
            None,
        );
    }
    if !status.is_success() {
        return outcome(
            CheckStatus::Error,
            format!("오류: 응답 상태 {}", status.as_u16()),
            None,
        );
    }
    let expires_at = (svc.id == "github")
        .then(|| {
            resp.headers()
                .get(EXPIRY_HEADER)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_expiry)
        })
        .flatten();
    if svc.id == "slack" {
        let ok = match resp.bytes().await {
            Ok(b) => serde_json::from_slice::<serde_json::Value>(&b)
                .ok()
                .and_then(|v| v.get("ok").and_then(|o| o.as_bool())),
            Err(e) if e.is_timeout() => {
                return outcome(CheckStatus::Error, "오류: 시간 초과".into(), None);
            }
            Err(_) => return outcome(CheckStatus::Error, "오류: 연결 실패".into(), None),
        };
        return match ok {
            Some(true) => outcome(CheckStatus::Ok, "정상".into(), None),
            Some(false) => outcome(CheckStatus::Invalid, "무효 (인증 거부)".into(), None),
            None => outcome(CheckStatus::Error, "오류: 응답 형식 이상".into(), None),
        };
    }
    outcome(CheckStatus::Ok, "정상".into(), expires_at)
}
