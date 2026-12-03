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
    pub token: String,
    pub key: String,
    pub project: PathBuf,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub elapsed_ms: u64,
}

#[derive(Debug, Default, Clone)]
pub struct LogFilter {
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
            .filter(|r| filter.key.as_ref().is_none_or(|k| &r.key == k))
            .filter(|r| filter.project.as_ref().is_none_or(|p| &r.project == p))
            .take(limit)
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

    fn rec(at: DateTime<Utc>, key: &str, project: &str) -> CallRecord {
        CallRecord {
            at,
            token: TOKEN.into(),
            key: key.into(),
            project: PathBuf::from(project),
            method: "POST".into(),
            path: "/v1/chat".into(),
            status: 200,
            elapsed_ms: 12,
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

        let all = log.read(&LogFilter::default(), 10).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all[0].at > all[1].at && all[1].at > all[2].at);
        assert_eq!(all[0].project, PathBuf::from("/p/b"));

        assert_eq!(log.read(&LogFilter::default(), 2).unwrap().len(), 2);

        let by_key = log
            .read(
                &LogFilter {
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
        assert_eq!(log.read(&LogFilter::default(), 10).unwrap().len(), 2);

        std::fs::remove_file(d.join("calls.jsonl")).unwrap();
        assert!(log.read(&LogFilter::default(), 10).unwrap().is_empty());
    }
}
