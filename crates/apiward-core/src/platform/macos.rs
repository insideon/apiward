//! macOS values: fixed system locations and the service account.

use std::io;

use crate::paths::DaemonPaths;

/// launchd plist of the system daemon; its presence means apiward is installed.
pub const DAEMON_PLIST: &str = "/Library/LaunchDaemons/dev.apiward.daemon.plist";

/// launchd label of the menu bar app's per-user LaunchAgent.
pub const APP_AGENT_LABEL: &str = "dev.apiward.app";

/// LaunchAgent plist the installer writes for the menu bar app.
pub const APP_AGENT_PLIST: &str = "/Library/LaunchAgents/dev.apiward.app.plist";

/// Executable inside the app bundle, relative to the `.app` folder. The Tauri
/// config's `mainBinaryName` must match its file name.
pub const APP_EXECUTABLE: &str = "Contents/MacOS/apiward";

/// Whether `launchctl print-disabled gui/{uid}` output leaves the app agent
/// enabled: true unless its line says `disabled` (or `true`, as older macOS
/// printed).
pub fn app_agent_enabled(print_disabled: &str) -> bool {
    let quoted = format!("\"{APP_AGENT_LABEL}\"");
    !print_disabled.lines().any(|line| {
        let Some((name, value)) = line.split_once("=>") else {
            return false;
        };
        name.trim() == quoted && matches!(value.trim(), "disabled" | "true")
    })
}

/// Fixed system locations of the daemon's data and runtime directories.
pub fn system_paths() -> DaemonPaths {
    DaemonPaths {
        data_dir: "/Library/Application Support/apiward".into(),
        run_dir: "/Library/Application Support/apiward-run".into(),
    }
}

/// Name of the dedicated OS account the daemon runs as.
pub fn service_account() -> &'static str {
    "_apiward"
}

/// Looks up a user's uid by name; `Ok(None)` if no such user exists.
pub fn lookup_uid(name: &str) -> io::Result<Option<u32>> {
    nix::unistd::User::from_name(name)
        .map(|u| u.map(|u| u.uid.as_raw()))
        .map_err(io::Error::from)
}

/// uid of the current process.
pub fn current_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn system_paths_are_macos_locations() {
        let p = system_paths();
        assert_eq!(
            p.data_dir,
            PathBuf::from("/Library/Application Support/apiward")
        );
        assert_eq!(
            p.run_dir,
            PathBuf::from("/Library/Application Support/apiward-run")
        );
        assert_eq!(service_account(), "_apiward");
    }

    #[test]
    fn lookup_uid_root_is_zero() {
        assert_eq!(lookup_uid("root").unwrap(), Some(0));
    }

    #[test]
    fn lookup_uid_unknown_is_none() {
        assert_eq!(lookup_uid("no-such-user-apiward-xyz").unwrap(), None);
    }

    #[test]
    fn current_uid_matches_process() {
        assert_eq!(current_uid(), nix::unistd::getuid().as_raw());
    }
}
