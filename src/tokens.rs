use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rand::TryRng;
use rand::rngs::SysRng;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use crate::meta_store::{Result, StoreError};
use crate::model::KeyName;
use crate::paths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBinding {
    pub token: String,
    pub key: KeyName,
    pub project: PathBuf,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize, Default)]
struct TokensFile {
    #[serde(default)]
    tokens: Vec<TokenBinding>,
}

/// Placeholder-token bindings persisted in `<dir>/tokens.toml`.
pub struct TokenStore {
    path: PathBuf,
    bindings: Vec<TokenBinding>,
}

fn new_token() -> String {
    let mut bytes = [0u8; 16];
    SysRng
        .try_fill_bytes(&mut bytes)
        .expect("OS random number generator is unavailable");
    let mut s = String::with_capacity(6 + 32);
    s.push_str("aw_ph_");
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

impl TokenStore {
    pub fn open(dir: &Path) -> Result<TokenStore> {
        let path = dir.join("tokens.toml");
        let bindings = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str::<TokensFile>(&text)
                    .map_err(|e| StoreError::Parse {
                        path: path.clone(),
                        // toml errors may quote file content; keep token values out
                        message: e.message().to_string(),
                    })?
                    .tokens
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(source) => return Err(StoreError::Io { path, source }),
        };
        Ok(TokenStore { path, bindings })
    }

    /// Returns the existing binding for (key, project), or creates a new one.
    pub fn issue(&mut self, key: &KeyName, project: &Path) -> Result<TokenBinding> {
        if let Some(b) = self
            .bindings
            .iter()
            .find(|b| &b.key == key && b.project == project)
        {
            return Ok(b.clone());
        }
        let binding = TokenBinding {
            token: new_token(),
            key: key.clone(),
            project: project.to_path_buf(),
            created_at: Utc::now(),
        };
        let mut next = self.bindings.clone();
        next.push(binding.clone());
        self.commit(next)?;
        Ok(binding)
    }

    /// Constant-time token comparison; scans every binding.
    pub fn lookup(&self, token: &str) -> Option<TokenBinding> {
        let mut found: Option<&TokenBinding> = None;
        for b in &self.bindings {
            if bool::from(b.token.as_bytes().ct_eq(token.as_bytes())) {
                found = Some(b);
            }
        }
        found.cloned()
    }

    /// Returns true if a binding was removed.
    pub fn revoke(&mut self, key: &KeyName, project: &Path) -> Result<bool> {
        let next: Vec<TokenBinding> = self
            .bindings
            .iter()
            .filter(|b| !(&b.key == key && b.project == project))
            .cloned()
            .collect();
        if next.len() == self.bindings.len() {
            return Ok(false);
        }
        self.commit(next)?;
        Ok(true)
    }

    pub fn for_key(&self, key: &KeyName) -> Vec<TokenBinding> {
        self.bindings
            .iter()
            .filter(|b| &b.key == key)
            .cloned()
            .collect()
    }

    fn commit(&mut self, next: Vec<TokenBinding>) -> Result<()> {
        let text = toml::to_string_pretty(&TokensFile {
            tokens: next.clone(),
        })
        .map_err(|e| StoreError::Serialize {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        paths::write_atomic(&self.path, text.as_bytes()).map_err(|source| StoreError::Io {
            path: self.path.clone(),
            source,
        })?;
        self.bindings = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aw-tok-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn k() -> KeyName {
        KeyName::parse("openai/prod").unwrap()
    }

    #[test]
    fn token_format_and_lookup() {
        let d = tmp("fmt");
        let mut store = TokenStore::open(&d).unwrap();
        let b = store.issue(&k(), Path::new("/p")).unwrap();
        assert!(b.token.starts_with("aw_ph_") && b.token.len() == 6 + 32);
        assert!(
            b.token[6..]
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
        assert_eq!(store.lookup(&b.token).unwrap().key, k());
        assert!(store.lookup("aw_ph_nope").is_none());
        assert!(store.lookup("").is_none());
        // survives reopen
        let store2 = TokenStore::open(&d).unwrap();
        assert_eq!(store2.lookup(&b.token), Some(b));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn issue_is_idempotent_per_project() {
        let d = tmp("idem");
        let mut store = TokenStore::open(&d).unwrap();
        let a = store.issue(&k(), Path::new("/p")).unwrap();
        let b = store.issue(&k(), Path::new("/p")).unwrap();
        let c = store.issue(&k(), Path::new("/q")).unwrap();
        assert_eq!(a, b);
        assert_ne!(a.token, c.token);
        assert_eq!(store.for_key(&k()).len(), 2);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn revoke_removes_only_that_project() {
        let d = tmp("revoke");
        let mut store = TokenStore::open(&d).unwrap();
        let a = store.issue(&k(), Path::new("/p")).unwrap();
        let c = store.issue(&k(), Path::new("/q")).unwrap();
        assert!(store.revoke(&k(), Path::new("/p")).unwrap());
        assert!(!store.revoke(&k(), Path::new("/p")).unwrap());
        assert!(store.lookup(&a.token).is_none());
        assert!(store.lookup(&c.token).is_some());
        let store2 = TokenStore::open(&d).unwrap();
        assert!(store2.lookup(&a.token).is_none());
        assert_eq!(store2.for_key(&k()).len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn toml_shape_is_human_readable() {
        let d = tmp("shape");
        let mut store = TokenStore::open(&d).unwrap();
        store.issue(&k(), Path::new("/p")).unwrap();
        let text = std::fs::read_to_string(d.join("tokens.toml")).unwrap();
        assert!(text.contains("[[tokens]]"), "{text}");
        assert!(text.contains("key = \"openai/prod\""), "{text}");
        assert!(text.contains("project = \"/p\""), "{text}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn files_are_0600() {
        let d = tmp("mode");
        let mut store = TokenStore::open(&d).unwrap();
        store.issue(&k(), Path::new("/p")).unwrap();
        let mode = std::fs::metadata(d.join("tokens.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        // no temp files left behind
        let leftovers: Vec<_> = std::fs::read_dir(&d).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn parse_error_does_not_echo_tokens() {
        let d = tmp("parse");
        std::fs::write(
            d.join("tokens.toml"),
            "[[tokens]]\ntoken = \"aw_ph_secretvalue\"\nkey = 5\n",
        )
        .unwrap();
        let err = TokenStore::open(&d).err().unwrap().to_string();
        assert!(!err.contains("aw_ph_secretvalue"), "{err}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
