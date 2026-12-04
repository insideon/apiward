use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use super::{CliResult, call, prompt_line};
use crate::dotenv;
use crate::ipc::{Request, Response};
use crate::model::KeyName;
use crate::services::{self, ServiceDef};

pub const CONTAINER_HOST: &str = "host.containers.internal";

/// Without `--host`: a folder with `.lerd.yaml` (an app running in a container) gets the container host, otherwise loopback.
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

fn service_of(name: &str) -> CliResult<(KeyName, ServiceDef)> {
    let key =
        KeyName::parse(name).map_err(|_| format!("invalid key name: {name} (e.g. openai/prod)"))?;
    let svc = services::builtin(&key.service)
        .ok_or_else(|| format!("unknown service: {}", key.service))?;
    Ok((key, svc))
}

fn project_dir() -> CliResult<PathBuf> {
    std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(|e| format!("cannot determine current directory: {e}"))
}

pub fn run_link(name: &str, env_file: &Path, host: Option<String>, yes: bool) -> CliResult {
    let (key, svc) = service_of(name)?;
    let project = project_dir()?;
    let host = host_for(&project, host.as_deref());

    println!("Writing these two lines to {}:", env_file.display());
    println!("  {}=<placeholder token>", svc.key_env);
    println!(
        "  {}={}",
        svc.base_env,
        base_url_with(&svc, &host, "<port>")
    );
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(
                "not an interactive terminal, so cannot ask for confirmation. Re-run with --yes"
                    .into(),
            );
        }
        let ans = prompt_line("Continue? [y/N] ")?;
        if !matches!(ans.to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err("cancelled".into());
        }
    }

    let Response::Linked {
        token,
        created,
        port,
    } = call(&Request::Link {
        name: key.to_string(),
        project: project.clone(),
    })?
    else {
        return Err("invalid daemon response".into());
    };
    let base = base_url(&svc, &host, port);
    dotenv::upsert(env_file, &[(svc.key_env, &token), (svc.base_env, &base)])
        .map_err(|e| format!("cannot write {}: {e}", env_file.display()))?;
    let verb = if created { "linked" } else { "relinked" };
    println!("✓ {key} {verb} ({})", project.display());
    Ok(())
}

pub fn run_unlink(name: &str, env_file: &Path) -> CliResult {
    let (key, svc) = service_of(name)?;
    let project = project_dir()?;
    let Response::Unlinked(removed) = call(&Request::Unlink {
        name: key.to_string(),
        project,
    })?
    else {
        return Err("invalid daemon response".into());
    };
    dotenv::remove(env_file, &[svc.key_env, svc.base_env])
        .map_err(|e| format!("cannot edit {}: {e}", env_file.display()))?;
    if removed {
        println!("✓ {key} unlinked");
    } else {
        println!("{key} was not linked to this project");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
