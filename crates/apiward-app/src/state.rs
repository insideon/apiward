//! "Already notified" state (`state.json` in the app data folder). Holds
//! notice ids, never key values. Missing or corrupt files start empty.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use apiward_core::model::KeyMeta;
use apiward_core::paths::write_atomic;
use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

/// Notice ids already sent, each with the day it was recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub ids: BTreeMap<String, NaiveDate>,
}

impl Sent {
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains_key(id)
    }

    pub fn insert(&mut self, id: String, today: NaiveDate) {
        self.ids.insert(id, today);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub sent: Sent,
    pub last_auto_check: Option<DateTime<Utc>>,
    pub last_notice_key: Option<(String, DateTime<Utc>)>,
    pub welcomed: bool,
}

impl State {
    /// Rate-limit and unusual-calls ids are dated with the UTC stats day.
    pub fn is_stats_id(id: &str) -> bool {
        id.starts_with("ratelimit:") || id.starts_with("unusual:")
    }

    pub fn mark_welcomed(&mut self) {
        self.welcomed = true;
    }

    pub fn load(path: &Path) -> State {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        write_atomic(path, &bytes)
    }

    /// Forgets ids recorded more than 40 days ago, except that an expiry id
    /// is kept while its key still has that expiry date, and a rejected id
    /// while its key's last check still has that time. Otherwise an expired or
    /// still-rejected key would notify again every 40 days. Those ids are
    /// dropped once the key is gone or rotated.
    ///
    /// `today` is the local date; `stats_today` the UTC date that rate-limit
    /// and unusual-calls ids are dated and recorded with.
    pub fn prune(&mut self, today: NaiveDate, stats_today: NaiveDate, keys: &[KeyMeta]) {
        let cutoff = today - Duration::days(40);
        let stats_cutoff = stats_today - Duration::days(40);
        self.sent.ids.retain(|id, recorded| {
            let by_key = |name: &str| keys.iter().find(|k| k.name.to_string() == name);
            match id.split_once(':') {
                // expiry:{key}:{expires_at}:{stage}
                Some(("expiry", rest)) => {
                    let mut p = rest.splitn(3, ':');
                    match (p.next(), p.next(), p.next()) {
                        (Some(key), Some(date), Some(_)) => by_key(key)
                            .and_then(|k| k.expires_at)
                            .is_some_and(|e| e.to_string() == date),
                        _ => *recorded >= cutoff,
                    }
                }
                // rejected:{key}:{last_check.at as RFC 3339}
                Some(("rejected", rest)) => match rest.split_once(':') {
                    Some((key, at)) => by_key(key)
                        .and_then(|k| k.last_check.as_ref())
                        .is_some_and(|c| c.at.to_rfc3339_opts(SecondsFormat::Secs, true) == at),
                    None => *recorded >= cutoff,
                },
                _ if State::is_stats_id(id) => *recorded >= stats_cutoff,
                _ => *recorded >= cutoff,
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcomed_default_false() {
        assert!(!State::default().welcomed);
        // An older state.json without the field is not welcomed either.
        let old: State = serde_json::from_str(r#"{"sent":{"ids":{}}}"#).unwrap();
        assert!(!old.welcomed);
        let mut s = State::default();
        s.mark_welcomed();
        assert!(s.welcomed);
    }

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn state_roundtrip_and_prune() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.json");
        assert_eq!(State::load(&p), State::default());
        let today = d("2026-12-04");
        let mut s = State {
            welcomed: true,
            last_auto_check: Some("2026-12-03T10:00:00Z".parse().unwrap()),
            last_notice_key: Some((
                "openai/main".into(),
                "2026-12-03T10:00:00Z".parse().unwrap(),
            )),
            ..Default::default()
        };
        s.sent.insert("old".into(), today - Duration::days(41));
        s.sent.insert("edge".into(), today - Duration::days(40));
        s.sent.insert("new".into(), today);
        s.save(&p).unwrap();
        let mut back = State::load(&p);
        assert_eq!(back, s);
        back.prune(today, today, &[]);
        assert!(!back.sent.contains("old"));
        assert!(back.sent.contains("edge") && back.sent.contains("new"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::write(&p, "garbage").unwrap();
        assert_eq!(State::load(&p), State::default());
    }

    #[test]
    fn stats_ids_age_against_the_utc_day() {
        // Local date is already the 5th while the UTC day is still the 4th.
        let local = d("2026-12-05");
        let utc = d("2026-12-04");
        let mut s = State::default();
        s.sent.insert(
            "ratelimit:svc/a:/p:2026-10-25".into(),
            utc - Duration::days(40),
        );
        s.sent
            .insert("unusual:svc/a:2026-10-25".into(), utc - Duration::days(40));
        s.sent
            .insert("unusual:svc/a:2026-10-24".into(), utc - Duration::days(41));
        s.prune(local, utc, &[]);
        assert!(s.sent.contains("ratelimit:svc/a:/p:2026-10-25"));
        assert!(s.sent.contains("unusual:svc/a:2026-10-25"));
        assert!(!s.sent.contains("unusual:svc/a:2026-10-24"));
    }
}
