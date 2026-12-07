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
/// Installed menu bar app bundle.
pub const APP_PATH: &str = "/usr/local/libexec/apiward/apiward.app";
/// Staging copy of the app bundle; renamed to `APP_PATH` once it is root-owned.
pub const APP_TMP_PATH: &str = "/usr/local/libexec/apiward/apiward.app.tmp";
/// Executable inside an app bundle.
pub const APP_EXECUTABLE: &str = apiward_core::platform::macos::APP_EXECUTABLE;
/// launchd label of the app's per-user LaunchAgent.
pub const AGENT_LABEL: &str = apiward_core::platform::macos::APP_AGENT_LABEL;
/// LaunchAgent plist of the app.
pub const AGENT_PLIST: &str = apiward_core::platform::macos::APP_AGENT_PLIST;
/// Folder holding `AGENT_PLIST`; must be root-only.
pub const LAUNCH_AGENTS_DIR: &str = "/Library/LaunchAgents";
/// Printed (not an error) when the app agent cannot be started now.
pub const AGENT_START_WARNING: &str = "apiward app installed; it will start at your next login.";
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
pub const DITTO: &str = "/usr/bin/ditto";
pub const CODESIGN: &str = "/usr/bin/codesign";
pub const CHOWN: &str = "/usr/sbin/chown";
pub const CHMOD: &str = "/bin/chmod";
pub const MV: &str = "/bin/mv";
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
    #[error("not an apiward app bundle: {}", .0.display())]
    NotAppBundle(PathBuf),
    /// `path` is relative to the bundle.
    #[error("the app bundle {fault}: {}", path.display())]
    BadBundle { fault: BundleFault, path: PathBuf },
}

/// Why the root-owned copy of the app bundle was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleFault {
    Symlink,
    SpecialFile,
    SetId,
    NotRoot,
    Writable,
    NoExecutable,
}

impl fmt::Display for BundleFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BundleFault::Symlink => "contains a symlink",
            BundleFault::SpecialFile => "contains something that is not a regular file or folder",
            BundleFault::SetId => "contains a setuid or setgid file",
            BundleFault::NotRoot => "contains an entry not owned by root",
            BundleFault::Writable => "contains an entry writable by group or others",
            BundleFault::NoExecutable => "has no regular file at",
        })
    }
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
    /// Walk the bundle at `path` without following links and fail with
    /// `BadBundle` on any symlink, special file, setuid/setgid bit, entry not
    /// owned by root or writable by group/others, or a missing
    /// `Contents/MacOS/apiward`.
    CheckBundle(PathBuf),
    /// Start the app agent in a user's GUI session. Skipped when `session`
    /// fails (no GUI session: it starts at next login) or when `print_disabled`
    /// shows the user turned "Open at login" off. A failing `bootstrap` only
    /// prints `warning`; the install goes on.
    StartAgent {
        session: Cmd,
        print_disabled: Cmd,
        bootstrap: Cmd,
        warning: String,
    },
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

/// LaunchAgent plist that starts the installed app in each user's GUI session.
/// It has no `UserName`: launchd runs it as the logged-in user.
pub fn agent_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{AGENT_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{APP_PATH}/{APP_EXECUTABLE}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Checks the `--app` argument before any step is built: after resolving
/// symlinks and `..`, it must be a folder named `*.app` holding a regular file
/// (not a symlink) at `Contents/MacOS/apiward`. Returns the resolved path.
pub fn validate_app_bundle(path: &Path) -> Result<PathBuf, InstallError> {
    let bad = || InstallError::NotAppBundle(path.to_path_buf());
    let real = path.canonicalize().map_err(|_| bad())?;
    let named_app = real
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.len() > ".app".len() && n.ends_with(".app"));
    if !named_app || !real.is_dir() {
        return Err(bad());
    }
    match std::fs::symlink_metadata(real.join(APP_EXECUTABLE)) {
        Ok(m) if m.file_type().is_file() => Ok(real),
        _ => Err(bad()),
    }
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
fn bootout_if_loaded(target: &str) -> [Step; 2] {
    [
        Step::RunIf {
            check: Cmd::new(LAUNCHCTL, &["print", target]),
            then: Cmd::new(LAUNCHCTL, &["bootout", target]),
        },
        Step::WaitUntilFails {
            check: Cmd::new(LAUNCHCTL, &["print", target]),
            timeout: UNLOAD_TIMEOUT,
        },
    ]
}

fn daemon_target() -> String {
    format!("system/{LABEL}")
}

/// launchd target of the app agent in `uid`'s GUI session.
fn agent_target(uid: u32) -> String {
    format!("gui/{uid}/{AGENT_LABEL}")
}

/// Copies the (already validated) bundle to `APP_PATH` and writes the
/// LaunchAgent. The copy is made root-owned and not group/other-writable
/// before it is moved into place, so the installed app is never writable by
/// the user. With `sudo_uid`, the app is (re)started in that user's GUI
/// session; if they have none, it starts at their next login.
fn app_steps(app_source: &Path, sudo_uid: Option<u32>) -> Vec<Step> {
    let src = app_source.to_string_lossy();
    let mut steps = vec![
        Step::CheckRootOnly(BINARY_DIR.into()),
        Step::Remove(APP_TMP_PATH.into()),
        // No ACLs: they could grant write access the mode bits do not show.
        Step::Run(Cmd::new(DITTO, &["--noacl", &src, APP_TMP_PATH])),
        // The build is unsigned; an ad-hoc signature with the hardened runtime
        // keeps other processes from injecting code or attaching a debugger.
        Step::Run(Cmd::new(
            CODESIGN,
            &[
                "--force",
                "--sign",
                "-",
                "--options",
                "runtime",
                APP_TMP_PATH,
            ],
        )),
        Step::Run(Cmd::new(CHOWN, &["-R", "root:wheel", APP_TMP_PATH])),
        // Root's chown keeps setuid/setgid bits; a planted one would be setuid-root.
        Step::Run(Cmd::new(CHMOD, &["-R", "go-w,ug-s", APP_TMP_PATH])),
        // Re-check the root-owned copy itself, not only the source: the source
        // could change after validation, and ditto copies symlinks as they are.
        // A refused copy stays in the root-only folder; the next install removes it.
        Step::CheckBundle(APP_TMP_PATH.into()),
        Step::Remove(APP_PATH.into()),
        Step::Run(Cmd::new(MV, &[APP_TMP_PATH, APP_PATH])),
        Step::CheckRootOnly(LAUNCH_AGENTS_DIR.into()),
        Step::WriteFile {
            path: AGENT_PLIST.into(),
            contents: agent_plist(),
            mode: 0o644,
            owner: ROOT,
            group: WHEEL,
        },
    ];
    if let Some(uid) = sudo_uid {
        let session = format!("gui/{uid}");
        steps.extend(bootout_if_loaded(&agent_target(uid)));
        steps.push(Step::StartAgent {
            session: Cmd::new(LAUNCHCTL, &["print", &session]),
            print_disabled: Cmd::new(LAUNCHCTL, &["print-disabled", &session]),
            bootstrap: Cmd::new(LAUNCHCTL, &["bootstrap", &session, AGENT_PLIST]),
            warning: AGENT_START_WARNING.into(),
        });
    }
    steps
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
/// `app_source` must come from `validate_app_bundle`; without it the app steps
/// are skipped and an installed app is left as it is. `sudo_uid` is the user
/// whose GUI session gets the app started now.
pub fn install_steps(
    account: &Account,
    binary_source: &Path,
    config: &DaemonConfig,
    app_source: Option<&Path>,
    sudo_uid: Option<u32>,
) -> Vec<Step> {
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
    steps.extend(bootout_if_loaded(&daemon_target()));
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
    if let Some(app) = app_source {
        steps.extend(app_steps(app, sudo_uid));
    }
    steps
}

/// Steps for `apiward-daemon uninstall`; `purge` also deletes data, socket folder, log and account.
/// The app goes first: stopped in `sudo_uid`'s GUI session (if given), then
/// its LaunchAgent and bundle are removed.
pub fn uninstall_steps(purge: bool, sudo_uid: Option<u32>) -> Vec<Step> {
    let paths = system_paths();
    let mut steps = Vec::new();
    if let Some(uid) = sudo_uid {
        steps.extend(bootout_if_loaded(&agent_target(uid)));
    }
    steps.push(Step::Remove(AGENT_PLIST.into()));
    steps.push(Step::Remove(APP_PATH.into()));
    steps.extend(bootout_if_loaded(&daemon_target()));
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
    /// (uid, st_mode) of `path`, not following symlinks.
    fn stat(&self, path: &Path) -> io::Result<(u32, u32)>;
    fn socket_ready(&mut self, path: &Path) -> bool;
    fn sleep(&mut self, d: Duration);
    /// Runs a command and returns its stdout if it exited 0, `None` otherwise.
    fn output(&mut self, cmd: &Cmd) -> io::Result<Option<String>>;
    /// The first problem in the root-owned bundle at `path` (with the
    /// offending path relative to the bundle), or `None` if it is clean.
    fn check_bundle(&mut self, path: &Path) -> io::Result<Option<(BundleFault, PathBuf)>>;
    /// Prints a warning that does not stop the install.
    fn warn(&mut self, msg: &str);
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
            Step::RemoveSymlink { path, target } => {
                // Another tool's `aw` (or nothing) is left alone. Byte-exact:
                // `Path` equality would ignore a trailing slash or `.` parts.
                let ours = matches!(runner.read_link(path),
                    Ok(Some(t)) if t.as_os_str() == target.as_os_str());
                if ours {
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
            Step::CheckBundle(path) => {
                let found = runner
                    .check_bundle(path)
                    .map_err(io_err(format!("cannot inspect {}", path.display())))?;
                if let Some((fault, path)) = found {
                    return Err(InstallError::BadBundle { fault, path });
                }
            }
            Step::StartAgent {
                session,
                print_disabled,
                bootstrap,
                warning,
            } => {
                let logged_in = runner
                    .run(session, true)
                    .map_err(io_err(format!("cannot run `{session}`")))?;
                if !logged_in {
                    continue;
                }
                // If launchctl cannot tell, try anyway: a failure only warns.
                if let Ok(Some(out)) = runner.output(print_disabled)
                    && !apiward_core::platform::macos::app_agent_enabled(&out)
                {
                    continue;
                }
                if !matches!(runner.run(bootstrap, false), Ok(true)) {
                    runner.warn(warning);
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
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            Some(Path::new(SRC_APP)),
            Some(501),
        );
        let pos = |want: &Step| steps.iter().position(|s| s == want);
        let checked = |path: &Path| pos(&Step::CheckRootOnly(path.to_path_buf()));
        for (i, s) in steps.iter().enumerate() {
            // Everything root creates outside the _apiward-owned folders.
            let path = match s {
                Step::EnsureDir { path, .. } if path.starts_with("/usr/local") => path,
                Step::EnsureFile { path, .. } => path,
                Step::WriteFile { path, .. } if path.starts_with(LAUNCH_AGENTS_DIR) => path,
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
        let ditto = steps
            .iter()
            .position(|s| matches!(s, Step::Run(c) if c.program == DITTO))
            .unwrap();
        assert!(checked(Path::new(BINARY_DIR)).unwrap() < ditto);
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
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            None,
            None,
        );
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
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            None,
            None,
        );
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
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            None,
            None,
        );
        let expected = tail_steps(310, 311, "allowed_uids = [502, 501]\nport = 8080\n");
        assert_eq!(steps, expected);

        // Running the installed binary itself: nothing to copy.
        let steps = install_steps(&account, Path::new(BINARY_PATH), &config, None, None);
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
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            None,
            None,
        );
        assert!(!steps.contains(&dscl(&["-create", "/Groups/_apiward"])));
        assert_eq!(steps[0], dscl(&["-create", "/Users/_apiward"]));
        assert!(steps.contains(&dscl(&[
            "-create",
            "/Users/_apiward",
            "PrimaryGroupID",
            "305"
        ])));
    }

    fn daemon_uninstall_steps() -> Vec<Step> {
        vec![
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
        ]
    }

    #[test]
    fn uninstall_without_purge_keeps_data() {
        let paths = system_paths();
        let mut common = vec![Step::Remove(p(AGENT_PLIST)), Step::Remove(p(APP_PATH))];
        common.extend(daemon_uninstall_steps());
        assert_eq!(uninstall_steps(false, None), common);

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
        assert_eq!(uninstall_steps(true, None), purge);
    }

    fn daemon_account() -> (Account, DaemonConfig) {
        (
            Account {
                uid: 310,
                gid: 311,
                create_user: false,
                create_group: false,
            },
            DaemonConfig {
                allowed_uids: vec![501],
                port: 7777,
            },
        )
    }

    const SRC_APP: &str = "/Users/me/build/apiward.app";

    fn app_steps() -> Vec<Step> {
        vec![
            Step::CheckRootOnly(p("/usr/local/libexec/apiward")),
            Step::Remove(p("/usr/local/libexec/apiward/apiward.app.tmp")),
            run(
                "/usr/bin/ditto",
                &[
                    "--noacl",
                    SRC_APP,
                    "/usr/local/libexec/apiward/apiward.app.tmp",
                ],
            ),
            run(
                "/usr/bin/codesign",
                &[
                    "--force",
                    "--sign",
                    "-",
                    "--options",
                    "runtime",
                    "/usr/local/libexec/apiward/apiward.app.tmp",
                ],
            ),
            run(
                "/usr/sbin/chown",
                &[
                    "-R",
                    "root:wheel",
                    "/usr/local/libexec/apiward/apiward.app.tmp",
                ],
            ),
            run(
                "/bin/chmod",
                &[
                    "-R",
                    "go-w,ug-s",
                    "/usr/local/libexec/apiward/apiward.app.tmp",
                ],
            ),
            Step::CheckBundle(p("/usr/local/libexec/apiward/apiward.app.tmp")),
            Step::Remove(p("/usr/local/libexec/apiward/apiward.app")),
            run(
                "/bin/mv",
                &[
                    "/usr/local/libexec/apiward/apiward.app.tmp",
                    "/usr/local/libexec/apiward/apiward.app",
                ],
            ),
            Step::CheckRootOnly(p("/Library/LaunchAgents")),
            Step::WriteFile {
                path: p("/Library/LaunchAgents/dev.apiward.app.plist"),
                contents: agent_plist(),
                mode: 0o644,
                owner: 0,
                group: 0,
            },
        ]
    }

    fn agent_bootout(uid: u32) -> Vec<Step> {
        let target = format!("gui/{uid}/dev.apiward.app");
        vec![
            Step::RunIf {
                check: Cmd::new(LAUNCHCTL, &["print", &target]),
                then: Cmd::new(LAUNCHCTL, &["bootout", &target]),
            },
            Step::WaitUntilFails {
                check: Cmd::new(LAUNCHCTL, &["print", &target]),
                timeout: Duration::from_secs(10),
            },
        ]
    }

    #[test]
    fn install_with_app_steps() {
        let (account, config) = daemon_account();
        let daemon = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            None,
            None,
        );
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            Some(Path::new(SRC_APP)),
            None,
        );
        // Daemon steps first, unchanged; then the app steps in order.
        let mut expected = daemon.clone();
        expected.extend(app_steps());
        assert_eq!(steps, expected);
        assert_eq!(
            daemon,
            tail_steps(310, 311, "allowed_uids = [501]\nport = 7777\n")
        );
    }

    #[test]
    fn install_without_app_has_no_app_steps() {
        let (account, config) = daemon_account();
        for uid in [None, Some(501)] {
            let steps = install_steps(
                &account,
                Path::new("/tmp/build/apiward-daemon"),
                &config,
                None,
                uid,
            );
            assert_eq!(
                steps,
                tail_steps(310, 311, "allowed_uids = [501]\nport = 7777\n")
            );
            let text = format!("{steps:?}");
            assert!(!text.contains("apiward.app"), "{text}");
            assert!(!text.contains("LaunchAgents"), "{text}");
            assert!(!text.contains("gui/"), "{text}");
        }
    }

    #[test]
    fn install_starts_agent_for_sudo_uid() {
        let (account, config) = daemon_account();
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            Some(Path::new(SRC_APP)),
            Some(501),
        );
        let mut expected = tail_steps(310, 311, "allowed_uids = [501]\nport = 7777\n");
        expected.extend(app_steps());
        expected.extend(agent_bootout(501));
        expected.push(start_agent_501());
        assert_eq!(steps, expected);
    }

    fn start_agent_501() -> Step {
        Step::StartAgent {
            session: Cmd::new(LAUNCHCTL, &["print", "gui/501"]),
            print_disabled: Cmd::new(LAUNCHCTL, &["print-disabled", "gui/501"]),
            bootstrap: Cmd::new(
                LAUNCHCTL,
                &[
                    "bootstrap",
                    "gui/501",
                    "/Library/LaunchAgents/dev.apiward.app.plist",
                ],
            ),
            warning: "apiward app installed; it will start at your next login.".into(),
        }
    }

    const BOOTSTRAP_501: &str =
        "/bin/launchctl bootstrap gui/501 /Library/LaunchAgents/dev.apiward.app.plist";
    const START_WARNING: &str = "warn apiward app installed; it will start at your next login.";

    #[test]
    fn start_agent_bootstraps_when_enabled() {
        let mut r = FakeRunner {
            outputs: HashMap::from([(
                "/bin/launchctl print-disabled gui/501".to_string(),
                "disabled services = {\n\t\"dev.apiward.app\" => enabled\n}\n".to_string(),
            )]),
            ..Default::default()
        };
        execute(&[start_agent_501()], &mut r).unwrap();
        assert_eq!(
            r.log,
            vec![
                "run(quiet) /bin/launchctl print gui/501".to_string(),
                "output /bin/launchctl print-disabled gui/501".to_string(),
                format!("run {BOOTSTRAP_501}"),
            ]
        );
    }

    #[test]
    fn start_agent_skipped_when_user_turned_it_off() {
        for state in ["disabled", "true"] {
            let mut r = FakeRunner {
                outputs: HashMap::from([(
                    "/bin/launchctl print-disabled gui/501".to_string(),
                    format!("disabled services = {{\n\t\"dev.apiward.app\" => {state}\n}}\n"),
                )]),
                ..Default::default()
            };
            execute(&[start_agent_501()], &mut r).unwrap();
            assert!(
                !r.log.iter().any(|l| l.contains("bootstrap")),
                "{state}: {:?}",
                r.log
            );
        }
    }

    #[test]
    fn start_agent_bootstrap_failure_only_warns() {
        let mut r = FakeRunner {
            fail: vec![BOOTSTRAP_501.into()],
            ..Default::default()
        };
        // The rest of the install still runs.
        let steps = [start_agent_501(), Step::Remove(p("/x"))];
        execute(&steps, &mut r).unwrap();
        assert_eq!(
            r.log,
            vec![
                "run(quiet) /bin/launchctl print gui/501".to_string(),
                "output /bin/launchctl print-disabled gui/501".to_string(),
                format!("run {BOOTSTRAP_501}"),
                START_WARNING.to_string(),
                "rm /x".to_string(),
            ]
        );
    }

    #[test]
    fn check_bundle_failure_stops_before_the_app_is_replaced() {
        let (account, config) = daemon_account();
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            Some(Path::new(SRC_APP)),
            Some(501),
        );
        let check = steps
            .iter()
            .position(|s| matches!(s, Step::CheckBundle(_)))
            .unwrap();
        let mut r = FakeRunner {
            stat: good_chain(),
            bundle_fault: Some((BundleFault::Symlink, p("Contents/Frameworks/x"))),
            ..Default::default()
        };
        let err = execute(&steps[check..], &mut r).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the app bundle contains a symlink: Contents/Frameworks/x"
        );
        assert_eq!(
            r.log,
            vec!["check bundle /usr/local/libexec/apiward/apiward.app.tmp"]
        );
        for (fault, text) in [
            (BundleFault::Symlink, "contains a symlink"),
            (
                BundleFault::SpecialFile,
                "contains something that is not a regular file or folder",
            ),
            (BundleFault::SetId, "contains a setuid or setgid file"),
            (BundleFault::NotRoot, "contains an entry not owned by root"),
            (
                BundleFault::Writable,
                "contains an entry writable by group or others",
            ),
            (BundleFault::NoExecutable, "has no regular file at"),
        ] {
            let e = InstallError::BadBundle {
                fault,
                path: p("a/b"),
            };
            assert_eq!(e.to_string(), format!("the app bundle {text}: a/b"));
        }
    }

    #[test]
    fn install_agent_not_logged_in_is_not_an_error() {
        // No GUI session for the user: bootstrap is skipped; the agent starts at next login.
        let (account, config) = daemon_account();
        let steps = install_steps(
            &account,
            Path::new("/tmp/build/apiward-daemon"),
            &config,
            Some(Path::new(SRC_APP)),
            Some(501),
        );
        let start = steps.len() - 3;
        let mut r = FakeRunner {
            fail: vec![
                "/bin/launchctl print gui/501/dev.apiward.app".into(),
                "/bin/launchctl print gui/501".into(),
            ],
            ..Default::default()
        };
        execute(&steps[start..], &mut r).unwrap();
        // No print-disabled, no bootstrap, no warning.
        assert_eq!(
            r.log,
            vec![
                "run(quiet) /bin/launchctl print gui/501/dev.apiward.app",
                "run(quiet) /bin/launchctl print gui/501/dev.apiward.app",
                "run(quiet) /bin/launchctl print gui/501",
            ]
        );
    }

    #[test]
    fn uninstall_removes_app_and_agent() {
        let daemon = uninstall_steps(false, None);
        // Without SUDO_UID: only the files go, before the daemon steps.
        let mut expected = vec![
            Step::Remove(p("/Library/LaunchAgents/dev.apiward.app.plist")),
            Step::Remove(p("/usr/local/libexec/apiward/apiward.app")),
        ];
        expected.extend(daemon_uninstall_steps());
        assert_eq!(daemon, expected);

        // With SUDO_UID: the user's agent is stopped first.
        for purge in [false, true] {
            let steps = uninstall_steps(purge, Some(501));
            let mut expected = agent_bootout(501);
            expected.extend([
                Step::Remove(p("/Library/LaunchAgents/dev.apiward.app.plist")),
                Step::Remove(p("/usr/local/libexec/apiward/apiward.app")),
            ]);
            expected.extend(uninstall_steps(purge, None).into_iter().skip(2));
            assert_eq!(steps, expected);
        }
    }

    #[test]
    fn agent_plist_contents() {
        let x = agent_plist();
        assert!(x.starts_with("<?xml"));
        assert!(x.contains("<key>Label</key>\n\t<string>dev.apiward.app</string>"));
        assert!(x.contains(
            "<key>ProgramArguments</key>\n\t<array>\n\t\t<string>/usr/local/libexec/apiward/apiward.app/Contents/MacOS/apiward</string>\n\t</array>"
        ));
        assert!(x.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(x.contains(
            "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>"
        ));
        assert!(x.contains("<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>"));
        assert!(x.contains("<key>ProcessType</key>\n\t<string>Interactive</string>"));
        // Runs as the logged-in user, not as root or _apiward.
        assert!(!x.contains("UserName"));
        assert_eq!(AGENT_LABEL, "dev.apiward.app");
        assert_eq!(AGENT_PLIST, "/Library/LaunchAgents/dev.apiward.app.plist");
        assert_eq!(APP_PATH, "/usr/local/libexec/apiward/apiward.app");
    }

    #[test]
    fn rejects_non_bundle() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let err_text = |path: &Path| validate_app_bundle(path).unwrap_err().to_string();

        // A plain folder.
        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        std::fs::create_dir_all(plain.join("Contents/MacOS")).unwrap();
        std::fs::write(plain.join("Contents/MacOS/apiward"), "x").unwrap();
        assert_eq!(
            err_text(&plain),
            format!("not an apiward app bundle: {}", plain.display())
        );
        // Missing path.
        let missing = root.join("missing.app");
        assert_eq!(
            err_text(&missing),
            format!("not an apiward app bundle: {}", missing.display())
        );
        // `.app` without the executable.
        let empty = root.join("empty.app");
        std::fs::create_dir(&empty).unwrap();
        assert!(validate_app_bundle(&empty).is_err());
        // Executable is a folder.
        let dir_exe = root.join("dir.app");
        std::fs::create_dir_all(dir_exe.join("Contents/MacOS/apiward")).unwrap();
        assert!(validate_app_bundle(&dir_exe).is_err());
        // Executable is a symlink.
        let link_exe = root.join("link.app");
        std::fs::create_dir_all(link_exe.join("Contents/MacOS")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", link_exe.join("Contents/MacOS/apiward")).unwrap();
        assert!(validate_app_bundle(&link_exe).is_err());
        // A `.app` file, not a folder.
        let file_app = root.join("file.app");
        std::fs::write(&file_app, "x").unwrap();
        assert!(validate_app_bundle(&file_app).is_err());

        // A real bundle named through a path with `..` resolves to its canonical path.
        let good = root.join("apiward.app");
        std::fs::create_dir_all(good.join("Contents/MacOS")).unwrap();
        std::fs::write(good.join("Contents/MacOS/apiward"), "bin").unwrap();
        assert_eq!(
            validate_app_bundle(&root.join("plain/../apiward.app")).unwrap(),
            good
        );
        // A symlink to a bundle resolves to the bundle itself.
        let alias = root.join("alias.app");
        std::os::unix::fs::symlink(&good, &alias).unwrap();
        assert_eq!(validate_app_bundle(&alias).unwrap(), good);
    }

    /// Validates the bundle the Tauri CLI actually builds. Build it first, then:
    /// `(cd crates/apiward-app && npm --prefix ui exec -- tauri build)`
    /// `cargo test -p apiward-daemon real_tauri_bundle -- --ignored`
    #[test]
    #[ignore = "needs a bundle built by `tauri build`"]
    fn real_tauri_bundle_passes_validation() {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/release/bundle/macos/apiward.app");
        validate_app_bundle(&bundle).unwrap();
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
        /// stdout of `output` commands; others print nothing.
        outputs: HashMap<String, String>,
        /// What `check_bundle` reports.
        bundle_fault: Option<(BundleFault, PathBuf)>,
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
        fn output(&mut self, cmd: &Cmd) -> io::Result<Option<String>> {
            self.log.push(format!("output {cmd}"));
            if self.fail.contains(&cmd.to_string()) {
                return Ok(None);
            }
            Ok(Some(
                self.outputs
                    .get(&cmd.to_string())
                    .cloned()
                    .unwrap_or_default(),
            ))
        }
        fn check_bundle(&mut self, path: &Path) -> io::Result<Option<(BundleFault, PathBuf)>> {
            self.log.push(format!("check bundle {}", path.display()));
            Ok(self.bundle_fault.clone())
        }
        fn warn(&mut self, msg: &str) {
            self.log.push(format!("warn {msg}"));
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
