//! Redacts real keys from a response body stream.
//! To catch keys that span chunk boundaries, only the tail that cannot be decided yet is held back.

use bytes::Bytes;
use zeroize::{Zeroize, Zeroizing};

pub const REPLACEMENT: &[u8] = b"[apiward:redacted]";

/// If a key is at least this long, even its leading part alone is redacted.
const PREFIX_RULE_MIN_LEN: usize = 20;
const PREFIX_LEN: usize = 16;

pub struct Redactor {
    /// Redaction targets, longest first.
    patterns: Vec<Zeroizing<Vec<u8>>>,
    /// Bytes not yet emitted. Always a prefix of some target.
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

    /// Whether `data` contains any redaction target (for checking header values).
    pub fn contains_secret(&self, data: &[u8]) -> bool {
        self.patterns
            .iter()
            .any(|p| data.windows(p.len()).any(|w| w == p.as_slice()))
    }

    /// Feeds new bytes and returns the part that can be finalized and emitted now.
    pub fn push(&mut self, data: &[u8]) -> Bytes {
        self.pending.extend_from_slice(data);
        self.drain(false)
    }

    /// Processes and returns the remaining bytes when the stream ends.
    pub fn finish(&mut self) -> Bytes {
        self.drain(true)
    }

    /// Finalizes `pending` from the front. If not at the end, keeps a tail that could be the start of a target.
    fn drain(&mut self, at_end: bool) -> Bytes {
        let buf = &self.pending;
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'scan: while i < buf.len() {
            let rest = &buf[i..];
            // Longest target first: if the whole key can match, it takes priority over the first-16-characters rule.
            for p in &self.patterns {
                if rest.len() >= p.len() {
                    if rest.starts_with(p) {
                        out.extend_from_slice(REPLACEMENT);
                        i += p.len();
                        continue 'scan;
                    }
                } else if !at_end && p.starts_with(rest) {
                    // Need more bytes to decide.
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
        // first 16 characters: "sk-proj-ABCDEFGH"
        let s = run_str(key, &["key=sk-proj-ABCDEFGH-trunc"]);
        assert_eq!(s, "key=[apiward:redacted]-trunc");
        // even across a boundary
        let s = run_str(key, &["key=sk-pr", "oj-ABCDEFGHxyz"]);
        assert_eq!(s, "key=[apiward:redacted]xyz");
        // 15 characters are not redacted
        let s = run_str(key, &["sk-proj-ABCDEFG!"]);
        assert_eq!(s, "sk-proj-ABCDEFG!");
    }

    #[test]
    fn short_key_has_no_prefix_rule() {
        let key = "sk-0123456789abcdef"; // 19 characters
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
        // A trailing key prefix is emitted as-is at the end of the stream.
        assert_eq!(run(key, &[&data]), data);
        // Feeding the chunks one byte at a time gives the same result.
        let parts: Vec<&[u8]> = data.chunks(1).collect();
        assert_eq!(run(key, &parts), data);
        // Non-UTF-8 bytes pass through unchanged
        assert_eq!(run(key, &[b"\xff\xfe s \xc3"]), b"\xff\xfe s \xc3");
    }

    #[test]
    fn unrelated_data_is_emitted_immediately() {
        let mut r = Redactor::new("sk-proj-ABCDEFGHIJKLMNOPQRSTUV");
        assert_eq!(&r.push(b"data: one\n\n")[..], b"data: one\n\n");
        // Holds back only a tail that could be a key prefix.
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
        // Overlapping case: also finds the real key after a failed attempt.
        let s = run_str("aab", &["aaab"]);
        assert_eq!(s, "a[apiward:redacted]");
        let s = run_str("aab", &["a", "a", "a", "b"]);
        assert_eq!(s, "a[apiward:redacted]");
        // The whole key follows the first 16 characters
        let body = format!("sk-proj-ABCDEFGH{key}");
        let s = run_str(key, &[&body]);
        assert_eq!(s, "[apiward:redacted][apiward:redacted]");
        // The second start lies inside the first attempt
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
