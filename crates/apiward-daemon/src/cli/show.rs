use chrono::Local;

use super::list::last_check_label;
use super::{CliResult, call};
use crate::ipc::{Request, Response};
use crate::model::{HistoryKind, Usage};

fn kind_label(k: &HistoryKind) -> &'static str {
    match k {
        HistoryKind::Added => "added",
        HistoryKind::Rotated => "rotated",
        HistoryKind::Checked => "checked",
        HistoryKind::OldKeyRevoked => "old key revoked",
        HistoryKind::Edited => "edited",
        HistoryKind::TokenIssued => "token issued",
        HistoryKind::TokenRevoked => "token revoked",
    }
}

pub fn run(name: &str) -> CliResult {
    let Response::Key { meta, tokens } = call(&Request::Show { name: name.into() })? else {
        return Err("invalid daemon response".into());
    };
    let local = |t: chrono::DateTime<chrono::Utc>| {
        t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
    };
    println!("Name: {}", meta.name);
    println!("Ends in: {}", meta.hint);
    println!("Issued on: {}", meta.issued_at);
    println!(
        "Expires on: {}",
        meta.expires_at.map_or("-".into(), |d| d.to_string())
    );
    println!("Last check: {}", last_check_label(&meta));
    if !meta.memo.is_empty() {
        println!("Memo: {}", meta.memo);
    }
    println!("Linked projects:");
    if tokens.is_empty() {
        println!("  (none)");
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
            println!("Usage note: {text}");
        }
    }
    println!("History:");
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
        assert_eq!(kind_label(&HistoryKind::Added), "added");
        assert_eq!(kind_label(&HistoryKind::Rotated), "rotated");
        assert_eq!(kind_label(&HistoryKind::Checked), "checked");
        assert_eq!(kind_label(&HistoryKind::OldKeyRevoked), "old key revoked");
        assert_eq!(kind_label(&HistoryKind::Edited), "edited");
        assert_eq!(kind_label(&HistoryKind::TokenIssued), "token issued");
        assert_eq!(kind_label(&HistoryKind::TokenRevoked), "token revoked");
    }
}
