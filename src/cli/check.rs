use chrono::Local;

use super::list::status_label;
use super::{CliResult, call};
use crate::ipc::{Request, Response};
use crate::model::CheckStatus;

pub fn run(name: Option<String>) -> CliResult {
    let Response::Checked(results) = call(&Request::Check { name })? else {
        return Err("데몬 응답 형식이 올바르지 않습니다".into());
    };
    if results.is_empty() {
        println!("확인할 키가 없습니다");
        return Ok(());
    }
    let mut bad = false;
    for (name, rec) in &results {
        let mark = if rec.status == CheckStatus::Ok {
            "✓"
        } else {
            "✗"
        };
        bad |= rec.status != CheckStatus::Ok;
        println!(
            "{mark} {name}  {}  {}  ({})",
            status_label(rec.status),
            rec.message,
            rec.at.with_timezone(&Local).format("%Y-%m-%d %H:%M")
        );
    }
    if bad {
        return Err("일부 키가 정상이 아닙니다".into());
    }
    Ok(())
}
