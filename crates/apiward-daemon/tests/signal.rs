//! SIGTERM handling. In its own test binary because it signals the whole process.

use std::sync::Arc;
use std::time::Duration;

use apiward_daemon::config::DaemonConfig;
use apiward_daemon::daemon::{Daemon, shutdown_signal};
use apiward_daemon::paths::DaemonPaths;
use apiward_daemon::secret_store::MemoryStore;
use apiward_daemon::services::builtin;

#[tokio::test]
async fn sigterm_shuts_down_and_removes_socket() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("run")).unwrap();
    let paths = DaemonPaths {
        data_dir: root.path().join("data"),
        run_dir: root.path().join("run"),
    };
    let config = DaemonConfig {
        allowed_uids: vec![apiward_daemon::platform::current_uid()],
        port: 0,
    };
    let daemon = Daemon::with_paths(
        paths,
        Arc::new(MemoryStore::default()),
        config,
        Arc::new(builtin),
    );
    let sock = daemon.socket_path();
    let stop = shutdown_signal().unwrap();
    let task = tokio::spawn(daemon.run_until(stop));
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(sock.exists(), "daemon did not start");

    // SAFETY: sends SIGTERM to this process, whose handler is installed above.
    let rc = unsafe { nix::libc::kill(nix::libc::getpid(), nix::libc::SIGTERM) };
    assert_eq!(rc, 0);

    let result = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("daemon did not stop on SIGTERM")
        .unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(!sock.exists(), "socket file left behind");
}
