//! `Runner` that really changes the system (std::process / std::fs). Used by
//! `apiward-daemon install` / `uninstall`, which run as root.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::macos_install::{BundleFault, Cmd, Runner};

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

    fn ensure_file(&mut self, path: &Path, mode: u32, owner: u32, group: u32) -> io::Result<()> {
        use nix::fcntl::OFlag;
        // No O_TRUNC: an existing log keeps its contents. O_NONBLOCK so a FIFO
        // cannot hang the install; O_NOFOLLOW so a symlink is refused.
        let f = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
            .open(path)
            .map_err(|e| match e.raw_os_error() {
                Some(nix::libc::ELOOP) => io::Error::other("it is a symlink"),
                _ => e,
            })?;
        let m = f.metadata()?;
        if !m.is_file() {
            return Err(io::Error::other("exists and is not a regular file"));
        }
        if m.nlink() != 1 {
            return Err(io::Error::other("it has more than one hard link"));
        }
        // fd-based: fchown / fchmod, never by path.
        std::os::unix::fs::fchown(&f, Some(owner), Some(group))?;
        f.set_permissions(fs::Permissions::from_mode(mode))
    }

    fn read_link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            fs::read_link(path).map(Some)
        } else {
            Ok(None)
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

    fn output(&mut self, cmd: &Cmd) -> io::Result<Option<String>> {
        let out = Command::new(&cmd.program)
            .args(&cmd.args)
            .env_clear()
            .env("PATH", SAFE_PATH)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
    }

    fn check_bundle(&mut self, path: &Path) -> io::Result<Option<(BundleFault, PathBuf)>> {
        check_bundle_tree(path, 0)
    }

    fn warn(&mut self, msg: &str) {
        eprintln!("{msg}");
    }
}

/// Walks the bundle at `root` with `symlink_metadata` (never following a
/// link) and returns the first problem, with its path relative to `root`
/// (`.` for `root` itself). Every entry must be a folder or regular file,
/// owned by `owner`, without setuid/setgid and not writable by group or
/// others; `Contents/MacOS/apiward` must be a regular file. `owner` is 0 in
/// the installer; tests pass their own uid.
pub fn check_bundle_tree(root: &Path, owner: u32) -> io::Result<Option<(BundleFault, PathBuf)>> {
    let mut pending = vec![PathBuf::new()];
    while let Some(rel) = pending.pop() {
        let full = if rel.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(&rel)
        };
        let shown = || {
            if rel.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                rel.clone()
            }
        };
        let m = fs::symlink_metadata(&full)?;
        let ft = m.file_type();
        let fault = if ft.is_symlink() {
            Some(BundleFault::Symlink)
        } else if !ft.is_dir() && !ft.is_file() {
            Some(BundleFault::SpecialFile)
        } else if m.mode() & 0o6000 != 0 {
            Some(BundleFault::SetId)
        } else if m.uid() != owner {
            Some(BundleFault::NotRoot)
        } else if m.mode() & 0o022 != 0 {
            Some(BundleFault::Writable)
        } else {
            None
        };
        if let Some(fault) = fault {
            return Ok(Some((fault, shown())));
        }
        if ft.is_dir() {
            let mut children = fs::read_dir(&full)?
                .map(|e| e.map(|e| rel.join(e.file_name())))
                .collect::<io::Result<Vec<_>>>()?;
            // Sorted, so the reported problem does not depend on directory order.
            children.sort();
            children.reverse();
            pending.extend(children);
        }
    }
    let exe = Path::new(super::macos_install::APP_EXECUTABLE);
    match fs::symlink_metadata(root.join(exe)) {
        Ok(m) if m.file_type().is_file() => Ok(None),
        _ => Ok(Some((BundleFault::NoExecutable, exe.to_path_buf()))),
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

    #[test]
    fn ensure_file_creates_fixes_and_refuses_non_files() {
        let d = tempfile::tempdir().unwrap();
        let (u, g) = me();
        let mut r = SystemRunner;
        let log = d.path().join("apiward.log");
        r.ensure_file(&log, 0o640, u, g).unwrap();
        assert_eq!(mode(&log), 0o640);
        // Existing file: contents kept, mode fixed.
        fs::write(&log, "old line\n").unwrap();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o666)).unwrap();
        r.ensure_file(&log, 0o640, u, g).unwrap();
        assert_eq!(mode(&log), 0o640);
        assert_eq!(fs::read_to_string(&log).unwrap(), "old line\n");

        // A symlink is refused and its target untouched.
        let target = d.path().join("secret");
        fs::write(&target, "x").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = d.path().join("link.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(r.ensure_file(&link, 0o644, u, g).is_err());
        assert_eq!(mode(&target), 0o600);
        // A dangling symlink is not followed to create its target.
        let dangling = d.path().join("dangling.log");
        std::os::unix::fs::symlink(d.path().join("made"), &dangling).unwrap();
        assert!(r.ensure_file(&dangling, 0o644, u, g).is_err());
        assert!(!d.path().join("made").exists());
        // A hard link is refused.
        let hard = d.path().join("hard.log");
        fs::hard_link(&target, &hard).unwrap();
        assert!(r.ensure_file(&hard, 0o644, u, g).is_err());
        assert_eq!(mode(&target), 0o600);
        // A directory is refused.
        assert!(r.ensure_file(d.path(), 0o644, u, g).is_err());
    }

    #[test]
    fn read_link_does_not_follow() {
        let d = tempfile::tempdir().unwrap();
        let r = SystemRunner;
        let link = d.path().join("aw");
        let target = Path::new("/usr/local/libexec/apiward/aw");
        assert_eq!(
            r.read_link(&link).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::os::unix::fs::symlink(target, &link).unwrap();
        assert_eq!(r.read_link(&link).unwrap(), Some(target.to_path_buf()));
        // A regular file is reported as "not a symlink".
        let file = d.path().join("other");
        fs::write(&file, "tool").unwrap();
        assert_eq!(r.read_link(&file).unwrap(), None);
    }

    /// A clean bundle as the current user: folders 0755, files 0644/0755.
    fn bundle(d: &Path) -> PathBuf {
        let b = d.join("apiward.app");
        fs::create_dir_all(b.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(b.join("Contents/Resources")).unwrap();
        for dir in [
            b.clone(),
            b.join("Contents"),
            b.join("Contents/MacOS"),
            b.join("Contents/Resources"),
        ] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let exe = b.join("Contents/MacOS/apiward");
        fs::write(&exe, "bin").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let res = b.join("Contents/Resources/icon.png");
        fs::write(&res, "png").unwrap();
        fs::set_permissions(&res, fs::Permissions::from_mode(0o644)).unwrap();
        b
    }

    fn fault(b: &Path, owner: u32) -> Option<(BundleFault, PathBuf)> {
        check_bundle_tree(b, owner).unwrap()
    }

    #[test]
    fn check_bundle_accepts_a_clean_bundle() {
        let d = tempfile::tempdir().unwrap();
        let b = bundle(d.path());
        assert_eq!(fault(&b, me().0), None);
    }

    #[test]
    fn check_bundle_refuses_each_problem() {
        let uid = me().0;
        let d = tempfile::tempdir().unwrap();

        // Symlink anywhere inside, even to something harmless.
        let b = bundle(&d.path().join("link"));
        fs::create_dir_all(b.join("Contents/Frameworks")).unwrap();
        fs::set_permissions(
            b.join("Contents/Frameworks"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::os::unix::fs::symlink("/etc/hosts", b.join("Contents/Frameworks/x")).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((BundleFault::Symlink, PathBuf::from("Contents/Frameworks/x")))
        );

        // The bundle itself is a symlink.
        let real = bundle(&d.path().join("real"));
        let alias = d.path().join("alias.app");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        assert_eq!(
            fault(&alias, uid),
            Some((BundleFault::Symlink, PathBuf::from(".")))
        );

        // setuid file.
        let b = bundle(&d.path().join("suid"));
        let exe = b.join("Contents/MacOS/apiward");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o4755)).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((BundleFault::SetId, PathBuf::from("Contents/MacOS/apiward")))
        );

        // Group-writable file.
        let b = bundle(&d.path().join("gw"));
        let res = b.join("Contents/Resources/icon.png");
        fs::set_permissions(&res, fs::Permissions::from_mode(0o664)).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((
                BundleFault::Writable,
                PathBuf::from("Contents/Resources/icon.png")
            ))
        );

        // Other-writable folder.
        let b = bundle(&d.path().join("ow"));
        fs::set_permissions(b.join("Contents"), fs::Permissions::from_mode(0o757)).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((BundleFault::Writable, PathBuf::from("Contents")))
        );

        // Wrong owner: the expected uid is not the files' owner.
        let b = bundle(&d.path().join("owner"));
        assert_eq!(
            fault(&b, uid + 1),
            Some((BundleFault::NotRoot, PathBuf::from(".")))
        );

        // Something that is neither a file nor a folder (a socket).
        let b = bundle(&d.path().join("sock"));
        let _l = std::os::unix::net::UnixListener::bind(b.join("Contents/Resources/s")).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((
                BundleFault::SpecialFile,
                PathBuf::from("Contents/Resources/s")
            ))
        );

        // Missing executable, or a folder in its place.
        let b = bundle(&d.path().join("noexe"));
        fs::remove_file(b.join("Contents/MacOS/apiward")).unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((
                BundleFault::NoExecutable,
                PathBuf::from("Contents/MacOS/apiward")
            ))
        );
        fs::create_dir(b.join("Contents/MacOS/apiward")).unwrap();
        fs::set_permissions(
            b.join("Contents/MacOS/apiward"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(
            fault(&b, uid),
            Some((
                BundleFault::NoExecutable,
                PathBuf::from("Contents/MacOS/apiward")
            ))
        );

        // Missing bundle is an I/O error, not a pass.
        assert!(check_bundle_tree(&d.path().join("missing.app"), uid).is_err());
    }
}
