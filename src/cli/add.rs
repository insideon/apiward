use chrono::{Local, NaiveDate};
use zeroize::Zeroizing;

use super::{CliResult, call, prompt_line};
use crate::ipc::Request;
use crate::model::{KeyName, hint_of};
use crate::{clipboard, services};

/// Accepts only `YYYY-MM-DD`.
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

/// Empty input gives `default`. Asks again up to 3 times if the format is wrong.
fn ask_date(question: &str, default: Option<NaiveDate>) -> CliResult<Option<NaiveDate>> {
    for _ in 0..3 {
        let line = prompt_line(question)?;
        if line.is_empty() {
            return Ok(default);
        }
        match parse_date(&line) {
            Some(d) => return Ok(Some(d)),
            None => eprintln!("Invalid date format. Use YYYY-MM-DD"),
        }
    }
    Err("aborting: no valid date entered".into())
}

/// The key with leading/trailing whitespace and newlines removed. An error if empty.
pub fn clean_secret(raw: Zeroizing<String>) -> CliResult<Zeroizing<String>> {
    let trimmed = Zeroizing::new(raw.trim().to_string());
    if trimmed.is_empty() {
        return Err("key is empty".into());
    }
    Ok(trimmed)
}

pub fn run(name: &str, skip_check: bool) -> CliResult {
    let key =
        KeyName::parse(name).map_err(|_| format!("invalid key name: {name} (e.g. openai/prod)"))?;
    if services::builtin(&key.service).is_none() {
        return Err(format!(
            "unknown service: {} (supported: openai, anthropic, github, stripe, slack)",
            key.service
        ));
    }

    let raw = rpassword::prompt_password("Paste the new key: ")
        .map_err(|e| format!("could not read key: {e}"))?;
    let raw = Zeroizing::new(raw);
    // Cleared right after input, so the key does not stay on the clipboard even if a later prompt is aborted.
    clipboard::clear_if_equals(&raw);
    let secret = clean_secret(raw)?;

    let today = Local::now().date_naive();
    let issued_at = ask_date(&format!("Issued on [{today}]: "), Some(today))?.unwrap_or(today);
    let expires_at = ask_date("Expires on (YYYY-MM-DD, leave empty for none): ", None)?;
    let memo = prompt_line("Memo (optional): ")?;

    let hint = hint_of(&secret);
    let result = call(&Request::Add {
        name: key.to_string(),
        secret,
        issued_at,
        expires_at,
        memo,
        skip_check,
    });
    result?;
    println!("✓ {key} added (ends in {hint})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dates_strictly() {
        assert_eq!(
            parse_date("2026-12-03"),
            NaiveDate::from_ymd_opt(2026, 12, 3)
        );
        assert_eq!(
            parse_date(" 2026-01-31 "),
            NaiveDate::from_ymd_opt(2026, 1, 31)
        );
        for bad in ["", "2026/12/03", "2026-13-01", "2026-02-30", "tomorrow"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn secret_is_trimmed_and_empty_rejected() {
        let s = clean_secret(Zeroizing::new("  sk-abc\n".into())).unwrap();
        assert_eq!(s.as_str(), "sk-abc");
        assert_eq!(
            clean_secret(Zeroizing::new(" \n".into())).unwrap_err(),
            "key is empty"
        );
    }
}
