//! App settings (`settings.json` in the app config folder). Missing or corrupt
//! files fall back to the defaults, which turn everything on.

use std::io;
use std::path::Path;

use apiward_core::paths::write_atomic;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifySettings {
    pub expiry: bool,
    pub rejected: bool,
    pub rate_limit: bool,
    pub unusual: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            expiry: true,
            rejected: true,
            rate_limit: true,
            unusual: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub notify: NotifySettings,
    pub auto_check: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notify: NotifySettings::default(),
            auto_check: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        write_atomic(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip_and_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        assert_eq!(Settings::load(&p), Settings::default());
        let s = Settings {
            auto_check: false,
            notify: NotifySettings {
                unusual: false,
                ..Default::default()
            },
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::write(&p, "{nope").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        std::fs::write(&p, r#"{"auto_check":false}"#).unwrap();
        assert!(Settings::load(&p).notify.expiry);
    }
}
