//! Wall-clock time as state. The view never reads a clock: it formats message times against
//! the `now` kept here, which handlers and a minute timer refresh, in the local zone.

use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDateTime, Offset, Timelike, Utc};

#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// Unix seconds.
    pub now: i64,
    /// The local zone's offset from UTC when the clock was read, in seconds. A system clock
    /// converts each time with the offset in force at that time instead, so a message from
    /// before a daylight-saving change keeps its own hour and day.
    pub offset: i32,
    /// Whether times are converted in the system's zone rather than at `offset`.
    zone: bool,
}

/// About 35,000 years either side of 1970, in seconds.
const LIMIT: i64 = 1 << 40;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

impl Clock {
    /// The system's time and zone, read once.
    pub fn system() -> Clock {
        let now = Local::now();
        Clock {
            now: now.timestamp(),
            offset: now.offset().fix().local_minus_utc(),
            zone: true,
        }
    }

    /// A fixed moment, for scenes and tests: every time is converted at `offset`.
    pub fn fixed(now: i64, offset: i32) -> Clock {
        Clock {
            now,
            offset,
            zone: false,
        }
    }

    /// The local wall-clock time at `ts`, with the offset in force then.
    fn local(&self, ts: i64) -> NaiveDateTime {
        // Far enough from chrono's limits that adding any offset can't overflow.
        let ts = ts.clamp(-LIMIT, LIMIT);
        let utc = DateTime::from_timestamp(ts, 0).unwrap_or_default();
        if self.zone {
            utc.with_timezone(&Local).naive_local()
        } else {
            let zone = FixedOffset::east_opt(self.offset).unwrap_or_else(|| Utc.fix());
            utc.with_timezone(&zone).naive_local()
        }
    }

    /// Local days between `ts` and now: 0 today, 1 yesterday.
    fn days_ago(&self, ts: i64) -> i64 {
        let day = |t: i64| i64::from(self.local(t).date().num_days_from_ce());
        day(self.now).saturating_sub(day(ts))
    }

    /// "14:05".
    pub fn time(&self, ts: i64) -> String {
        self.time_in(ts, true)
    }

    /// "14:05", or "2:05 PM" when not `h24`.
    pub fn time_in(&self, ts: i64, h24: bool) -> String {
        let t = self.local(ts);
        if h24 {
            return format!("{:02}:{:02}", t.hour(), t.minute());
        }
        let (pm, hour) = t.hour12();
        format!("{hour}:{:02} {}", t.minute(), if pm { "PM" } else { "AM" })
    }

    /// A chat row's time: the time today, then "Yesterday", a weekday, a date.
    pub fn brief(&self, ts: i64) -> String {
        self.brief_in(ts, true)
    }

    /// [`Clock::brief`], with today's time as [`Clock::time_in`] gives it.
    pub fn brief_in(&self, ts: i64, h24: bool) -> String {
        let t = self.local(ts);
        match self.days_ago(ts) {
            i64::MIN..=0 => self.time_in(ts, h24),
            1 => "Yesterday".to_owned(),
            2..=6 => DAYS[t.weekday().num_days_from_monday() as usize][..3].to_owned(),
            _ if t.year() == self.local(self.now).year() => {
                format!("{} {}", t.day(), &MONTHS[t.month0() as usize][..3])
            }
            _ => format!("{:02}/{:02}/{}", t.day(), t.month(), t.year()),
        }
    }

    /// A day separator in a conversation: "Today", "Yesterday", "Monday", "3 December 2026".
    pub fn day(&self, ts: i64) -> String {
        let t = self.local(ts);
        match self.days_ago(ts) {
            i64::MIN..=0 => "Today".to_owned(),
            1 => "Yesterday".to_owned(),
            2..=6 => DAYS[t.weekday().num_days_from_monday() as usize].to_owned(),
            _ if t.year() == self.local(self.now).year() => {
                format!("{} {}", t.day(), MONTHS[t.month0() as usize])
            }
            _ => format!("{} {} {}", t.day(), MONTHS[t.month0() as usize], t.year()),
        }
    }

    /// Whether two times fall on the same local day.
    pub fn same_day(&self, a: i64, b: i64) -> bool {
        self.days_ago(a) == self.days_ago(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_at_the_edges_of_the_range_do_not_panic() {
        for clock in [
            Clock::system(),
            Clock::fixed(0, 14 * 3600),
            Clock::fixed(0, -12 * 3600),
        ] {
            for ts in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
                let _ = (clock.time(ts), clock.brief(ts), clock.day(ts));
                let _ = clock.same_day(ts, clock.now);
            }
        }
    }

    #[test]
    fn a_fixed_clock_formats_at_its_offset() {
        // 2026-12-06 23:30 UTC is 00:30 the next day an hour east.
        let now = 1_796_599_800;
        let clock = Clock::fixed(now, 3600);
        assert_eq!(clock.time(now), "00:30");
        assert_eq!(clock.day(now), "Today");
        assert_eq!(clock.day(now - 3600), "Yesterday");
        assert!(!clock.same_day(now, now - 3600));
    }

    #[test]
    fn a_twelve_hour_clock_says_am_and_pm() {
        // 2026-12-06 13:05 and 00:30 UTC.
        let (afternoon, night) = (1_796_562_300, 1_796_517_000);
        let clock = Clock::fixed(afternoon, 0);
        assert_eq!(clock.time_in(afternoon, false), "1:05 PM");
        assert_eq!(clock.time_in(night, false), "12:30 AM");
        assert_eq!(clock.brief_in(afternoon, false), "1:05 PM");
        assert_eq!(clock.time_in(afternoon, true), "13:05");
    }

    #[test]
    fn a_system_clock_uses_the_offset_in_force_at_each_time() {
        let clock = Clock::system();
        // Midwinter and midsummer: on either side of any daylight-saving change.
        for ts in [1_768_478_400, 1_784_116_800] {
            let local = DateTime::from_timestamp(ts, 0)
                .expect("in range")
                .with_timezone(&Local);
            assert_eq!(clock.time(ts), local.format("%H:%M").to_string());
        }
    }
}
