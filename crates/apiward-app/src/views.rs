//! What the screens show for a key, computed from its metadata. Pure functions.

use apiward_core::model::{CheckStatus, KeyMeta, Usage};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

/// A key expiring within this many days is "expiring soon".
pub const EXPIRING_SOON_DAYS: i64 = 14;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyStatus {
    Ok,
    ExpiringSoon { days: i64 },
    Expired,
    Rejected,
    CheckFailed,
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyView {
    pub name: String,
    pub service: String,
    pub status: KeyStatus,
    pub days_left: Option<i64>,
    pub age_days: i64,
    pub projects: usize,
    pub last_check: Option<DateTime<Utc>>,
    pub old_key_pending: bool,
    pub hint: String,
}

/// A key's state for the screens and the menu bar icon. Checked in this order,
/// so a rejected key reads as rejected even after it expired.
pub fn key_status(meta: &KeyMeta, today: NaiveDate) -> KeyStatus {
    let check = meta.last_check.as_ref().map(|c| c.status);
    if check == Some(CheckStatus::Invalid) {
        return KeyStatus::Rejected;
    }
    if let Some(days) = days_left(meta, today) {
        if days < 0 {
            return KeyStatus::Expired;
        }
        if days <= EXPIRING_SOON_DAYS {
            return KeyStatus::ExpiringSoon { days };
        }
    }
    match check {
        Some(CheckStatus::Error) => KeyStatus::CheckFailed,
        None => KeyStatus::Unchecked,
        _ => KeyStatus::Ok,
    }
}

pub fn key_view(meta: &KeyMeta, today: NaiveDate) -> KeyView {
    KeyView {
        name: meta.name.to_string(),
        service: meta.name.service.clone(),
        status: key_status(meta, today),
        days_left: days_left(meta, today),
        age_days: (today - meta.issued_at).num_days(),
        projects: meta
            .usages
            .iter()
            .filter(|u| matches!(u, Usage::Project { .. }))
            .count(),
        last_check: meta.last_check.as_ref().map(|c| c.at),
        old_key_pending: meta.old_key_pending,
        hint: meta.hint.clone(),
    }
}

/// Days until the expiry date: 0 on the day itself, negative after it.
fn days_left(meta: &KeyMeta, today: NaiveDate) -> Option<i64> {
    meta.expires_at.map(|e| (e - today).num_days())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use apiward_core::model::{CheckRecord, KeyName};

    pub(crate) fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    pub(crate) fn meta(
        name: &str,
        expires_at: Option<&str>,
        check: Option<CheckStatus>,
    ) -> KeyMeta {
        KeyMeta {
            name: KeyName::parse(name).unwrap(),
            issued_at: d("2026-11-01"),
            expires_at: expires_at.map(d),
            memo: String::new(),
            hint: "abcd".into(),
            usages: Vec::new(),
            history: Vec::new(),
            last_check: check.map(|status| CheckRecord {
                at: "2026-12-01T09:00:00Z".parse().unwrap(),
                status,
                message: String::new(),
            }),
            old_key_pending: false,
        }
    }

    #[test]
    fn status_priority() {
        let today = d("2026-12-04");

        let rejected_and_expired = meta("openai/a", Some("2026-12-01"), Some(CheckStatus::Invalid));
        assert_eq!(
            key_status(&rejected_and_expired, today),
            KeyStatus::Rejected
        );

        let soon_and_failed = meta("openai/b", Some("2026-12-07"), Some(CheckStatus::Error));
        assert_eq!(
            key_status(&soon_and_failed, today),
            KeyStatus::ExpiringSoon { days: 3 }
        );

        let nothing = meta("openai/c", None, None);
        assert_eq!(key_status(&nothing, today), KeyStatus::Unchecked);

        let ends_today = meta("openai/d", Some("2026-12-04"), Some(CheckStatus::Ok));
        assert_eq!(
            key_status(&ends_today, today),
            KeyStatus::ExpiringSoon { days: 0 }
        );
        assert_eq!(key_status(&ends_today, d("2026-12-05")), KeyStatus::Expired);

        let failed = meta("openai/e", Some("2027-06-01"), Some(CheckStatus::Error));
        assert_eq!(key_status(&failed, today), KeyStatus::CheckFailed);

        let fine = meta("openai/f", Some("2026-12-19"), Some(CheckStatus::Ok));
        assert_eq!(key_status(&fine, today), KeyStatus::Ok);
    }

    #[test]
    fn expiring_soon_boundary() {
        let today = d("2026-12-04");
        let in_14 = meta("openai/a", Some("2026-12-18"), Some(CheckStatus::Ok));
        assert_eq!(
            key_status(&in_14, today),
            KeyStatus::ExpiringSoon { days: 14 }
        );
        let in_15 = meta("openai/b", Some("2026-12-19"), Some(CheckStatus::Ok));
        assert_eq!(key_status(&in_15, today), KeyStatus::Ok);
    }

    #[test]
    fn key_view_fields() {
        let mut m = meta("anthropic/prod", Some("2026-12-24"), Some(CheckStatus::Ok));
        m.usages = vec![
            Usage::Project {
                path: "/p/one".into(),
            },
            Usage::Note { text: "ci".into() },
            Usage::Project {
                path: "/p/two".into(),
            },
        ];
        m.old_key_pending = true;
        let v = key_view(&m, d("2026-12-04"));
        assert_eq!(v.name, "anthropic/prod");
        assert_eq!(v.service, "anthropic");
        assert_eq!(v.status, KeyStatus::Ok);
        assert_eq!(v.days_left, Some(20));
        assert_eq!(v.age_days, 33);
        assert_eq!(v.projects, 2);
        assert_eq!(v.last_check, Some("2026-12-01T09:00:00Z".parse().unwrap()));
        assert!(v.old_key_pending);
        assert_eq!(v.hint, "abcd");
    }

    #[test]
    fn status_serializes_with_kind_tag() {
        let j = serde_json::to_value(KeyStatus::ExpiringSoon { days: 3 }).unwrap();
        assert_eq!(j, serde_json::json!({"kind": "expiring_soon", "days": 3}));
        let j = serde_json::to_value(KeyStatus::CheckFailed).unwrap();
        assert_eq!(j, serde_json::json!({"kind": "check_failed"}));
    }
}
