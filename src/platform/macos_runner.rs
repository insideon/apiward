//! `Runner` that really changes the system (std::process / std::fs). Used by
//! `aw install` / `aw uninstall`, which run as root.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use super::macos_install::{Cmd, Runner};

/// The only environment child commands get.
const SAFE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

pub struct SystemRunner;

/// Opens `path` as a directory without following a symlink at the last
/// component, so ownership and mode changes go to that exact directory.
fn open_dir_nofollow(path: &Path) -> io::Result<fs::File> {
    use nix::fcntl::OFlag;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC).bits())
        .open(path)
        .map_err(|e| match e.raw_os_error() {
            Some(nix::libc::ELOOP) | Some(nix::libc::ENOTDIR) => {
                io::Error::other("exists and is not a directory")
            }
            _ => e,
        })
}

impl Runner for SystemRunner {
    fn run(&mut self, cmd: &Cmd, quiet: bool) -> io::Result<bool> {
        let mut c = Command::new(&cmd.program);
        c.args(&cmd.args).env_clear().env("PATH", SAFE_PATH);
        if quiet {
            c.stdout(Stdio::null()).stderr(Stdio::null());
        }
        Ok(c.status()?.success())
    }

    fn ensure_dir(
        &mut self,
        path: &Path,
        mode: u32,
        owner: u32,
        group: u32,
        fix_existing: bool,
    ) -> io::Result<()> {
        let created = match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e),
        };
        // Always open (even when nothing will change) so a symlink or file is refused.
        let dir = open_dir_nofollow(path)?;
        if !dir.metadata()?.is_dir() {
            return Err(io::Error::other("exists and is not a directory"));
        }
        if !created && !fix_existing {
            return Ok(());
        }
        // fd-based: fchown / fchmod, never by path.
        std::os::unix::fs::fchown(&dir, Some(owner), Some(group))?;
        dir.set_permissions(fs::Permissions::from_mode(mode))
    }

    fn write_file(
        &mut self,
        path: &Path,
        contents: &[u8],
        mode: u32,
        owner: u32,
        group: u32,
    ) -> io::Result<()> {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let result = (|| {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(contents)?;
            std::os::unix::fs::fchown(&f, Some(owner), Some(group))?;
            f.set_permissions(fs::Permissions::from_mode(mode))?;
            f.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    fn remove(&mut self, path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(m) if m.is_dir() => fs::remove_dir_all(path),
            Ok(_) => fs::remove_file(path),
        }
    }

    fn stat(&self, path: &Path) -> io::Result<(u32, u32)> {
        let m = fs::symlink_metadata(path)?;
        Ok((m.uid(), m.mode()))
    }

    fn socket_ready(&mut self, path: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }

    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

#[cfg(test)]
mod tests {
    //! Only touches a temp directory, owned by the current user.
    use super::*;

    fn me() -> (u32, u32) {
        (
            nix::unistd::getuid().as_raw(),
            nix::unistd::getgid().as_raw(),
        )
    }

    fn mode(p: &Path) -> u32 {
        fs::symlink_metadata(p).unwrap().mode() & 0o7777
    }

    #[test]
    fn ensure_dir_creates_and_fixes_only_when_asked() {
        let d = tempfile::tempdir().unwrap();
        let (u, g) = me();
        let dir = d.path().join("x");
        let mut r = SystemRunner;
        r.ensure_dir(&dir, 0o755, u, g, false).unwrap();
        assert_eq!(mode(&dir), 0o755);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        r.ensure_dir(&dir, 0o755, u, g, false).unwrap();
        assert_eq!(mode(&dir), 0o700);
        r.ensure_dir(&dir, 0o755, u, g, true).unwrap();
        assert_eq!(mode(&dir), 0o755);

        let link = d.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(r.ensure_dir(&link, 0o755, u, g, true).is_err());
    }

    #[test]
    fn ensure_dir_never_touches_symlink_targets_or_files() {
        let d = tempfile::tempdir().unwrap();
        let (u, g) = me();
        let mut r = SystemRunner;
        let target = d.path().join("secret");
        fs::write(&target, "x").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        for fix in [false, true] {
            assert!(r.ensure_dir(&link, 0o755, u, g, fix).is_err());
            assert!(r.ensure_dir(&target, 0o755, u, g, fix).is_err());
        }
        assert_eq!(mode(&target), 0o600);
    }

    #[test]
    fn commands_run_with_a_fixed_environment() {
        let mut r = SystemRunner;
        let script = r#"test -z "$HOME" && test "$PATH" = /usr/bin:/bin:/usr/sbin:/sbin"#;
        assert!(r.run(&Cmd::new("/bin/sh", &["-c", script]), true).unwrap());
    }

    #[test]
    fn write_file_replaces_with_mode() {
        let d = tempfile::tempdir().unwrap();
        let (u, g) = me();
        let f = d.path().join("config.toml");
        let mut r = SystemRunner;
        r.write_file(&f, b"one", 0o644, u, g).unwrap();
        r.write_file(&f, b"two", 0o600, u, g).unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(mode(&f), 0o600);
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn remove_handles_files_dirs_and_missing() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a");
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::write(dir.join("b/c"), "x").unwrap();
        let file = d.path().join("f");
        fs::write(&file, "x").unwrap();
        let mut r = SystemRunner;
        r.remove(&dir).unwrap();
        r.remove(&file).unwrap();
        r.remove(&d.path().join("missing")).unwrap();
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn run_reports_exit_status_and_stat_reads_owner() {
        let mut r = SystemRunner;
        assert!(r.run(&Cmd::new("true", &[]), true).unwrap());
        assert!(!r.run(&Cmd::new("false", &[]), true).unwrap());
        let d = tempfile::tempdir().unwrap();
        let (uid, m) = r.stat(d.path()).unwrap();
        assert_eq!(uid, me().0);
        assert_eq!(m & 0o170000, 0o040000);
        assert!(!r.socket_ready(&d.path().join("none.sock")));
    }
}
