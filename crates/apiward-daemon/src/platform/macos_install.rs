//! `apiward-daemon install` / `uninstall` on macOS, modelled as data.
//!
//! The pure functions here decide *what* to do (`install_steps`, `uninstall_steps`)
//! and `execute` runs the resulting `Step`s through a `Runner`. The real runner
//! (`SystemRunner`) lives in `macos_runner.rs`; tests use a recording fake.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::DaemonConfig;
use crate::platform::{service_account, system_paths};

/// launchd label of the daemon.
pub const LABEL: &str = "dev.apiward.daemon";
/// launchd plist location.
pub const PLIST_PATH: &str = apiward_core::platform::macos::DAEMON_PLIST;
/// Parent of the binary folder; created (root:wheel 0755) only if missing.
pub const LIBEXEC_DIR: &str = "/usr/local/libexec";
/// Folder holding the daemon binary.
pub const BINARY_DIR: &str = "/usr/local/libexec/apiward";
/// Installed daemon binary.
pub const BINARY_PATH: &str = "/usr/local/libexec/apiward/apiward-daemon";
/// Binary of older installs (one `aw` for everything); removed on install and uninstall.
pub const OLD_BINARY_PATH: &str = "/usr/local/libexec/apiward/aw";
/// Symlink older installs put on PATH; removed only if it still points to `OLD_BINARY_PATH`.
pub const OLD_LINK_PATH: &str = "/usr/local/bin/aw";
/// Folder holding the daemon log; must be root-only.
pub const LOG_DIR: &str = "/Library/Logs";
/// Daemon stderr log.
pub const LOG_PATH: &str = "/Library/Logs/apiward.log";
/// Programs run as root, by absolute path so `PATH` does not matter.
pub const DSCL: &str = "/usr/bin/dscl";
pub const LAUNCHCTL: &str = "/bin/launchctl";
pub const INSTALL: &str = "/usr/bin/install";
/// How long install waits for the daemon socket.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
/// Interval between socket checks while waiting.
/// How long install waits for launchd to finish removing the old daemon.
pub const UNLOAD_TIMEOUT: Duration = Duration::from_secs(10);
pub const SOCKET_POLL: Duration = Duration::from_millis(100);

const ROOT: u32 = 0;
const WHEEL: u32 = 0;
const S_IFMT: u32 = 0o170000;
const S_IFLNK: u32 = 0o120000;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{path} must be owned by root and not writable by group or others ({reason})")]
    NotRootOnly { path: PathBuf, reason: String },
    #[error("no free id between 300 and 499 for the _apiward account")]
    NoFreeId,
    #[error("`{0}` failed")]
    CommandFailed(Cmd),
    #[error("{what}: {source}")]
    Io { what: String, source: io::Error },
    #[error(
        "{} already exists and is not a symlink to {}; apiward never replaces another tool. Move it away, then run sudo apiward-daemon install again",
        path.display(),
        target.display()
    )]
    Occupied { path: PathBuf, target: PathBuf },
    #[error(
        "the daemon did not open {} within {} seconds; see {LOG_PATH}",
        path.display(),
        timeout.as_secs()
    )]
    SocketTimeout { path: PathBuf, timeout: Duration },
    #[error(
        "the old daemon did not stop within {} seconds (`{check}` still succeeds); run sudo apiward-daemon install again",
        timeout.as_secs()
    )]
    UnloadTimeout { check: Cmd, timeout: Duration },
}

/// An external command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
}

impl Cmd {
    pub fn new(program: &str, args: &[&str]) -> Cmd {
        Cmd {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program)?;
        for a in &self.args {
            if a.is_empty() || a.contains(char::is_whitespace) {
                write!(f, " \"{a}\"")?;
            } else {
                write!(f, " {a}")?;
            }
        }
        Ok(())
    }
}

/// One action of an install or uninstall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Run a command; a non-zero exit fails the install.
    Run(Cmd),
    /// Run `then` only if `check` exits 0 (`check`'s output is discarded).
    RunIf { check: Cmd, then: Cmd },
    /// Create a directory if missing; set owner and mode when created, or
    /// always when `fix_existing`.
    EnsureDir {
        path: PathBuf,
        mode: u32,
        owner: u32,
        group: u32,
        fix_existing: bool,
    },
    /// `check_root_only_chain` on this path.
    CheckRootOnly(PathBuf),
    /// Atomically replace a file with the given contents, owner and mode.
    WriteFile {
        path: PathBuf,
        contents: String,
        mode: u32,
        owner: u32,
        group: u32,
    },
    /// Fail with `Occupied` unless `path` is missing or already a symlink to
    /// exactly `target`. Checked first so a conflict stops the install early.
    CheckLinkFree { path: PathBuf, target: PathBuf },
    /// Create the symlink `path` -> `target` if missing (never following or
    /// replacing an existing entry); an exact existing symlink is kept;
    /// anything else fails with `Occupied`.
    Symlink { path: PathBuf, target: PathBuf },
    /// Remove `path` only if it is a symlink to exactly `target`.
    RemoveSymlink { path: PathBuf, target: PathBuf },
    /// Create a regular file if missing (never following a symlink) and set
    /// its owner and mode through the open file.
    EnsureFile {
        path: PathBuf,
        mode: u32,
        owner: u32,
        group: u32,
    },
    /// Delete a file or a directory tree; missing is fine.
    Remove(PathBuf),
    /// Wait until something accepts connections on the socket.
    WaitForSocket { path: PathBuf, timeout: Duration },
    /// Run `check` (output discarded) until it exits non-zero.
    WaitUntilFails { check: Cmd, timeout: Duration },
}

/// What to do about the `_apiward` account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Account {
    pub uid: u32,
    pub gid: u32,
    pub create_user: bool,
    pub create_group: bool,
}

/// launchd plist that runs `binary run` as `_apiward`.
pub fn launchd_plist(binary: &Path) -> String {
    let account = service_account();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{binary}</string>
		<string>run</string>
	</array>
	<key>UserName</key>
	<string>{account}</string>
	<key>GroupName</key>
	<string>{account}</string>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>StandardErrorPath</key>
	<string>{LOG_PATH}</string>
</dict>
</plist>
"#,
        binary = xml_escape(&binary.to_string_lossy()),
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// First id in 300..=499 not in `used`.
pub fn pick_free_id(used: &[u32]) -> Option<u32> {
    (300..=499).find(|id| !used.contains(id))
}

/// Ids from `dscl . -list /Users UniqueID` (or `/Groups PrimaryGroupID`) output:
/// the last column of each line; lines without a valid u32 (e.g. `-2`) are skipped.
pub fn parse_dscl_ids(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|l| {
            let mut cols = l.split_whitespace();
            cols.next()?; // record name
            cols.last()
        })
        .filter_map(|id| id.parse().ok())
        .collect()
}

/// Decides how to get the `_apiward` account from what exists: `user` is
/// (uid, primary gid) of an existing `_apiward` user, `group` the gid of an
/// existing `_apiward` group, `used` every uid and gid already taken.
pub fn plan_account(
    user: Option<(u32, u32)>,
    group: Option<u32>,
    used: &[u32],
) -> Result<Account, InstallError> {
    if let Some((uid, gid)) = user {
        return Ok(Account {
            uid,
            gid,
            create_user: false,
            create_group: false,
        });
    }
    let id = pick_free_id(used).ok_or(InstallError::NoFreeId)?;
    Ok(Account {
        uid: id,
        gid: group.unwrap_or(id),
        create_user: true,
        create_group: group.is_none(),
    })
}

/// Config to write: the existing one with `sudo_uid` added (port kept), or a
/// new one allowing only `sudo_uid` on the default port.
pub fn merged_config(existing: Option<DaemonConfig>, sudo_uid: u32) -> DaemonConfig {
    match existing {
        Some(mut c) => {
            if !c.is_allowed(sudo_uid) {
                c.allowed_uids.push(sudo_uid);
            }
            c
        }
        None => DaemonConfig {
            allowed_uids: vec![sudo_uid],
            port: crate::config::DEFAULT_PORT,
        },
    }
}

/// Checks that `path` and all its parents are owned by root and not writable by
/// group or others, and that none is a symlink. `stat` returns (uid, st_mode)
/// without following symlinks. A missing `path` itself is fine (it is about to
/// be created by root); a missing parent is not.
pub fn check_root_only_chain(
    path: &Path,
    stat: impl Fn(&Path) -> io::Result<(u32, u32)>,
) -> Result<(), InstallError> {
    let bad = |p: &Path, reason: String| InstallError::NotRootOnly {
        path: p.to_path_buf(),
        reason,
    };
    for (i, p) in path.ancestors().enumerate() {
        if p.as_os_str().is_empty() {
            continue;
        }
        let (uid, mode) = match stat(p) {
            Ok(s) => s,
            Err(e) if i == 0 && e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(bad(p, format!("cannot inspect it: {e}"))),
        };
        if mode & S_IFMT == S_IFLNK {
            return Err(bad(p, "it is a symlink".into()));
        }
        if uid != ROOT {
            return Err(bad(p, format!("owned by uid {uid}")));
        }
        if mode & 0o022 != 0 {
            return Err(bad(p, format!("mode {:o}", mode & 0o7777)));
        }
    }
    Ok(())
}

fn dscl_create(record: &str, attr: Option<(&str, &str)>) -> Step {
    let mut args = vec![".", "-create", record];
    if let Some((k, v)) = attr {
        args.extend([k, v]);
    }
    Step::Run(Cmd::new(DSCL, &args))
}

/// `launchctl bootout` returns before launchd has finished removing the
/// service, and a `bootstrap` in that window fails with "5: Input/output
/// error". So wait until `launchctl print` no longer finds it.
fn bootout_if_loaded() -> [Step; 2] {
    let target = format!("system/{LABEL}");
    [
        Step::RunIf {
            check: Cmd::new(LAUNCHCTL, &["print", &target]),
            then: Cmd::new(LAUNCHCTL, &["bootout", &target]),
        },
        Step::WaitUntilFails {
            check: Cmd::new(LAUNCHCTL, &["print", &target]),
            timeout: UNLOAD_TIMEOUT,
        },
    ]
}

/// Removes what older installs left: the `aw` link on PATH (only if it is
/// still ours) and the old binary.
fn remove_old_aw() -> [Step; 2] {
    [
        Step::RemoveSymlink {
            path: OLD_LINK_PATH.into(),
            target: OLD_BINARY_PATH.into(),
        },
        Step::Remove(OLD_BINARY_PATH.into()),
    ]
}

/// Steps for `apiward-daemon install` (also used to upgrade: data is kept).
pub fn install_steps(account: &Account, binary_source: &Path, config: &DaemonConfig) -> Vec<Step> {
    let paths = system_paths();
    let group_rec = format!("/Groups/{}", service_account());
    let user_rec = format!("/Users/{}", service_account());
    let uid = account.uid.to_string();
    let gid = account.gid.to_string();
    let mut steps = Vec::new();

    if account.create_group {
        steps.push(dscl_create(&group_rec, None));
        steps.push(dscl_create(&group_rec, Some(("PrimaryGroupID", &gid))));
    }
    if account.create_user {
        steps.push(dscl_create(&user_rec, None));
        for attr in [
            ("UniqueID", uid.as_str()),
            ("PrimaryGroupID", gid.as_str()),
            ("UserShell", "/usr/bin/false"),
            ("NFSHomeDirectory", "/var/empty"),
            ("RealName", "apiward daemon"),
            ("Password", "*"),
            ("IsHidden", "1"),
        ] {
            steps.push(dscl_create(&user_rec, Some(attr)));
        }
    }

    // Check each parent before root creates or fixes anything inside it, so a
    // folder another account controls is refused before root touches it.
    steps.push(Step::CheckRootOnly(
        Path::new(LIBEXEC_DIR).parent().expect("has parent").into(),
    ));
    steps.push(Step::EnsureDir {
        path: LIBEXEC_DIR.into(),
        mode: 0o755,
        owner: ROOT,
        group: WHEEL,
        fix_existing: false,
    });
    steps.push(Step::CheckRootOnly(LIBEXEC_DIR.into()));
    steps.push(Step::EnsureDir {
        path: BINARY_DIR.into(),
        mode: 0o755,
        owner: ROOT,
        group: WHEEL,
        fix_existing: true,
    });
    steps.push(Step::CheckRootOnly(BINARY_PATH.into()));
    if binary_source != Path::new(BINARY_PATH) {
        let src = binary_source.to_string_lossy();
        steps.push(Step::Run(Cmd::new(
            INSTALL,
            &["-m", "0755", "-o", "root", "-g", "wheel", &src, BINARY_PATH],
        )));
    }

    steps.push(Step::EnsureDir {
        path: paths.data_dir.clone(),
        mode: 0o700,
        owner: account.uid,
        group: account.gid,
        fix_existing: true,
    });
    steps.push(Step::EnsureDir {
        path: paths.run_dir.clone(),
        mode: 0o755,
        owner: account.uid,
        group: account.gid,
        fix_existing: true,
    });
    steps.push(Step::WriteFile {
        path: paths.config(),
        contents: toml::to_string(config).expect("DaemonConfig serializes"),
        mode: 0o600,
        owner: account.uid,
        group: account.gid,
    });
    steps.push(Step::CheckRootOnly(LOG_DIR.into()));
    steps.push(Step::EnsureFile {
        path: LOG_PATH.into(),
        mode: 0o640,
        owner: account.uid,
        group: account.gid,
    });
    steps.push(Step::WriteFile {
        path: PLIST_PATH.into(),
        contents: launchd_plist(Path::new(BINARY_PATH)),
        mode: 0o644,
        owner: ROOT,
        group: WHEEL,
    });
    steps.extend(bootout_if_loaded());
    // Only once the old daemon is gone, so a failed install leaves it runnable.
    steps.extend(remove_old_aw());
    steps.push(Step::Run(Cmd::new(
        LAUNCHCTL,
        &["bootstrap", "system", PLIST_PATH],
    )));
    steps.push(Step::WaitForSocket {
        path: paths.socket(),
        timeout: SOCKET_TIMEOUT,
    });
    steps
}

/// Steps for `apiward-daemon uninstall`; `purge` also deletes data, socket folder, log and account.
pub fn uninstall_steps(purge: bool) -> Vec<Step> {
    let paths = system_paths();
    let mut steps = Vec::from(bootout_if_loaded());
    steps.push(Step::Remove(PLIST_PATH.into()));
    steps.extend(remove_old_aw());
    steps.extend([
        Step::Remove(BINARY_DIR.into()),
        // A stale socket would make the CLI say "not running" instead of "not installed".
        Step::Remove(paths.socket()),
    ]);
    if purge {
        steps.push(Step::Remove(paths.data_dir));
        steps.push(Step::Remove(paths.run_dir));
        steps.push(Step::Remove(LOG_PATH.into()));
        for rec in ["Users", "Groups"] {
            let rec = format!("/{rec}/{}", service_account());
            steps.push(Step::RunIf {
                check: Cmd::new(DSCL, &[".", "-read", &rec]),
                then: Cmd::new(DSCL, &[".", "-delete", &rec]),
            });
        }
    }
    steps
}

/// Side effects needed to run steps.
pub trait Runner {
    /// Runs a command and reports whether it exited 0. `quiet` discards its output.
    fn run(&mut self, cmd: &Cmd, quiet: bool) -> io::Result<bool>;
    fn ensure_dir(
        &mut self,
        path: &Path,
        mode: u32,
        owner: u32,
        group: u32,
        fix_existing: bool,
    ) -> io::Result<()>;
    fn write_file(
        &mut self,
        path: &Path,
        contents: &[u8],
        mode: u32,
        owner: u32,
        group: u32,
    ) -> io::Result<()>;
    fn remove(&mut self, path: &Path) -> io::Result<()>;
    /// Creates a regular file if missing, without following a symlink, and sets
    /// owner and mode through the open file. Refuses anything but a regular file.
    fn ensure_file(&mut self, path: &Path, mode: u32, owner: u32, group: u32) -> io::Result<()>;
    /// `Ok(Some(target))` for a symlink, `Ok(None)` for any other entry,
    /// `NotFound` if nothing is there. Never follows the link.
    fn read_link(&self, path: &Path) -> io::Result<Option<PathBuf>>;
    /// Creates the symlink `path` -> `target`; fails if `path` already exists.
    fn symlink(&mut self, target: &Path, path: &Path) -> io::Result<()>;
    /// (uid, st_mode) of `path`, not following symlinks.
    fn stat(&self, path: &Path) -> io::Result<(u32, u32)>;
    fn socket_ready(&mut self, path: &Path) -> bool;
    fn sleep(&mut self, d: Duration);
}

/// Whether `path` is already the symlink to `target` (`Ok(true)`), missing
/// (`Ok(false)`), or something else (`Occupied`).
fn link_present(runner: &impl Runner, path: &Path, target: &Path) -> Result<bool, InstallError> {
    match runner.read_link(path) {
        // Byte-exact: `Path` equality would ignore a trailing slash or `.` parts.
        Ok(Some(t)) if t.as_os_str() == target.as_os_str() => Ok(true),
        Ok(_) => Err(InstallError::Occupied {
            path: path.into(),
            target: target.into(),
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(InstallError::Io {
            what: format!("cannot inspect {}", path.display()),
            source,
        }),
    }
}

/// Runs the steps in order and stops at the first failure.
pub fn execute(steps: &[Step], runner: &mut impl Runner) -> Result<(), InstallError> {
    let io_err = |what: String| move |source| InstallError::Io { what, source };
    for step in steps {
        match step {
            Step::Run(cmd) => run_checked(runner, cmd)?,
            Step::RunIf { check, then } => {
                let ok = runner
                    .run(check, true)
                    .map_err(io_err(format!("cannot run `{check}`")))?;
                if ok {
                    run_checked(runner, then)?;
                }
            }
            Step::EnsureDir {
                path,
                mode,
                owner,
                group,
                fix_existing,
            } => runner
                .ensure_dir(path, *mode, *owner, *group, *fix_existing)
                .map_err(io_err(format!("cannot prepare {}", path.display())))?,
            Step::CheckRootOnly(path) => check_root_only_chain(path, |p| runner.stat(p))?,
            Step::WriteFile {
                path,
                contents,
                mode,
                owner,
                group,
            } => runner
                .write_file(path, contents.as_bytes(), *mode, *owner, *group)
                .map_err(io_err(format!("cannot write {}", path.display())))?,
            Step::CheckLinkFree { path, target } => {
                link_present(runner, path, target)?;
            }
            Step::Symlink { path, target } => {
                if !link_present(runner, path, target)? {
                    runner
                        .symlink(target, path)
                        .map_err(io_err(format!("cannot create {}", path.display())))?;
                }
            }
            Step::RemoveSymlink { path, target } => {
                // Another tool's `aw` (or nothing) is left alone.
                if matches!(link_present(runner, path, target), Ok(true)) {
                    runner
                        .remove(path)
                        .map_err(io_err(format!("cannot remove {}", path.display())))?;
                }
            }
            Step::EnsureFile {
                path,
                mode,
                owner,
                group,
            } => runner
                .ensure_file(path, *mode, *owner, *group)
                .map_err(io_err(format!("cannot prepare {}", path.display())))?,
            Step::Remove(path) => runner
                .remove(path)
                .map_err(io_err(format!("cannot remove {}", path.display())))?,
            Step::WaitForSocket { path, timeout } => {
                let mut waited = Duration::ZERO;
                while !runner.socket_ready(path) {
                    if waited >= *timeout {
                        return Err(InstallError::SocketTimeout {
                            path: path.clone(),
                            timeout: *timeout,
                        });
                    }
                    runner.sleep(SOCKET_POLL);
                    waited += SOCKET_POLL;
                }
            }
            Step::WaitUntilFails { check, timeout } => {
                let mut waited = Duration::ZERO;
                loop {
                    let still = runner.run(check, true).map_err(|source| InstallError::Io {
                        what: format!("cannot run `{check}`"),
                        source,
                    })?;
                    if !still {
                        break;
                    }
                    if waited >= *timeout {
                        return Err(InstallError::UnloadTimeout {
                            check: check.clone(),
                            timeout: *timeout,
                        });
                    }
                    runner.sleep(SOCKET_POLL);
                    waited += SOCKET_POLL;
                }
            }
        }
    }
    Ok(())
}

fn run_checked(runner: &mut impl Runner, cmd: &Cmd) -> Result<(), InstallError> {
    match runner.run(cmd, false) {
        Ok(true) => Ok(()),
        Ok(false) => Err(InstallError::CommandFailed(cmd.clone())),
        Err(source) => Err(InstallError::Io {
            what: format!("cannot run `{cmd}`"),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn plist_has_user_and_program() {
        let x = launchd_plist(Path::new("/usr/local/libexec/apiward/apiward-daemon"));
        assert!(x.starts_with("<?xml"));
        assert!(x.contains("<key>Label</key>\n\t<string>dev.apiward.daemon</string>"));
        assert!(x.contains(
            "<key>ProgramArguments</key>\n\t<array>\n\t\t<string>/usr/local/libexec/apiward/apiward-daemon</string>\n\t\t<string>run</string>\n\t</array>"
        ));
        assert!(!x.contains("<string>daemon</string>"));
        assert!(x.contains(
            "<array>\n\t\t<string>/usr/local/libexec/apiward/apiward-daemon</string>\n\t\t<string>run</string>\n\t</array>"
        ));
        assert!(x.contains("<key>UserName</key>\n\t<string>_apiward</string>"));
        assert!(x.contains("<key>GroupName</key>\n\t<string>_apiward</string>"));
        assert!(x.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(x.contains("<key>KeepAlive</key>\n\t<true/>"));
        assert!(x.contains(
            "<key>StandardErrorPath</key>\n\t<string>/Library/Logs/apiward.log</string>"
        ));
        // Paths are XML-escaped.
        let y = launchd_plist(Path::new("/a&b/<aw>"));
        assert!(y.contains("<string>/a&amp;b/&lt;aw&gt;</string>"));
    }

    #[test]
    fn pick_free_id_skips_used() {
        assert_eq!(pick_free_id(&[]), Some(300));
        assert_eq!(pick_free_id(&[0, 1, 501, 300, 301, 303]), Some(302));
        let all: Vec<u32> = (300..=499).collect();
        assert_eq!(pick_free_id(&all), None);
        let mut most: Vec<u32> = (300..=498).collect();
        most.push(500);
        assert_eq!(pick_free_id(&most), Some(499));
    }

    #[test]
    fn parse_dscl_ids_reads_last_column() {
        let text = "_amavisd                 83\n_apiward\t300\nnobody                   -2\nroot 0\n\n  broken line x\n";
        assert_eq!(parse_dscl_ids(text), vec![83, 300, 0]);
    }

    #[test]
    fn plan_account_reuses_or_creates() {
        // Existing user: reuse its uid and primary gid, create nothing.
        assert_eq!(
            plan_account(Some((310, 311)), Some(311), &[310, 311]).unwrap(),
            Account {
                uid: 310,
                gid: 311,
                create_user: false,
                create_group: false
            }
        );
        // Nothing exists: one free id for both.
        assert_eq!(
            plan_account(None, None, &[300, 301]).unwrap(),
            Account {
                uid: 302,
                gid: 302,
                create_user: true,
                create_group: true
            }
        );
        // Leftover group from an earlier attempt: keep its gid.
        assert_eq!(
            plan_account(None, Some(305), &[300, 305]).unwrap(),
            Account {
                uid: 301,
                gid: 305,
                create_user: true,
                create_group: false
            }
        );
        let all: Vec<u32> = (300..=499).collect();
        assert!(matches!(
            plan_account(None, None, &all),
            Err(InstallError::NoFreeId)
        ));
    }

    #[test]
    fn merged_config_adds_sudo_uid_and_keeps_port() {
        let fresh = merged_config(None, 501);
        assert_eq!(
            fresh,
            DaemonConfig {
                allowed_uids: vec![501],
                port: 7777
            }
        );
        let old = DaemonConfig {
            allowed_uids: vec![502],
            port: 8080,
        };
        assert_eq!(
            merged_config(Some(old.clone()), 501),
            DaemonConfig {
                allowed_uids: vec![502, 501],
                port: 8080
            }
        );
        let has = DaemonConfig {
            allowed_uids: vec![501, 502],
            port: 8080,
        };
        assert_eq!(merged_config(Some(has.clone()), 501), has);
    }

    fn fake_stat(entries: &[(&str, u32, u32)]) -> impl Fn(&Path) -> io::Result<(u32, u32)> + use<> {
        let map: HashMap<PathBuf, (u32, u32)> =
            entries.iter().map(|(k, u, m)| (p(k), (*u, *m))).collect();
        move |path: &Path| {
            map.get(path)
                .copied()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }
    }

    const DIR: u32 = 0o040000;
    const FILE: u32 = 0o100000;

    fn good_chain() -> Vec<(&'static str, u32, u32)> {
        vec![
            ("/", 0, DIR | 0o755),
            ("/usr", 0, DIR | 0o755),
            ("/usr/local", 0, DIR | 0o755),
            ("/usr/local/libexec", 0, DIR | 0o755),
            ("/usr/local/libexec/apiward", 0, DIR | 0o755),
        ]
    }

    #[test]
    fn install_path_must_be_root_only() {
        let bin = Path::new(BINARY_PATH);
        // Fresh: binary missing, parents root-only.
        check_root_only_chain(bin, fake_stat(&good_chain())).unwrap();
        // Existing root binary.
        let mut c = good_chain();
        c.push((BINARY_PATH, 0, FILE | 0o755));
        check_root_only_chain(bin, fake_stat(&c)).unwrap();

        // User-owned parent (e.g. Homebrew's /usr/local on Intel).
        let mut c = good_chain();
        c[2] = ("/usr/local", 501, DIR | 0o755);
        let err = check_root_only_chain(bin, fake_stat(&c)).unwrap_err();
        assert!(
            matches!(&err, InstallError::NotRootOnly { path, .. } if path == Path::new("/usr/local")),
            "{err}"
        );

        // Group-writable folder.
        let mut c = good_chain();
        c[3] = ("/usr/local/libexec", 0, DIR | 0o775);
        let err = check_root_only_chain(bin, fake_stat(&c)).unwrap_err();
        assert!(
            matches!(&err, InstallError::NotRootOnly { path, .. } if path == Path::new("/usr/local/libexec")),
            "{err}"
        );

        // Other-writable folder.
        let mut c = good_chain();
        c[4] = ("/usr/local/libexec/apiward", 0, DIR | 0o757);
        assert!(check_root_only_chain(bin, fake_stat(&c)).is_err());

        // User-owned binary.
        let mut c = good_chain();
        c.push((BINARY_PATH, 501, FILE | 0o755));
        assert!(check_root_only_chain(bin, fake_stat(&c)).is_err());

        // Symlink in the chain.
        let mut c = good_chain();
        c[3] = ("/usr/local/libexec", 0, S_IFLNK | 0o755);
        assert!(check_root_only_chain(bin, fake_stat(&c)).is_err());

        // Missing parent.
        let c: Vec<_> = good_chain()
            .into_iter()
            .filter(|e| e.0 != "/usr/local/libexec/apiward")
            .collect();
        assert!(check_root_only_chain(bin, fake_stat(&c)).is_err());
    }

    fn run(program: &str, args: &[&str]) -> Step {
        Step::Run(Cmd::new(program, args))
    }

    fn dscl(args: &[&str]) -> Step {
        let mut a = vec!["."];
        a.extend_from_slice(args);
        run(DSCL, &a)
    }

    fn tail_steps(uid: u32, gid: u32, config: &str) -> Vec<Step> {
        let paths = system_paths();
        vec![
            Step::CheckRootOnly(p("/usr/local")),
            Step::EnsureDir {
                path: p(LIBEXEC_DIR),
                mode: 0o755,
                owner: 0,
                group: 0,
                fix_existing: false,
            },
            Step::CheckRootOnly(p(LIBEXEC_DIR)),
            Step::EnsureDir {
                path: p(BINARY_DIR),
                mode: 0o755,
                owner: 0,
                group: 0,
                fix_existing: true,
            },
            Step::CheckRootOnly(p(BINARY_PATH)),
            run(
                INSTALL,
                &[
                    "-m",
                    "0755",
                    "-o",
                    "root",
                    "-g",
                    "wheel",
                    "/tmp/build/apiward-daemon",
                    BINARY_PATH,
                ],
            ),
            Step::EnsureDir {
                path: paths.data_dir.clone(),
                mode: 0o700,
                owner: uid,
                group: gid,
                fix_existing: true,
            },
            Step::EnsureDir {
                path: paths.run_dir.clone(),
                mode: 0o755,
                owner: uid,
                group: gid,
                fix_existing: true,
            },
            Step::WriteFile {
                path: paths.config(),
                contents: config.into(),
                mode: 0o600,
                owner: uid,
                group: gid,
            },
            Step::CheckRootOnly(p("/Library/Logs")),
            Step::EnsureFile {
                path: p("/Library/Logs/apiward.log"),
                mode: 0o640,
                owner: uid,
                group: gid,
            },
            Step::WriteFile {
                path: p(PLIST_PATH),
                contents: launchd_plist(Path::new(BINARY_PATH)),
                mode: 0o644,
                owner: 0,
                group: 0,
            },
            Step::RunIf {
                check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
                then: Cmd::new(LAUNCHCTL, &["bootout", "system/dev.apiward.daemon"]),
            },
            Step::WaitUntilFails {
                check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
                timeout: Duration::from_secs(10),
            },
            Step::RemoveSymlink {
                path: p("/usr/local/bin/aw"),
                target: p("/usr/local/libexec/apiward/aw"),
            },
            Step::Remove(p("/usr/local/libexec/apiward/aw")),
            run(LAUNCHCTL, &["bootstrap", "system", PLIST_PATH]),
            Step::WaitForSocket {
                path: paths.socket(),
                timeout: Duration::from_secs(10),
            },
        ]
    }

    #[test]
    fn install_checks_each_parent_before_creating_child() {
        let account = Account {
            uid: 300,
            gid: 300,
            create_user: true,
            create_group: true,
        };
        let config = DaemonConfig {
            allowed_uids: vec![501],
            port: 7777,
        };
        let steps = install_steps(&account, Path::new("/tmp/build/apiward-daemon"), &config);
        let pos = |want: &Step| steps.iter().position(|s| s == want);
        let checked = |path: &Path| pos(&Step::CheckRootOnly(path.to_path_buf()));
        for (i, s) in steps.iter().enumerate() {
            // Everything root creates outside the _apiward-owned folders.
            let path = match s {
                Step::EnsureDir { path, .. } if path.starts_with("/usr/local") => path,
                Step::Symlink { path, .. } | Step::EnsureFile { path, .. } => path,
                _ => continue,
            };
            let parent = path.parent().unwrap();
            let c = checked(parent).unwrap_or_else(|| panic!("{} not checked", parent.display()));
            assert!(
                c < i,
                "{} checked after creating {}",
                parent.display(),
                path.display()
            );
        }
        let copy = steps
            .iter()
            .position(|s| matches!(s, Step::Run(c) if c.program == INSTALL))
            .unwrap();
        assert!(checked(Path::new(BINARY_PATH)).unwrap() < copy);
    }

    #[test]
    fn install_steps_order() {
        let account = Account {
            uid: 300,
            gid: 300,
            create_user: true,
            create_group: true,
        };
        let config = DaemonConfig {
            allowed_uids: vec![501],
            port: 7777,
        };
        let steps = install_steps(&account, Path::new("/tmp/build/apiward-daemon"), &config);
        let mut expected = vec![
            dscl(&["-create", "/Groups/_apiward"]),
            dscl(&["-create", "/Groups/_apiward", "PrimaryGroupID", "300"]),
            dscl(&["-create", "/Users/_apiward"]),
            dscl(&["-create", "/Users/_apiward", "UniqueID", "300"]),
            dscl(&["-create", "/Users/_apiward", "PrimaryGroupID", "300"]),
            dscl(&["-create", "/Users/_apiward", "UserShell", "/usr/bin/false"]),
            dscl(&[
                "-create",
                "/Users/_apiward",
                "NFSHomeDirectory",
                "/var/empty",
            ]),
            dscl(&["-create", "/Users/_apiward", "RealName", "apiward daemon"]),
            dscl(&["-create", "/Users/_apiward", "Password", "*"]),
            dscl(&["-create", "/Users/_apiward", "IsHidden", "1"]),
        ];
        expected.extend(tail_steps(300, 300, "allowed_uids = [501]\nport = 7777\n"));
        assert_eq!(steps, expected);
    }

    #[test]
    fn install_steps_use_daemon_binary() {
        let account = Account {
            uid: 300,
            gid: 300,
            create_user: false,
            create_group: false,
        };
        let config = DaemonConfig {
            allowed_uids: vec![501],
            port: 7777,
        };
        let steps = install_steps(&account, Path::new("/tmp/build/apiward-daemon"), &config);
        let plist = steps
            .iter()
            .find_map(|s| match s {
                Step::WriteFile { path, contents, .. } if path == Path::new(PLIST_PATH) => {
                    Some(contents.clone())
                }
                _ => None,
            })
            .expect("plist is written");
        assert!(plist.contains(
            "<array>\n\t\t<string>/usr/local/libexec/apiward/apiward-daemon</string>\n\t\t<string>run</string>\n\t</array>"
        ));
        // `aw` on PATH is no longer created or checked.
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::CheckLinkFree { .. } | Step::Symlink { .. }))
        );
        // The old `aw` link and binary go before the new daemon starts.
        let pos = |want: &Step| steps.iter().position(|s| s == want);
        let bootstrap = pos(&run(LAUNCHCTL, &["bootstrap", "system", PLIST_PATH])).unwrap();
        let unlink = pos(&Step::RemoveSymlink {
            path: p("/usr/local/bin/aw"),
            target: p("/usr/local/libexec/apiward/aw"),
        })
        .expect("old aw link removed");
        let remove =
            pos(&Step::Remove(p("/usr/local/libexec/apiward/aw"))).expect("old aw binary removed");
        assert!(unlink < bootstrap && remove < bootstrap);
    }

    #[test]
    fn install_steps_reuse_account_and_upgrade() {
        // Existing account: no dscl; existing config keeps its port.
        let account = Account {
            uid: 310,
            gid: 311,
            create_user: false,
            create_group: false,
        };
        let config = DaemonConfig {
            allowed_uids: vec![502, 501],
            port: 8080,
        };
        let steps = install_steps(&account, Path::new("/tmp/build/apiward-daemon"), &config);
        let expected = tail_steps(310, 311, "allowed_uids = [502, 501]\nport = 8080\n");
        assert_eq!(steps, expected);

        // Running the installed binary itself: nothing to copy.
        let steps = install_steps(&account, Path::new(BINARY_PATH), &config);
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::Run(c) if c.program == INSTALL))
        );
        assert!(steps.contains(&Step::CheckRootOnly(p(BINARY_PATH))));
    }

    #[test]
    fn install_steps_leftover_group_only_creates_user() {
        let account = Account {
            uid: 301,
            gid: 305,
            create_user: true,
            create_group: false,
        };
        let config = DaemonConfig {
            allowed_uids: vec![501],
            port: 7777,
        };
        let steps = install_steps(&account, Path::new("/tmp/build/apiward-daemon"), &config);
        assert!(!steps.contains(&dscl(&["-create", "/Groups/_apiward"])));
        assert_eq!(steps[0], dscl(&["-create", "/Users/_apiward"]));
        assert!(steps.contains(&dscl(&[
            "-create",
            "/Users/_apiward",
            "PrimaryGroupID",
            "305"
        ])));
    }

    #[test]
    fn uninstall_without_purge_keeps_data() {
        let paths = system_paths();
        let common = vec![
            Step::RunIf {
                check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
                then: Cmd::new(LAUNCHCTL, &["bootout", "system/dev.apiward.daemon"]),
            },
            Step::WaitUntilFails {
                check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
                timeout: Duration::from_secs(10),
            },
            Step::Remove(p(PLIST_PATH)),
            Step::RemoveSymlink {
                path: p("/usr/local/bin/aw"),
                target: p("/usr/local/libexec/apiward/aw"),
            },
            Step::Remove(p("/usr/local/libexec/apiward/aw")),
            Step::Remove(p(BINARY_DIR)),
            Step::Remove(p("/Library/Application Support/apiward-run/aw.sock")),
        ];
        assert_eq!(uninstall_steps(false), common);

        let mut purge = common.clone();
        purge.extend([
            Step::Remove(paths.data_dir.clone()),
            Step::Remove(paths.run_dir.clone()),
            Step::Remove(p("/Library/Logs/apiward.log")),
            Step::RunIf {
                check: Cmd::new(DSCL, &[".", "-read", "/Users/_apiward"]),
                then: Cmd::new(DSCL, &[".", "-delete", "/Users/_apiward"]),
            },
            Step::RunIf {
                check: Cmd::new(DSCL, &[".", "-read", "/Groups/_apiward"]),
                then: Cmd::new(DSCL, &[".", "-delete", "/Groups/_apiward"]),
            },
        ]);
        assert_eq!(uninstall_steps(true), purge);
    }

    /// Records every call; commands succeed unless their program is in `fail`.
    #[derive(Default)]
    struct FakeRunner {
        log: Vec<String>,
        fail: Vec<String>,
        stat: Vec<(&'static str, u32, u32)>,
        /// Existing entries for `read_link`: Some(target) = symlink, None = other entry.
        links: HashMap<PathBuf, Option<PathBuf>>,
        ready_after: Option<usize>,
        polls: usize,
        /// Commands that exit 0 this many more times, then fail.
        ok_times: HashMap<String, usize>,
    }

    impl Runner for FakeRunner {
        fn run(&mut self, cmd: &Cmd, quiet: bool) -> io::Result<bool> {
            self.log
                .push(format!("run{} {cmd}", if quiet { "(quiet)" } else { "" }));
            if let Some(left) = self.ok_times.get_mut(&cmd.to_string()) {
                if *left == 0 {
                    return Ok(false);
                }
                *left -= 1;
                return Ok(true);
            }
            Ok(!self.fail.contains(&cmd.to_string()))
        }
        fn ensure_dir(
            &mut self,
            path: &Path,
            mode: u32,
            o: u32,
            g: u32,
            fix: bool,
        ) -> io::Result<()> {
            self.log
                .push(format!("dir {} {mode:o} {o}:{g} {fix}", path.display()));
            Ok(())
        }
        fn write_file(
            &mut self,
            path: &Path,
            c: &[u8],
            mode: u32,
            o: u32,
            g: u32,
        ) -> io::Result<()> {
            self.log.push(format!(
                "write {} {}b {mode:o} {o}:{g}",
                path.display(),
                c.len()
            ));
            Ok(())
        }
        fn remove(&mut self, path: &Path) -> io::Result<()> {
            self.log.push(format!("rm {}", path.display()));
            Ok(())
        }
        fn ensure_file(&mut self, path: &Path, mode: u32, o: u32, g: u32) -> io::Result<()> {
            self.log
                .push(format!("file {} {mode:o} {o}:{g}", path.display()));
            Ok(())
        }
        fn read_link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
            self.links
                .get(path)
                .cloned()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }
        fn symlink(&mut self, target: &Path, path: &Path) -> io::Result<()> {
            if self.links.contains_key(path) {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            self.log
                .push(format!("ln {} -> {}", path.display(), target.display()));
            self.links.insert(path.into(), Some(target.into()));
            Ok(())
        }
        fn stat(&self, path: &Path) -> io::Result<(u32, u32)> {
            fake_stat(&self.stat)(path)
        }
        fn socket_ready(&mut self, _path: &Path) -> bool {
            self.polls += 1;
            self.ready_after.is_some_and(|n| self.polls > n)
        }
        fn sleep(&mut self, d: Duration) {
            self.log.push(format!("sleep {}ms", d.as_millis()));
        }
    }

    #[test]
    fn execute_runs_steps_in_order_and_skips_unmet_run_if() {
        let mut r = FakeRunner {
            fail: vec!["/bin/launchctl print system/dev.apiward.daemon".into()],
            stat: good_chain(),
            ready_after: Some(2),
            ..Default::default()
        };
        let steps = vec![
            run(DSCL, &[".", "-create", "/Users/_apiward"]),
            Step::EnsureDir {
                path: p("/d"),
                mode: 0o700,
                owner: 300,
                group: 300,
                fix_existing: true,
            },
            Step::CheckRootOnly(p(BINARY_PATH)),
            Step::WriteFile {
                path: p("/d/c"),
                contents: "abc".into(),
                mode: 0o600,
                owner: 300,
                group: 300,
            },
            Step::RunIf {
                check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
                then: Cmd::new(LAUNCHCTL, &["bootout", "system/dev.apiward.daemon"]),
            },
            Step::Remove(p("/x")),
            Step::WaitForSocket {
                path: p("/s"),
                timeout: Duration::from_secs(10),
            },
        ];
        execute(&steps, &mut r).unwrap();
        assert_eq!(
            r.log,
            vec![
                "run /usr/bin/dscl . -create /Users/_apiward",
                "dir /d 700 300:300 true",
                "write /d/c 3b 600 300:300",
                "run(quiet) /bin/launchctl print system/dev.apiward.daemon",
                "rm /x",
                "sleep 100ms",
                "sleep 100ms",
            ]
        );
    }

    #[test]
    fn execute_waits_until_command_fails() {
        let print = "/bin/launchctl print system/dev.apiward.daemon";
        let mut r = FakeRunner {
            ok_times: HashMap::from([(print.to_string(), 2)]),
            ..Default::default()
        };
        let steps = vec![Step::WaitUntilFails {
            check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
            timeout: Duration::from_secs(10),
        }];
        execute(&steps, &mut r).unwrap();
        assert_eq!(
            r.log,
            vec![
                format!("run(quiet) {print}"),
                "sleep 100ms".into(),
                format!("run(quiet) {print}"),
                "sleep 100ms".into(),
                format!("run(quiet) {print}"),
            ]
        );
    }

    #[test]
    fn execute_wait_until_fails_times_out() {
        let print = "/bin/launchctl print system/dev.apiward.daemon";
        let mut r = FakeRunner {
            ok_times: HashMap::from([(print.to_string(), usize::MAX)]),
            ..Default::default()
        };
        let steps = vec![Step::WaitUntilFails {
            check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
            timeout: Duration::from_millis(300),
        }];
        let err = execute(&steps, &mut r).unwrap_err();
        assert!(matches!(err, InstallError::UnloadTimeout { .. }), "{err}");
    }

    #[test]
    fn execute_run_if_runs_then_when_check_passes() {
        let mut r = FakeRunner::default();
        let steps = vec![Step::RunIf {
            check: Cmd::new(LAUNCHCTL, &["print", "system/dev.apiward.daemon"]),
            then: Cmd::new(LAUNCHCTL, &["bootout", "system/dev.apiward.daemon"]),
        }];
        execute(&steps, &mut r).unwrap();
        assert_eq!(
            r.log,
            vec![
                "run(quiet) /bin/launchctl print system/dev.apiward.daemon",
                "run /bin/launchctl bootout system/dev.apiward.daemon",
            ]
        );
    }

    #[test]
    fn execute_stops_at_first_failure() {
        let mut r = FakeRunner {
            fail: vec!["/usr/bin/dscl . -create /Users/_apiward".into()],
            ..Default::default()
        };
        let steps = vec![
            run(DSCL, &[".", "-create", "/Users/_apiward"]),
            Step::Remove(p("/x")),
        ];
        let err = execute(&steps, &mut r).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`/usr/bin/dscl . -create /Users/_apiward` failed"
        );
        assert_eq!(r.log.len(), 1);
    }

    #[test]
    fn execute_check_root_only_failure_stops_before_copy() {
        let mut chain = good_chain();
        chain[2] = ("/usr/local", 501, DIR | 0o755);
        let mut r = FakeRunner {
            stat: chain,
            ..Default::default()
        };
        let steps = vec![Step::CheckRootOnly(p(BINARY_PATH)), run(INSTALL, &["x"])];
        assert!(matches!(
            execute(&steps, &mut r),
            Err(InstallError::NotRootOnly { .. })
        ));
        assert!(r.log.is_empty());
    }

    #[test]
    fn execute_socket_timeout() {
        let mut r = FakeRunner::default();
        let steps = vec![Step::WaitForSocket {
            path: p("/s"),
            timeout: Duration::from_secs(1),
        }];
        let err = execute(&steps, &mut r).unwrap_err();
        assert!(matches!(err, InstallError::SocketTimeout { .. }));
        assert_eq!(
            err.to_string(),
            "the daemon did not open /s within 1 seconds; see /Library/Logs/apiward.log"
        );
        assert_eq!(r.log.len(), 10);
    }

    const LINK: &str = "/usr/local/bin/aw";
    const LINK_TARGET: &str = "/usr/local/libexec/apiward/aw";

    fn link_steps() -> Vec<Step> {
        vec![
            Step::CheckLinkFree {
                path: p(LINK),
                target: p(LINK_TARGET),
            },
            Step::Symlink {
                path: p(LINK),
                target: p(LINK_TARGET),
            },
        ]
    }

    #[test]
    fn symlink_is_created_when_missing_and_kept_when_exact() {
        let mut r = FakeRunner::default();
        execute(&link_steps(), &mut r).unwrap();
        assert_eq!(
            r.log,
            vec!["ln /usr/local/bin/aw -> /usr/local/libexec/apiward/aw"]
        );
        // Upgrade: the exact link already exists; nothing is changed.
        r.log.clear();
        execute(&link_steps(), &mut r).unwrap();
        assert!(r.log.is_empty(), "{:?}", r.log);
    }

    #[test]
    fn symlink_never_replaces_another_entry() {
        for existing in [
            None,                                       // a regular file (another tool's aw)
            Some(p("/opt/homebrew/bin/aw")),            // a symlink elsewhere
            Some(p("/usr/local/libexec/apiward/aw/")),  // not byte-exact
            Some(p("/usr/local/libexec/./apiward/aw")), // not byte-exact
        ] {
            let mut r = FakeRunner::default();
            r.links.insert(p(LINK), existing.clone());
            // Checked first: the install stops before any later step runs.
            let mut steps = link_steps();
            steps.push(Step::Remove(p("/x")));
            let err = execute(&steps, &mut r).unwrap_err();
            assert!(matches!(err, InstallError::Occupied { .. }), "{err}");
            assert_eq!(
                err.to_string(),
                "/usr/local/bin/aw already exists and is not a symlink to /usr/local/libexec/apiward/aw; apiward never replaces another tool. Move it away, then run sudo apiward-daemon install again"
            );
            assert!(r.log.is_empty(), "{existing:?}: {:?}", r.log);
            // The Symlink step refuses on its own too (no CheckLinkFree before it).
            let err = execute(&link_steps()[1..], &mut r).unwrap_err();
            assert!(matches!(err, InstallError::Occupied { .. }), "{err}");
            assert_eq!(r.links[&p(LINK)], existing);
        }
    }

    #[test]
    fn uninstall_removes_only_the_exact_symlink() {
        let steps = vec![Step::RemoveSymlink {
            path: p(LINK),
            target: p(LINK_TARGET),
        }];
        let mut r = FakeRunner::default();
        r.links.insert(p(LINK), Some(p(LINK_TARGET)));
        execute(&steps, &mut r).unwrap();
        assert_eq!(r.log, vec!["rm /usr/local/bin/aw"]);

        for other in [None, Some(p("/opt/homebrew/bin/aw"))] {
            let mut r = FakeRunner::default();
            r.links.insert(p(LINK), other);
            execute(&steps, &mut r).unwrap();
            assert!(r.log.is_empty(), "{:?}", r.log);
        }
        // Missing is fine.
        let mut r = FakeRunner::default();
        execute(&steps, &mut r).unwrap();
        assert!(r.log.is_empty());
    }

    #[test]
    fn execute_ensure_file_passes_owner_and_mode() {
        let mut r = FakeRunner::default();
        let steps = vec![Step::EnsureFile {
            path: p(LOG_PATH),
            mode: 0o640,
            owner: 300,
            group: 300,
        }];
        execute(&steps, &mut r).unwrap();
        assert_eq!(r.log, vec!["file /Library/Logs/apiward.log 640 300:300"]);
    }
}
