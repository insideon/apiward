use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use super::{CliResult, call, port_from_env, prompt_line};
use crate::dotenv;
use crate::ipc::{Request, Response};
use crate::model::KeyName;
use crate::services::{self, ServiceDef};

pub const CONTAINER_HOST: &str = "host.containers.internal";

/// `--host`가 없으면 `.lerd.yaml`이 있는 폴더(컨테이너 안에서 도는 앱)는 컨테이너용 호스트, 아니면 루프백.
pub fn host_for(dir: &Path, explicit: Option<&str>) -> String {
    match explicit {
        Some(h) => h.to_string(),
        None if dir.join(".lerd.yaml").exists() => CONTAINER_HOST.into(),
        None => "127.0.0.1".into(),
    }
}

pub fn base_url(svc: &ServiceDef, host: &str, port: u16) -> String {
    format!("http://{host}:{port}/{}{}", svc.id, svc.base_suffix)
}

fn service_of(name: &str) -> CliResult<(KeyName, ServiceDef)> {
    let key = KeyName::parse(name)
        .map_err(|_| format!("키 이름 형식이 올바르지 않습니다: {name} (예: openai/prod)"))?;
    let svc = services::builtin(&key.service)
        .ok_or_else(|| format!("알 수 없는 서비스: {}", key.service))?;
    Ok((key, svc))
}

fn project_dir() -> CliResult<PathBuf> {
    std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(|e| format!("현재 폴더를 확인할 수 없습니다: {e}"))
}

pub fn run_link(name: &str, env_file: &Path, host: Option<String>, yes: bool) -> CliResult {
    let (key, svc) = service_of(name)?;
    let project = project_dir()?;
    let port = port_from_env()?;
    let host = host_for(&project, host.as_deref());
    let base = base_url(&svc, &host, port);

    println!("{} 에 다음 두 줄을 씁니다:", env_file.display());
    println!("  {}=<가짜 토큰>", svc.key_env);
    println!("  {}={base}", svc.base_env);
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(
                "대화형 터미널이 아니어서 확인할 수 없습니다. --yes를 붙여 다시 실행하세요".into(),
            );
        }
        let ans = prompt_line("계속할까요? [y/N] ")?;
        if !matches!(ans.to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err("취소했습니다".into());
        }
    }

    let Response::Linked { token, created } = call(&Request::Link {
        name: key.to_string(),
        project: project.clone(),
    })?
    else {
        return Err("데몬 응답 형식이 올바르지 않습니다".into());
    };
    dotenv::upsert(env_file, &[(svc.key_env, &token), (svc.base_env, &base)])
        .map_err(|e| format!("{} 파일을 쓸 수 없습니다: {e}", env_file.display()))?;
    let verb = if created { "연결" } else { "다시 연결" };
    println!("✓ {key} {verb} 완료 ({})", project.display());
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
        return Err("데몬 응답 형식이 올바르지 않습니다".into());
    };
    dotenv::remove(env_file, &[svc.key_env, svc.base_env])
        .map_err(|e| format!("{} 파일을 고칠 수 없습니다: {e}", env_file.display()))?;
    if removed {
        println!("✓ {key} 연결 해제 완료");
    } else {
        println!("{key}는 이 프로젝트에 연결되어 있지 않았습니다");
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
    }
}
