//! Night downloads: the daily time window in which the queue may start
//! downloads. Times are local wall-clock times; everything here is computed
//! from a given moment, so it can be tested with any clock and time zone.

use chrono::{DateTime, Duration, LocalResult, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};

/// `night_downloads` in config.json. The times are kept while it is off.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NightSettings {
    pub on: bool,
    pub start: String,
    pub end: String,
}

impl Default for NightSettings {
    fn default() -> Self {
        Self { on: false, start: "01:00".into(), end: "06:00".into() }
    }
}

impl NightSettings {
    /// Normalize the times to "HH:MM" and check them.
    pub fn validate(&mut self) -> ApiResult<Window> {
        let time = |text: &str| {
            NaiveTime::parse_from_str(text.trim(), "%H:%M")
                .map_err(|_| ApiError::new("Enter times from 00:00 to 23:59, such as 01:00."))
        };
        let window = Window { start: time(&self.start)?, end: time(&self.end)? };
        if window.start == window.end {
            return Err(ApiError::new("The start and end times must differ."));
        }
        self.start = window.start.format("%H:%M").to_string();
        self.end = window.end.format("%H:%M").to_string();
        Ok(window)
    }

    /// The window to obey; None while switched off.
    pub fn active(mut self) -> Option<Window> {
        self.validate().ok().filter(|_| self.on)
    }
}

/// A daily time window; it runs past midnight if the end is before the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    start: NaiveTime,
    end: NaiveTime,
}

/// Whether downloads may start, and the Unix time at which that changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Open { until: i64 },
    Closed { until: i64 },
}

impl Gate {
    pub fn is_open(self) -> bool {
        matches!(self, Gate::Open { .. })
    }

    pub fn to_json(self) -> Value {
        let (Gate::Open { until } | Gate::Closed { until }) = self;
        json!({ "open": self.is_open(), "until": until })
    }
}

/// The moment a local clock shows `time` on `date`. If it does so twice (clocks
/// set back), the first; if never (clocks set forward), the end of the gap.
fn moment<Tz: TimeZone>(tz: &Tz, date: NaiveDate, time: NaiveTime) -> i64 {
    let mut local = date.and_time(time);
    // Time zone gaps last an hour or less, except where a whole day was skipped.
    for _ in 0..=24 * 60 {
        match tz.from_local_datetime(&local) {
            LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => return t.timestamp(),
            LocalResult::None => local += Duration::minutes(1),
        }
    }
    tz.from_utc_datetime(&local).timestamp()
}

impl Window {
    /// Start and end of the window that begins on `date`.
    fn on<Tz: TimeZone>(self, tz: &Tz, date: NaiveDate) -> (i64, i64) {
        let end_date = if self.end > self.start { date } else { date + Duration::days(1) };
        let start = moment(tz, date, self.start);
        let mut end = moment(tz, end_date, self.end);
        if end <= start {
            // All of it falls into the hour that is skipped: use its length
            // right after the gap, so that night is not lost.
            end = start + (end_date.and_time(self.end) - date.and_time(self.start)).num_seconds();
        }
        (start, end)
    }

    pub fn gate<Tz: TimeZone>(self, now: &DateTime<Tz>) -> Gate {
        let tz = now.timezone();
        let today = now.date_naive();
        let now = now.timestamp();
        for day in -1..=2 {
            let (start, end) = self.on(&tz, today + Duration::days(day));
            if now < start {
                return Gate::Closed { until: start };
            }
            if now < end {
                return Gate::Open { until: end };
            }
        }
        Gate::Closed { until: now + 60 } // not reached: a window starts within two days
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDateTime, Utc};

    /// New York's 2026 rules: UTC-5, and UTC-4 from March 8 to November 1.
    #[derive(Debug, Clone, Copy)]
    pub struct NewYork;

    impl NewYork {
        fn summer() -> (NaiveDateTime, NaiveDateTime) {
            let at = |m, d, h| NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(h, 0, 0).unwrap();
            (at(3, 8, 7), at(11, 1, 6)) // UTC
        }
        fn hours(h: i32) -> FixedOffset {
            FixedOffset::west_opt(h * 3600).unwrap()
        }
    }

    impl TimeZone for NewYork {
        type Offset = FixedOffset;
        fn from_offset(_: &FixedOffset) -> Self {
            NewYork
        }
        fn offset_from_local_date(&self, _: &NaiveDate) -> LocalResult<FixedOffset> {
            unimplemented!()
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let fits = |h: i32| {
                let offset = Self::hours(h);
                self.offset_from_utc_datetime(&(*local + Duration::hours(h.into()))) == offset
            };
            match (fits(4), fits(5)) {
                (true, true) => LocalResult::Ambiguous(Self::hours(4), Self::hours(5)),
                (true, false) => LocalResult::Single(Self::hours(4)),
                (false, true) => LocalResult::Single(Self::hours(5)),
                (false, false) => LocalResult::None,
            }
        }
        fn offset_from_utc_date(&self, _: &NaiveDate) -> FixedOffset {
            unimplemented!()
        }
        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let (from, to) = Self::summer();
            Self::hours(if *utc >= from && *utc < to { 4 } else { 5 })
        }
    }

    pub fn window(start: &str, end: &str) -> Window {
        NightSettings { on: true, start: start.into(), end: end.into() }.active().unwrap()
    }

    /// The gate at a UTC time, with its end as New York local time.
    fn at(w: Window, utc: &str) -> (bool, String) {
        let now = NewYork.from_utc_datetime(&NaiveDateTime::parse_from_str(utc, "%m-%d %H:%M %Y").unwrap());
        let gate = w.gate(&now);
        let (Gate::Open { until } | Gate::Closed { until }) = gate;
        (gate.is_open(), NewYork.timestamp_opt(until, 0).unwrap().format("%m-%d %H:%M").to_string())
    }

    fn open(until: &str) -> (bool, String) {
        (true, until.into())
    }
    fn closed(until: &str) -> (bool, String) {
        (false, until.into())
    }

    #[test]
    fn same_day_window() {
        let w = window("01:00", "06:00");
        assert_eq!(at(w, "01-10 05:59 2026"), closed("01-10 01:00"));
        assert_eq!(at(w, "01-10 06:00 2026"), open("01-10 06:00"));
        assert_eq!(at(w, "01-10 10:59 2026"), open("01-10 06:00"));
        assert_eq!(at(w, "01-10 11:00 2026"), closed("01-11 01:00"), "the end is not part of it");
        assert_eq!(at(w, "01-11 04:30 2026"), closed("01-11 01:00"), "still the 10th in New York");
    }

    #[test]
    fn window_across_midnight() {
        let w = window("22:30", "06:00");
        assert_eq!(at(w, "01-10 17:00 2026"), closed("01-10 22:30"));
        assert_eq!(at(w, "01-11 04:00 2026"), open("01-11 06:00"));
        assert_eq!(at(w, "01-11 06:00 2026"), open("01-11 06:00"));
        assert_eq!(at(w, "01-11 11:00 2026"), closed("01-11 22:30"));
        assert_eq!(at(window("22:00", "00:00"), "01-11 04:59 2026"), open("01-11 00:00"));
        assert_eq!(at(window("00:00", "23:59"), "01-11 04:59 2026"), closed("01-11 00:00"));
    }

    #[test]
    fn clocks_set_forward() {
        // 02:00 to 03:00 does not exist on March 8.
        let w = window("01:00", "06:00");
        assert_eq!(at(w, "03-08 06:59 2026"), open("03-08 06:00"));
        assert_eq!(at(w, "03-08 07:00 2026"), open("03-08 06:00"));
        assert_eq!(at(w, "03-08 10:00 2026"), closed("03-09 01:00"), "06:00 comes an hour sooner");
        assert_eq!(at(window("02:30", "06:00"), "03-08 06:59 2026"), closed("03-08 03:00"));
        for w in [window("02:10", "02:40"), window("02:30", "03:00")] {
            assert_eq!(at(w, "03-08 06:59 2026"), closed("03-08 03:00"));
            assert_eq!(at(w, "03-08 07:00 2026"), open("03-08 03:30"), "moved, not lost");
            assert!(!at(w, "03-08 07:30 2026").0);
        }
    }

    #[test]
    fn clocks_set_back() {
        // 01:00 to 02:00 comes twice on November 1.
        let w = window("01:00", "06:00");
        assert_eq!(at(w, "11-01 04:59 2026"), closed("11-01 01:00"));
        assert_eq!(at(w, "11-01 05:00 2026"), open("11-01 06:00"));
        assert_eq!(at(w, "11-01 06:00 2026"), open("11-01 06:00"));
        assert_eq!(at(w, "11-01 11:00 2026"), closed("11-02 01:00"));
        let w = window("00:30", "01:30");
        assert_eq!(at(w, "11-01 05:29 2026"), open("11-01 01:30"));
        assert_eq!(at(w, "11-01 06:00 2026"), closed("11-02 00:30"), "does not open twice");
    }

    #[test]
    fn every_minute_of_a_year_is_consistent() {
        for w in [window("01:00", "06:00"), window("23:15", "01:45"), window("02:15", "02:45"), window("06:00", "01:00")] {
            let (mut opened, mut was_open, mut until) = (0, true, 0);
            for minute in 0..365 * 24 * 60 {
                let now = NewYork.timestamp_opt(1_767_250_800 + minute * 60, 0).unwrap(); // Jan 1, 02:00
                let gate = w.gate(&now);
                let (Gate::Open { until: next } | Gate::Closed { until: next }) = gate;
                assert!(next > now.timestamp() && next - now.timestamp() <= 25 * 3600, "{w:?} {now:?}");
                if minute > 0 {
                    assert_eq!(gate.is_open() != was_open, now.timestamp() == until, "{w:?} {now:?}");
                    opened += i32::from(gate.is_open() && !was_open);
                }
                (was_open, until) = (gate.is_open(), next);
            }
            assert!((364..=365).contains(&opened), "{w:?}: once a night, not {opened}");
        }
    }

    #[test]
    fn settings() {
        let mut s = NightSettings { on: false, start: " 1:05".into(), end: "23:00".into() };
        s.validate().unwrap();
        assert_eq!((s.start.as_str(), s.end.as_str()), ("01:05", "23:00"));
        assert_eq!(s.active(), None, "off");
        for (start, end) in [("24:00", "06:00"), ("1", "06:00"), ("", "06:00"), ("06:00", "6:00"), ("01:60", "02:00")] {
            assert!(NightSettings { on: true, start: start.into(), end: end.into() }.validate().is_err(), "{start} {end}");
        }
        assert!(NightSettings::default().active().is_none());
        assert_eq!(window("01:00", "06:00").gate(&Utc.timestamp_opt(3600, 0).unwrap()), Gate::Open { until: 6 * 3600 });
    }
}
