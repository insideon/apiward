//! The read-only command bodies, testable against any `Daemon`. Errors are
//! the user-facing text of `ClientError`.

use std::path::PathBuf;

use apiward_core::calllog::CallRecord;
use apiward_core::ipc::{Request, Response, TokenBindingView};
use apiward_core::model::KeyMeta;
use apiward_core::stats::KeyStats;
use chrono::NaiveDate;
use serde::Serialize;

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
fn request(d: &dyn Daemon, req: &Request) -> Result<Response, String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::FakeDaemon;
    use crate::views::tests::{d, meta};
    use apiward_core::client::ClientError;
    use apiward_core::model::{CheckStatus, Usage};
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
            "The apiward daemon is not running."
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
}
