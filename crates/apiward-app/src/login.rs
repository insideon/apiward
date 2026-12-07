//! "Open at login". The installer puts `dev.apiward.app.plist` in
//! `/Library/LaunchAgents`; the user turns it off or on for their own GUI
//! session with `launchctl disable|enable`, which needs no admin rights.

use std::path::Path;
use std::process::Command;

use apiward_core::platform::macos::{APP_AGENT_LABEL, APP_AGENT_PLIST, current_uid};

pub const LABEL: &str = APP_AGENT_LABEL;
pub const PLIST: &str = APP_AGENT_PLIST;
pub const NOT_INSTALLED: &str = "Available after installing apiward";

/// The system calls, kept behind a trait so tests never run launchctl.
trait Launchctl {
    fn plist_exists(&self) -> bool;
    /// Output of `launchctl print-disabled gui/{uid}`.
    fn print_disabled(&self, uid: u32) -> Result<String, String>;
    /// `launchctl enable|disable gui/{uid}/{LABEL}`.
    fn set_enabled(&self, uid: u32, on: bool) -> Result<(), String>;
}

struct System;

impl Launchctl for System {
    fn plist_exists(&self) -> bool {
        Path::new(PLIST).exists()
    }

    fn print_disabled(&self, uid: u32) -> Result<String, String> {
        let out = Command::new("/bin/launchctl")
            .arg("print-disabled")
            .arg(format!("gui/{uid}"))
            .output()
            .map_err(|e| format!("cannot run launchctl: {e}"))?;
        if !out.status.success() {
            return Err("launchctl print-disabled failed".into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn set_enabled(&self, uid: u32, on: bool) -> Result<(), String> {
        let verb = if on { "enable" } else { "disable" };
        let out = Command::new("/bin/launchctl")
            .arg(verb)
            .arg(format!("gui/{uid}/{LABEL}"))
            .output()
            .map_err(|e| format!("cannot run launchctl: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("launchctl {verb} failed: {}", err.trim()))
        }
    }
}

/// Whether `print-disabled` output leaves the app enabled: true unless its
/// line says `disabled` (or `true`, as older macOS printed).
pub fn parse_enabled(print_disabled: &str) -> bool {
    let quoted = format!("\"{LABEL}\"");
    !print_disabled.lines().any(|line| {
        let Some((name, value)) = line.split_once("=>") else {
            return false;
        };
        name.trim() == quoted && matches!(value.trim(), "disabled" | "true")
    })
}

/// `Ok(None)` when the app is not installed (a development run), where it
/// cannot be set; `Err` when launchctl cannot tell.
pub fn launch_at_login() -> Result<Option<bool>, String> {
    launch_at_login_with(&System)
}

pub fn set_launch_at_login(on: bool) -> Result<(), String> {
    set_launch_at_login_with(&System, on)
}

fn launch_at_login_with(l: &dyn Launchctl) -> Result<Option<bool>, String> {
    if !l.plist_exists() {
        return Ok(None);
    }
    l.print_disabled(current_uid())
        .map(|out| Some(parse_enabled(&out)))
}

fn set_launch_at_login_with(l: &dyn Launchctl, on: bool) -> Result<(), String> {
    if !l.plist_exists() {
        return Err(NOT_INSTALLED.into());
    }
    l.set_enabled(current_uid(), on)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SAMPLE: &str = "disabled services = {\n\
        \t\"com.apple.ScriptEditor.id.something\" => disabled\n\
        \t\"dev.apiward.app.helper\" => disabled\n\
        \t\"dev.apiward.app\" => DISABLED_STATE\n\
        \t\"com.apple.Siri.agent\" => enabled\n\
        }\n\
        login item associations = {\n\
        }\n";

    #[test]
    fn parse_disabled() {
        assert!(!parse_enabled(
            &SAMPLE.replace("DISABLED_STATE", "disabled")
        ));
        assert!(parse_enabled(&SAMPLE.replace("DISABLED_STATE", "enabled")));
        assert!(!parse_enabled(&SAMPLE.replace("DISABLED_STATE", "true")));
        assert!(parse_enabled(&SAMPLE.replace("DISABLED_STATE", "false")));
        let without: String = SAMPLE
            .lines()
            .filter(|l| !l.contains("DISABLED_STATE"))
            .collect::<Vec<_>>()
            .join("\n");
        // Another label that merely starts with ours does not count.
        assert!(parse_enabled(&without));
        assert!(parse_enabled(""));
    }

    struct Fake {
        exists: bool,
        output: Result<String, String>,
        calls: RefCell<Vec<(u32, bool)>>,
    }

    impl Launchctl for Fake {
        fn plist_exists(&self) -> bool {
            self.exists
        }
        fn print_disabled(&self, _uid: u32) -> Result<String, String> {
            self.output.clone()
        }
        fn set_enabled(&self, uid: u32, on: bool) -> Result<(), String> {
            self.calls.borrow_mut().push((uid, on));
            Ok(())
        }
    }

    fn fake(exists: bool, output: Result<&str, &str>) -> Fake {
        Fake {
            exists,
            output: output.map(String::from).map_err(String::from),
            calls: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn not_installed_is_none_and_cannot_be_set() {
        let f = fake(false, Ok(""));
        assert_eq!(launch_at_login_with(&f), Ok(None));
        assert_eq!(
            set_launch_at_login_with(&f, true).unwrap_err(),
            NOT_INSTALLED
        );
        assert!(f.calls.borrow().is_empty());
    }

    #[test]
    fn installed_reads_the_setting() {
        let f = fake(true, Ok("\"dev.apiward.app\" => disabled\n"));
        assert_eq!(launch_at_login_with(&f), Ok(Some(false)));
        let f = fake(true, Ok(""));
        assert_eq!(launch_at_login_with(&f), Ok(Some(true)));
    }

    #[test]
    fn print_disabled_failure_is_an_error() {
        let f = fake(true, Err("launchctl print-disabled failed"));
        assert_eq!(
            launch_at_login_with(&f),
            Err("launchctl print-disabled failed".to_string())
        );
    }

    #[test]
    fn sets_for_the_current_user() {
        let f = fake(true, Ok(""));
        set_launch_at_login_with(&f, false).unwrap();
        set_launch_at_login_with(&f, true).unwrap();
        let uid = current_uid();
        assert_eq!(*f.calls.borrow(), vec![(uid, false), (uid, true)]);
    }
}
