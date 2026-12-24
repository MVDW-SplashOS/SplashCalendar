//! Days as numbers (0 is 1970-01-01) and times on the wall, with the time
//! zones left to GLib.

use gtk::glib::{self, DateTime, TimeZone};

/// Year, month, day to the day number (proleptic Gregorian).
pub fn day(y: i32, m: i32, d: i32) -> i32 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub fn date(day: i32) -> (i32, i32, i32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i32, m, doy - (153 * mp + 2) / 5 + 1)
}

/// Monday is 0.
pub fn weekday(day: i32) -> i32 {
    (day + 3).rem_euclid(7)
}

pub fn days_in_month(y: i32, m: i32) -> i32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    day(ny, nm, 1) - day(y, m, 1)
}

/// `n` months on, on the 1st.
pub fn add_months(y: i32, m: i32, n: i32) -> (i32, i32) {
    let t = y * 12 + m - 1 + n;
    (t.div_euclid(12), t.rem_euclid(12) + 1)
}

/// A date and time as a clock on the wall shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Wall {
    pub day: i32,
    /// seconds since midnight
    pub sec: i32,
}

impl Wall {
    pub fn new(day: i32, hour: i32, minute: i32) -> Wall {
        Wall { day, sec: hour * 3600 + minute * 60 }
    }

    pub fn plus(self, seconds: i64) -> Wall {
        let t = self.day as i64 * 86_400 + self.sec as i64 + seconds;
        Wall { day: t.div_euclid(86_400) as i32, sec: t.rem_euclid(86_400) as i32 }
    }

    pub fn minus(self, other: Wall) -> i64 {
        (self.day - other.day) as i64 * 86_400 + (self.sec - other.sec) as i64
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Zone {
    /// whatever the clocks here say
    Local,
    Utc,
    Named(String),
}

impl Zone {
    fn get(&self) -> TimeZone {
        match self {
            Zone::Utc => TimeZone::utc(),
            Zone::Local => TimeZone::local(),
            // a name only the sender knows: as if it was here
            Zone::Named(n) => TimeZone::from_identifier(Some(windows(n).unwrap_or(n))).unwrap_or_else(TimeZone::local),
        }
    }

    pub fn unix(&self, w: Wall) -> i64 {
        let (y, m, d) = date(w.day);
        DateTime::new(&self.get(), y, m, d, w.sec / 3600, w.sec / 60 % 60, (w.sec % 60) as f64).map_or(w.day as i64 * 86_400 + w.sec as i64, |t| t.to_unix())
    }

    pub fn wall(&self, unix: i64) -> Wall {
        match DateTime::from_unix_utc(unix).and_then(|t| t.to_timezone(&self.get())) {
            Ok(t) => Wall { day: day(t.year(), t.month(), t.day_of_month()), sec: t.hour() * 3600 + t.minute() * 60 + t.second() },
            Err(_) => Wall { day: 0, sec: 0 }.plus(unix),
        }
    }

    /// `w` on the clocks of `to`.
    pub fn convert(&self, w: Wall, to: &Zone) -> Wall {
        if self == to { w } else { to.wall(self.unix(w)) }
    }
}

/// The names Outlook uses.
fn windows(name: &str) -> Option<&'static str> {
    const NAMES: [(&str, &str); 44] = [
        ("Dateline", "Etc/GMT+12"), ("Hawaiian", "Pacific/Honolulu"), ("Alaskan", "America/Anchorage"), ("Pacific", "America/Los_Angeles"),
        ("US Mountain", "America/Phoenix"), ("Mountain", "America/Denver"), ("Central America", "America/Guatemala"), ("Central", "America/Chicago"),
        ("Canada Central", "America/Regina"), ("SA Pacific", "America/Bogota"), ("Eastern", "America/New_York"), ("Atlantic", "America/Halifax"),
        ("SA Western", "America/La_Paz"), ("Newfoundland", "America/St_Johns"), ("E. South America", "America/Sao_Paulo"), ("Argentina", "America/Buenos_Aires"),
        ("SA Eastern", "America/Cayenne"), ("Azores", "Atlantic/Azores"), ("GMT", "Europe/London"), ("Greenwich", "Atlantic/Reykjavik"),
        ("Morocco", "Africa/Casablanca"), ("W. Europe", "Europe/Berlin"), ("Central Europe", "Europe/Budapest"), ("Romance", "Europe/Paris"),
        ("Central European", "Europe/Warsaw"), ("W. Central Africa", "Africa/Lagos"), ("GTB", "Europe/Bucharest"), ("Egypt", "Africa/Cairo"),
        ("E. Europe", "Europe/Chisinau"), ("FLE", "Europe/Kiev"), ("South Africa", "Africa/Johannesburg"), ("Israel", "Asia/Jerusalem"),
        ("Turkey", "Europe/Istanbul"), ("Russian", "Europe/Moscow"), ("Arab", "Asia/Riyadh"), ("Arabian", "Asia/Dubai"),
        ("Pakistan", "Asia/Karachi"), ("India", "Asia/Calcutta"), ("SE Asia", "Asia/Bangkok"), ("China", "Asia/Shanghai"),
        ("Singapore", "Asia/Singapore"), ("Tokyo", "Asia/Tokyo"), ("AUS Eastern", "Australia/Sydney"), ("New Zealand", "Pacific/Auckland"),
    ];
    let name = name.strip_suffix(" Standard Time")?;
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, z)| *z)
}

pub fn now() -> Wall {
    Zone::Local.wall(glib::real_time() / 1_000_000)
}

/// The day in the words of the user's language: "%A %-d %B".
pub fn format(day: i32, f: &str) -> String {
    let (y, m, d) = date(day);
    DateTime::from_utc(y, m, d, 12, 0, 0.0).and_then(|t| t.format(f)).map(Into::into).unwrap_or_default()
}

/// 9:30, 09:30 or 9:30 AM.
pub fn clock(sec: i32, h24: bool) -> String {
    let (h, m) = (sec / 3600, sec / 60 % 60);
    if h24 {
        format!("{h:02}:{m:02}")
    } else {
        format!("{}:{m:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" })
    }
}

/// What people type: "9", "930", "9:30", "21.30", "9:30 pm".
pub fn parse_clock(text: &str) -> Option<i32> {
    let t = text.trim().to_lowercase();
    let (t, pm) = match (t.strip_suffix("pm"), t.strip_suffix("am")) {
        (Some(t), _) => (t.trim().to_string(), Some(true)),
        (_, Some(t)) => (t.trim().to_string(), Some(false)),
        _ => (t, None),
    };
    let (h, m) = match t.split_once([':', '.']) {
        Some((h, m)) => (h.to_string(), m.to_string()),
        None if t.len() > 2 && t.is_ascii() => (t[..t.len() - 2].to_string(), t[t.len() - 2..].to_string()),
        None => (t, "0".into()),
    };
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    let h = match pm {
        Some(_) if !(1..=12).contains(&h) => return None,
        Some(pm) => h % 12 + if pm { 12 } else { 0 },
        None => h,
    };
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 3600 + m * 60)
}

/// Do weeks start on Sunday here? From the locale as GTK reads it, so that the
/// small month at the side agrees.
pub fn week_starts_sunday() -> bool {
    // glibc: LC_TIME is 2, the items are counted from there
    const WEEK_1STDAY: libc::nl_item = 2 << 16 | 102;
    const FIRST_WEEKDAY: libc::nl_item = 2 << 16 | 104;
    // SAFETY: the first is a number given as a pointer, the second a string of
    // one byte; both are always there in glibc
    let (first, day) = unsafe { (libc::nl_langinfo(WEEK_1STDAY) as usize as u32, *libc::nl_langinfo(FIRST_WEEKDAY) as i32) };
    // counted from a Sunday, or from a Monday
    let from = if first == 19971201 { 1 } else { 0 };
    (from + day - 1).rem_euclid(7) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(day(1970, 1, 1), 0);
        assert_eq!(day(2026, 12, 12), 20_799);
        for d in (-200_000..200_000).step_by(37) {
            let (y, m, dd) = date(d);
            assert_eq!(day(y, m, dd), d);
        }
        assert_eq!(weekday(day(2026, 12, 12)), 5);
        assert_eq!((days_in_month(2028, 2), days_in_month(2100, 2), days_in_month(2026, 12)), (29, 28, 31));
        assert_eq!((add_months(2026, 11, 3), add_months(2026, 1, -1)), ((2027, 2), (2025, 12)));
    }

    #[test]
    fn zones() {
        let ams = Zone::Named("Europe/Amsterdam".into());
        let noon = Wall::new(day(2026, 12, 12), 12, 0);
        assert_eq!(ams.convert(noon, &Zone::Utc), Wall::new(noon.day, 11, 0));
        assert_eq!(Zone::Named("America/New_York".into()).convert(Wall::new(noon.day, 20, 0), &ams), Wall::new(noon.day + 1, 2, 0));
        assert_eq!(noon.plus(-13 * 3600), Wall::new(noon.day - 1, 23, 0));
        assert_eq!(noon.plus(90_000).minus(noon), 90_000);
    }

    #[test]
    fn clocks() {
        for (t, h, m) in [("9", 9, 0), ("930", 9, 30), ("9:30", 9, 30), ("21.05", 21, 5), ("12 am", 0, 0), ("12:15pm", 12, 15), ("0:00", 0, 0)] {
            assert_eq!(parse_clock(t), Some(h * 3600 + m * 60), "{t}");
        }
        for t in ["", "x", "25", "9:75", "13 pm", "-1:00", "9:30:10", "één"] {
            assert_eq!(parse_clock(t), None, "{t}");
        }
        assert_eq!((clock(0, false), clock(13 * 3600, false), clock(13 * 3600, true)), ("12:00 AM".into(), "1:00 PM".into(), "13:00".into()));
        // the C locale, in tests
        assert!(week_starts_sunday());
    }
}
