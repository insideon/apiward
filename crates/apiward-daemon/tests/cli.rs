use assert_cmd::Command;

/// `aw` pointed at a socket that does not exist. The override only works in
/// debug builds; release builds ignore it, so tests that need it are debug-only.
fn aw(dir: &std::path::Path) -> Command {
    let mut c = Command::cargo_bin("aw").unwrap();
    c.env("APIWARD_TEST_SOCKET", dir.join("none.sock"));
    c
}

#[cfg(debug_assertions)]
#[test]
fn cli_reports_daemon_not_running() {
    let d = tempfile::tempdir().unwrap();
    for args in [
        vec!["list"],
        vec!["check", "--all"],
        vec!["log"],
        vec!["show", "openai/prod"],
    ] {
        aw(d.path())
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicates::str::contains(
                "The apiward daemon is not running",
            ))
            .stderr(predicates::str::contains(
                "sudo launchctl kickstart -k system/dev.apiward.daemon",
            ));
    }
}

#[test]
fn link_without_tty_or_yes_refuses_before_touching_anything() {
    let d = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();
    aw(d.path())
        .current_dir(proj.path())
        .args(["link", "openai/prod"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicates::str::contains("--yes"));
    assert!(!proj.path().join(".env").exists());
}

#[test]
fn unknown_service_is_a_clean_error() {
    let d = tempfile::tempdir().unwrap();
    aw(d.path())
        .args(["add", "nope/x"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("unknown service"));
}

#[test]
fn aw_keeps_only_user_commands() {
    let d = tempfile::tempdir().unwrap();
    let out = aw(d.path()).arg("--help").assert().success();
    let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    for cmd in ["add", "list", "show", "check", "link", "unlink", "log"] {
        assert!(
            text.lines().any(|l| l.trim_start().starts_with(cmd)),
            "{cmd}: {text}"
        );
    }
    for gone in ["install", "uninstall", "daemon"] {
        assert!(
            !text.lines().any(|l| l.trim_start().starts_with(gone)),
            "{gone}: {text}"
        );
        aw(d.path()).arg(gone).assert().code(2);
    }
}

/// The daemon binary: `install`, `uninstall [--purge]` and a hidden `run`.
fn daemon_bin() -> Command {
    Command::cargo_bin("apiward-daemon").unwrap()
}

#[test]
fn daemon_run_is_hidden_from_help() {
    let out = daemon_bin().arg("--help").assert().success();
    let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(
        text.lines().any(|l| l.trim_start().starts_with("install")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.trim_start().starts_with("uninstall")),
        "{text}"
    );
    assert!(
        !text.lines().any(|l| l.trim_start().starts_with("run")),
        "{text}"
    );
    let out = daemon_bin()
        .args(["uninstall", "--help"])
        .assert()
        .success();
    let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(text.contains("--purge"), "{text}");
}

#[test]
fn install_help_lists_app() {
    let out = daemon_bin().args(["install", "--help"]).assert().success();
    let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(text.contains("--app <PATH>"), "{text}");
}

#[cfg(debug_assertions)]
#[test]
fn install_refuses_debug_build() {
    daemon_bin()
        .arg("install")
        .assert()
        .code(1)
        .stderr(predicates::str::contains(
            "apiward-daemon install needs a release build (cargo build --release)",
        ));
}
