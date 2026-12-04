use chrono::{Local, NaiveDate};
use comfy_table::Table;

use super::{CliResult, call};
use crate::ipc::{Request, Response};
use crate::model::{CheckStatus, KeyMeta, Usage};

pub fn status_label(s: CheckStatus) -> &'static str {
    match s {
        CheckStatus::Ok => "ok",
        CheckStatus::Invalid => "invalid",
        CheckStatus::Error => "error",
    }
}

/// Last check: `ok 2026-12-03` (local date), or `-` if none.
pub fn last_check_label(m: &KeyMeta) -> String {
    match &m.last_check {
        Some(c) => format!(
            "{} {}",
            status_label(c.status),
            c.at.with_timezone(&Local).format("%Y-%m-%d")
        ),
        None => "-".into(),
    }
}

pub fn rows(keys: &[KeyMeta], today: NaiveDate) -> Vec<Vec<String>> {
    keys.iter()
        .map(|m| {
            let projects = m
                .usages
                .iter()
                .filter(|u| matches!(u, Usage::Project { .. }))
                .count();
            vec![
                m.name.to_string(),
                m.hint.clone(),
                (today - m.issued_at).num_days().to_string(),
                m.expires_at
                    .map_or("-".into(), |e| (e - today).num_days().to_string()),
                last_check_label(m),
                projects.to_string(),
            ]
        })
        .collect()
}

pub fn run() -> CliResult {
    let Response::Keys(keys) = call(&Request::List)? else {
        return Err("invalid daemon response".into());
    };
    if keys.is_empty() {
        println!("No keys registered. Start with `aw add openai/prod`");
        return Ok(());
    }
    let mut t = Table::new();
    t.set_header([
        "Name",
        "Ends in",
        "Age (days)",
        "Expires in (days)",
        "Last check",
        "Linked projects",
    ]);
    for r in rows(&keys, Local::now().date_naive()) {
        t.add_row(r);
    }
    println!("{t}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::KeyName;
    use std::path::PathBuf;

    fn meta(expires: Option<NaiveDate>) -> KeyMeta {
        KeyMeta {
            name: KeyName::parse("openai/prod").unwrap(),
            issued_at: NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(),
            expires_at: expires,
            memo: String::new(),
            hint: "1234".into(),
            usages: vec![
                Usage::Project {
                    path: PathBuf::from("/p"),
                },
                Usage::Note { text: "n".into() },
            ],
            history: vec![],
            last_check: None,
            old_key_pending: false,
        }
    }

    #[test]
    fn row_has_days_and_project_count() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).unwrap();
        let r = rows(&[meta(NaiveDate::from_ymd_opt(2026, 12, 13))], today);
        assert_eq!(r[0], ["openai/prod", "1234", "10", "10", "-", "1"]);
        let r = rows(&[meta(None)], today);
        assert_eq!(r[0][3], "-");
    }
}
