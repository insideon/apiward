use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Pure resolution of the config dir: non-empty `APIWARD_HOME` value wins,
/// otherwise `<user_home>/.config/apiward`.
pub fn home_from(env_value: Option<OsString>, user_home: PathBuf) -> PathBuf {
    match env_value {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => user_home.join(".config/apiward"),
    }
}

pub fn home() -> PathBuf {
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home_from(std::env::var_os("APIWARD_HOME"), user_home)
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

pub fn ensure_home() -> io::Result<PathBuf> {
    let h = home();
    ensure_dir(&h)?;
    Ok(h)
}

pub fn socket_path() -> PathBuf {
    home().join("daemon.sock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn home_respects_env() {
        let user = PathBuf::from("/Users/x");
        assert_eq!(
            home_from(Some(OsString::from("/tmp/aw")), user.clone()),
            PathBuf::from("/tmp/aw")
        );
        assert_eq!(home_from(None, user.clone()), user.join(".config/apiward"));
        assert_eq!(
            home_from(Some(OsString::new()), user.clone()),
            user.join(".config/apiward")
        );
    }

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
    fn socket_is_under_home() {
        assert!(socket_path().ends_with("daemon.sock"));
    }
}
