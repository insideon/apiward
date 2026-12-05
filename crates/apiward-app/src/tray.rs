//! The menu bar summary: a pure `summarize` that turns key views and stats into
//! lines, and `apply`, which puts a summary on the tray icon and its menu.

use apiward_core::stats::KeyStats;
use tauri::AppHandle;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};

use crate::rules;
use crate::views::{KeyStatus, KeyView};

/// At most this many key lines; the rest fold into "and {n} more".
const MAX_LINES: usize = 5;

pub const TRAY_ID: &str = "main";
pub const MENU_OPEN: &str = "open";
/// Menu ids of lines that open the key list start with `list:`.
pub const MENU_LIST_PREFIX: &str = "list:";
const ID_MORE: &str = "list:more";
const ID_OK: &str = "list:ok";
const ID_NONE: &str = "list:none";
const ID_PROBLEM: &str = "list:problem";
pub const MENU_SETTINGS: &str = "settings";
pub const MENU_QUIT: &str = "quit";
/// Menu ids of key lines are `key:{name}`.
pub const MENU_KEY_PREFIX: &str = "key:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayLevel {
    Normal,
    Warn,
    Alert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLine {
    /// The key the line is about; `None` for "and n more" and "OK" lines.
    pub key: Option<String>,
    pub text: String,
    /// Menu item id: `key:{name}` for a key line, `list:…` for the others.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySummary {
    pub level: TrayLevel,
    pub lines: Vec<TrayLine>,
    /// Calls today across all keys, and whether any key's count is unusual.
    pub calls_today: Option<(u64, bool)>,
    /// Shown instead of the lines when the daemon cannot be reached.
    pub problem: Option<String>,
}

impl TraySummary {
    pub fn calls_line(&self) -> Option<String> {
        self.calls_today.map(|(n, unusual)| {
            let how = if unusual { "unusual" } else { "normal" };
            format!("{n} calls today · {how}")
        })
    }
}

/// A key that needs attention: its sort rank (most urgent first), line text
/// and whether it makes the icon red.
fn attention(v: &KeyView) -> Option<(u8, i64, String, bool)> {
    let key = &v.name;
    Some(match v.status {
        KeyStatus::Rejected => (0, 0, format!("✕ {key}  key rejected"), true),
        KeyStatus::Expired => (1, 0, format!("✕ {key}  expired"), true),
        KeyStatus::ExpiringSoon { days: 0 } => (2, 0, format!("⚠ {key}  expires today"), false),
        KeyStatus::ExpiringSoon { days } => {
            (2, days, format!("⚠ {key}  expires in {days}d"), false)
        }
        KeyStatus::CheckFailed => (3, 0, format!("⚠ {key}  check failed"), false),
        KeyStatus::Ok | KeyStatus::Unchecked if v.old_key_pending => {
            (4, 0, format!("⚠ {key}  revoke the old key"), false)
        }
        KeyStatus::Ok | KeyStatus::Unchecked => return None,
    })
}

pub fn summarize(views: &[KeyView], stats: &[KeyStats]) -> TraySummary {
    // Like `rules::due`: stats of keys the list no longer has are ignored.
    let stats: Vec<&KeyStats> = stats
        .iter()
        .filter(|s| views.iter().any(|v| v.name == s.key))
        .collect();
    let mut needs: Vec<(u8, i64, &str, String, bool)> = views
        .iter()
        .filter_map(|v| attention(v).map(|(r, d, t, a)| (r, d, v.name.as_str(), t, a)))
        .collect();
    needs.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));

    let level = if needs.iter().any(|n| n.4) {
        TrayLevel::Alert
    } else if needs.is_empty() {
        TrayLevel::Normal
    } else {
        TrayLevel::Warn
    };

    let mut lines: Vec<TrayLine> = needs
        .iter()
        .take(MAX_LINES)
        .map(|(_, _, key, text, _)| TrayLine {
            id: format!("{MENU_KEY_PREFIX}{key}"),
            key: Some((*key).to_string()),
            text: text.clone(),
        })
        .collect();
    if needs.len() > MAX_LINES {
        lines.push(plain(
            ID_MORE,
            format!("and {} more", needs.len() - MAX_LINES),
        ));
    }
    let others = views.len() - needs.len();
    if views.is_empty() {
        lines.push(plain(ID_NONE, "No keys yet".into()));
    } else if needs.is_empty() {
        lines.push(plain(ID_OK, format!("✓ {others} keys OK")));
    } else if others > 0 {
        lines.push(plain(ID_OK, format!("✓ {others} other keys OK")));
    }

    // Each key's stats end with today, so the last day is today's count.
    let calls_today = (!stats.is_empty()).then(|| {
        let total = stats
            .iter()
            .filter_map(|s| s.days.last())
            .map(|d| d.calls)
            .sum();
        let unusual = stats
            .iter()
            .any(|s| rules::unusual_calls(&s.days).is_some());
        (total, unusual)
    });

    TraySummary {
        level,
        lines,
        calls_today,
        problem: None,
    }
}

fn plain(id: &str, text: String) -> TrayLine {
    TrayLine {
        key: None,
        text,
        id: id.to_string(),
    }
}

pub fn summarize_error(message: &str) -> TraySummary {
    TraySummary {
        level: TrayLevel::Normal,
        lines: Vec::new(),
        calls_today: None,
        problem: Some(message.to_string()),
    }
}

fn build_menu(app: &AppHandle, s: &TraySummary) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    if let Some(problem) = &s.problem {
        // Opens the window, which shows the same problem in full.
        menu.append(&MenuItem::with_id(
            app,
            ID_PROBLEM,
            problem,
            true,
            None::<&str>,
        )?)?;
    } else {
        for line in &s.lines {
            menu.append(&MenuItem::with_id(
                app,
                &line.id,
                &line.text,
                true,
                None::<&str>,
            )?)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    if let Some(calls) = s.calls_line() {
        menu.append(&MenuItem::new(app, calls, false, None::<&str>)?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&MenuItem::with_id(
        app,
        MENU_OPEN,
        "Open apiward…",
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        MENU_SETTINGS,
        "Settings…",
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(
        app,
        MENU_QUIT,
        "Quit apiward",
        true,
        None::<&str>,
    )?)?;
    Ok(menu)
}

/// The icon and whether it is drawn as a template (Normal follows the menu bar
/// colour; Warn and Alert keep their colour).
pub fn icon(level: TrayLevel) -> tauri::Result<(Image<'static>, bool)> {
    Ok(match level {
        TrayLevel::Normal => (
            Image::from_bytes(include_bytes!("../icons/tray-normal.png"))?,
            true,
        ),
        TrayLevel::Warn => (
            Image::from_bytes(include_bytes!("../icons/tray-warn.png"))?,
            false,
        ),
        TrayLevel::Alert => (
            Image::from_bytes(include_bytes!("../icons/tray-alert.png"))?,
            false,
        ),
    })
}

/// Puts `summary` on the tray. Call on the main thread.
pub fn apply(app: &AppHandle, summary: &TraySummary) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    let menu = build_menu(app, summary)?;
    tray.set_menu(Some(menu))?;
    let (image, template) = icon(summary.level)?;
    if template {
        tray.set_icon_templated(Some(image))?;
    } else {
        tray.set_icon(Some(image))?;
    }
    Ok(())
}

/// The starting menu, before the first check has finished.
pub fn initial_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    build_menu(
        app,
        // The single line until the first round ends.
        &summarize_error("Checking…"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::key_view;
    use crate::views::tests::{d, meta};
    use apiward_core::model::CheckStatus;
    use apiward_core::stats::DayStats;
    use chrono::Duration;

    fn view(name: &str, expires: Option<&str>, check: Option<CheckStatus>) -> KeyView {
        key_view(&meta(name, expires, check), d("2026-12-04"))
    }

    fn ok(name: &str) -> KeyView {
        view(name, None, Some(CheckStatus::Ok))
    }

    fn texts(s: &TraySummary) -> Vec<&str> {
        s.lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn summary_lines() {
        let views = vec![
            ok("a/one"),
            view("openai/prod", Some("2026-12-11"), Some(CheckStatus::Ok)),
            ok("a/two"),
            view("stripe/live", None, Some(CheckStatus::Invalid)),
            ok("a/three"),
            ok("a/four"),
        ];
        let s = summarize(&views, &[]);
        assert_eq!(
            texts(&s),
            vec![
                "✕ stripe/live  key rejected",
                "⚠ openai/prod  expires in 7d",
                "✓ 4 other keys OK",
            ]
        );
        assert_eq!(s.lines[0].key.as_deref(), Some("stripe/live"));
        assert_eq!(s.lines[0].id, "key:stripe/live");
        assert_eq!(s.lines[2].key, None);
        assert_eq!(s.lines[2].id, "list:ok");
        assert_eq!(s.level, TrayLevel::Alert);
        assert_eq!(s.problem, None);
    }

    #[test]
    fn summary_line_kinds_and_levels() {
        let mut pending = ok("x/pending");
        pending.old_key_pending = true;
        let views = vec![
            view("x/today", Some("2026-12-04"), Some(CheckStatus::Ok)),
            view("x/failed", None, Some(CheckStatus::Error)),
            pending,
        ];
        let s = summarize(&views, &[]);
        assert_eq!(
            texts(&s),
            vec![
                "⚠ x/today  expires today",
                "⚠ x/failed  check failed",
                "⚠ x/pending  revoke the old key",
            ]
        );
        assert_eq!(s.level, TrayLevel::Warn);

        let s = summarize(
            &[view("x/old", Some("2026-12-01"), Some(CheckStatus::Ok))],
            &[],
        );
        assert_eq!(texts(&s), vec!["✕ x/old  expired"]);
        assert_eq!(s.level, TrayLevel::Alert);

        let s = summarize(&[ok("x/a"), ok("x/b")], &[]);
        assert_eq!(texts(&s), vec!["✓ 2 keys OK"]);
        assert_eq!(s.level, TrayLevel::Normal);

        assert_eq!(s.lines[0].id, "list:ok");

        let s = summarize(&[], &[]);
        assert_eq!(texts(&s), vec!["No keys yet"]);
        assert_eq!(s.lines[0].id, "list:none");
        assert_eq!(s.level, TrayLevel::Normal);
        assert_eq!(s.calls_today, None);
    }

    #[test]
    fn summary_caps_lines() {
        let views: Vec<KeyView> = (1..=7)
            .map(|i| view(&format!("x/k{i}"), None, Some(CheckStatus::Error)))
            .collect();
        let s = summarize(&views, &[]);
        assert_eq!(s.lines.len(), 6);
        assert_eq!(s.lines[4].text, "⚠ x/k5  check failed");
        assert_eq!(s.lines[5].text, "and 2 more");
        assert_eq!(s.lines[5].key, None);
        assert_eq!(s.lines[5].id, "list:more");
    }

    #[test]
    fn tray_shows_daemon_problem() {
        let s = summarize_error("The apiward daemon is not running.");
        assert_eq!(
            s.problem.as_deref(),
            Some("The apiward daemon is not running.")
        );
        assert!(s.lines.is_empty());
        assert_eq!(s.level, TrayLevel::Normal);
        assert_eq!(s.calls_line(), None);
    }

    fn stats(key: &str, prior: u64, today: u64) -> KeyStats {
        let end = d("2026-12-04");
        KeyStats {
            key: key.into(),
            days: (0..8)
                .rev()
                .map(|i| DayStats {
                    date: end - Duration::days(i),
                    calls: if i == 0 { today } else { prior },
                    rate_limited: 0,
                    upstream_rate_limited: 0,
                    rate_limited_projects: vec![],
                })
                .collect(),
        }
    }

    #[test]
    fn calls_today_line() {
        let views = [ok("x/a"), ok("x/b")];
        let s = summarize(&views, &[stats("x/a", 100, 300), stats("x/b", 10, 12)]);
        assert_eq!(s.calls_today, Some((312, false)));
        assert_eq!(s.calls_line().as_deref(), Some("312 calls today · normal"));

        let s = summarize(&views, &[stats("x/a", 100, 300), stats("x/b", 10, 120)]);
        assert_eq!(s.calls_line().as_deref(), Some("420 calls today · unusual"));

        // Stats of a key the list does not have are ignored, as in `rules::due`.
        let s = summarize(&views, &[stats("x/a", 100, 300), stats("x/gone", 10, 500)]);
        assert_eq!(s.calls_line().as_deref(), Some("300 calls today · normal"));
    }
}
