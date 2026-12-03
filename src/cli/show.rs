use chrono::Local;

use super::list::last_check_label;
use super::{CliResult, call};
use crate::ipc::{Request, Response};
use crate::model::{HistoryKind, Usage};

fn kind_label(k: &HistoryKind) -> &'static str {
    match k {
        HistoryKind::Added => "등록",
        HistoryKind::Rotated => "교체",
        HistoryKind::Checked => "확인",
        HistoryKind::OldKeyRevoked => "이전 키 폐기",
        HistoryKind::Edited => "수정",
        HistoryKind::TokenIssued => "토큰 발급",
        HistoryKind::TokenRevoked => "토큰 폐기",
    }
}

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
        println!("  {}  {}  {}", local(h.at), kind_label(&h.kind), h.detail);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_kinds_have_korean_labels() {
        assert_eq!(kind_label(&HistoryKind::Added), "등록");
        assert_eq!(kind_label(&HistoryKind::Rotated), "교체");
        assert_eq!(kind_label(&HistoryKind::Checked), "확인");
        assert_eq!(kind_label(&HistoryKind::OldKeyRevoked), "이전 키 폐기");
        assert_eq!(kind_label(&HistoryKind::Edited), "수정");
        assert_eq!(kind_label(&HistoryKind::TokenIssued), "토큰 발급");
        assert_eq!(kind_label(&HistoryKind::TokenRevoked), "토큰 폐기");
    }
}
