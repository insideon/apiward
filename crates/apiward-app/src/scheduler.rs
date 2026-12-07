//! The background check: right after start, 3 minutes later, then every 15
//! minutes (or at once when the window changed a key), on a thread of its own,
//! it reads the keys and stats, runs the daily auto check (never in the first
//! 3 minutes after start), sends due notices and refreshes the menu bar.
//! `tick` is one round and does not depend on Tauri.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use apiward_core::ipc::{Request, Response};
use apiward_core::model::KeyMeta;
use apiward_core::stats::KeyStats;
use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::api::{self, INVALID_RESPONSE};
use crate::daemon::Daemon;
use crate::rules::{self, Notice};
use crate::settings::Settings;
use crate::state::State;
use crate::tray::{self, TraySummary};
use crate::views;

/// How often the background round runs.
pub const INTERVAL: StdDuration = StdDuration::from_secs(15 * 60);
/// The auto check waits this long after the app starts, so logging in is not
/// slowed by calls to every service.
pub const START_DELAY: StdDuration = StdDuration::from_secs(3 * 60);
/// Signals arriving within this long after the first are handled together.
const COALESCE: StdDuration = StdDuration::from_millis(500);
/// Days of stats: today and the 7 days before it.
const STATS_DAYS: u32 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickResult {
    pub summary: TraySummary,
    /// Notices to show; their ids are already recorded in the state.
    pub notices: Vec<Notice>,
    /// False after a daemon error: the state was left as it was and must not
    /// be written.
    pub ok: bool,
}

fn list(d: &dyn Daemon) -> Result<Vec<KeyMeta>, String> {
    match api::request(d, &Request::List)? {
        Response::Keys(keys) => Ok(keys),
        _ => Err(INVALID_RESPONSE.into()),
    }
}

/// One round. Any daemon error gives a problem summary, no notices and an
/// unchanged `state`. `started` is when the app started.
pub fn tick(
    d: &dyn Daemon,
    state: &mut State,
    settings: &Settings,
    now: DateTime<Utc>,
    started: DateTime<Utc>,
) -> TickResult {
    // Expiry dates are calendar dates the user typed, so "today" is local.
    let today = now.with_timezone(&Local).date_naive();
    tick_at(d, state, settings, now, started, today)
}

/// How long the scheduler waits before the next round: until `START_DELAY`
/// after start (when the first auto check may run), then `INTERVAL`.
pub fn next_wait(started: DateTime<Utc>, now: DateTime<Utc>) -> StdDuration {
    let first_check = started + Duration::from_std(START_DELAY).unwrap_or_default();
    match (first_check - now).to_std() {
        Ok(left) if !left.is_zero() => left.min(INTERVAL),
        _ => INTERVAL,
    }
}

/// `tick` with the local date given, so tests do not depend on the time zone.
fn tick_at(
    d: &dyn Daemon,
    state: &mut State,
    settings: &Settings,
    now: DateTime<Utc>,
    started: DateTime<Utc>,
    today: NaiveDate,
) -> TickResult {
    match try_tick(d, state, settings, now, started, today) {
        Ok((next, summary, notices)) => {
            *state = next;
            TickResult {
                summary,
                notices,
                ok: true,
            }
        }
        Err(message) => TickResult {
            summary: tray::summarize_error(&message),
            notices: Vec::new(),
            ok: false,
        },
    }
}

fn try_tick(
    d: &dyn Daemon,
    state: &State,
    settings: &Settings,
    now: DateTime<Utc>,
    started: DateTime<Utc>,
    today: NaiveDate,
) -> Result<(State, TraySummary, Vec<Notice>), String> {
    // The daemon counts stats days in UTC.
    let stats_today = now.date_naive();
    let mut next = state.clone();

    let mut keys = list(d)?;
    let stats: Vec<KeyStats> = api::stats(d, STATS_DAYS)?;

    let start_delay_over = now - started >= Duration::from_std(START_DELAY).unwrap_or_default();
    let check_due = start_delay_over
        && next
            .last_auto_check
            .is_none_or(|at| now - at >= Duration::hours(24));
    if settings.auto_check && check_due {
        api::check_keys(d, None)?;
        next.last_auto_check = Some(now);
        keys = list(d)?;
    }

    next.prune(today, stats_today, &keys);
    let (notices, ids) = rules::due(
        &keys,
        &stats,
        today,
        stats_today,
        &next.sent,
        &settings.notify,
    );
    for id in ids {
        let day = if State::is_stats_id(&id) {
            stats_today
        } else {
            today
        };
        next.sent.insert(id, day);
    }
    // A click on a notice opens the most urgent key it was about. `More` has
    // no key and leaves the last one in place.
    if let Some(key) = notices.iter().find_map(Notice::key) {
        next.last_notice_key = Some((key.to_string(), now));
    }

    let views: Vec<_> = keys.iter().map(|m| views::key_view(m, today)).collect();
    Ok((next, tray::summarize(&views, &stats), notices))
}

/// Shared "already notified" state, loaded once at start. The scheduler and
/// the window-opening code both change it, so it is only touched under the lock.
pub struct SharedState(pub Mutex<State>);

/// Asks the scheduler for a round now (after the window changed a key).
pub struct Rescan(pub Sender<()>);

impl Rescan {
    pub fn poke(&self) {
        // The scheduler only stops when the app quits.
        let _ = self.0.send(());
    }
}

pub fn state_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("state.json"))
}

pub fn save_state(app: &AppHandle, state: &State) {
    let Some(path) = state_path(app) else {
        eprintln!("apiward: cannot find the app data folder");
        return;
    };
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        eprintln!("apiward: cannot create the app data folder");
        return;
    }
    if let Err(e) = state.save(&path) {
        eprintln!("apiward: cannot save state.json: {e}");
    }
}

/// Starts the scheduler thread.
pub fn spawn(app: AppHandle, daemon: Arc<dyn Daemon>, rx: Receiver<()>) {
    let started = std::thread::Builder::new()
        .name("apiward-scheduler".into())
        .spawn(move || run(&app, daemon.as_ref(), &rx));
    if started.is_err() {
        eprintln!("apiward: cannot start the background check");
    }
}

fn run(app: &AppHandle, daemon: &dyn Daemon, rx: &Receiver<()>) {
    let started = Utc::now();
    loop {
        // A bug in one round must not end the background check.
        let round = std::panic::catch_unwind(AssertUnwindSafe(|| run_once(app, daemon, started)));
        if round.is_err() {
            eprintln!("apiward: the background check failed; it will run again");
        }
        if quits_after_round(round.unwrap_or(false), daemon) {
            app.exit(0);
            return;
        }
        match rx.recv_timeout(next_wait(started, Utc::now())) {
            Ok(()) => {
                // A burst of changes gives one round.
                std::thread::sleep(COALESCE);
                while rx.try_recv().is_ok() {}
            }
            Err(RecvTimeoutError::Timeout) => {}
            // Cannot happen while the app holds the sender; keep the timer.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(INTERVAL),
        }
    }
}

/// After a failed round, whether the app should quit: another user's login
/// started it, but the daemon serves only its allowed users. Checked after
/// every failed round, so an app started before the daemon was up still quits
/// once the daemon answers. The caller exits quietly with 0: the LaunchAgent
/// restarts the app only after an unsuccessful exit.
fn quits_after_round(round_ok: bool, daemon: &dyn Daemon) -> bool {
    !round_ok && crate::daemon::refuses_this_user(daemon)
}

/// One round with its side effects; returns whether the daemon answered.
fn run_once(app: &AppHandle, daemon: &dyn Daemon, started: DateTime<Utc>) -> bool {
    let settings = crate::commands::settings_path(app)
        .map(|p| Settings::load(&p))
        .unwrap_or_default();
    let shared = app.state::<SharedState>();
    let before = lock(&shared.0).clone();
    let mut after = before.clone();
    let result = tick(daemon, &mut after, &settings, Utc::now(), started);

    if result.ok {
        // The window may have taken `last_notice_key` meanwhile; keep that
        // unless this round set a new one.
        let mut cur = lock(&shared.0);
        cur.sent = after.sent;
        cur.last_auto_check = after.last_auto_check;
        if after.last_notice_key != before.last_notice_key {
            cur.last_notice_key = after.last_notice_key;
        }
        save_state(app, &cur);
    }

    for notice in &result.notices {
        // Title and body only. A failure is not retried: its id is recorded,
        // so a broken notification centre cannot cause a loop.
        if app
            .notification()
            .builder()
            .title(notice.title())
            .body(notice.body())
            .show()
            .is_err()
        {
            eprintln!("apiward: could not show a notification");
        }
    }

    let handle = app.clone();
    let summary = result.summary;
    let _ = app.run_on_main_thread(move || {
        if let Err(e) = tray::apply(&handle, &summary) {
            eprintln!("apiward: cannot update the menu bar: {e}");
        }
    });
    result.ok
}

pub fn lock(m: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::FakeDaemon;
    use crate::tray::TrayLevel;
    use crate::views::tests::meta;
    use apiward_core::client::ClientError;
    use apiward_core::ipc::Response;
    use apiward_core::model::CheckStatus;
    use chrono::Duration;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        "2026-12-04T03:00:00Z".parse().unwrap()
    }

    /// App start, long enough before `now()` that the start delay is over.
    fn started() -> DateTime<Utc> {
        now() - Duration::hours(1)
    }

    #[test]
    fn a_failed_round_quits_only_when_this_user_is_refused() {
        // A good round asks nothing more.
        let fake = FakeDaemon::new(vec![]);
        assert!(!quits_after_round(true, &fake));
        assert!(fake.ops().is_empty());
        // The daemon came up and refuses this user: quit.
        let fake = FakeDaemon::new(vec![Err(ClientError::NotAllowed("no".into()))]);
        assert!(quits_after_round(false, &fake));
        // Still down: keep trying.
        let fake = FakeDaemon::new(vec![Err(ClientError::NotRunning)]);
        assert!(!quits_after_round(false, &fake));
    }

    #[test]
    fn first_auto_check_waits_three_minutes_after_start() {
        let fake = FakeDaemon::new(vec![
            Ok(Response::Keys(vec![])),
            Ok(Response::Stats(vec![])),
            Ok(Response::Keys(vec![])),
            Ok(Response::Stats(vec![])),
            Ok(Response::Checked(vec![])),
            Ok(Response::Keys(vec![])),
        ]);
        let settings = Settings::default();
        let mut state = State::default();
        let start = now();

        // The round at start lists and updates the menu bar, but does not check.
        let first = tick(&fake, &mut state, &settings, start, start);
        assert!(first.ok);
        assert_eq!(state.last_auto_check, None);
        assert_eq!(next_wait(start, start), StdDuration::from_secs(180));
        let soon = start + Duration::seconds(100);
        assert_eq!(next_wait(start, soon), StdDuration::from_secs(80));

        let later = start + Duration::minutes(3);
        assert_eq!(next_wait(start, later), INTERVAL);
        assert!(tick(&fake, &mut state, &settings, later, start).ok);
        assert_eq!(state.last_auto_check, Some(later));
        assert_eq!(
            fake.ops(),
            ["list", "stats", "list", "stats", "check", "list"]
        );
    }

    fn rejected() -> Response {
        Response::Keys(vec![meta("stripe/live", None, Some(CheckStatus::Invalid))])
    }

    #[test]
    fn tick_sends_and_records() {
        let fake = FakeDaemon::new(vec![
            // first tick: auto check is due
            Ok(rejected()),
            Ok(Response::Stats(vec![])),
            Ok(Response::Checked(vec![])),
            Ok(rejected()),
            // second tick: checked less than 24 h ago
            Ok(rejected()),
            Ok(Response::Stats(vec![])),
        ]);
        let mut state = State::default();
        let settings = Settings::default();

        let first = tick(&fake, &mut state, &settings, now(), started());
        assert!(first.ok);
        assert_eq!(
            first.notices,
            vec![Notice::Rejected {
                key: "stripe/live".into()
            }]
        );
        assert_eq!(first.summary.level, TrayLevel::Alert);
        assert_eq!(state.last_auto_check, Some(now()));
        assert_eq!(
            state.last_notice_key,
            Some(("stripe/live".to_string(), now()))
        );
        assert_eq!(state.sent.ids.len(), 1);

        let later = now() + Duration::minutes(15);
        let second = tick(&fake, &mut state, &settings, later, started());
        assert!(second.ok);
        assert!(second.notices.is_empty());
        assert_eq!(
            state.last_notice_key,
            Some(("stripe/live".to_string(), now()))
        );

        assert_eq!(
            fake.requests(),
            vec![
                json!({"op": "list"}),
                json!({"op": "stats", "days": 8}),
                json!({"op": "check", "name": null}),
                json!({"op": "list"}),
                json!({"op": "list"}),
                json!({"op": "stats", "days": 8}),
            ]
        );
    }

    #[test]
    fn stats_rules_use_the_utc_day() {
        use apiward_core::stats::{DayStats, KeyStats, ProjectCount};
        // 20:00 UTC on the 4th is already the 5th in the local zone.
        let now: DateTime<Utc> = "2026-12-04T20:00:00Z".parse().unwrap();
        let local = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        let utc = now.date_naive();
        let stats = || {
            Response::Stats(vec![KeyStats {
                key: "openai/prod".into(),
                days: (0..8)
                    .rev()
                    .map(|i| DayStats {
                        date: utc - Duration::days(i),
                        calls: if i == 0 { 3 } else { 1 },
                        rate_limited: u64::from(i == 0),
                        upstream_rate_limited: 0,
                        rate_limited_projects: if i == 0 {
                            vec![ProjectCount {
                                project: "/p/shop".into(),
                                count: 1,
                            }]
                        } else {
                            vec![]
                        },
                    })
                    .collect(),
            }])
        };
        let keys = || Response::Keys(vec![meta("openai/prod", None, Some(CheckStatus::Ok))]);
        let fake = FakeDaemon::new(vec![Ok(keys()), Ok(stats()), Ok(keys()), Ok(stats())]);
        let settings = Settings {
            auto_check: false,
            ..Default::default()
        };
        let mut state = State::default();

        let first = tick_at(
            &fake,
            &mut state,
            &settings,
            now,
            now - Duration::hours(1),
            local,
        );
        assert_eq!(
            first.notices,
            vec![Notice::RateLimited {
                key: "openai/prod".into(),
                project: "/p/shop".into()
            }]
        );
        assert_eq!(
            state
                .sent
                .ids
                .get("ratelimit:openai/prod:/p/shop:2026-12-04"),
            Some(&utc)
        );
        let second = tick_at(
            &fake,
            &mut state,
            &settings,
            now,
            now - Duration::hours(1),
            local,
        );
        assert!(second.ok);
        assert!(second.notices.is_empty());
    }

    #[test]
    fn auto_check_off_or_recent_is_skipped_and_due_after_a_day() {
        let fake = FakeDaemon::new(vec![
            Ok(Response::Keys(vec![])),
            Ok(Response::Stats(vec![])),
            Ok(Response::Keys(vec![])),
            Ok(Response::Stats(vec![])),
            Ok(Response::Keys(vec![])),
            Ok(Response::Stats(vec![])),
            Ok(Response::Checked(vec![])),
            Ok(Response::Keys(vec![])),
        ]);
        let off = Settings {
            auto_check: false,
            ..Default::default()
        };
        let mut state = State::default();
        assert!(tick(&fake, &mut state, &off, now(), started()).ok);
        assert_eq!(state.last_auto_check, None);

        let on = Settings::default();
        state.last_auto_check = Some(now() - Duration::hours(23));
        assert!(tick(&fake, &mut state, &on, now(), started()).ok);
        state.last_auto_check = Some(now() - Duration::hours(24));
        assert!(tick(&fake, &mut state, &on, now(), started()).ok);
        assert_eq!(state.last_auto_check, Some(now()));
        assert_eq!(fake.ops().iter().filter(|o| *o == "check").count(), 1);
    }

    #[test]
    fn daemon_error_shows_problem_and_keeps_state() {
        let mut state = State::default();
        let settings = Settings::default();

        let fake = FakeDaemon::new(vec![Err(ClientError::NotRunning)]);
        let r = tick(&fake, &mut state, &settings, now(), started());
        assert!(!r.ok);
        assert!(r.notices.is_empty());
        assert_eq!(
            r.summary.problem.as_deref(),
            Some(
                "The apiward daemon is not running. Restart your Mac, or run `sudo launchctl kickstart -k system/dev.apiward.daemon`."
            )
        );
        assert_eq!(state, State::default());

        // A failed auto check does not count as done and records nothing.
        let fake = FakeDaemon::new(vec![
            Ok(rejected()),
            Ok(Response::Stats(vec![])),
            Ok(Response::error("check failed")),
        ]);
        let r = tick(&fake, &mut state, &settings, now(), started());
        assert!(!r.ok);
        assert!(r.notices.is_empty());
        assert_eq!(r.summary.problem.as_deref(), Some("check failed"));
        assert_eq!(state, State::default());
    }

    #[test]
    fn more_does_not_set_the_notice_key_and_prune_runs() {
        let keys: Vec<_> = ["a", "b", "c", "d"]
            .iter()
            .map(|l| meta(&format!("svc/{l}"), None, Some(CheckStatus::Invalid)))
            .collect();
        let fake = FakeDaemon::new(vec![Ok(Response::Keys(keys)), Ok(Response::Stats(vec![]))]);
        let mut state = State::default();
        // An expiry id of a key that no longer exists is pruned.
        state
            .sent
            .insert("expiry:svc/gone:2026-12-01:0".into(), now().date_naive());
        let settings = Settings {
            auto_check: false,
            ..Default::default()
        };
        let r = tick(&fake, &mut state, &settings, now(), started());
        assert_eq!(r.notices.len(), 3);
        assert!(matches!(r.notices[2], Notice::More { count: 2 }));
        assert_eq!(state.last_notice_key, Some(("svc/a".to_string(), now())));
        assert_eq!(state.sent.ids.len(), 4);
        assert!(!state.sent.contains("expiry:svc/gone:2026-12-01:0"));
    }
}
