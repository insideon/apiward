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
    // A relative path is sent as an absolute path based on the current directory (unchanged if it does not exist).
    let project = project.map(|p| p.canonicalize().unwrap_or(p));
    let Response::Calls(calls) = call(&Request::Log {
        key,
        project,
        limit: n,
    })?
    else {
        return Err("invalid daemon response".into());
    };
    if calls.is_empty() {
        println!("No call history");
        return Ok(());
    }
    let mut t = Table::new();
    t.set_header(["Time", "Project", "Key", "Method", "Path", "Status", "ms"]);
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
            owner: 501,
            token: "aw_ph_abcd".into(),
            key: "openai/prod".into(),
            project: PathBuf::from("/p"),
            method: "POST".into(),
            path: "/v1/x".into(),
            status: 200,
            elapsed_ms: 42,
            refused: false,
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
