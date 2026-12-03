//! Clears the clipboard if it still holds the key that was just pasted (macOS `pbpaste`/`pbcopy`).
//! The value is never passed as a process argument, only through stdin/stdout.

use std::process::{Command, Stdio};

use zeroize::Zeroizing;

/// True if the clipboard equals `value`, or differs only in leading/trailing whitespace or newlines.
fn clipboard_matches(clip: &[u8], value: &str) -> bool {
    !value.trim().is_empty()
        && (clip == value.as_bytes() || clip.trim_ascii() == value.trim().as_bytes())
}

/// Clears the clipboard only when it matches `value`. Failures are ignored silently (best-effort helper).
pub fn clear_if_equals(value: &str) {
    if value.trim().is_empty() {
        return;
    }
    let Ok(out) = Command::new("pbpaste")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    let current = Zeroizing::new(out.stdout);
    if !clipboard_matches(&current, value) {
        return;
    }
    if let Ok(mut child) = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // Closing stdin right away would copy an empty string.
        drop(child.stdin.take());
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_and_trimmed_forms() {
        assert!(clipboard_matches(b"sk-abc", "sk-abc"));
        assert!(clipboard_matches(b"sk-abc\n", "sk-abc"));
        assert!(clipboard_matches(b"sk-abc", "sk-abc\n"));
        assert!(clipboard_matches(b" sk-abc \r\n", "sk-abc"));
        assert!(!clipboard_matches(b"other", "sk-abc"));
        assert!(!clipboard_matches(b"", ""));
        assert!(!clipboard_matches(b"\n", "\n"));
    }
}
