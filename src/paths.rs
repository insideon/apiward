use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Locations the daemon uses: persistent data and runtime (socket) directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonPaths {
    pub data_dir: PathBuf,
    pub run_dir: PathBuf,
}

impl DaemonPaths {
    pub fn config(&self) -> PathBuf {
        self.data_dir.join("config.toml")
    }
    pub fn vault_key(&self) -> PathBuf {
        self.data_dir.join("vault.key")
    }
    pub fn vault(&self) -> PathBuf {
        self.data_dir.join("vault.bin")
    }
    pub fn tokens(&self) -> PathBuf {
        self.data_dir.join("tokens.toml")
    }
    pub fn calls(&self) -> PathBuf {
        self.data_dir.join("calls.jsonl")
    }
    /// Per-user metadata directory.
    pub fn user_dir(&self, uid: u32) -> PathBuf {
        self.data_dir.join("users").join(uid.to_string())
    }
    pub fn socket(&self) -> PathBuf {
        self.run_dir.join("aw.sock")
    }
}

/// Test-only socket override (`APIWARD_TEST_SOCKET`). Debug builds only; an
/// empty value counts as unset.
#[cfg(debug_assertions)]
pub fn client_socket_override() -> Option<PathBuf> {
    std::env::var_os("APIWARD_TEST_SOCKET")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Socket the CLI connects to.
pub fn client_socket() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = client_socket_override() {
        return p;
    }
    crate::platform::system_paths().socket()
}

/// Create `dir` (and parents) if missing and force mode 0700 on it.
pub fn ensure_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Atomically replace `path` with `bytes`: write a 0600 temp file in the same
/// directory, fsync, then rename over the target.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ensure_dir_creates_with_0700() {
        let base = std::env::temp_dir().join(format!("aw-test-{}", std::process::id()));
        let dir = base.join("nested/home");
        let _ = std::fs::remove_dir_all(&base);
        ensure_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        // idempotent, and fixes loose permissions
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn daemon_paths_layout() {
        let p = DaemonPaths {
            data_dir: PathBuf::from("/d"),
            run_dir: PathBuf::from("/r"),
        };
        assert_eq!(p.config(), PathBuf::from("/d/config.toml"));
        assert_eq!(p.vault_key(), PathBuf::from("/d/vault.key"));
        assert_eq!(p.vault(), PathBuf::from("/d/vault.bin"));
        assert_eq!(p.tokens(), PathBuf::from("/d/tokens.toml"));
        assert_eq!(p.calls(), PathBuf::from("/d/calls.jsonl"));
        assert_eq!(p.user_dir(501), PathBuf::from("/d/users/501"));
        assert_eq!(p.socket(), PathBuf::from("/r/aw.sock"));
    }

    // Env-var tests share one #[test] so they never race each other.
    #[cfg(debug_assertions)]
    #[test]
    fn client_socket_uses_override_in_debug() {
        // SAFETY: only this test touches APIWARD_TEST_SOCKET in this process.
        unsafe { std::env::remove_var("APIWARD_TEST_SOCKET") };
        assert_eq!(client_socket(), crate::platform::system_paths().socket());
        unsafe { std::env::set_var("APIWARD_TEST_SOCKET", "/tmp/x.sock") };
        assert_eq!(client_socket_override(), Some(PathBuf::from("/tmp/x.sock")));
        assert_eq!(client_socket(), PathBuf::from("/tmp/x.sock"));
        unsafe { std::env::set_var("APIWARD_TEST_SOCKET", "") };
        assert_eq!(client_socket_override(), None);
        unsafe { std::env::remove_var("APIWARD_TEST_SOCKET") };
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn client_socket_ignores_override_in_release() {
        // SAFETY: only this test touches APIWARD_TEST_SOCKET in this process.
        unsafe { std::env::set_var("APIWARD_TEST_SOCKET", "/tmp/x.sock") };
        assert_eq!(client_socket(), crate::platform::system_paths().socket());
        unsafe { std::env::remove_var("APIWARD_TEST_SOCKET") };
    }
}
