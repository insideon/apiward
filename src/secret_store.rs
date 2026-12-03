//! Secret storage: the only place real key values live.

use std::collections::HashMap;
use std::sync::Mutex;

use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use zeroize::Zeroizing;

use crate::model::KeyName;

const SERVICE: &str = "apiward";
/// errSecItemNotFound
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// Never carries a secret value; only a status code / description.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("keychain error: {0}")]
    Backend(String),
    #[error("stored value is not valid UTF-8")]
    InvalidUtf8,
    #[error("store lock error")]
    Poisoned,
}

pub trait SecretStore: Send + Sync {
    fn get(&self, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError>;
    fn set(&self, name: &KeyName, value: &str) -> Result<(), StoreError>;
    fn delete(&self, name: &KeyName) -> Result<(), StoreError>;
}

#[derive(Default)]
pub struct MemoryStore {
    map: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl SecretStore for MemoryStore {
    fn get(&self, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError> {
        let map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        Ok(map.get(&name.to_string()).cloned())
    }
    fn set(&self, name: &KeyName, value: &str) -> Result<(), StoreError> {
        let mut map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        map.insert(name.to_string(), Zeroizing::new(value.to_string()));
        Ok(())
    }
    fn delete(&self, name: &KeyName) -> Result<(), StoreError> {
        let mut map = self.map.lock().map_err(|_| StoreError::Poisoned)?;
        map.remove(&name.to_string());
        Ok(())
    }
}

/// macOS login keychain, generic password: service `apiward`, account = key name.
/// Default access control and not synchronizable (ACLs come in plan 3).
#[derive(Default)]
pub struct KeychainStore;

impl KeychainStore {
    pub fn new() -> Self {
        KeychainStore
    }
}

fn backend_err(e: security_framework::base::Error) -> StoreError {
    StoreError::Backend(format!("OSStatus {}", e.code()))
}

impl SecretStore for KeychainStore {
    fn get(&self, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError> {
        match get_generic_password(SERVICE, &name.to_string()) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                let s = std::str::from_utf8(&bytes).map_err(|_| StoreError::InvalidUtf8)?;
                Ok(Some(Zeroizing::new(s.to_string())))
            }
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(backend_err(e)),
        }
    }
    fn set(&self, name: &KeyName, value: &str) -> Result<(), StoreError> {
        set_generic_password(SERVICE, &name.to_string(), value.as_bytes()).map_err(backend_err)
    }
    fn delete(&self, name: &KeyName) -> Result<(), StoreError> {
        match delete_generic_password(SERVICE, &name.to_string()) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(backend_err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::KeyName;

    fn roundtrip(s: &dyn SecretStore, n: &KeyName) {
        assert!(s.get(n).unwrap().is_none());
        s.set(n, "sk-111").unwrap();
        assert_eq!(
            s.get(n).unwrap().as_deref().map(|v| v.as_str()),
            Some("sk-111")
        );
        s.set(n, "sk-222").unwrap();
        assert_eq!(s.get(n).unwrap().unwrap().as_str(), "sk-222");
        s.delete(n).unwrap();
        assert!(s.get(n).unwrap().is_none());
        // deleting a missing item is fine
        s.delete(n).unwrap();
    }

    #[test]
    fn memory_roundtrip() {
        roundtrip(
            &MemoryStore::default(),
            &KeyName::parse("openai/test").unwrap(),
        );
    }

    #[test]
    fn error_display_has_no_value() {
        let e = StoreError::Backend("OSStatus -1".into());
        assert!(!e.to_string().contains("sk-"));
    }

    struct Cleanup<'a>(&'a KeychainStore, KeyName);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.delete(&self.1);
        }
    }

    #[test]
    #[ignore = "touches real login keychain"]
    fn keychain_roundtrip() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let label = format!("{:x}{:x}", nanos, std::process::id());
        let name = KeyName::parse(&format!("zz-apiward-test/{label}")).unwrap();
        let store = KeychainStore::new();
        let _guard = Cleanup(&store, name.clone());
        roundtrip(&store, &name);
    }
}
