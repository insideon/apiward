use std::io;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::model::{HistoryEvent, HistoryKind, KeyMeta, KeyName, Usage};
use crate::paths;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot read or write file ({path}): {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid file format ({path}): {message}")]
    Parse { path: PathBuf, message: String },
    #[error("cannot save ({path}): {message}")]
    Serialize { path: PathBuf, message: String },
    #[error("key not registered: {0}")]
    UnknownKey(KeyName),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Serialize, Deserialize, Default)]
struct KeysFile {
    #[serde(default)]
    keys: Vec<KeyMeta>,
}

/// Key metadata persisted in `<dir>/keys.toml`. Never holds secret values.
pub struct MetaStore {
    path: PathBuf,
    keys: Vec<KeyMeta>,
}

impl MetaStore {
    pub fn open(dir: &Path) -> Result<MetaStore> {
        let path = dir.join("keys.toml");
        let keys = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str::<KeysFile>(&text)
                    .map_err(|e| StoreError::Parse {
                        path: path.clone(),
                        message: e.to_string(),
                    })?
                    .keys
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(source) => return Err(StoreError::Io { path, source }),
        };
        Ok(MetaStore { path, keys })
    }

    pub fn get(&self, name: &KeyName) -> Option<KeyMeta> {
        self.keys.iter().find(|k| &k.name == name).cloned()
    }

    /// All keys, sorted by name.
    pub fn list(&self) -> Vec<KeyMeta> {
        let mut v = self.keys.clone();
        v.sort_by_key(|k| k.name.to_string());
        v
    }

    pub fn upsert(&mut self, meta: KeyMeta) -> Result<()> {
        let mut next = self.keys.clone();
        match next.iter_mut().find(|k| k.name == meta.name) {
            Some(slot) => *slot = meta,
            None => next.push(meta),
        }
        self.commit(next)
    }

    /// Removes the key's metadata. Returns false if it was not registered.
    pub fn remove(&mut self, name: &KeyName) -> Result<bool> {
        let next: Vec<KeyMeta> = self
            .keys
            .iter()
            .filter(|k| &k.name != name)
            .cloned()
            .collect();
        if next.len() == self.keys.len() {
            return Ok(false);
        }
        self.commit(next)?;
        Ok(true)
    }

    pub fn record(&mut self, name: &KeyName, kind: HistoryKind, detail: &str) -> Result<()> {
        self.modify(name, |k| {
            k.history.push(HistoryEvent {
                at: Utc::now(),
                kind,
                detail: detail.to_string(),
            })
        })
    }

    /// Adds a usage; an identical existing usage is ignored.
    pub fn add_usage(&mut self, name: &KeyName, usage: Usage) -> Result<()> {
        self.modify(name, |k| {
            if !k.usages.contains(&usage) {
                k.usages.push(usage);
            }
        })
    }

    fn modify(&mut self, name: &KeyName, f: impl FnOnce(&mut KeyMeta)) -> Result<()> {
        let mut next = self.keys.clone();
        let meta = next
            .iter_mut()
            .find(|k| &k.name == name)
            .ok_or_else(|| StoreError::UnknownKey(name.clone()))?;
        f(meta);
        self.commit(next)
    }

    /// Persist `next`; only replace in-memory state once the write succeeded.
    fn commit(&mut self, next: Vec<KeyMeta>) -> Result<()> {
        let text = toml::to_string_pretty(&KeysFile { keys: next.clone() }).map_err(|e| {
            StoreError::Serialize {
                path: self.path.clone(),
                message: e.to_string(),
            }
        })?;
        paths::write_atomic(&self.path, text.as_bytes()).map_err(|source| StoreError::Io {
            path: self.path.clone(),
            source,
        })?;
        self.keys = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aw-meta-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn meta(name: &str) -> KeyMeta {
        KeyMeta {
            name: KeyName::parse(name).unwrap(),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: "memo".into(),
            hint: "wxyz".into(),
            usages: vec![],
            history: vec![],
            last_check: None,
            old_key_pending: false,
        }
    }

    #[test]
    fn meta_persists_across_open() {
        let d = tmp("persist");
        let mut s = MetaStore::open(&d).unwrap();
        assert!(s.list().is_empty());
        let m = meta("openai/prod");
        s.upsert(m.clone()).unwrap();
        let s2 = MetaStore::open(&d).unwrap();
        assert_eq!(s2.get(&m.name), Some(m));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn meta_file_never_contains_secret() {
        let d = tmp("secret");
        let mut s = MetaStore::open(&d).unwrap();
        s.upsert(meta("openai/prod")).unwrap();
        let text = std::fs::read_to_string(d.join("keys.toml")).unwrap();
        assert!(!text.contains("sk-"));
        assert!(text.contains("hint = \"wxyz\""));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn toml_shape_is_human_readable() {
        let d = tmp("shape");
        let mut s = MetaStore::open(&d).unwrap();
        let mut m = meta("openai/prod");
        m.usages.push(Usage::Note { text: "x".into() });
        s.upsert(m).unwrap();
        s.upsert(meta("github/ci")).unwrap();
        let text = std::fs::read_to_string(d.join("keys.toml")).unwrap();
        assert!(text.contains("[[keys]]"), "{text}");
        assert!(text.contains("name = \"openai/prod\""), "{text}");
        assert!(text.contains("issued_at = \"2026-12-03\""), "{text}");
        // reopen: usage survives, listing is sorted by name
        let s2 = MetaStore::open(&d).unwrap();
        let names: Vec<String> = s2.list().iter().map(|k| k.name.to_string()).collect();
        assert_eq!(names, ["github/ci", "openai/prod"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn meta_store_remove() {
        let d = tmp("remove");
        let mut s = MetaStore::open(&d).unwrap();
        s.upsert(meta("openai/prod")).unwrap();
        s.upsert(meta("openai/dev")).unwrap();
        let n = KeyName::parse("openai/prod").unwrap();
        assert!(s.remove(&n).unwrap());
        assert!(!s.remove(&n).unwrap());
        assert!(s.get(&n).is_none());
        assert_eq!(s.list().len(), 1);
        let s2 = MetaStore::open(&d).unwrap();
        assert_eq!(s2.list().len(), 1);
        assert!(s2.get(&n).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn upsert_replaces_existing() {
        let d = tmp("upsert");
        let mut s = MetaStore::open(&d).unwrap();
        s.upsert(meta("openai/prod")).unwrap();
        let mut m = meta("openai/prod");
        m.memo = "changed".into();
        s.upsert(m).unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.list()[0].memo, "changed");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn record_appends_history_and_errors_on_unknown() {
        let d = tmp("record");
        let mut s = MetaStore::open(&d).unwrap();
        let n = KeyName::parse("openai/prod").unwrap();
        assert!(matches!(
            s.record(&n, HistoryKind::Added, "x"),
            Err(StoreError::UnknownKey(_))
        ));
        s.upsert(meta("openai/prod")).unwrap();
        s.record(&n, HistoryKind::Rotated, "rotated").unwrap();
        let s2 = MetaStore::open(&d).unwrap();
        let h = &s2.get(&n).unwrap().history;
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].kind, HistoryKind::Rotated);
        assert_eq!(h[0].detail, "rotated");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn add_usage_dedups_and_errors_on_unknown() {
        let d = tmp("usage");
        let mut s = MetaStore::open(&d).unwrap();
        let n = KeyName::parse("openai/prod").unwrap();
        let u = Usage::Project { path: "/p".into() };
        assert!(matches!(
            s.add_usage(&n, u.clone()),
            Err(StoreError::UnknownKey(_))
        ));
        s.upsert(meta("openai/prod")).unwrap();
        s.add_usage(&n, u.clone()).unwrap();
        s.add_usage(&n, u.clone()).unwrap();
        assert_eq!(s.get(&n).unwrap().usages, vec![u]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn keys_file_is_0600_and_corrupt_file_errors() {
        let d = tmp("mode");
        let mut s = MetaStore::open(&d).unwrap();
        s.upsert(meta("openai/prod")).unwrap();
        let mode = std::fs::metadata(d.join("keys.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::write(d.join("keys.toml"), "not [valid").unwrap();
        assert!(matches!(MetaStore::open(&d), Err(StoreError::Parse { .. })));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
