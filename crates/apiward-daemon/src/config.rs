//! Daemon configuration (`config.toml`): allowed OS users and proxy port.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::write_atomic;

pub const DEFAULT_PORT: u16 = 7777;

fn default_port() -> u16 {
    DEFAULT_PORT
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("apiward is not installed. Run `sudo apiward-daemon install`.")]
    Missing,
    #[error("cannot read config.toml: {0}")]
    Io(io::Error),
    #[error("invalid config.toml: {0}")]
    Parse(String),
    #[error("config.toml lists no allowed users")]
    NoAllowedUsers,
}

/// Error for a uid not in `allowed_uids` (management socket and proxy).
pub const NOT_ALLOWED: &str = "this user is not allowed to use apiward";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    pub allowed_uids: Vec<u32>,
    #[serde(default = "default_port")]
    pub port: u16,
}

impl DaemonConfig {
    pub fn load(path: &Path) -> Result<DaemonConfig, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ConfigError::Missing),
            Err(e) => return Err(ConfigError::Io(e)),
        };
        let cfg: DaemonConfig =
            toml::from_str(&text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        if cfg.allowed_uids.is_empty() {
            return Err(ConfigError::NoAllowedUsers);
        }
        if cfg.port == 0 {
            return Err(ConfigError::Parse("port must not be 0".into()));
        }
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string(self).map_err(|e| io::Error::other(e.to_string()))?;
        write_atomic(path, text.as_bytes())
    }

    pub fn is_allowed(&self, uid: u32) -> bool {
        self.allowed_uids.contains(&uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn load_save_roundtrip() {
        let d = tmp();
        let p = d.path().join("config.toml");
        let c = DaemonConfig {
            allowed_uids: vec![501, 502],
            port: 8080,
        };
        c.save(&p).unwrap();
        let back = DaemonConfig::load(&p).unwrap();
        assert_eq!(back, c);
        assert!(back.is_allowed(501));
        assert!(!back.is_allowed(503));
    }

    #[test]
    fn missing_config_is_not_installed_error() {
        let d = tmp();
        let err = DaemonConfig::load(&d.path().join("nope.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::Missing));
        assert_eq!(
            err.to_string(),
            "apiward is not installed. Run `sudo apiward-daemon install`."
        );
    }

    #[test]
    fn empty_allowed_is_error() {
        let d = tmp();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "allowed_uids = []\n").unwrap();
        let err = DaemonConfig::load(&p).unwrap_err();
        assert!(matches!(err, ConfigError::NoAllowedUsers));
        assert_eq!(err.to_string(), "config.toml lists no allowed users");
    }

    #[test]
    fn default_port_7777() {
        let d = tmp();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "allowed_uids = [501]\n").unwrap();
        assert_eq!(DaemonConfig::load(&p).unwrap().port, 7777);
    }

    #[test]
    fn zero_port_and_unknown_fields_rejected() {
        let d = tmp();
        let p = d.path().join("config.toml");
        std::fs::write(&p, "allowed_uids = [501]\nport = 0\n").unwrap();
        assert!(matches!(DaemonConfig::load(&p), Err(ConfigError::Parse(_))));
        std::fs::write(&p, "allowed_uids = [501]\nprot = 1\n").unwrap();
        assert!(matches!(DaemonConfig::load(&p), Err(ConfigError::Parse(_))));
    }
}
