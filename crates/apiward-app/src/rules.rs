//! Pure notification rules: which notices are due, given the keys, today's
//! stats and what was already sent. No notice or id ever contains a key value.

use std::path::PathBuf;

use apiward_core::model::{CheckStatus, KeyMeta};
use apiward_core::stats::{DayStats, KeyStats};
use chrono::{Duration, NaiveDate, SecondsFormat};
use serde::Serialize;

use crate::settings::NotifySettings;
use crate::state::Sent;

/// At most this many notices go out at once; the rest fold into `More`.
const MAX_SHOWN: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Notice {
    Expiry {
        key: String,
        stage: u8,
        days_left: i64,
    },
    Rejected {
        key: String,
    },
    RateLimited {
        key: String,
        project: PathBuf,
    },
    Unusual {
        key: String,
        today: u64,
        avg: u64,
    },
    More {
        count: usize,
    },
}

impl Notice {
    /// Dedup id. Expiry and Rejected look up the key's `expires_at` /
    /// `last_check`, so a rotated key or a new check gets a fresh id.
    /// `today` is the local date (expiry dates are local calendar dates);
    /// `stats_today` is the UTC date the daemon's stats days are counted in.
    pub fn id(&self, keys: &[KeyMeta], today: NaiveDate, stats_today: NaiveDate) -> String {
        match self {
            Notice::Expiry {
                key,
                stage,
                days_left,
            } => {
                let expires = today + Duration::days(*days_left);
                format!("expiry:{key}:{expires}:{stage}")
            }
            Notice::Rejected { key } => {
                let at = keys
                    .iter()
                    .find(|k| k.name.to_string() == *key)
                    .and_then(|k| k.last_check.as_ref())
                    .map(|c| c.at.to_rfc3339_opts(SecondsFormat::Secs, true))
                    .unwrap_or_default();
                format!("rejected:{key}:{at}")
            }
            Notice::RateLimited { key, project } => {
                format!("ratelimit:{key}:{}:{stats_today}", project.display())
            }
            Notice::Unusual { key, .. } => format!("unusual:{key}:{stats_today}"),
            Notice::More { count } => format!("more:{count}:{today}"),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Notice::Expiry { key, days_left, .. } if *days_left < 0 => {
                format!("{key} has expired")
            }
            Notice::Expiry {
                key, days_left: 0, ..
            } => format!("{key} expires today"),
            Notice::Expiry { key, days_left, .. } => {
                let unit = if *days_left == 1 { "day" } else { "days" };
                format!("{key} expires in {days_left} {unit}")
            }
            Notice::Rejected { key } => format!("{key} was rejected by the service"),
            Notice::RateLimited { key, .. } => format!("{key} hit its rate limit"),
            Notice::Unusual { key, .. } => format!("{key}: unusually many calls today"),
            Notice::More { count } => format!("{count} more items need attention"),
        }
    }

    pub fn body(&self) -> String {
        match self {
            Notice::Expiry { .. } => "Open apiward to rotate it.".into(),
            Notice::Rejected { .. } => {
                "It may have been revoked or leaked. Open apiward to rotate it.".into()
            }
            Notice::RateLimited { project, .. } => project
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| project.display().to_string()),
            Notice::Unusual { today, avg, .. } => {
                format!("{today} calls (usual: about {avg} a day)")
            }
            Notice::More { .. } => "Open apiward to see them.".into(),
        }
    }

    pub fn key(&self) -> Option<&str> {
        match self {
            Notice::Expiry { key, .. }
            | Notice::Rejected { key }
            | Notice::RateLimited { key, .. }
            | Notice::Unusual { key, .. } => Some(key),
            Notice::More { .. } => None,
        }
    }
}

/// Smallest of 0, 1, 7, 14 that is at least `d`; negative `d` is stage 0.
fn expiry_stage(d: i64) -> Option<u8> {
    if d < 0 {
        return Some(0);
    }
    [0u8, 1, 7, 14].into_iter().find(|s| i64::from(*s) >= d)
}

/// The last day's calls and the daily average of the (up to) 7 days before it,
/// when the last day counts as unusual: at least 5 times that average and at
/// least 100 calls.
pub fn unusual_calls(days: &[DayStats]) -> Option<(u64, u64)> {
    let (last, before) = days.split_last()?;
    let avg = before.iter().rev().take(7).map(|d| d.calls).sum::<u64>() / 7;
    (last.calls >= 100 && last.calls >= avg * 5).then_some((last.calls, avg))
}

/// Returns the notices to send and every id to record as sent (including the
/// ones folded into `More`).
pub fn due(
    keys: &[KeyMeta],
    stats: &[KeyStats],
    today: NaiveDate,
    stats_today: NaiveDate,
    sent: &Sent,
    on: &NotifySettings,
) -> (Vec<Notice>, Vec<String>) {
    let mut rejected = Vec::new();
    let mut expiry = Vec::new();
    let mut limited = Vec::new();
    let mut unusual = Vec::new();

    let mut sorted_keys: Vec<&KeyMeta> = keys.iter().collect();
    sorted_keys.sort_by_key(|k| k.name.to_string());
    for k in sorted_keys {
        let name = k.name.to_string();
        if on.rejected
            && k.last_check
                .as_ref()
                .is_some_and(|c| c.status == CheckStatus::Invalid)
        {
            rejected.push(Notice::Rejected { key: name.clone() });
        }
        if on.expiry
            && let Some(exp) = k.expires_at
        {
            let d = (exp - today).num_days();
            if let Some(stage) = expiry_stage(d) {
                expiry.push((
                    stage,
                    Notice::Expiry {
                        key: name.clone(),
                        stage,
                        days_left: d,
                    },
                ));
            }
        }
    }
    let mut sorted_stats: Vec<&KeyStats> = stats
        .iter()
        .filter(|s| keys.iter().any(|k| k.name.to_string() == s.key))
        .collect();
    sorted_stats.sort_by(|a, b| a.key.cmp(&b.key));
    for s in sorted_stats {
        let Some(last) = s.days.last() else {
            continue;
        };
        if last.date != stats_today {
            continue;
        }
        if on.rate_limit {
            let mut projects: Vec<&PathBuf> = last
                .rate_limited_projects
                .iter()
                .map(|p| &p.project)
                .collect();
            projects.sort();
            for project in projects {
                limited.push(Notice::RateLimited {
                    key: s.key.clone(),
                    project: project.clone(),
                });
            }
        }
        if on.unusual
            && let Some((today, avg)) = unusual_calls(&s.days)
        {
            unusual.push(Notice::Unusual {
                key: s.key.clone(),
                today,
                avg,
            });
        }
    }

    // Keys and stats were visited in name order, so each kind is already sorted
    // by key; expiry only needs a stable sort by stage (0, 1, 7, 14).
    expiry.sort_by_key(|(stage, _)| *stage);

    let all: Vec<(Notice, String)> = rejected
        .into_iter()
        .chain(expiry.into_iter().map(|(_, n)| n))
        .chain(limited)
        .chain(unusual)
        .map(|n| {
            let id = n.id(keys, today, stats_today);
            (n, id)
        })
        .filter(|(_, id)| !sent.contains(id))
        .collect();

    let ids: Vec<String> = all.iter().map(|(_, id)| id.clone()).collect();
    let mut notices: Vec<Notice> = all.into_iter().map(|(n, _)| n).collect();
    if notices.len() > MAX_SHOWN {
        let count = notices.len() - (MAX_SHOWN - 1);
        notices.truncate(MAX_SHOWN - 1);
        notices.push(Notice::More { count });
    }
    (notices, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use apiward_core::model::{CheckRecord, KeyName};
    use apiward_core::stats::ProjectCount;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn today() -> NaiveDate {
        d("2026-12-04")
    }
    fn key(label: &str, exp: Option<NaiveDate>) -> KeyMeta {
        KeyMeta {
            name: KeyName::parse(&format!("svc/{label}")).unwrap(),
            issued_at: d("2026-01-01"),
            expires_at: exp,
            memo: String::new(),
            hint: String::new(),
            usages: vec![],
            history: vec![],
            last_check: None,
            old_key_pending: false,
        }
    }
    fn checked(mut k: KeyMeta, at: &str, status: CheckStatus) -> KeyMeta {
        k.last_check = Some(CheckRecord {
            at: at.parse().unwrap(),
            status,
            message: String::new(),
        });
        k
    }
    fn all_on() -> NotifySettings {
        NotifySettings::default()
    }
    fn run(keys: &[KeyMeta], stats: &[KeyStats], sent: &Sent) -> (Vec<Notice>, Vec<String>) {
        due(keys, stats, today(), today(), sent, &all_on())
    }
    fn record(sent: &mut Sent, ids: &[String]) {
        for i in ids {
            sent.insert(i.clone(), today());
        }
    }
    fn day(date: NaiveDate, calls: u64, projects: &[&str]) -> DayStats {
        DayStats {
            date,
            calls,
            rate_limited: 0,
            upstream_rate_limited: 0,
            rate_limited_projects: projects
                .iter()
                .map(|p| ProjectCount {
                    project: PathBuf::from(p),
                    count: 1,
                })
                .collect(),
        }
    }
    fn stats_for(label: &str, prior: u64, now: u64, projects: &[&str]) -> KeyStats {
        let mut days: Vec<DayStats> = (1..=7)
            .rev()
            .map(|i| day(today() - Duration::days(i), prior, &[]))
            .collect();
        days.push(day(today(), now, projects));
        KeyStats {
            key: format!("svc/{label}"),
            days,
        }
    }

    #[test]
    fn expiry_stages() {
        for (off, stage) in [(14, 14u8), (7, 7), (1, 1), (0, 0)] {
            let k = key("a", Some(today() + Duration::days(off)));
            let (n, _) = run(&[k], &[], &Sent::default());
            assert_eq!(
                n,
                vec![Notice::Expiry {
                    key: "svc/a".into(),
                    stage,
                    days_left: off
                }]
            );
        }
        let k = key("a", Some(today() + Duration::days(15)));
        assert!(run(&[k], &[], &Sent::default()).0.is_empty());
    }

    #[test]
    fn expiry_stage_after_sleep() {
        let mut sent = Sent::default();
        let k7 = key("a", Some(today() + Duration::days(7)));
        // The 7-day notice was already sent; now 5 days are left.
        let (_, ids) = run(&[k7], &[], &sent);
        record(&mut sent, &ids);
        let k5 = key("a", Some(today() + Duration::days(7)));
        // same expiry date, today is 2 days later
        let later = today() + Duration::days(2);
        assert!(
            due(
                std::slice::from_ref(&k5),
                &[],
                later,
                later,
                &sent,
                &all_on()
            )
            .0
            .is_empty()
        );
        // Nothing sent and d=5: only stage 7.
        let k = key("a", Some(today() + Duration::days(5)));
        let (n, ids) = run(std::slice::from_ref(&k), &[], &Sent::default());
        assert_eq!(
            n,
            vec![Notice::Expiry {
                key: "svc/a".into(),
                stage: 7,
                days_left: 5
            }]
        );
        let mut sent2 = Sent::default();
        record(&mut sent2, &ids);
        // Then d=1 notifies stage 1.
        let day_before = today() + Duration::days(4);
        let (n, _) = due(&[k], &[], day_before, day_before, &sent2, &all_on());
        assert_eq!(
            n,
            vec![Notice::Expiry {
                key: "svc/a".into(),
                stage: 1,
                days_left: 1
            }]
        );
    }

    #[test]
    fn expiry_resets_after_rotate() {
        let mut sent = Sent::default();
        let k = key("a", Some(today() + Duration::days(1)));
        let (n, ids) = run(std::slice::from_ref(&k), &[], &sent);
        assert_eq!(n.len(), 1);
        record(&mut sent, &ids);
        assert!(run(&[k], &[], &sent).0.is_empty());
        // Rotated: a new expiry date gives a new id.
        let rotated = key("a", Some(today() + Duration::days(7)));
        assert_eq!(run(&[rotated], &[], &sent).0.len(), 1);
    }

    #[test]
    fn expired_is_stage_zero() {
        let k = key("a", Some(today() - Duration::days(3)));
        let (n, _) = run(&[k], &[], &Sent::default());
        assert_eq!(
            n,
            vec![Notice::Expiry {
                key: "svc/a".into(),
                stage: 0,
                days_left: -3
            }]
        );
    }

    #[test]
    fn rejected_once_per_check() {
        let k = checked(key("a", None), "2026-12-04T01:00:00Z", CheckStatus::Invalid);
        let mut sent = Sent::default();
        let (n, ids) = run(std::slice::from_ref(&k), &[], &sent);
        assert_eq!(
            n,
            vec![Notice::Rejected {
                key: "svc/a".into()
            }]
        );
        record(&mut sent, &ids);
        assert!(run(&[k], &[], &sent).0.is_empty());
        let k2 = checked(key("a", None), "2026-12-04T05:00:00Z", CheckStatus::Invalid);
        assert_eq!(run(&[k2], &[], &sent).0.len(), 1);
        let ok = checked(key("a", None), "2026-12-04T06:00:00Z", CheckStatus::Ok);
        assert!(run(&[ok], &[], &sent).0.is_empty());
    }

    #[test]
    fn rate_limit_per_project_per_day() {
        let st = stats_for("a", 1, 2, &["/p/one", "/p/two"]);
        let mut sent = Sent::default();
        let (n, ids) = run(&[key("a", None)], std::slice::from_ref(&st), &sent);
        assert_eq!(n.len(), 2);
        record(&mut sent, &ids);
        assert!(run(&[key("a", None)], &[st], &sent).0.is_empty());
    }

    #[test]
    fn unusual_threshold() {
        let n = |prior, now| {
            run(
                &[key("a", None)],
                &[stats_for("a", prior, now, &[])],
                &Sent::default(),
            )
            .0
        };
        assert_eq!(
            n(30, 150),
            vec![Notice::Unusual {
                key: "svc/a".into(),
                today: 150,
                avg: 30
            }]
        );
        assert!(n(30, 149).is_empty());
        assert!(n(0, 99).is_empty());
        assert_eq!(n(0, 100).len(), 1);
    }

    #[test]
    fn burst_is_capped() {
        let keys: Vec<KeyMeta> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|l| checked(key(l, None), "2026-12-04T01:00:00Z", CheckStatus::Invalid))
            .collect();
        let (n, ids) = run(&keys, &[], &Sent::default());
        assert_eq!(
            n,
            vec![
                Notice::Rejected {
                    key: "svc/a".into()
                },
                Notice::Rejected {
                    key: "svc/b".into()
                },
                Notice::More { count: 3 },
            ]
        );
        assert_eq!(ids.len(), 5);
    }

    #[test]
    fn order_across_kinds() {
        let k = checked(
            key("z", Some(today())),
            "2026-12-04T01:00:00Z",
            CheckStatus::Invalid,
        );
        let st = stats_for("a", 1, 2, &["/p"]);
        let (n, _) = due(
            &[k, key("a", None)],
            &[st],
            today(),
            today(),
            &Sent::default(),
            &all_on(),
        );
        assert!(matches!(n[0], Notice::Rejected { .. }));
        assert!(matches!(n[1], Notice::Expiry { .. }));
        assert!(matches!(n[2], Notice::RateLimited { .. }));
    }

    #[test]
    fn settings_filter() {
        let k = checked(key("a", None), "2026-12-04T01:00:00Z", CheckStatus::Invalid);
        let on = NotifySettings {
            rejected: false,
            ..Default::default()
        };
        assert!(
            due(&[k], &[], today(), today(), &Sent::default(), &on)
                .0
                .is_empty()
        );
    }

    #[test]
    fn no_rejected_without_a_check() {
        let k = key("a", None);
        assert!(run(&[k], &[], &Sent::default()).0.is_empty());
    }

    #[test]
    fn stats_without_today_or_for_removed_keys_are_ignored() {
        let k = key("a", None);
        let mut st = stats_for("a", 1, 500, &["/p"]);
        st.days.last_mut().unwrap().date = today() - Duration::days(1);
        assert!(
            run(std::slice::from_ref(&k), &[st], &Sent::default())
                .0
                .is_empty()
        );
        let other = stats_for("gone", 1, 500, &["/p"]);
        assert!(run(&[k], &[other], &Sent::default()).0.is_empty());
    }

    #[test]
    fn disabled_kind_does_not_use_the_cap() {
        let mut keys: Vec<KeyMeta> = ["a", "b", "c"]
            .iter()
            .map(|l| checked(key(l, None), "2026-12-04T01:00:00Z", CheckStatus::Invalid))
            .collect();
        keys.push(key("e", Some(today())));
        let on = NotifySettings {
            expiry: false,
            ..Default::default()
        };
        let (n, ids) = due(&keys, &[], today(), today(), &Sent::default(), &on);
        assert_eq!(n.len(), 3);
        assert!(n.iter().all(|x| matches!(x, Notice::Rejected { .. })));
        assert!(!n.iter().any(|x| matches!(x, Notice::More { .. })));
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn expiry_and_rejected_stay_suppressed_after_prune() {
        use crate::state::State;
        let long_ago = today() - Duration::days(100);
        let expired = key("a", Some(today() - Duration::days(3)));
        let exp_id = "expiry:svc/a:2026-12-01:0".to_string();
        let rej = checked(key("b", None), "2026-12-04T01:00:00Z", CheckStatus::Invalid);
        let rej_id = "rejected:svc/b:2026-12-04T01:00:00Z".to_string();
        let keys = [expired, rej];
        let mut st = State::default();
        st.sent.insert(exp_id.clone(), long_ago);
        st.sent.insert(rej_id.clone(), long_ago);
        st.sent
            .insert("ratelimit:svc/a:/p:2026-01-01".into(), long_ago);
        st.sent.insert("unusual:svc/a:2026-01-01".into(), long_ago);
        st.sent.insert("weird".into(), long_ago);
        st.prune(today(), today(), &keys);
        assert!(st.sent.contains(&exp_id) && st.sent.contains(&rej_id));
        assert_eq!(st.sent.ids.len(), 2);
        assert!(run(&keys, &[], &st.sent).0.is_empty());
    }

    #[test]
    fn prune_drops_expiry_of_removed_or_changed_keys() {
        use crate::state::State;
        let mut st = State::default();
        st.sent.insert("expiry:svc/a:2026-12-01:0".into(), today());
        st.sent.insert("expiry:svc/b:2026-12-01:0".into(), today());
        st.sent
            .insert("rejected:svc/b:2026-12-04T01:00:00Z".into(), today());
        // a was rotated (new expiry); b was removed.
        st.prune(today(), today(), &[key("a", Some(d("2027-01-01")))]);
        assert!(st.sent.ids.is_empty());
    }

    #[test]
    fn stats_use_the_utc_day() {
        // Local date is already the 5th; the stats' last (UTC) day is the 4th.
        let local = today() + Duration::days(1);
        let k = key("a", None);
        let st = stats_for("a", 0, 150, &["/p"]);
        let (n, ids) = due(
            std::slice::from_ref(&k),
            std::slice::from_ref(&st),
            local,
            today(),
            &Sent::default(),
            &all_on(),
        );
        assert_eq!(n.len(), 2);
        assert!(matches!(n[0], Notice::RateLimited { .. }));
        assert!(matches!(n[1], Notice::Unusual { .. }));
        assert_eq!(
            ids,
            vec![
                "ratelimit:svc/a:/p:2026-12-04".to_string(),
                "unusual:svc/a:2026-12-04".to_string(),
            ]
        );
    }

    #[test]
    fn titles() {
        let e = |stage, days_left| Notice::Expiry {
            key: "svc/a".into(),
            stage,
            days_left,
        };
        assert_eq!(e(14, 14).title(), "svc/a expires in 14 days");
        assert_eq!(e(1, 1).title(), "svc/a expires in 1 day");
        assert_eq!(e(0, 0).title(), "svc/a expires today");
        assert_eq!(e(0, -2).title(), "svc/a has expired");
        assert_eq!(e(7, 5).body(), "Open apiward to rotate it.");
        let r = Notice::Rejected {
            key: "svc/a".into(),
        };
        assert_eq!(r.title(), "svc/a was rejected by the service");
        assert_eq!(
            r.body(),
            "It may have been revoked or leaked. Open apiward to rotate it."
        );
        let l = Notice::RateLimited {
            key: "svc/a".into(),
            project: "/home/me/shop".into(),
        };
        assert_eq!(l.title(), "svc/a hit its rate limit");
        assert_eq!(l.body(), "shop");
        let u = Notice::Unusual {
            key: "svc/a".into(),
            today: 150,
            avg: 30,
        };
        assert_eq!(u.title(), "svc/a: unusually many calls today");
        assert_eq!(u.body(), "150 calls (usual: about 30 a day)");
        let m = Notice::More { count: 3 };
        assert_eq!(m.title(), "3 more items need attention");
        assert_eq!(m.body(), "Open apiward to see them.");
        assert_eq!(m.key(), None);
    }
}
