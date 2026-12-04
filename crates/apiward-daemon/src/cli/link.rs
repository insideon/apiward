use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use super::{CliResult, call, prompt_line};
use crate::dotenv;
use crate::ipc::{Request, Response};
use crate::link::{base_url, host_for, preview_lines};
use crate::model::KeyName;
use crate::services::{self, ServiceDef};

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
    for line in preview_lines(&svc, &host) {
        println!("  {line}");
    }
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
