//! "Already notified" state (`state.json` in the app data folder). Holds
//! notice ids, never key values. Missing or corrupt files start empty.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use apiward_core::paths::write_atomic;
use chrono::{DateTime, Duration, NaiveDate, Utc};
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

    /// Forgets ids recorded more than 40 days ago.
    pub fn prune(&mut self, today: NaiveDate) {
        let cutoff = today - Duration::days(40);
        self.sent.ids.retain(|_, d| *d >= cutoff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        back.prune(today);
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
}
