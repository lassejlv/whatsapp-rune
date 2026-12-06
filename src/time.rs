//! Wall-clock time as state. The view never reads a clock: it formats message times against
//! the `now` and local offset kept here, which handlers and a minute timer refresh.

use chrono::{DateTime, Datelike, FixedOffset, Local, Offset, Timelike, Utc};

#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// Unix seconds.
    pub now: i64,
    /// The local zone's offset from UTC, in seconds.
    pub offset: i32,
}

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
        }
    }

    /// A fixed moment, for scenes and tests.
    pub fn fixed(now: i64, offset: i32) -> Clock {
        Clock { now, offset }
    }

    fn local(&self, ts: i64) -> DateTime<FixedOffset> {
        let zone = FixedOffset::east_opt(self.offset).unwrap_or_else(|| Utc.fix());
        DateTime::from_timestamp(ts, 0)
            .unwrap_or_default()
            .with_timezone(&zone)
    }

    /// Local days between `ts` and now: 0 today, 1 yesterday.
    fn days_ago(&self, ts: i64) -> i64 {
        let day = |t: i64| (t + self.offset as i64).div_euclid(86_400);
        day(self.now) - day(ts)
    }

    /// "14:05".
    pub fn time(&self, ts: i64) -> String {
        let t = self.local(ts);
        format!("{:02}:{:02}", t.hour(), t.minute())
    }

    /// A chat row's time: the time today, then "Yesterday", a weekday, a date.
    pub fn brief(&self, ts: i64) -> String {
        let t = self.local(ts);
        match self.days_ago(ts) {
            i64::MIN..=0 => self.time(ts),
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
