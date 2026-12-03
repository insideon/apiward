use std::path::PathBuf;

use chrono::Local;
use comfy_table::Table;

use super::{CliResult, call};
use crate::calllog::CallRecord;
use crate::ipc::{Request, Response};

pub fn rows(calls: &[CallRecord]) -> Vec<Vec<String>> {
    calls
        .iter()
        .map(|c| {
            vec![
                c.at.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string(),
                c.project.display().to_string(),
                c.key.clone(),
                c.method.clone(),
                c.path.clone(),
                c.status.to_string(),
                c.elapsed_ms.to_string(),
            ]
        })
        .collect()
}

pub fn run(key: Option<String>, project: Option<PathBuf>, n: usize) -> CliResult {
    // 상대 경로는 현재 폴더 기준 절대 경로로 바꿔 보낸다 (없는 경로면 그대로).
    let project = project.map(|p| p.canonicalize().unwrap_or(p));
    let Response::Calls(calls) = call(&Request::Log {
        key,
        project,
        limit: n,
    })?
    else {
        return Err("데몬 응답 형식이 올바르지 않습니다".into());
    };
    if calls.is_empty() {
        println!("호출 기록이 없습니다");
        return Ok(());
    }
    let mut t = Table::new();
    t.set_header(["시각", "프로젝트", "키", "메서드", "경로", "상태", "ms"]);
    for r in rows(&calls) {
        t.add_row(r);
    }
    println!("{t}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn row_columns_match_header() {
        let c = CallRecord {
            at: Utc.with_ymd_and_hms(2026, 12, 3, 0, 0, 0).unwrap(),
            token: "aw_ph_abcd".into(),
            key: "openai/prod".into(),
            project: PathBuf::from("/p"),
            method: "POST".into(),
            path: "/v1/x".into(),
            status: 200,
            elapsed_ms: 42,
        };
        let r = rows(&[c]);
        assert_eq!(r[0].len(), 7);
        assert_eq!(
            r[0][1..],
            ["/p", "openai/prod", "POST", "/v1/x", "200", "42"]
        );
        assert!(!r[0].iter().any(|v| v.contains("aw_ph")));
    }
}
