//! Per-key daily call counts for the GUI's notifications ("unusually many calls", "rate limit hit").
//! The daemon only supplies numbers; the GUI decides what is unusual.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::calllog::CallRecord;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayStats {
    pub date: NaiveDate,
    /// All records of the day for the key, refusals included.
    pub calls: u64,
    /// Records with status 429.
    pub rate_limited: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStats {
    pub key: String,
    /// Oldest day first, ending with today (UTC); exactly `days` entries.
    pub days: Vec<DayStats>,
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
    let mut counts: HashMap<(&str, NaiveDate), (u64, u64)> = HashMap::new();
    for r in records {
        let date = r.at.date_naive();
        if date < first || date > today {
            continue;
        }
        let c = counts.entry((r.key.as_str(), date)).or_default();
        c.0 += 1;
        if r.status == 429 {
            c.1 += 1;
        }
    }
    keys.iter()
        .map(|key| KeyStats {
            key: key.clone(),
            days: (0..i64::from(days))
                .map(|i| {
                    let date = first + Duration::days(i);
                    let (calls, rate_limited) = counts
                        .get(&(key.as_str(), date))
                        .copied()
                        .unwrap_or_default();
                    DayStats {
                        date,
                        calls,
                        rate_limited,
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

    #[test]
    fn stats_count_calls_and_rate_limited_per_day() {
        let recs = [
            rec("a/x", 9, 1, 0, 200),
            rec("a/x", 9, 2, 0, 429),
            rec("a/x", 9, 3, 0, 429),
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
