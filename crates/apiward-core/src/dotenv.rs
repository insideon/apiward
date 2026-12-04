//! A minimal editor that changes only the given lines of a `.env` file. Comments, other lines and ordering are left untouched.

use std::io;
use std::path::Path;

/// If the line looks like `[export ]NAME=...` and NAME is in `names`, returns (has export prefix, line ending).
fn split_line<'a>(line: &'a str, names: &[&str]) -> Option<(bool, &'a str)> {
    let body = line.trim_end_matches(['\r', '\n']);
    let eol = &line[body.len()..];
    let trimmed = body.trim_start();
    let (exported, rest) = match trimmed.strip_prefix("export ") {
        Some(r) => (true, r),
        None => (false, trimmed),
    };
    let (key, _) = rest.split_once('=')?;
    names.contains(&key.trim()).then_some((exported, eol))
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Does not write if the content is unchanged. Symlinks are written through to their target, and existing file permissions are kept.
fn write_env(path: &Path, current: Option<&str>, new: &str) -> io::Result<()> {
    if current == Some(new) {
        return Ok(());
    }
    let target = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(e) => return Err(e),
    };
    let mode = std::fs::metadata(&target).ok().map(|m| m.permissions());
    crate::paths::write_atomic(&target, new.as_bytes())?;
    if let Some(perm) = mode {
        std::fs::set_permissions(&target, perm)?;
    }
    Ok(())
}

/// Lines with the same name get only their value replaced; missing ones are appended. A missing file is created with mode 0600.
pub fn upsert(path: &Path, pairs: &[(&str, &str)]) -> io::Result<()> {
    let names: Vec<&str> = pairs.iter().map(|(k, _)| *k).collect();
    let mut seen = vec![false; pairs.len()];
    let mut out = String::new();
    let current = read(path)?;
    for line in current.as_deref().unwrap_or_default().split_inclusive('\n') {
        match split_line(line, &names) {
            Some((exported, eol)) => {
                let body = line.trim_start();
                let body = body.strip_prefix("export ").unwrap_or(body);
                let key = body.split_once('=').map_or("", |(k, _)| k.trim());
                let i = names.iter().position(|n| *n == key).unwrap_or(0);
                seen[i] = true;
                if exported {
                    out.push_str("export ");
                }
                out.push_str(&format!("{}={}{}", pairs[i].0, pairs[i].1, eol));
            }
            None => out.push_str(line),
        }
    }
    for (i, (k, v)) in pairs.iter().enumerate() {
        if !seen[i] {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("{k}={v}\n"));
        }
    }
    write_env(path, current.as_deref(), &out)
}

/// Removes only the lines with the given names. Does nothing if the file does not exist.
pub fn remove(path: &Path, names: &[&str]) -> io::Result<()> {
    let Some(content) = read(path)? else {
        return Ok(());
    };
    let out: String = content
        .split_inclusive('\n')
        .filter(|l| split_line(l, names).is_none())
        .collect();
    write_env(path, Some(&content), &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const PAIRS: [(&str, &str); 2] = [
        ("OPENAI_API_KEY", "aw_ph_x"),
        ("OPENAI_BASE_URL", "http://127.0.0.1:7777/openai/v1"),
    ];

    #[test]
    fn upsert_replaces_and_appends_preserving_rest() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "# c\nA=1\nOPENAI_API_KEY=sk-old\n").unwrap();
        upsert(&p, &PAIRS).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "# c\nA=1\nOPENAI_API_KEY=aw_ph_x\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\n"
        );
    }

    #[test]
    fn upsert_creates_missing_file_with_0600() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        upsert(&p, &PAIRS).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "OPENAI_API_KEY=aw_ph_x\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\n"
        );
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn upsert_adds_newline_when_file_lacks_one() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "A=1").unwrap();
        upsert(&p, &[("B", "2")]).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "A=1\nB=2\n");
    }

    #[test]
    fn upsert_does_not_touch_similar_names_or_comments() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(
            &p,
            "# OPENAI_API_KEY=old\nOPENAI_API_KEY_2=z\nOPENAI_API_KEY=old\n",
        )
        .unwrap();
        upsert(&p, &[("OPENAI_API_KEY", "n")]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "# OPENAI_API_KEY=old\nOPENAI_API_KEY_2=z\nOPENAI_API_KEY=n\n"
        );
    }

    #[test]
    fn upsert_handles_export_prefix_and_crlf() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "export K=old\r\nA=1\r\n").unwrap();
        upsert(&p, &[("K", "new")]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "export K=new\r\nA=1\r\n"
        );
    }

    #[test]
    fn remove_deletes_only_named() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "# c\nA=1\nOPENAI_API_KEY=aw\nOPENAI_BASE_URL=u\nB=2\n").unwrap();
        remove(&p, &["OPENAI_API_KEY", "OPENAI_BASE_URL"]).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# c\nA=1\nB=2\n");
    }

    #[test]
    fn upsert_preserves_existing_mode() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "A=1\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        upsert(&p, &[("B", "2")]).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "A=1\nB=2\n");
    }

    #[test]
    fn symlinked_env_stays_a_symlink_and_target_is_updated() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("real.env");
        std::fs::write(&target, "A=1\n").unwrap();
        let link = d.path().join(".env");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        upsert(&link, &[("B", "2")]).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "A=1\nB=2\n");
        remove(&link, &["B"]).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "A=1\n");
    }

    #[test]
    fn unchanged_content_is_not_rewritten() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".env");
        std::fs::write(&p, "A=1\nK=v\n").unwrap();
        let ino = std::fs::metadata(&p).unwrap().ino();
        remove(&p, &["NOPE"]).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().ino(), ino);
        upsert(&p, &[("K", "v")]).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().ino(), ino);
    }

    #[test]
    fn remove_on_missing_file_is_ok() {
        let d = tempfile::tempdir().unwrap();
        remove(&d.path().join(".env"), &["A"]).unwrap();
    }
}
