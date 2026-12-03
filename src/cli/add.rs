use chrono::{Local, NaiveDate};
use zeroize::Zeroizing;

use super::{CliResult, call, prompt_line};
use crate::ipc::Request;
use crate::model::{KeyName, hint_of};
use crate::{clipboard, services};

/// `YYYY-MM-DD`만 받는다.
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

/// 빈 입력은 `default`. 형식이 틀리면 최대 3번까지 다시 묻는다.
fn ask_date(question: &str, default: Option<NaiveDate>) -> CliResult<Option<NaiveDate>> {
    for _ in 0..3 {
        let line = prompt_line(question)?;
        if line.is_empty() {
            return Ok(default);
        }
        match parse_date(&line) {
            Some(d) => return Ok(Some(d)),
            None => eprintln!("날짜 형식이 올바르지 않습니다. YYYY-MM-DD로 입력하세요"),
        }
    }
    Err("날짜를 올바르게 입력하지 못해 중단합니다".into())
}

/// 앞뒤 공백과 줄바꿈을 지운 키. 비어 있으면 오류.
pub fn clean_secret(raw: Zeroizing<String>) -> CliResult<Zeroizing<String>> {
    let trimmed = Zeroizing::new(raw.trim().to_string());
    if trimmed.is_empty() {
        return Err("키가 비어 있습니다".into());
    }
    Ok(trimmed)
}

pub fn run(name: &str, skip_check: bool) -> CliResult {
    let key = KeyName::parse(name)
        .map_err(|_| format!("키 이름 형식이 올바르지 않습니다: {name} (예: openai/prod)"))?;
    if services::builtin(&key.service).is_none() {
        return Err(format!(
            "알 수 없는 서비스: {} (지원: openai, anthropic, github, stripe, slack)",
            key.service
        ));
    }

    let raw = rpassword::prompt_password("새 키를 붙여 넣으세요: ")
        .map_err(|e| format!("키를 읽지 못했습니다: {e}"))?;
    let raw = Zeroizing::new(raw);
    // 입력 직후 바로 지운다. 이후 질문에서 중단돼도 클립보드에 키가 남지 않는다.
    clipboard::clear_if_equals(&raw);
    let secret = clean_secret(raw)?;

    let today = Local::now().date_naive();
    let issued_at = ask_date(&format!("발급일 [{today}]: "), Some(today))?.unwrap_or(today);
    let expires_at = ask_date("만료일 (YYYY-MM-DD, 비우면 없음): ", None)?;
    let memo = prompt_line("메모 (선택): ")?;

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
    println!("✓ {key} 등록 완료 (끝자리 {hint})");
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
        for bad in ["", "2026/12/03", "2026-13-01", "2026-02-30", "내일"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn secret_is_trimmed_and_empty_rejected() {
        let s = clean_secret(Zeroizing::new("  sk-abc\n".into())).unwrap();
        assert_eq!(s.as_str(), "sk-abc");
        assert_eq!(
            clean_secret(Zeroizing::new(" \n".into())).unwrap_err(),
            "키가 비어 있습니다"
        );
    }
}
