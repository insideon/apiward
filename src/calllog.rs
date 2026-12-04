use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub at: DateTime<Utc>,
    /// OS uid of the token owner.
    pub owner: u32,
    pub token: String,
    pub key: String,
    pub project: PathBuf,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub elapsed_ms: u64,
    /// The proxy refused the request itself (never forwarded). Lines written before
    /// this field existed read as `false`.
    #[serde(default)]
    pub refused: bool,
}

#[derive(Debug, Clone)]
pub struct LogFilter {
    /// Only this owner's records are returned.
    pub owner: u32,
    pub key: Option<String>,
    pub project: Option<PathBuf>,
}

pub struct CallLog {
    path: PathBuf,
    file: Mutex<File>,
}

impl CallLog {
    pub fn open(dir: &Path) -> io::Result<Self> {
        crate::paths::ensure_dir(dir)?;
        let path = dir.join("calls.jsonl");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self {
            path,
            file: Mutex::new(file),
        })
    }

    pub fn append(&self, rec: &CallRecord) -> io::Result<()> {
        let mut rec = rec.clone();
        // Never persist more than the `aw_ph_xxxx` prefix of the placeholder token.
        rec.token = rec.token.chars().take(10).collect();
        let mut line = serde_json::to_string(&rec).map_err(io::Error::other)?;
        line.push('\n');
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        file.write_all(line.as_bytes())
    }

    pub fn read(&self, filter: &LogFilter, limit: usize) -> io::Result<Vec<CallRecord>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<CallRecord>(l).ok())
            .filter(|r| r.owner == filter.owner)
            .filter(|r| filter.key.as_ref().is_none_or(|k| &r.key == k))
            .filter(|r| filter.project.as_ref().is_none_or(|p| &r.project == p))
            .take(limit)
            .collect())
    }

    /// All of the owner's records at or after `since` (no limit), oldest first.
    /// Malformed lines are skipped, as in `read`.
    pub fn read_since(&self, owner: u32, since: DateTime<Utc>) -> io::Result<Vec<CallRecord>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(text
            .lines()
            .filter_map(|l| serde_json::from_str::<CallRecord>(l).ok())
            .filter(|r| r.owner == owner && r.at >= since)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use std::os::unix::fs::PermissionsExt;

    const TOKEN: &str = "aw_ph_0123456789abcdef0123456789abcdef";

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aw-log-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn filter(owner: u32) -> LogFilter {
        LogFilter {
            owner,
            key: None,
            project: None,
        }
    }

    fn rec(at: DateTime<Utc>, key: &str, project: &str) -> CallRecord {
        CallRecord {
            at,
            owner: 501,
            token: TOKEN.into(),
            key: key.into(),
            project: PathBuf::from(project),
            method: "POST".into(),
            path: "/v1/chat".into(),
            status: 200,
            elapsed_ms: 12,
            refused: false,
        }
    }

    #[test]
    fn log_roundtrip_newest_first_and_filters() {
        let d = tmp("rt");
        let log = CallLog::open(&d).unwrap();
        let t = Utc::now();
        log.append(&rec(t, "openai/prod", "/p/a")).unwrap();
        log.append(&rec(t + Duration::seconds(1), "stripe/test", "/p/a"))
            .unwrap();
        log.append(&rec(t + Duration::seconds(2), "openai/prod", "/p/b"))
            .unwrap();

        let all = log.read(&filter(501), 10).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all[0].at > all[1].at && all[1].at > all[2].at);
        assert_eq!(all[0].project, PathBuf::from("/p/b"));

        assert_eq!(log.read(&filter(501), 2).unwrap().len(), 2);

        let by_key = log
            .read(
                &LogFilter {
                    owner: 501,
                    key: Some("openai/prod".into()),
                    project: None,
                },
                10,
            )
            .unwrap();
        assert_eq!(by_key.len(), 2);
        let by_proj = log
            .read(
                &LogFilter {
                    owner: 501,
                    key: None,
                    project: Some("/p/a".into()),
                },
                10,
            )
            .unwrap();
        assert_eq!(by_proj.len(), 2);
        let both = log
            .read(
                &LogFilter {
                    owner: 501,
                    key: Some("openai/prod".into()),
                    project: Some("/p/a".into()),
                },
                10,
            )
            .unwrap();
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].key, "openai/prod");
        assert_eq!(both[0].token, "aw_ph_0123");
    }

    #[test]
    fn log_filter_by_owner() {
        let d = tmp("owner");
        let log = CallLog::open(&d).unwrap();
        let mut other = rec(Utc::now(), "openai/prod", "/p/a");
        other.owner = 502;
        log.append(&rec(Utc::now(), "openai/prod", "/p/a")).unwrap();
        log.append(&other).unwrap();
        let mine = log.read(&filter(501), 10).unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].owner, 501);
        assert_eq!(log.read(&filter(502), 10).unwrap().len(), 1);
        assert!(log.read(&filter(503), 10).unwrap().is_empty());
        let text = std::fs::read_to_string(d.join("calls.jsonl")).unwrap();
        assert!(text.contains("\"owner\":501"), "{text}");
    }

    #[test]
    fn read_since_filters_owner_and_time_and_skips_malformed() {
        let d = tmp("since");
        let log = CallLog::open(&d).unwrap();
        let t = Utc::now();
        let mut other = rec(t, "k/a", "/p");
        other.owner = 502;
        log.append(&rec(t - Duration::days(3), "k/a", "/p"))
            .unwrap();
        log.append(&rec(t, "k/a", "/p")).unwrap();
        log.append(&other).unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(d.join("calls.jsonl"))
                .unwrap();
            writeln!(f, "not json").unwrap();
        }
        let got = log.read_since(501, t - Duration::days(1)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].owner, 501);
        std::fs::remove_file(d.join("calls.jsonl")).unwrap();
        assert!(log.read_since(501, t).unwrap().is_empty());
    }

    #[test]
    fn refused_roundtrips_and_old_lines_read_as_forwarded() {
        let d = tmp("refused");
        let log = CallLog::open(&d).unwrap();
        let t = Utc::now();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(d.join("calls.jsonl"))
                .unwrap();
            // A line written before `refused` existed.
            writeln!(
                f,
                r#"{{"at":"{}","owner":501,"token":"aw_ph_0123","key":"k/a","project":"/p","method":"GET","path":"/x","status":429,"elapsed_ms":0}}"#,
                t.to_rfc3339()
            )
            .unwrap();
        }
        let mut refused = rec(t, "k/b", "/p");
        refused.refused = true;
        log.append(&refused).unwrap();
        let got = log.read_since(501, t - Duration::seconds(1)).unwrap();
        assert_eq!(got.len(), 2);
        assert!(!got[0].refused);
        assert_eq!(got[0].status, 429);
        assert!(got[1].refused);
    }

    #[test]
    fn log_truncates_token() {
        let d = tmp("trunc");
        let log = CallLog::open(&d).unwrap();
        log.append(&rec(Utc::now(), "k/a", "/p")).unwrap();
        let text = std::fs::read_to_string(d.join("calls.jsonl")).unwrap();
        assert!(!text.contains(TOKEN));
        assert!(!text.contains("0123456789abcdef"));
        assert!(text.contains("\"aw_ph_0123\""));
    }

    #[test]
    fn log_file_is_0600_and_one_line_per_record() {
        let d = tmp("mode");
        let log = CallLog::open(&d).unwrap();
        log.append(&rec(Utc::now(), "k/a", "/p")).unwrap();
        log.append(&rec(Utc::now(), "k/a", "/p")).unwrap();
        let f = d.join("calls.jsonl");
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap().lines().count(), 2);
    }

    #[test]
    fn read_skips_malformed_lines_and_missing_file_is_empty() {
        let d = tmp("bad");
        let log = CallLog::open(&d).unwrap();
        log.append(&rec(Utc::now(), "k/a", "/p")).unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(d.join("calls.jsonl"))
                .unwrap();
            writeln!(f, "not json").unwrap();
        }
        log.append(&rec(Utc::now(), "k/b", "/p")).unwrap();
        assert_eq!(log.read(&filter(501), 10).unwrap().len(), 2);

        std::fs::remove_file(d.join("calls.jsonl")).unwrap();
        assert!(log.read(&filter(501), 10).unwrap().is_empty());
    }
}
