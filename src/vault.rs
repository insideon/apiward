//! Encrypted per-owner vault file.
//!
//! Format: `b"AWV1" || nonce(24) || XChaCha20-Poly1305(key, nonce, plaintext)`
//! where the plaintext is JSON `{"<uid>": {"<key name>": "<value>"}}`. A fresh
//! nonce is used for every save. The 32-byte key lives in a separate 0600 file.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::TryRng;
use rand::rngs::SysRng;
use zeroize::Zeroizing;

use crate::model::KeyName;
use crate::paths;
use crate::secret_store::{SecretStore, StoreError};

const MAGIC: &[u8; 4] = b"AWV1";
const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;

type Secrets = HashMap<u32, HashMap<String, Zeroizing<String>>>;

pub struct VaultStore {
    key: Zeroizing<[u8; KEY_LEN]>,
    vault_path: PathBuf,
    secrets: Mutex<Secrets>,
}

fn random_bytes<const N: usize>() -> Result<[u8; N], StoreError> {
    let mut b = [0u8; N];
    SysRng
        .try_fill_bytes(&mut b)
        .map_err(|_| StoreError::Io(std::io::Error::other("OS random number generator failed")))?;
    Ok(b)
}

fn read_key(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>, StoreError> {
    let mut bytes = Zeroizing::new(Vec::new());
    std::fs::File::open(path)?.read_to_end(&mut bytes)?;
    let key: [u8; KEY_LEN] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| StoreError::Corrupt)?;
    Ok(Zeroizing::new(key))
}

/// Read the key file, creating it (0600, never truncating) if missing.
fn load_or_create_key(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>, StoreError> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(mut f) => {
            let key = Zeroizing::new(random_bytes::<KEY_LEN>()?);
            if let Err(e) = f.write_all(&*key).and_then(|_| f.sync_all()) {
                drop(f);
                let _ = std::fs::remove_file(path);
                return Err(e.into());
            }
            Ok(key)
        }
        // Existing key (or lost a creation race): never truncate, just read.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_key(path),
        Err(e) => Err(e.into()),
    }
}

fn decrypt(cipher: &XChaCha20Poly1305, data: &[u8]) -> Result<Secrets, StoreError> {
    if data.len() < MAGIC.len() + NONCE_LEN || &data[..MAGIC.len()] != MAGIC {
        return Err(StoreError::Corrupt);
    }
    let (nonce, ct) = data[MAGIC.len()..].split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| StoreError::Corrupt)?;
    let plain = cipher
        .decrypt(&XNonce::from(nonce), ct)
        .map(Zeroizing::new)
        .map_err(|_| StoreError::Corrupt)?;
    serde_json::from_slice(&plain).map_err(|_| StoreError::Corrupt)
}

impl VaultStore {
    /// Open the vault, creating the key file if needed. A missing vault file is
    /// an empty vault; an unreadable one is `Corrupt` and is never overwritten.
    pub fn open(key_path: &Path, vault_path: &Path) -> Result<VaultStore, StoreError> {
        let key = load_or_create_key(key_path)?;
        let cipher = XChaCha20Poly1305::new(&(*key).into());
        let secrets = match std::fs::read(vault_path) {
            Ok(data) => decrypt(&cipher, &data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Secrets::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(VaultStore {
            key,
            vault_path: vault_path.to_path_buf(),
            secrets: Mutex::new(secrets),
        })
    }

    /// Encrypt `secrets` with a fresh nonce and replace the vault file.
    fn save(&self, secrets: &Secrets) -> Result<(), StoreError> {
        let plain = Zeroizing::new(serde_json::to_vec(secrets).map_err(|_| StoreError::Corrupt)?);
        let nonce = random_bytes::<NONCE_LEN>()?;
        let cipher = XChaCha20Poly1305::new(&(*self.key).into());
        let ct = cipher
            .encrypt(&XNonce::from(nonce), plain.as_slice())
            .map_err(|_| StoreError::Corrupt)?;
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ct.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        paths::write_atomic(&self.vault_path, &out)?;
        Ok(())
    }
}

impl SecretStore for VaultStore {
    fn get(&self, owner: u32, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError> {
        let map = self.secrets.lock().map_err(|_| StoreError::Poisoned)?;
        Ok(map
            .get(&owner)
            .and_then(|m| m.get(&name.to_string()))
            .cloned())
    }

    fn set(&self, owner: u32, name: &KeyName, value: &str) -> Result<(), StoreError> {
        let mut map = self.secrets.lock().map_err(|_| StoreError::Poisoned)?;
        let name = name.to_string();
        let old = map
            .entry(owner)
            .or_default()
            .insert(name.clone(), Zeroizing::new(value.to_string()));
        if let Err(e) = self.save(&map) {
            // Saving failed: put the in-memory state back.
            let user = map.entry(owner).or_default();
            match old {
                Some(v) => user.insert(name, v),
                None => user.remove(&name),
            };
            return Err(e);
        }
        Ok(())
    }

    fn delete(&self, owner: u32, name: &KeyName) -> Result<(), StoreError> {
        let mut map = self.secrets.lock().map_err(|_| StoreError::Poisoned)?;
        let name = name.to_string();
        let Some(old) = map.get_mut(&owner).and_then(|m| m.remove(&name)) else {
            return Ok(());
        };
        if let Err(e) = self.save(&map) {
            map.entry(owner).or_default().insert(name, old);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn name() -> KeyName {
        KeyName::parse("openai/prod").unwrap()
    }

    fn paths(d: &Path) -> (PathBuf, PathBuf) {
        (d.join("vault.key"), d.join("vault.bin"))
    }

    #[test]
    fn vault_roundtrip_persists_and_is_encrypted() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-secret-123").unwrap();
        drop(s);
        let s = VaultStore::open(&k, &v).unwrap();
        assert_eq!(
            s.get(501, &name()).unwrap().unwrap().as_str(),
            "sk-secret-123"
        );
        let bytes = std::fs::read(&v).unwrap();
        assert_eq!(&bytes[..4], b"AWV1");
        assert!(!bytes.windows(13).any(|w| w == b"sk-secret-123"));
    }

    #[test]
    fn owners_are_isolated_in_store() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        assert!(s.get(502, &name()).unwrap().is_none());
        s.delete(502, &name()).unwrap();
        assert_eq!(s.get(501, &name()).unwrap().unwrap().as_str(), "sk-a");
    }

    #[test]
    fn delete_persists() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        s.delete(501, &name()).unwrap();
        drop(s);
        let s = VaultStore::open(&k, &v).unwrap();
        assert!(s.get(501, &name()).unwrap().is_none());
    }

    #[test]
    fn new_nonce_each_save() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        let first = std::fs::read(&v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        let second = std::fs::read(&v).unwrap();
        assert_ne!(first, second);
        assert_ne!(first[4..28], second[4..28]);
    }

    #[test]
    fn corrupt_vault_fails_without_overwrite() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        drop(s);
        let mut bytes = std::fs::read(&v).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&v, &bytes).unwrap();
        assert!(matches!(VaultStore::open(&k, &v), Err(StoreError::Corrupt)));
        assert_eq!(std::fs::read(&v).unwrap(), bytes);
    }

    #[test]
    fn bad_magic_and_truncated_are_corrupt() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        std::fs::write(&v, b"AWV1short").unwrap();
        assert!(matches!(VaultStore::open(&k, &v), Err(StoreError::Corrupt)));
        std::fs::write(&v, [b'X'; 80]).unwrap();
        assert!(matches!(VaultStore::open(&k, &v), Err(StoreError::Corrupt)));
    }

    #[test]
    fn wrong_key_is_corrupt() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        drop(s);
        std::fs::write(&k, [7u8; 32]).unwrap();
        assert!(matches!(VaultStore::open(&k, &v), Err(StoreError::Corrupt)));
    }

    #[test]
    fn bad_key_length_is_corrupt_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        std::fs::write(&k, [1u8; 10]).unwrap();
        assert!(matches!(VaultStore::open(&k, &v), Err(StoreError::Corrupt)));
        assert_eq!(std::fs::read(&k).unwrap(), [1u8; 10]);
    }

    #[test]
    fn existing_key_is_reused_not_truncated() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        drop(VaultStore::open(&k, &v).unwrap());
        let before = std::fs::read(&k).unwrap();
        assert_eq!(before.len(), 32);
        drop(VaultStore::open(&k, &v).unwrap());
        assert_eq!(std::fs::read(&k).unwrap(), before);
    }

    #[test]
    fn failed_save_leaves_memory_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let (k, _) = paths(d.path());
        // Vault path in a missing directory: open succeeds (no file), save fails.
        let v = d.path().join("missing/vault.bin");
        let s = VaultStore::open(&k, &v).unwrap();
        assert!(s.set(501, &name(), "sk-a").is_err());
        assert!(s.get(501, &name()).unwrap().is_none());
    }

    #[test]
    fn key_and_vault_files_are_0600() {
        let d = tempfile::tempdir().unwrap();
        let (k, v) = paths(d.path());
        let s = VaultStore::open(&k, &v).unwrap();
        s.set(501, &name(), "sk-a").unwrap();
        for p in [&k, &v] {
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{}", p.display());
        }
    }
}
