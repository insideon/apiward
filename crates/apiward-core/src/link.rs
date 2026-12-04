//! `.env` link helpers shared by the `aw` CLI and the menu bar app.

use std::path::{Path, PathBuf};

use crate::services::ServiceDef;

pub const CONTAINER_HOST: &str = "host.containers.internal";

/// Without an explicit host: a folder with `.lerd.yaml` (an app running in a container) gets the container host, otherwise loopback.
pub fn host_for(dir: &Path, explicit: Option<&str>) -> String {
    match explicit {
        Some(h) => h.to_string(),
        None if dir.join(".lerd.yaml").exists() => CONTAINER_HOST.into(),
        None => "127.0.0.1".into(),
    }
}

pub fn base_url(svc: &ServiceDef, host: &str, port: u16) -> String {
    base_url_with(svc, host, &port.to_string())
}

/// `port` is a number, or the literal `<port>` in the preview (the daemon reports the real one).
fn base_url_with(svc: &ServiceDef, host: &str, port: &str) -> String {
    format!("http://{host}:{port}/{}{}", svc.id, svc.base_suffix)
}

/// The two lines a link writes, with the token and port hidden.
pub fn preview_lines(svc: &ServiceDef, host: &str) -> [String; 2] {
    [
        format!("{}=<placeholder token>", svc.key_env),
        format!("{}={}", svc.base_env, base_url_with(svc, host, "<port>")),
    ]
}

pub fn env_path(project: &Path) -> PathBuf {
    project.join(".env")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services;

    #[test]
    fn preview_lines_hide_port_and_token() {
        let svc = services::builtin("openai").unwrap();
        assert_eq!(
            preview_lines(&svc, "127.0.0.1"),
            [
                "OPENAI_API_KEY=<placeholder token>".to_string(),
                "OPENAI_BASE_URL=http://127.0.0.1:<port>/openai/v1".to_string()
            ]
        );
        assert_eq!(
            env_path(std::path::Path::new("/p")),
            std::path::PathBuf::from("/p/.env")
        );
    }

    #[test]
    fn lerd_projects_use_container_host() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(host_for(d.path(), None), "127.0.0.1");
        std::fs::write(d.path().join(".lerd.yaml"), "").unwrap();
        assert_eq!(host_for(d.path(), None), CONTAINER_HOST);
        assert_eq!(host_for(d.path(), Some("10.0.0.1")), "10.0.0.1");
        let svc = services::builtin("openai").unwrap();
        assert_eq!(
            base_url(&svc, &host_for(d.path(), None), 7777),
            "http://host.containers.internal:7777/openai/v1"
        );
    }

    #[test]
    fn base_url_uses_suffix() {
        let s = services::builtin("slack").unwrap();
        assert_eq!(
            base_url(&s, "127.0.0.1", 7777),
            "http://127.0.0.1:7777/slack/api"
        );
        let a = services::builtin("anthropic").unwrap();
        assert_eq!(base_url(&a, "127.0.0.1", 9), "http://127.0.0.1:9/anthropic");
        assert_eq!(
            base_url_with(&a, "127.0.0.1", "<port>"),
            "http://127.0.0.1:<port>/anthropic"
        );
    }
}
