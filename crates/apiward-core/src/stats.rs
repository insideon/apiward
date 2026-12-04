//! Per-key daily call counts for the GUI's notifications ("unusually many calls", "rate limit hit").
//! The daemon only supplies numbers; the GUI decides what is unusual.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::calllog::CallRecord;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCount {
    pub project: PathBuf,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayStats {
    pub date: NaiveDate,
    /// All records of the day for the key, refusals included.
    pub calls: u64,
    /// apiward's own per-minute/per-day limit: refused by the proxy with status 429.
    pub rate_limited: u64,
    /// 429 answered by the service itself.
    pub upstream_rate_limited: u64,
    /// `rate_limited` split by project, sorted by project; projects with no such 429 are left out.
    pub rate_limited_projects: Vec<ProjectCount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStats {
    pub key: String,
    /// Oldest day first, ending with today (UTC); exactly `days` entries.
    pub days: Vec<DayStats>,
}

#[derive(Default)]
struct Counts<'a> {
    calls: u64,
    rate_limited: u64,
    upstream_rate_limited: u64,
    projects: BTreeMap<&'a PathBuf, u64>,
}

/// One entry per registered key (in the order of `keys`), even with no records.
/// Records of keys not in `keys` are ignored. Dates are UTC.
pub fn aggregate(
    records: &[CallRecord],
    keys: &[String],
    today: NaiveDate,
    days: u32,
) -> Vec<KeyStats> {
    let first = today - Duration::days(i64::from(days) - 1);
    let mut counts: HashMap<(&str, NaiveDate), Counts> = HashMap::new();
    for r in records {
        let date = r.at.date_naive();
        if date < first || date > today {
            continue;
        }
        let c = counts.entry((r.key.as_str(), date)).or_default();
        c.calls += 1;
        if r.status == 429 {
            if r.refused {
                c.rate_limited += 1;
                *c.projects.entry(&r.project).or_default() += 1;
            } else {
                c.upstream_rate_limited += 1;
            }
        }
    }
    keys.iter()
        .map(|key| KeyStats {
            key: key.clone(),
            days: (0..i64::from(days))
                .map(|i| {
                    let date = first + Duration::days(i);
                    let c = counts.remove(&(key.as_str(), date)).unwrap_or_default();
                    DayStats {
                        date,
                        calls: c.calls,
                        rate_limited: c.rate_limited,
                        upstream_rate_limited: c.upstream_rate_limited,
                        rate_limited_projects: c
                            .projects
                            .into_iter()
                            .map(|(project, count)| ProjectCount {
                                project: project.clone(),
                                count,
                            })
                            .collect(),
                    }
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    fn rec(key: &str, d: u32, h: u32, m: u32, status: u16) -> CallRecord {
        CallRecord {
            at: Utc.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap(),
            owner: 501,
            token: "aw_ph_0123".into(),
            key: key.into(),
            project: "/p".into(),
            method: "POST".into(),
            path: "/v1/x".into(),
            status,
            elapsed_ms: 1,
            refused: false,
        }
    }

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn stats_fill_missing_days_with_zero() {
        let out = aggregate(&[], &keys(&["a/x"]), day(10), 7);
        assert_eq!(out.len(), 1);
        let d = &out[0].days;
        assert_eq!(d.len(), 7);
        assert_eq!(d[0].date, day(4));
        assert_eq!(d[6].date, day(10));
        assert!(d.iter().all(|s| s.calls == 0 && s.rate_limited == 0));
    }

    /// apiward's own 429 for `project`.
    fn refused_429(key: &str, d: u32, h: u32, project: &str) -> CallRecord {
        CallRecord {
            project: project.into(),
            refused: true,
            ..rec(key, d, h, 0, 429)
        }
    }

    #[test]
    fn stats_count_calls_and_rate_limited_per_day() {
        let recs = [
            rec("a/x", 9, 1, 0, 200),
            refused_429("a/x", 9, 2, "/p"),
            refused_429("a/x", 9, 3, "/p"),
            rec("a/x", 10, 1, 0, 502),
            rec("a/y", 10, 1, 0, 200),
        ];
        let out = aggregate(&recs, &keys(&["a/x", "a/y"]), day(10), 3);
        let x = &out[0].days;
        assert_eq!((x[0].calls, x[0].rate_limited), (0, 0));
        assert_eq!((x[1].calls, x[1].rate_limited), (3, 2));
        assert_eq!((x[2].calls, x[2].rate_limited), (1, 0));
        assert_eq!(out[1].days[2].calls, 1);
        assert_eq!(out[1].days[1].calls, 0);
    }

    #[test]
    fn stats_tell_upstream_429_from_apiward_limit() {
        let recs = [
            rec("a/x", 10, 1, 0, 429),
            rec("a/x", 10, 2, 0, 429),
            refused_429("a/x", 10, 3, "/p"),
            // A refusal with another status is not a rate limit.
            CallRecord {
                refused: true,
                ..rec("a/x", 10, 4, 0, 403)
            },
        ];
        let out = aggregate(&recs, &keys(&["a/x"]), day(10), 1);
        let s = &out[0].days[0];
        assert_eq!(s.calls, 4);
        assert_eq!(s.rate_limited, 1);
        assert_eq!(s.upstream_rate_limited, 2);
        assert_eq!(
            s.rate_limited_projects,
            [ProjectCount {
                project: "/p".into(),
                count: 1
            }]
        );
    }

    #[test]
    fn stats_count_apiward_limits_per_project() {
        let recs = [
            refused_429("a/x", 10, 1, "/p/zeta"),
            refused_429("a/x", 10, 2, "/p/alpha"),
            refused_429("a/x", 10, 3, "/p/zeta"),
            // Forwarded calls and upstream 429s do not make a project appear.
            rec("a/x", 10, 4, 0, 200),
            CallRecord {
                project: "/p/beta".into(),
                ..rec("a/x", 10, 5, 0, 429)
            },
            // Another day.
            refused_429("a/x", 9, 1, "/p/alpha"),
        ];
        let out = aggregate(&recs, &keys(&["a/x"]), day(10), 2);
        let days = &out[0].days;
        assert_eq!(
            days[1].rate_limited_projects,
            [
                ProjectCount {
                    project: "/p/alpha".into(),
                    count: 1
                },
                ProjectCount {
                    project: "/p/zeta".into(),
                    count: 2
                },
            ]
        );
        assert_eq!(days[1].rate_limited, 3);
        assert_eq!(days[1].upstream_rate_limited, 1);
        assert_eq!(
            days[0].rate_limited_projects,
            [ProjectCount {
                project: "/p/alpha".into(),
                count: 1
            }]
        );
        let empty = aggregate(&[], &keys(&["a/x"]), day(10), 1);
        assert!(empty[0].days[0].rate_limited_projects.is_empty());
    }

    #[test]
    fn stats_use_utc_dates() {
        let recs = [rec("a/x", 9, 23, 30, 200), rec("a/x", 10, 0, 0, 200)];
        let out = aggregate(&recs, &keys(&["a/x"]), day(10), 2);
        assert_eq!(out[0].days[0].calls, 1);
        assert_eq!(out[0].days[1].calls, 1);
    }

    #[test]
    fn stats_only_registered_keys() {
        let recs = [rec("gone/key", 10, 1, 0, 200), rec("a/x", 10, 1, 0, 200)];
        let out = aggregate(&recs, &keys(&["a/x", "a/idle"]), day(10), 1);
        let names: Vec<&str> = out.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(names, ["a/x", "a/idle"]);
        assert_eq!(out[0].days[0].calls, 1);
        assert_eq!(out[1].days[0].calls, 0);
    }
}
