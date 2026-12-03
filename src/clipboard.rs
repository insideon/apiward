//! 클립보드에 방금 붙여 넣은 키가 남아 있으면 지운다 (macOS `pbpaste`/`pbcopy`).
//! 값은 프로세스 인자로 넘기지 않고 표준 입출력으로만 다룬다.

use std::process::{Command, Stdio};

use zeroize::Zeroizing;

/// 클립보드 내용이 `value`와 같을 때만 비운다. 실패는 조용히 넘어간다(보조 기능).
pub fn clear_if_equals(value: &str) {
    if value.is_empty() {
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
    if current.as_slice() != value.as_bytes() {
        return;
    }
    if let Ok(mut child) = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        // 표준 입력을 바로 닫으면 빈 문자열이 복사된다.
        drop(child.stdin.take());
        let _ = child.wait();
    }
}
