use assert_cmd::Command;

/// The menu bar app is the only user interface; the `aw` command is gone.
#[test]
fn no_aw_binary() {
    // Cargo sets CARGO_BIN_EXE_<name> for every binary target of the package.
    // (`Command::cargo_bin("aw")` panics instead of returning Err when it is unset.)
    assert!(option_env!("CARGO_BIN_EXE_aw").is_none());
    let r = std::panic::catch_unwind(|| Command::cargo_bin("aw").is_err());
    assert!(r.unwrap_or(true));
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
            "apiward-daemon install needs a release build (cargo build --release -p apiward-daemon)",
        ));
}
