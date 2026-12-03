//! 응답 본문 스트림에서 진짜 키를 가린다.
//! 청크 경계에 걸친 키도 가릴 수 있도록, 아직 판단할 수 없는 꼬리만 붙잡아 둔다.

use bytes::Bytes;
use zeroize::{Zeroize, Zeroizing};

pub const REPLACEMENT: &[u8] = b"[apiward:redacted]";

/// 키가 이 길이 이상이면 앞부분만 나와도 가린다.
const PREFIX_RULE_MIN_LEN: usize = 20;
const PREFIX_LEN: usize = 16;

pub struct Redactor {
    /// 가릴 대상, 긴 것부터.
    patterns: Vec<Zeroizing<Vec<u8>>>,
    /// 아직 내보내지 않은 바이트. 항상 어떤 대상의 앞부분이다.
    pending: Vec<u8>,
}

impl Redactor {
    pub fn new(secret: &str) -> Redactor {
        let mut patterns = Vec::new();
        if !secret.is_empty() {
            patterns.push(Zeroizing::new(secret.as_bytes().to_vec()));
        }
        if secret.chars().count() >= PREFIX_RULE_MIN_LEN {
            let end = secret
                .char_indices()
                .nth(PREFIX_LEN)
                .map_or(secret.len(), |(i, _)| i);
            patterns.push(Zeroizing::new(secret.as_bytes()[..end].to_vec()));
        }
        Redactor {
            patterns,
            pending: Vec::new(),
        }
    }

    /// `data` 안에 가릴 대상이 하나라도 있는지 (헤더 값 검사용).
    pub fn contains_secret(&self, data: &[u8]) -> bool {
        self.patterns
            .iter()
            .any(|p| data.windows(p.len()).any(|w| w == p.as_slice()))
    }

    /// 새 바이트를 넣고, 지금 확정해서 내보낼 수 있는 부분을 돌려준다.
    pub fn push(&mut self, data: &[u8]) -> Bytes {
        self.pending.extend_from_slice(data);
        self.drain(false)
    }

    /// 스트림이 끝났을 때 남은 바이트를 처리해 돌려준다.
    pub fn finish(&mut self) -> Bytes {
        self.drain(true)
    }

    /// `pending`을 앞에서부터 확정한다. 끝이 아니면, 어떤 대상의 앞부분일 수 있는 꼬리는 남긴다.
    fn drain(&mut self, at_end: bool) -> Bytes {
        let buf = &self.pending;
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'scan: while i < buf.len() {
            let rest = &buf[i..];
            // 긴 대상부터 본다: 키 전체가 맞을 수 있으면 앞 16자 규칙보다 우선한다.
            for p in &self.patterns {
                if rest.len() >= p.len() {
                    if rest.starts_with(p) {
                        out.extend_from_slice(REPLACEMENT);
                        i += p.len();
                        continue 'scan;
                    }
                } else if !at_end && p.starts_with(rest) {
                    // 더 받아 봐야 알 수 있다.
                    break 'scan;
                }
            }
            out.push(buf[i]);
            i += 1;
        }
        self.pending.drain(..i);
        Bytes::from(out)
    }
}

impl Drop for Redactor {
    fn drop(&mut self) {
        self.pending.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(key: &str, parts: &[&[u8]]) -> Vec<u8> {
        let mut r = Redactor::new(key);
        let mut out = Vec::new();
        for p in parts {
            out.extend_from_slice(&r.push(p));
        }
        out.extend_from_slice(&r.finish());
        out
    }

    fn run_str(key: &str, parts: &[&str]) -> String {
        let parts: Vec<&[u8]> = parts.iter().map(|p| p.as_bytes()).collect();
        String::from_utf8(run(key, &parts)).unwrap()
    }

    #[test]
    fn redacts_key_split_across_chunks() {
        let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUV";
        let mut r = Redactor::new(key);
        let mut out = Vec::new();
        for part in ["xx sk-proj-ABC", "DEFGHIJKLMNOPQRS", "TUV yy"] {
            out.extend_from_slice(&r.push(part.as_bytes()));
        }
        out.extend_from_slice(&r.finish());
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains("ABCDEFGH"));
        assert!(s.starts_with("xx ") && s.ends_with(" yy"));
        assert_eq!(s, "xx [apiward:redacted] yy");
    }

    #[test]
    fn redacts_prefix_alone() {
        let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUV";
        // 앞 16자: "sk-proj-ABCDEFGH"
        let s = run_str(key, &["key=sk-proj-ABCDEFGH-trunc"]);
        assert_eq!(s, "key=[apiward:redacted]-trunc");
        // 경계에 걸쳐도
        let s = run_str(key, &["key=sk-pr", "oj-ABCDEFGHxyz"]);
        assert_eq!(s, "key=[apiward:redacted]xyz");
        // 15자는 가리지 않는다
        let s = run_str(key, &["sk-proj-ABCDEFG!"]);
        assert_eq!(s, "sk-proj-ABCDEFG!");
    }

    #[test]
    fn short_key_has_no_prefix_rule() {
        let key = "sk-0123456789abcdef"; // 19자
        let s = run_str(key, &["a sk-0123456789abcde b"]);
        assert_eq!(s, "a sk-0123456789abcde b");
        let s = run_str(key, &["a sk-0123456789abcdef b"]);
        assert_eq!(s, "a [apiward:redacted] b");
    }

    #[test]
    fn very_short_key_is_still_redacted() {
        let s = run_str("abc", &["xabcyab", "cz"]);
        assert_eq!(s, "x[apiward:redacted]y[apiward:redacted]z");
    }

    #[test]
    fn passes_unrelated_bytes_through() {
        let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUV";
        let data: Vec<u8> = (0u8..=255).chain(b"sk-proj-ABC".iter().copied()).collect();
        // 키 앞부분으로 끝나도 끝에서는 그대로 나온다.
        assert_eq!(run(key, &[&data]), data);
        // 청크를 한 바이트씩 넣어도 같다.
        let parts: Vec<&[u8]> = data.chunks(1).collect();
        assert_eq!(run(key, &parts), data);
        // 비 UTF-8 바이트도 그대로
        assert_eq!(run(key, &[b"\xff\xfe s \xc3"]), b"\xff\xfe s \xc3");
    }

    #[test]
    fn unrelated_data_is_emitted_immediately() {
        let mut r = Redactor::new("sk-proj-ABCDEFGHIJKLMNOPQRSTUV");
        assert_eq!(&r.push(b"data: one\n\n")[..], b"data: one\n\n");
        // 키 앞부분일 수 있는 꼬리만 붙잡는다.
        assert_eq!(&r.push(b"hello sk")[..], b"hello ");
        assert_eq!(&r.push(b"y")[..], b"sky");
        assert!(r.finish().is_empty());
    }

    #[test]
    fn multiple_and_overlapping_occurrences() {
        let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUV";
        let body = format!("{key}{key} and {key}");
        let s = run_str(key, &[&body]);
        assert_eq!(
            s,
            "[apiward:redacted][apiward:redacted] and [apiward:redacted]"
        );
        // 겹치는 경우: 실패한 시도 뒤의 진짜 키도 찾는다.
        let s = run_str("aab", &["aaab"]);
        assert_eq!(s, "a[apiward:redacted]");
        let s = run_str("aab", &["a", "a", "a", "b"]);
        assert_eq!(s, "a[apiward:redacted]");
        // 앞 16자 뒤에 키 전체가 이어지는 경우
        let body = format!("sk-proj-ABCDEFGH{key}");
        let s = run_str(key, &[&body]);
        assert_eq!(s, "[apiward:redacted][apiward:redacted]");
        // 두 번째 시작이 첫 시도 안에 있는 경우
        let body = "sk-proj-sk-proj-ABCDEFGHIJKLMNOPQRSTUV!";
        let s = run_str(key, &[body]);
        assert_eq!(s, "sk-proj-[apiward:redacted]!");
    }

    #[test]
    fn contains_secret_checks_key_and_prefix() {
        let r = Redactor::new("sk-proj-ABCDEFGHIJKLMNOPQRSTUV");
        assert!(r.contains_secret(b"Bearer sk-proj-ABCDEFGHIJKLMNOPQRSTUV"));
        assert!(r.contains_secret(b"x sk-proj-ABCDEFGH y"));
        assert!(!r.contains_secret(b"sk-proj-ABCDEFG"));
        assert!(!Redactor::new("").contains_secret(b"anything"));
    }

    #[test]
    fn empty_secret_is_noop() {
        assert_eq!(run_str("", &["abc", "def"]), "abcdef");
    }
}
