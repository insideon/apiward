use std::fmt;
use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ModelError {
    #[error("invalid key name: `{0}` (e.g. openai/prod; lowercase letters, digits, - and _ only)")]
    InvalidName(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct KeyName {
    pub service: String,
    pub label: String,
}

/// `[a-z0-9][a-z0-9_-]{0,63}`
fn valid_part(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > 64 {
        return false;
    }
    let first_ok = b[0].is_ascii_lowercase() || b[0].is_ascii_digit();
    first_ok
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

impl KeyName {
    pub fn parse(s: &str) -> Result<KeyName, ModelError> {
        let err = || ModelError::InvalidName(s.to_string());
        let (service, label) = s.split_once('/').ok_or_else(err)?;
        if !valid_part(service) || !valid_part(label) {
            return Err(err());
        }
        Ok(KeyName {
            service: service.to_string(),
            label: label.to_string(),
        })
    }
}

impl TryFrom<String> for KeyName {
    type Error = ModelError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        KeyName::parse(&s)
    }
}

impl From<KeyName> for String {
    fn from(n: KeyName) -> String {
        n.to_string()
    }
}

impl fmt::Display for KeyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.service, self.label)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Usage {
    Project { path: PathBuf },
    Note { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Added,
    Rotated,
    Checked,
    OldKeyRevoked,
    Edited,
    TokenIssued,
    TokenRevoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEvent {
    pub at: DateTime<Utc>,
    pub kind: HistoryKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Invalid,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub at: DateTime<Utc>,
    pub status: CheckStatus,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyMeta {
    pub name: KeyName,
    pub issued_at: NaiveDate,
    pub expires_at: Option<NaiveDate>,
    #[serde(default)]
    pub memo: String,
    pub hint: String,
    #[serde(default)]
    pub usages: Vec<Usage>,
    #[serde(default)]
    pub history: Vec<HistoryEvent>,
    pub last_check: Option<CheckRecord>,
    /// The key was rotated and the old key has not been revoked at the service yet.
    #[serde(default)]
    pub old_key_pending: bool,
}

/// Last 4 characters of the secret; `****` if it has 4 or fewer.
pub fn hint_of(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 4 {
        "****".to_string()
    } else {
        chars[chars.len() - 4..].iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_name() {
        let n = KeyName::parse("openai/prod").unwrap();
        assert_eq!((n.service.as_str(), n.label.as_str()), ("openai", "prod"));
        assert_eq!(n.to_string(), "openai/prod");
    }

    #[test]
    fn rejects_bad_names() {
        for bad in [
            "openai",
            "/prod",
            "openai/",
            "a/b/c",
            "Open AI/x",
            "openai/pr od",
            "../x",
        ] {
            assert!(KeyName::parse(bad).is_err(), "{bad}");
        }
        let long = "a".repeat(65);
        assert!(KeyName::parse(&format!("{long}/x")).is_err());
        assert!(KeyName::parse(&format!("{}/x", "a".repeat(64))).is_ok());
        assert!(KeyName::parse("-a/x").is_err());
    }

    #[test]
    fn hint_is_last_four() {
        assert_eq!(hint_of("sk-abcdef1234"), "1234");
        assert_eq!(hint_of("abc"), "****");
        assert_eq!(hint_of("abcd"), "****");
    }

    #[test]
    fn history_kind_is_snake_case() {
        let ev = HistoryEvent {
            at: chrono::Utc::now(),
            kind: HistoryKind::OldKeyRevoked,
            detail: String::new(),
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["kind"], "old_key_revoked");
        let back: HistoryEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back.kind, HistoryKind::OldKeyRevoked);
    }

    #[test]
    fn key_meta_roundtrip() {
        let meta = KeyMeta {
            name: KeyName::parse("openai/prod").unwrap(),
            issued_at: chrono::NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: "m".into(),
            hint: hint_of("sk-abcdef1234"),
            usages: vec![
                Usage::Project { path: "/p".into() },
                Usage::Note { text: "n".into() },
            ],
            history: vec![],
            last_check: Some(CheckRecord {
                at: chrono::Utc::now(),
                status: CheckStatus::Ok,
                message: String::new(),
            }),
            old_key_pending: true,
        };
        let s = serde_json::to_string(&meta).unwrap();
        let back: KeyMeta = serde_json::from_str(&s).unwrap();
        assert_eq!(back, meta);
    }

    #[test]
    fn key_name_serializes_as_string() {
        let n = KeyName::parse("openai/prod").unwrap();
        assert_eq!(serde_json::to_string(&n).unwrap(), "\"openai/prod\"");
        let back: KeyName = serde_json::from_str("\"openai/prod\"").unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn key_name_deserialize_validates() {
        for bad in ["../x", "Openai/prod", "openai/", "openai"] {
            let r: Result<KeyName, _> = serde_json::from_str(&format!("\"{bad}\""));
            assert!(r.is_err(), "{bad}");
        }
    }

    #[test]
    fn key_meta_missing_optional_fields_defaults() {
        let json = r#"{"name":"openai/prod","issued_at":"2026-12-03","expires_at":null,"hint":"1234","last_check":null}"#;
        let m: KeyMeta = serde_json::from_str(json).unwrap();
        assert_eq!(m.memo, "");
        assert!(m.usages.is_empty() && m.history.is_empty());
        assert!(!m.old_key_pending);
    }
}
