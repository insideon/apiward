use chrono::Local;

use super::list::last_check_label;
use super::{CliResult, call};
use crate::ipc::{Request, Response};
use crate::model::Usage;

pub fn run(name: &str) -> CliResult {
    let Response::Key { meta, tokens } = call(&Request::Show { name: name.into() })? else {
        return Err("데몬 응답 형식이 올바르지 않습니다".into());
    };
    let local = |t: chrono::DateTime<chrono::Utc>| {
        t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
    };
    println!("이름: {}", meta.name);
    println!("끝자리: {}", meta.hint);
    println!("발급일: {}", meta.issued_at);
    println!(
        "만료일: {}",
        meta.expires_at.map_or("-".into(), |d| d.to_string())
    );
    println!("마지막 확인: {}", last_check_label(&meta));
    if !meta.memo.is_empty() {
        println!("메모: {}", meta.memo);
    }
    println!("연결된 프로젝트:");
    if tokens.is_empty() {
        println!("  (없음)");
    }
    for t in &tokens {
        println!(
            "  {}  {}…  {}",
            t.project.display(),
            t.token_prefix,
            local(t.created_at)
        );
    }
    for u in &meta.usages {
        if let Usage::Note { text } = u {
            println!("사용처 메모: {text}");
        }
    }
    println!("이력:");
    for h in &meta.history {
        println!("  {}  {:?}  {}", local(h.at), h.kind, h.detail);
    }
    Ok(())
}
