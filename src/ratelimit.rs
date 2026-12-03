use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};

#[derive(Default)]
struct Windows {
    minute: VecDeque<DateTime<Utc>>,
    day: VecDeque<DateTime<Utc>>,
}

/// Per-token sliding-window limiter (last minute, last 24 hours).
pub struct RateLimiter {
    per_minute: u32,
    per_day: u32,
    state: Mutex<HashMap<String, Windows>>,
}

impl RateLimiter {
    pub fn new(per_minute: u32, per_day: u32) -> Self {
        Self {
            per_minute,
            per_day,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Returns true and counts the call if allowed; a rejected call is not counted.
    pub fn check(&self, token: &str, now: DateTime<Utc>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let w = state.entry(token.to_string()).or_default();
        prune(&mut w.minute, now - Duration::minutes(1));
        prune(&mut w.day, now - Duration::hours(24));
        if w.minute.len() >= self.per_minute as usize || w.day.len() >= self.per_day as usize {
            return false;
        }
        w.minute.push_back(now);
        w.day.push_back(now);
        true
    }
}

/// Drop timestamps at or before `cutoff` (the window is the open interval after it).
fn prune(q: &mut VecDeque<DateTime<Utc>>, cutoff: DateTime<Utc>) {
    while q.front().is_some_and(|t| *t <= cutoff) {
        q.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    #[test]
    fn per_minute_limit() {
        let r = RateLimiter::new(2, 100);
        let t = now();
        assert!(r.check("a", t));
        assert!(r.check("a", t));
        assert!(!r.check("a", t));
        assert!(r.check("b", t));
        assert!(r.check("a", t + Duration::seconds(61)));
    }

    #[test]
    fn per_day_limit() {
        let r = RateLimiter::new(1000, 3);
        let t = now();
        for i in 0..3 {
            assert!(r.check("a", t + Duration::minutes(i)));
        }
        assert!(!r.check("a", t + Duration::minutes(10)));
        assert!(r.check("b", t + Duration::minutes(10)));
        assert!(r.check("a", t + Duration::hours(24) + Duration::seconds(1)));
    }

    #[test]
    fn rejected_calls_are_not_counted() {
        let r = RateLimiter::new(1, 100);
        let t = now();
        assert!(r.check("a", t));
        for _ in 0..5 {
            assert!(!r.check("a", t + Duration::seconds(30)));
        }
        // only the first call counts; it expires after 60s
        assert!(r.check("a", t + Duration::seconds(61)));
    }
}
