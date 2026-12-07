//! The command bodies, testable against any `Daemon`. Errors are
//! the user-facing text of `ClientError`.

use std::path::{Path, PathBuf};

use apiward_core::calllog::CallRecord;
use apiward_core::ipc::{ExpiryEdit, Request, Response, TokenBindingView};
use apiward_core::link::{base_url, env_path, host_for, preview_lines};
use apiward_core::model::{CheckRecord, KeyMeta, KeyName, Usage};
use apiward_core::services::{self, ServiceDef};
use apiward_core::stats::KeyStats;
use apiward_core::{clipboard, dotenv};
use chrono::NaiveDate;
use serde::Serialize;
use zeroize::Zeroizing;

use crate::daemon::Daemon;
use crate::views::{self, KeyView};

#[derive(Debug, Clone, Serialize)]
pub struct KeyDetail {
    pub meta: KeyMeta,
    pub tokens: Vec<TokenBindingView>,
    pub view: KeyView,
}

/// Shown when the daemon answers with a response of the wrong kind.
pub const INVALID_RESPONSE: &str = "invalid daemon response";

/// Sends `req` and maps transport errors and `Response::Error` to their message.
pub(crate) fn request(d: &dyn Daemon, req: &Request) -> Result<Response, String> {
    match d.call(req) {
        Ok(Response::Error { message }) => Err(message),
        Ok(resp) => Ok(resp),
        Err(e) => Err(e.to_string()),
    }
}

pub fn list_keys(d: &dyn Daemon, today: NaiveDate) -> Result<Vec<KeyView>, String> {
    match request(d, &Request::List)? {
        Response::Keys(keys) => Ok(keys.iter().map(|m| views::key_view(m, today)).collect()),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

pub fn show_key(d: &dyn Daemon, name: &str, today: NaiveDate) -> Result<KeyDetail, String> {
    let req = Request::Show {
        name: name.to_string(),
    };
    match request(d, &req)? {
        Response::Key { meta, tokens } => {
            let view = views::key_view(&meta, today);
            Ok(KeyDetail { meta, tokens, view })
        }
        _ => Err(INVALID_RESPONSE.into()),
    }
}

pub fn call_log(
    d: &dyn Daemon,
    key: Option<String>,
    project: Option<PathBuf>,
    limit: usize,
) -> Result<Vec<CallRecord>, String> {
    match request(
        d,
        &Request::Log {
            key,
            project,
            limit,
        },
    )? {
        Response::Calls(calls) => Ok(calls),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

pub fn stats(d: &dyn Daemon, days: u32) -> Result<Vec<KeyStats>, String> {
    match request(d, &Request::Stats { days })? {
        Response::Stats(stats) => Ok(stats),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

/// The new key's fields. `secret` is wiped when the input is dropped.
pub struct AddInput {
    pub service: String,
    pub label: String,
    pub secret: Zeroizing<String>,
    pub issued_at: NaiveDate,
    pub expires_at: Option<NaiveDate>,
    pub memo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RotateDone {
    /// Projects linked to the key before the rotation (they keep their tokens).
    pub projects: usize,
}

/// The placeholder token stays in Rust: it goes to the project's `.env`, never to the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkDone {
    pub created: bool,
}

pub const INVALID_NAME: &str = "invalid name: use letters, digits, - and _";
pub const UNKNOWN_SERVICE: &str = "unknown service";

/// Project folders come from the window, so they are checked before any
/// request or file access: absolute, existing, a directory. The canonical path
/// is what the daemon and `env_path` see.
fn project_dir(p: &Path) -> Result<PathBuf, String> {
    if !p.is_absolute() {
        return Err(NOT_ABSOLUTE.into());
    }
    let dir = p.canonicalize().map_err(|e| open_error(p, &e))?;
    require_dir(dir)
}

const NOT_ABSOLUTE: &str = "project folder must be an absolute path";

fn open_error(p: &Path, e: &std::io::Error) -> String {
    format!("cannot open project folder {}: {e}", p.display())
}

fn require_dir(dir: PathBuf) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    Ok(dir)
}

/// The key with surrounding whitespace removed, in a new wiped buffer.
fn clean_secret(raw: &Zeroizing<String>) -> Result<Zeroizing<String>, String> {
    let trimmed = Zeroizing::new(raw.trim().to_string());
    if trimmed.is_empty() {
        return Err("key is empty".into());
    }
    Ok(trimmed)
}

fn expect_ok(resp: Response) -> Result<(), String> {
    match resp {
        Response::Ok => Ok(()),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

fn service_of(name: &str) -> Result<ServiceDef, String> {
    let key = KeyName::parse(name).map_err(|_| INVALID_NAME.to_string())?;
    services::builtin(&key.service).ok_or_else(|| UNKNOWN_SERVICE.to_string())
}

/// Registers a key. The clipboard is cleared afterwards if it still holds the
/// key, whether or not the request succeeded.
pub fn add_key(d: &dyn Daemon, input: AddInput) -> Result<(), String> {
    let AddInput {
        service,
        label,
        secret: raw,
        issued_at,
        expires_at,
        memo,
    } = input;
    let result = send_add(d, &service, &label, &raw, issued_at, expires_at, memo);
    clipboard::clear_if_equals(&raw);
    result
}

fn send_add(
    d: &dyn Daemon,
    service: &str,
    label: &str,
    raw: &Zeroizing<String>,
    issued_at: NaiveDate,
    expires_at: Option<NaiveDate>,
    memo: String,
) -> Result<(), String> {
    let name =
        KeyName::parse(&format!("{service}/{label}")).map_err(|_| INVALID_NAME.to_string())?;
    let req = Request::Add {
        name: name.to_string(),
        secret: clean_secret(raw)?,
        issued_at,
        expires_at,
        memo,
        skip_check: false,
    };
    // `req` (and the secret in it) is dropped and wiped when this returns.
    expect_ok(request(d, &req)?)
}

/// Replaces a key's value. Counts the linked projects first, so the UI can say
/// how many keep working. Clears the clipboard like `add_key`.
pub fn rotate_key(
    d: &dyn Daemon,
    name: &str,
    secret: Zeroizing<String>,
    expires_at: Option<NaiveDate>,
) -> Result<RotateDone, String> {
    let result = send_rotate(d, name, &secret, expires_at);
    clipboard::clear_if_equals(&secret);
    result
}

fn send_rotate(
    d: &dyn Daemon,
    name: &str,
    raw: &Zeroizing<String>,
    expires_at: Option<NaiveDate>,
) -> Result<RotateDone, String> {
    let secret = clean_secret(raw)?;
    let show = Request::Show {
        name: name.to_string(),
    };
    let projects = match request(d, &show)? {
        Response::Key { meta, .. } => meta
            .usages
            .iter()
            .filter(|u| matches!(u, Usage::Project { .. }))
            .count(),
        _ => return Err(INVALID_RESPONSE.into()),
    };
    let req = Request::Rotate {
        name: name.to_string(),
        secret,
        expires_at,
        skip_check: false,
    };
    expect_ok(request(d, &req)?)?;
    Ok(RotateDone { projects })
}

pub fn mark_old_key_revoked(d: &dyn Daemon, name: &str) -> Result<(), String> {
    expect_ok(request(
        d,
        &Request::MarkOldKeyRevoked {
            name: name.to_string(),
        },
    )?)
}

pub fn edit_key(
    d: &dyn Daemon,
    name: &str,
    issued_at: Option<NaiveDate>,
    expires_at: ExpiryEdit,
    memo: Option<String>,
) -> Result<(), String> {
    expect_ok(request(
        d,
        &Request::Edit {
            name: name.to_string(),
            issued_at,
            expires_at,
            memo,
        },
    )?)
}

/// Removes the key. Returns the projects whose `.env` may still hold its placeholder.
pub fn remove_key(d: &dyn Daemon, name: &str) -> Result<Vec<PathBuf>, String> {
    match request(
        d,
        &Request::Remove {
            name: name.to_string(),
        },
    )? {
        Response::Removed { projects } => Ok(projects),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

/// Deletes only the service's two variables from each `project/.env`.
/// A project without a `.env` counts as done.
pub fn clean_env(projects: &[PathBuf], service: &str) -> Vec<(PathBuf, Result<(), String>)> {
    let svc = services::builtin(service);
    projects
        .iter()
        .map(|project| {
            let result = svc
                .as_ref()
                .ok_or_else(|| UNKNOWN_SERVICE.to_string())
                .and_then(|svc| {
                    if !project.is_absolute() {
                        return Err(NOT_ABSOLUTE.to_string());
                    }
                    // A folder deleted since it was linked has no .env to clean,
                    // as in `unlink_project`.
                    let dir = match project.canonicalize() {
                        Ok(dir) => require_dir(dir)?,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                        Err(e) => return Err(open_error(project, &e)),
                    };
                    let env = env_path(&dir);
                    dotenv::remove(&env, &[svc.key_env, svc.base_env])
                        .map_err(|e| format!("cannot edit {}: {e}", env.display()))
                });
            (project.clone(), result)
        })
        .collect()
}

pub fn check_keys(
    d: &dyn Daemon,
    name: Option<String>,
) -> Result<Vec<(String, CheckRecord)>, String> {
    match request(d, &Request::Check { name })? {
        Response::Checked(records) => Ok(records),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

/// The two lines a link would write, with the token and port hidden.
pub fn link_preview(project: &Path, service: &str) -> Result<[String; 2], String> {
    let project = project_dir(project)?;
    let svc = services::builtin(service).ok_or_else(|| UNKNOWN_SERVICE.to_string())?;
    Ok(preview_lines(&svc, &host_for(&project, None)))
}

/// Links the key to `project` and writes its `.env`. If the write fails, a
/// binding this call created is undone; an existing one is kept. The token
/// never appears in the result or the error.
pub fn link_project(d: &dyn Daemon, name: &str, project: &Path) -> Result<LinkDone, String> {
    let project = &project_dir(project)?;
    let svc = service_of(name)?;
    let req = Request::Link {
        name: name.to_string(),
        project: project.to_path_buf(),
    };
    let Response::Linked {
        token,
        created,
        port,
    } = request(d, &req)?
    else {
        return Err(INVALID_RESPONSE.into());
    };
    let token = Zeroizing::new(token);
    let env = env_path(project);
    let base = base_url(&svc, &host_for(project, None), port);
    if let Err(e) = dotenv::upsert(&env, &[(svc.key_env, &token), (svc.base_env, &base)]) {
        if created {
            // Best effort: the write error is what the user needs to see.
            let _ = request(
                d,
                &Request::Unlink {
                    name: name.to_string(),
                    project: project.to_path_buf(),
                },
            );
        }
        return Err(format!("cannot write {}: {e}", env.display()));
    }
    Ok(LinkDone { created })
}

/// Unlinks the key from `project` and deletes its two lines from the `.env`.
/// Returns whether a binding existed. A folder that no longer exists is
/// unlinked by the absolute path as given (the daemon's stored path) and has
/// no `.env` to edit.
pub fn unlink_project(d: &dyn Daemon, name: &str, project: &Path) -> Result<bool, String> {
    if !project.is_absolute() {
        return Err(NOT_ABSOLUTE.into());
    }
    let existing = match project.canonicalize() {
        Ok(dir) => Some(require_dir(dir)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(open_error(project, &e)),
    };
    let svc = service_of(name)?;
    let req = Request::Unlink {
        name: name.to_string(),
        project: existing.clone().unwrap_or_else(|| project.to_path_buf()),
    };
    let Response::Unlinked(removed) = request(d, &req)? else {
        return Err(INVALID_RESPONSE.into());
    };
    if let Some(dir) = existing {
        let env = env_path(&dir);
        dotenv::remove(&env, &[svc.key_env, svc.base_env])
            .map_err(|e| format!("unlinked, but cannot edit {}: {e}", env.display()))?;
    }
    Ok(removed)
}

/// The key page of a built-in service. The only URL the app ever opens.
pub fn issue_url(service: &str) -> Option<&'static str> {
    services::builtin(service).map(|s| s.issue_page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::FakeDaemon;
    use crate::views::tests::{d, meta};
    use apiward_core::client::ClientError;
    use apiward_core::model::CheckStatus;
    use serde_json::json;

    #[test]
    fn list_keys_maps_views() {
        let mut a = meta("openai/prod", Some("2026-12-14"), Some(CheckStatus::Ok));
        a.usages = vec![
            Usage::Project {
                path: "/p/one".into(),
            },
            Usage::Project {
                path: "/p/two".into(),
            },
            Usage::Note {
                text: "laptop".into(),
            },
        ];
        let b = meta("anthropic/dev", None, None);
        let fake = FakeDaemon::new(vec![Ok(Response::Keys(vec![a, b]))]);

        let views = list_keys(&fake, d("2026-12-04")).unwrap();

        assert_eq!(fake.requests(), vec![json!({"op": "list"})]);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].name, "openai/prod");
        assert_eq!(views[0].projects, 2);
        assert_eq!(views[0].days_left, Some(10));
        assert_eq!(views[1].projects, 0);
        assert_eq!(views[1].days_left, None);
    }

    #[test]
    fn api_maps_unreachable_daemon() {
        let fake = FakeDaemon::new(vec![Err(ClientError::NotInstalled)]);
        assert_eq!(
            list_keys(&fake, d("2026-12-04")).unwrap_err(),
            "apiward is not installed."
        );

        let fake = FakeDaemon::new(vec![Ok(Response::Ok)]);
        assert_eq!(
            list_keys(&fake, d("2026-12-04")).unwrap_err(),
            "invalid daemon response"
        );

        let fake = FakeDaemon::new(vec![Ok(Response::error("no such key: openai/x"))]);
        assert_eq!(
            show_key(&fake, "openai/x", d("2026-12-04")).unwrap_err(),
            "no such key: openai/x"
        );

        let fake = FakeDaemon::new(vec![Err(ClientError::WrongPeer)]);
        assert_eq!(
            list_keys(&fake, d("2026-12-04")).unwrap_err(),
            "Refusing to talk to the apiward socket: it is not owned by _apiward. Something may be impersonating apiward."
        );

        let fake = FakeDaemon::new(vec![Err(ClientError::NotRunning)]);
        assert_eq!(
            stats(&fake, 7).unwrap_err(),
            "The apiward daemon is not running. Restart your Mac, or run `sudo launchctl kickstart -k system/dev.apiward.daemon`."
        );
    }

    #[test]
    fn show_key_includes_view_and_tokens() {
        let m = meta(
            "openai/prod",
            Some("2026-12-10"),
            Some(CheckStatus::Invalid),
        );
        let tokens = vec![TokenBindingView {
            project: "/p/one".into(),
            token_prefix: "aw_ph_abcd".into(),
            created_at: "2026-11-02T00:00:00Z".parse().unwrap(),
        }];
        let fake = FakeDaemon::new(vec![Ok(Response::Key {
            meta: m.clone(),
            tokens: tokens.clone(),
        })]);

        let detail = show_key(&fake, "openai/prod", d("2026-12-04")).unwrap();

        assert_eq!(
            fake.requests(),
            vec![json!({"op": "show", "name": "openai/prod"})]
        );
        assert_eq!(detail.meta, m);
        assert_eq!(detail.tokens, tokens);
        assert_eq!(detail.view.status, crate::views::KeyStatus::Rejected);
    }

    #[test]
    fn call_log_and_stats_send_their_requests() {
        let fake = FakeDaemon::new(vec![
            Ok(Response::Calls(Vec::new())),
            Ok(Response::Stats(Vec::new())),
        ]);
        assert!(
            call_log(&fake, Some("openai/prod".into()), Some("/p/one".into()), 50)
                .unwrap()
                .is_empty()
        );
        assert!(stats(&fake, 7).unwrap().is_empty());
        assert_eq!(
            fake.requests(),
            vec![
                json!({"op": "log", "key": "openai/prod", "project": "/p/one", "limit": 50}),
                json!({"op": "stats", "days": 7}),
            ]
        );
    }

    const SECRET: &str = "sk-test-SECRET-123";
    const TOKEN: &str = "aw_ph_TESTTOKEN0123456789";

    fn add_input(label: &str) -> AddInput {
        AddInput {
            service: "openai".into(),
            label: label.into(),
            secret: Zeroizing::new(SECRET.into()),
            issued_at: d("2026-12-04"),
            expires_at: None,
            memo: String::new(),
        }
    }

    /// Makes a directory read-only until dropped (restores 0700).
    struct ReadOnlyDir(PathBuf);

    impl Drop for ReadOnlyDir {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    /// `None` when running as root, which ignores directory permissions.
    fn read_only(dir: &Path) -> Option<ReadOnlyDir> {
        use std::os::unix::fs::PermissionsExt;
        if apiward_core::platform::current_uid() == 0 {
            eprintln!("skipped: root ignores directory permissions");
            return None;
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        Some(ReadOnlyDir(dir.to_path_buf()))
    }

    #[test]
    fn add_failure_never_echoes_secret() {
        let fake = FakeDaemon::new(vec![Ok(Response::error(
            "key check failed, not registered (openai/x): 401",
        ))]);

        let err = add_key(&fake, add_input("x")).unwrap_err();

        assert_eq!(err, "key check failed, not registered (openai/x): 401");
        assert!(!err.contains(SECRET));
        assert_eq!(fake.ops(), ["add"]);
        let req = &fake.requests()[0];
        assert_eq!(req["name"], "openai/x");
        assert_eq!(req["skip_check"], false);
        let debug = fake.debug_requests();
        assert_eq!(debug.len(), 1);
        assert!(!debug[0].contains(SECRET), "{}", debug[0]);
    }

    #[test]
    fn add_rejects_bad_label() {
        let fake = FakeDaemon::new(Vec::new());
        assert_eq!(
            add_key(&fake, add_input("a b")).unwrap_err(),
            "invalid name: use letters, digits, - and _"
        );
        assert!(fake.requests().is_empty());
    }

    #[test]
    fn add_rejects_empty_key_without_request() {
        let fake = FakeDaemon::new(Vec::new());
        let mut input = add_input("x");
        input.secret = Zeroizing::new(" \n".into());
        assert_eq!(add_key(&fake, input).unwrap_err(), "key is empty");
        assert!(fake.requests().is_empty());
    }

    #[test]
    fn rotate_counts_linked_projects_from_show() {
        let mut m = meta("openai/prod", None, None);
        m.usages = vec![
            Usage::Project {
                path: "/p/one".into(),
            },
            Usage::Note {
                text: "laptop".into(),
            },
            Usage::Project {
                path: "/p/two".into(),
            },
        ];
        let fake = FakeDaemon::new(vec![
            Ok(Response::Key {
                meta: m,
                tokens: Vec::new(),
            }),
            Ok(Response::Ok),
        ]);

        let done = rotate_key(
            &fake,
            "openai/prod",
            Zeroizing::new(SECRET.into()),
            Some(d("2027-06-01")),
        )
        .unwrap();

        assert_eq!(done, RotateDone { projects: 2 });
        assert_eq!(fake.ops(), ["show", "rotate"]);
        assert_eq!(fake.requests()[1]["expires_at"], "2027-06-01");
        assert!(fake.debug_requests().iter().all(|r| !r.contains(SECRET)));
    }

    #[test]
    fn rotate_failure_never_echoes_secret() {
        let fake = FakeDaemon::new(vec![
            Ok(Response::Key {
                meta: meta("openai/prod", None, None),
                tokens: Vec::new(),
            }),
            Ok(Response::error("key check failed (openai/prod): 401")),
        ]);
        let err =
            rotate_key(&fake, "openai/prod", Zeroizing::new(SECRET.into()), None).unwrap_err();
        assert!(!err.contains(SECRET));
        assert!(fake.debug_requests().iter().all(|r| !r.contains(SECRET)));
    }

    #[test]
    fn link_writes_env_and_hides_token() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeDaemon::new(vec![Ok(Response::Linked {
            token: TOKEN.into(),
            created: true,
            port: 7777,
        })]);

        let done = link_project(&fake, "openai/prod", dir.path()).unwrap();

        assert_eq!(done, LinkDone { created: true });
        assert!(!serde_json::to_string(&done).unwrap().contains(TOKEN));
        let root = dir.path().canonicalize().unwrap();
        assert_eq!(
            fake.requests(),
            vec![json!({"op": "link", "name": "openai/prod", "project": root})]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".env")).unwrap(),
            format!("OPENAI_API_KEY={TOKEN}\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\n")
        );
    }

    #[test]
    fn link_rolls_back_when_env_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let Some(_guard) = read_only(dir.path()) else {
            return;
        };
        let fake = FakeDaemon::new(vec![
            Ok(Response::Linked {
                token: TOKEN.into(),
                created: true,
                port: 7777,
            }),
            Ok(Response::Unlinked(true)),
        ]);

        let err = link_project(&fake, "openai/prod", dir.path()).unwrap_err();

        let root = dir.path().canonicalize().unwrap();
        let env = root.join(".env");
        assert!(
            err.starts_with(&format!("cannot write {}: ", env.display())),
            "{err}"
        );
        assert!(!err.contains(TOKEN));
        assert_eq!(fake.ops(), ["link", "unlink"]);
        assert_eq!(
            fake.requests()[1],
            json!({"op": "unlink", "name": "openai/prod", "project": root})
        );
    }

    #[test]
    fn link_relink_failure_keeps_binding() {
        let dir = tempfile::tempdir().unwrap();
        let Some(_guard) = read_only(dir.path()) else {
            return;
        };
        let fake = FakeDaemon::new(vec![Ok(Response::Linked {
            token: TOKEN.into(),
            created: false,
            port: 7777,
        })]);

        let err = link_project(&fake, "openai/prod", dir.path()).unwrap_err();

        assert!(err.starts_with("cannot write "), "{err}");
        assert!(!err.contains(TOKEN));
        assert_eq!(fake.ops(), ["link"]);
    }

    #[test]
    fn unlink_removes_env_lines() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        std::fs::write(
            &env,
            "A=1\nOPENAI_API_KEY=aw_ph_x\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\n",
        )
        .unwrap();
        let fake = FakeDaemon::new(vec![Ok(Response::Unlinked(true))]);

        assert!(unlink_project(&fake, "openai/prod", dir.path()).unwrap());

        assert_eq!(fake.ops(), ["unlink"]);
        assert_eq!(std::fs::read_to_string(&env).unwrap(), "A=1\n");
    }

    #[test]
    fn remove_then_clean_env() {
        let dir = tempfile::tempdir().unwrap();
        let p1 = dir.path().canonicalize().unwrap().join("p1");
        std::fs::create_dir(&p1).unwrap();
        std::fs::write(
            p1.join(".env"),
            "OPENAI_API_KEY=aw_ph_x\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\nOTHER=1\n",
        )
        .unwrap();
        let fake = FakeDaemon::new(vec![Ok(Response::Removed {
            projects: vec![p1.clone()],
        })]);

        let projects = remove_key(&fake, "openai/prod").unwrap();
        assert_eq!(projects, vec![p1.clone()]);
        assert_eq!(fake.ops(), ["remove"]);

        let results = clean_env(&projects, "openai");
        assert_eq!(results, vec![(p1.clone(), Ok(()))]);
        assert_eq!(
            std::fs::read_to_string(p1.join(".env")).unwrap(),
            "OTHER=1\n"
        );

        // A project without a .env is fine; an unknown service is not.
        let missing = p1.with_file_name("p2");
        std::fs::create_dir(&missing).unwrap();
        assert_eq!(
            clean_env(std::slice::from_ref(&missing), "openai"),
            vec![(missing.clone(), Ok(()))]
        );
        assert_eq!(
            clean_env(std::slice::from_ref(&missing), "nope"),
            vec![(missing, Err("unknown service".to_string()))]
        );

        // A project folder deleted since it was linked has nothing to clean.
        let deleted = p1.with_file_name("deleted");
        assert_eq!(
            clean_env(std::slice::from_ref(&deleted), "openai"),
            vec![(deleted, Ok(()))]
        );
    }

    #[test]
    fn open_issue_page_rejects_unknown() {
        assert_eq!(
            issue_url("openai"),
            Some("https://platform.openai.com/api-keys")
        );
        assert_eq!(issue_url("unknown"), None);
        assert_eq!(issue_url("https://evil.example/"), None);
        assert_eq!(issue_url(""), None);
    }

    #[test]
    fn link_sends_canonical_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let real = root.join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, root.join("alias")).unwrap();
        let fake = FakeDaemon::new(vec![
            Ok(Response::Linked {
                token: TOKEN.into(),
                created: true,
                port: 7777,
            }),
            Ok(Response::Unlinked(true)),
        ]);

        link_project(&fake, "openai/prod", &dir.path().join("alias/.")).unwrap();
        assert!(unlink_project(&fake, "openai/prod", &root.join("alias")).unwrap());

        let reqs = fake.requests();
        assert_eq!(reqs[0]["project"], json!(real));
        assert_eq!(reqs[1]["project"], json!(real));
        assert_eq!(std::fs::read_to_string(real.join(".env")).unwrap(), "");
    }

    #[test]
    fn project_paths_must_be_absolute_directories() {
        let fake = FakeDaemon::new(Vec::new());
        let rel = Path::new("relative/project");
        let abs_err = "project folder must be an absolute path";
        assert_eq!(
            link_project(&fake, "openai/prod", rel).unwrap_err(),
            abs_err
        );
        assert_eq!(
            unlink_project(&fake, "openai/prod", rel).unwrap_err(),
            abs_err
        );
        assert_eq!(link_preview(rel, "openai").unwrap_err(), abs_err);
        assert_eq!(
            clean_env(&[rel.to_path_buf()], "openai"),
            vec![(rel.to_path_buf(), Err(abs_err.to_string()))]
        );

        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let err = link_project(&fake, "openai/prod", &gone).unwrap_err();
        assert!(
            err.starts_with(&format!("cannot open project folder {}: ", gone.display())),
            "{err}"
        );
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let err = link_project(&fake, "openai/prod", &file).unwrap_err();
        assert!(err.contains("is not a folder"), "{err}");

        assert!(fake.requests().is_empty());
    }

    #[test]
    fn unlink_reports_env_edit_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join(".env"), "OPENAI_API_KEY=aw_ph_x\n").unwrap();
        let Some(_guard) = read_only(&root) else {
            return;
        };
        let fake = FakeDaemon::new(vec![Ok(Response::Unlinked(true))]);

        let err = unlink_project(&fake, "openai/prod", &root).unwrap_err();

        let env = root.join(".env");
        assert!(
            err.starts_with(&format!("unlinked, but cannot edit {}: ", env.display())),
            "{err}"
        );
        assert_eq!(fake.ops(), ["unlink"]);
    }

    #[test]
    fn unlink_deleted_project_sends_path_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().canonicalize().unwrap().join("deleted");
        std::fs::create_dir(&gone).unwrap();
        std::fs::remove_dir(&gone).unwrap();
        let fake = FakeDaemon::new(vec![Ok(Response::Unlinked(true))]);

        assert!(unlink_project(&fake, "openai/prod", &gone).unwrap());

        assert_eq!(
            fake.requests(),
            vec![json!({"op": "unlink", "name": "openai/prod", "project": gone})]
        );
        assert!(!gone.exists());
    }
}
