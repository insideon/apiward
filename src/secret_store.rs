//! Secret storage: the only place real key values live.

use std::collections::HashMap;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::model::KeyName;

/// Never carries a secret value or key bytes.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("vault I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("vault is corrupt or the vault key does not match")]
    Corrupt,
    #[error("stored value is not valid UTF-8")]
    InvalidUtf8,
    #[error("store lock error")]
    Poisoned,
}

pub trait SecretStore: Send + Sync {
    fn get(&self, owner: u32, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError>;
    fn set(&self, owner: u32, name: &KeyName, value: &str) -> Result<(), StoreError>;
    fn delete(&self, owner: u32, name: &KeyName) -> Result<(), StoreError>;
}

/// In-memory store, one map per owner uid.
#[derive(Default)]
pub struct MemoryStore {
    map: Mutex<HashMap<u32, HashMap<String, Zeroizing<String>>>>,
}

impl SecretStore for MemoryStore {
    fn get(&self, owner: u32, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError> {
        let map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        Ok(map
            .get(&owner)
            .and_then(|m| m.get(&name.to_string()))
            .cloned())
    }
    fn set(&self, owner: u32, name: &KeyName, value: &str) -> Result<(), StoreError> {
        let mut map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        map.entry(owner)
            .or_default()
            .insert(name.to_string(), Zeroizing::new(value.to_string()));
        Ok(())
    }
    fn delete(&self, owner: u32, name: &KeyName) -> Result<(), StoreError> {
        let mut map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        if let Some(m) = map.get_mut(&owner) {
            m.remove(&name.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip_with_owner() {
        let s = MemoryStore::default();
        let n = KeyName::parse("openai/test").unwrap();
        assert!(s.get(501, &n).unwrap().is_none());
        s.set(501, &n, "sk-111").unwrap();
        assert_eq!(s.get(501, &n).unwrap().unwrap().as_str(), "sk-111");
        assert!(s.get(502, &n).unwrap().is_none());
        s.set(501, &n, "sk-222").unwrap();
        assert_eq!(s.get(501, &n).unwrap().unwrap().as_str(), "sk-222");
        s.delete(501, &n).unwrap();
        assert!(s.get(501, &n).unwrap().is_none());
        s.delete(501, &n).unwrap();
    }

    #[test]
    fn error_display_has_no_value() {
        for e in [
            StoreError::Corrupt,
            StoreError::InvalidUtf8,
            StoreError::Poisoned,
        ] {
            assert!(!e.to_string().contains("sk-"));
        }
    }
}
