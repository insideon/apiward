//! Key check: calls the service's free read-only endpoint to see whether the key is still valid.
//! The message never contains the key, the response body, or reqwest error text (which can include the URL).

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
        return outcome(CheckStatus::Error, "error: invalid check path".into(), None);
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
            return outcome(CheckStatus::Error, "error: timed out".into(), None);
        }
        Err(_) => return outcome(CheckStatus::Error, "error: connection failed".into(), None),
    };
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return outcome(
            CheckStatus::Invalid,
            format!("invalid ({})", status.as_u16()),
            None,
        );
    }
    if !status.is_success() {
        return outcome(
            CheckStatus::Error,
            format!("error: upstream status {}", status.as_u16()),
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
                return outcome(CheckStatus::Error, "error: timed out".into(), None);
            }
            Err(_) => return outcome(CheckStatus::Error, "error: connection failed".into(), None),
        };
        return match ok {
            Some(true) => outcome(CheckStatus::Ok, "ok".into(), None),
            Some(false) => outcome(CheckStatus::Invalid, "invalid (auth rejected)".into(), None),
            None => outcome(
                CheckStatus::Error,
                "error: unexpected response format".into(),
                None,
            ),
        };
    }
    outcome(CheckStatus::Ok, "ok".into(), expires_at)
}
