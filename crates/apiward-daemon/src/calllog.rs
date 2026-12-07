//! The call log file store: append with rotation, streaming filtered reads.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};

pub use apiward_core::calllog::{CallRecord, LogFilter};

/// Default size limit of one log file; with two rotated files the log stays under about 30 MB.
pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;

pub struct CallLog {
    path: PathBuf,
    max_bytes: u64,
    file: Mutex<File>,
}

fn open_append(path: &Path, create_new: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.append(true).mode(0o600);
    if create_new {
        // Never follows a symlink planted at the path.
        o.create_new(true);
    } else {
        o.create(true);
    }
    o.open(path)
}

impl CallLog {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with_limit(dir, DEFAULT_MAX_BYTES)
    }

    pub fn open_with_limit(dir: &Path, max_bytes: u64) -> io::Result<Self> {
        apiward_core::paths::ensure_dir(dir)?;
        let path = dir.join("calls.jsonl");
        let file = open_append(&path, false)?;
        Ok(Self {
            path,
            max_bytes,
            file: Mutex::new(file),
        })
    }

    fn rotated(&self, n: u32) -> PathBuf {
        let mut s = self.path.clone().into_os_string();
        s.push(format!(".{n}"));
        PathBuf::from(s)
    }

    /// `.2` is dropped, `.1` becomes `.2`, the current file becomes `.1`, and a new file starts.
    fn rotate(&self, file: &mut File) -> io::Result<()> {
        let (p1, p2) = (self.rotated(1), self.rotated(2));
        match std::fs::remove_file(&p2) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        match std::fs::rename(&p1, &p2) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        match std::fs::rename(&self.path, &p1) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        *file = open_append(&self.path, true)?;
        Ok(())
    }

    pub fn append(&self, rec: &CallRecord) -> io::Result<()> {
        let mut rec = rec.clone();
        // Never persist more than the `aw_ph_xxxx` prefix of the placeholder token.
        rec.token = rec.token.chars().take(10).collect();
        let mut line = serde_json::to_string(&rec).map_err(io::Error::other)?;
        line.push('\n');
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let size = file.metadata()?.len();
        if size > 0 && size + line.len() as u64 > self.max_bytes {
            self.rotate(&mut file)?;
        }
        file.write_all(line.as_bytes())
    }

    /// Streams every parsable record, oldest first (`.2`, `.1`, then the current file).
    /// Malformed lines are skipped; a missing file is empty.
    fn for_each(&self, mut f: impl FnMut(CallRecord)) -> io::Result<()> {
        for path in [self.rotated(2), self.rotated(1), self.path.clone()] {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            // Raw lines: one that is not valid UTF-8 (a record cut off mid
            // character) is skipped like any malformed line. Only a read
            // error ends the file.
            for line in BufReader::new(file).split(b'\n') {
                let Ok(line) = line else { break };
                if let Ok(r) = serde_json::from_slice::<CallRecord>(&line) {
                    f(r);
                }
            }
        }
        Ok(())
    }

    /// Newest first, at most `limit` records.
    pub fn read(&self, filter: &LogFilter, limit: usize) -> io::Result<Vec<CallRecord>> {
        let mut keep: VecDeque<CallRecord> = VecDeque::new();
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.for_each(|r| {
            if r.owner == filter.owner
                && filter.key.as_ref().is_none_or(|k| &r.key == k)
                && filter.project.as_ref().is_none_or(|p| &r.project == p)
            {
                if keep.len() == limit {
                    keep.pop_front();
                }
                keep.push_back(r);
            }
        })?;
        Ok(keep.into_iter().rev().collect())
    }

    /// All of the owner's records at or after `since` (no limit), oldest first.
    /// Malformed lines are skipped, as in `read`.
    pub fn read_since(&self, owner: u32, since: DateTime<Utc>) -> io::Result<Vec<CallRecord>> {
        let mut out = Vec::new();
        self.for_each(|r| {
            if r.owner == owner && r.at >= since {
                out.push(r);
            }
        })?;
        Ok(out)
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

    #[test]
    fn invalid_utf8_line_does_not_hide_later_records() {
        let d = tmp("utf8");
        let log = CallLog::open(&d).unwrap();
        log.append(&rec(Utc::now(), "k/a", "/p")).unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(d.join("calls.jsonl"))
                .unwrap();
            // A record cut off in the middle of "é" (0xC3 0xA9).
            f.write_all(b"{\"key\":\"caf\xC3\n").unwrap();
        }
        log.append(&rec(Utc::now(), "k/b", "/p")).unwrap();
        let keys: Vec<String> = log
            .read(&filter(501), 10)
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, vec!["k/b", "k/a"]);
    }

    fn line_len(r: &CallRecord) -> u64 {
        let mut r = r.clone();
        r.token = r.token.chars().take(10).collect();
        serde_json::to_string(&r).unwrap().len() as u64 + 1
    }

    fn count_lines(p: &Path) -> usize {
        std::fs::read_to_string(p).unwrap().lines().count()
    }

    #[test]
    fn rotates_when_over_limit() {
        let d = tmp("rotate");
        let log = CallLog::open_with_limit(&d, 2000).unwrap();
        let t = Utc::now();
        let one = rec(t, "k/a", "/p");
        for i in 0..40 {
            log.append(&rec(t + Duration::seconds(i), "k/a", "/p"))
                .unwrap();
        }
        assert!(d.join("calls.jsonl.1").exists());
        for name in ["calls.jsonl", "calls.jsonl.1", "calls.jsonl.2"] {
            let p = d.join(name);
            if p.exists() {
                assert!(
                    std::fs::metadata(&p).unwrap().len() <= 2000 + line_len(&one),
                    "{name}"
                );
                assert_eq!(
                    std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        let got = log.read(&filter(501), 1000).unwrap();
        assert!(!got.is_empty() && got.len() <= 40);
        assert!(got.len() < 40, "oldest records should have been dropped");
        assert!(got.windows(2).all(|w| w[0].at > w[1].at));
        assert_eq!(got[0].at, t + Duration::seconds(39));
        let total: usize = ["calls.jsonl", "calls.jsonl.1", "calls.jsonl.2"]
            .iter()
            .filter(|n| d.join(n).exists())
            .map(|n| count_lines(&d.join(n)))
            .sum();
        assert_eq!(got.len(), total);
    }

    #[test]
    fn read_since_spans_rotated_files() {
        let d = tmp("since-rot");
        let log = CallLog::open_with_limit(&d, 2000).unwrap();
        let t = Utc::now();
        for i in 0..30 {
            log.append(&rec(t + Duration::seconds(i), "k/a", "/p"))
                .unwrap();
        }
        assert!(d.join("calls.jsonl.1").exists());
        let got = log.read_since(501, t - Duration::days(1)).unwrap();
        let total: usize = ["calls.jsonl", "calls.jsonl.1", "calls.jsonl.2"]
            .iter()
            .filter(|n| d.join(n).exists())
            .map(|n| count_lines(&d.join(n)))
            .sum();
        assert_eq!(got.len(), total);
        assert!(got.len() > count_lines(&d.join("calls.jsonl")));
        assert!(got.windows(2).all(|w| w[0].at < w[1].at));
        assert_eq!(got.last().unwrap().at, t + Duration::seconds(29));
    }

    #[test]
    fn third_rotation_drops_oldest() {
        let d = tmp("third");
        let log = CallLog::open_with_limit(&d, 600).unwrap();
        let t = Utc::now();
        // The very first record is marked by its key; keep appending until it is gone.
        log.append(&rec(t, "first/one", "/p")).unwrap();
        let mut i = 1;
        while !d.join("calls.jsonl.2").exists() {
            log.append(&rec(t + Duration::seconds(i), "k/a", "/p"))
                .unwrap();
            i += 1;
            assert!(i < 200);
        }
        let first = std::fs::read_to_string(d.join("calls.jsonl.2")).unwrap();
        assert!(first.contains("first/one"));
        // One more rotation: the old `.2` is gone.
        let before = d.join("calls.jsonl.1");
        let marker = std::fs::read_to_string(&before).unwrap();
        while std::fs::read_to_string(d.join("calls.jsonl.2")).unwrap() != marker {
            log.append(&rec(t + Duration::seconds(i), "k/a", "/p"))
                .unwrap();
            i += 1;
            assert!(i < 400);
        }
        let all = log.read(&filter(501), 10_000).unwrap();
        assert!(all.iter().all(|r| r.key != "first/one"));
    }
}
