//! Events out of their VEVENTs, and when they happen.

use crate::ics::{Component, Prop};
use crate::time::{add_months, date, day, days_in_month, weekday, Wall, Zone};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Until {
    Forever,
    /// this many times, the first one included
    Count(u32),
    /// the last day, in the event's zone
    Day(i32),
    /// the last moment
    Unix(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub freq: Freq,
    pub interval: i32,
    pub until: Until,
    /// 2MO is (2, 0), FR is (0, 4), -1SU is (-1, 6)
    pub by_day: Vec<(i32, i32)>,
    pub by_month_day: Vec<i32>,
    pub by_month: Vec<i32>,
    pub by_set_pos: Vec<i32>,
    pub week_start: i32,
}

const WEEKDAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

impl Rule {
    pub fn simple(freq: Freq, interval: i32, until: Until) -> Rule {
        Rule { freq, interval, until, by_day: vec![], by_month_day: vec![], by_month: vec![], by_set_pos: vec![], week_start: 0 }
    }

    pub fn parse(text: &str) -> Option<Rule> {
        let mut r = Rule::simple(Freq::Daily, 1, Until::Forever);
        let mut freq = None;
        for part in text.trim().split(';').filter(|p| !p.is_empty()) {
            let (k, v) = part.split_once('=')?;
            let numbers = || v.split(',').map(|n| n.trim().parse::<i32>().ok()).collect::<Option<Vec<_>>>();
            match k.to_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match v.to_uppercase().as_str() {
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        "YEARLY" => Freq::Yearly,
                        _ => return None,
                    })
                }
                "INTERVAL" => r.interval = v.parse().ok().filter(|i| (1..=10_000).contains(i))?,
                "COUNT" => r.until = Until::Count(v.parse().ok()?),
                "UNTIL" => {
                    let (w, zone) = parse_time(v)?;
                    r.until = match zone {
                        None => Until::Day(w.day),
                        Some(Zone::Utc) => Until::Unix(Zone::Utc.unix(w)),
                        Some(_) => Until::Day(w.day),
                    };
                }
                "BYDAY" => {
                    r.by_day = v
                        .split(',')
                        .map(|d| {
                            let d = d.trim();
                            let at = d.len().checked_sub(2).filter(|i| d.is_char_boundary(*i))?;
                            let n = if at == 0 { 0 } else { d[..at].parse().ok()? };
                            Some((n, WEEKDAYS.iter().position(|w| w.eq_ignore_ascii_case(&d[at..]))? as i32))
                        })
                        .collect::<Option<_>>()?
                }
                "BYMONTHDAY" => r.by_month_day = numbers()?,
                "BYMONTH" => r.by_month = numbers()?,
                "BYSETPOS" => r.by_set_pos = numbers()?,
                "WKST" => r.week_start = WEEKDAYS.iter().position(|w| w.eq_ignore_ascii_case(v))? as i32,
                // by hour, by week number...: better once than wrong
                _ => return None,
            }
        }
        r.freq = freq?;
        Some(r)
    }

    pub fn write(&self) -> String {
        let mut s = format!("FREQ={}", ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"][self.freq as usize]);
        if self.interval != 1 {
            s += &format!(";INTERVAL={}", self.interval);
        }
        match self.until {
            Until::Forever => {}
            Until::Count(n) => s += &format!(";COUNT={n}"),
            Until::Day(d) => s += &format!(";UNTIL={}", write_day(d)),
            Until::Unix(u) => s += &format!(";UNTIL={}", write_time(Zone::Utc.wall(u), &Zone::Utc)),
        }
        let join = |v: &[i32]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        if !self.by_month.is_empty() {
            s += &format!(";BYMONTH={}", join(&self.by_month));
        }
        if !self.by_month_day.is_empty() {
            s += &format!(";BYMONTHDAY={}", join(&self.by_month_day));
        }
        if !self.by_day.is_empty() {
            let d: Vec<String> = self.by_day.iter().map(|(n, d)| format!("{}{}", if *n == 0 { String::new() } else { n.to_string() }, WEEKDAYS[*d as usize])).collect();
            s += &format!(";BYDAY={}", d.join(","));
        }
        if !self.by_set_pos.is_empty() {
            s += &format!(";BYSETPOS={}", join(&self.by_set_pos));
        }
        if self.week_start != 0 {
            s += &format!(";WKST={}", WEEKDAYS[self.week_start as usize]);
        }
        s
    }

    /// The days of period `k` (0 is the one with the first day), in order.
    fn period(&self, first: i32, k: i32) -> Vec<i32> {
        let n = k * self.interval;
        let on_weekday = |d: i32| self.by_day.is_empty() || self.by_day.iter().any(|(_, w)| *w == weekday(d));
        let mut days: Vec<i32> = match self.freq {
            Freq::Daily => vec![first + n].into_iter().filter(|d| on_weekday(*d)).filter(|d| self.matches_month_day(*d)).collect(),
            Freq::Weekly => {
                let monday = first - (weekday(first) - self.week_start).rem_euclid(7) + 7 * n;
                (monday..monday + 7).filter(|d| if self.by_day.is_empty() { weekday(*d) == weekday(first) } else { on_weekday(*d) }).collect()
            }
            Freq::Monthly => {
                let (y, m, d) = date(first);
                let (y, m) = add_months(y, m, n);
                self.in_month(y, m, d)
            }
            Freq::Yearly => {
                let (y, m, d) = date(first);
                let months = if self.by_month.is_empty() { vec![m] } else { self.by_month.clone() };
                months.into_iter().filter(|m| (1..=12).contains(m)).flat_map(|m| self.in_month(y + n, m, d)).collect()
            }
        };
        if !self.by_month.is_empty() {
            days.retain(|d| self.by_month.contains(&date(*d).1));
        }
        days.sort_unstable();
        days.dedup();
        if !self.by_set_pos.is_empty() {
            let len = days.len() as i32;
            days = (0..len).filter(|i| self.by_set_pos.iter().any(|p| *p == i + 1 || *p == i - len)).map(|i| days[i as usize]).collect();
        }
        days
    }

    fn matches_month_day(&self, d: i32) -> bool {
        let (y, m, md) = date(d);
        self.by_month_day.is_empty() || self.by_month_day.iter().any(|b| *b == md || *b == md - days_in_month(y, m) - 1)
    }

    fn in_month(&self, y: i32, m: i32, same: i32) -> Vec<i32> {
        let (first, len) = (day(y, m, 1), days_in_month(y, m));
        (0..len)
            .map(|i| first + i)
            .filter(|d| {
                if self.by_day.is_empty() && self.by_month_day.is_empty() {
                    // no 31st this month: skipped
                    return *d == first + same - 1;
                }
                let i = d - first;
                let nth = |(n, w): &(i32, i32)| *w == weekday(*d) && (*n == 0 || *n == i / 7 + 1 || *n == -((len - 1 - i) / 7 + 1));
                (self.by_day.is_empty() || self.by_day.iter().any(nth)) && self.matches_month_day(*d)
            })
            .collect()
    }

    /// Plain enough for the editor to show and change.
    pub fn is_simple(&self, first: i32) -> bool {
        let (_, m, d) = date(first);
        (self.by_day.is_empty() || (self.freq == Freq::Weekly && self.by_day == [(0, weekday(first))]))
            && (self.by_month_day.is_empty() || (matches!(self.freq, Freq::Monthly | Freq::Yearly) && self.by_month_day == [d]))
            && (self.by_month.is_empty() || (self.freq == Freq::Yearly && self.by_month == [m]))
            && self.by_set_pos.is_empty()
    }
}

fn write_day(d: i32) -> String {
    let (y, m, d) = date(d);
    format!("{y:04}{m:02}{d:02}")
}

fn write_time(w: Wall, zone: &Zone) -> String {
    format!("{}T{:02}{:02}{:02}{}", write_day(w.day), w.sec / 3600, w.sec / 60 % 60, w.sec % 60, if *zone == Zone::Utc { "Z" } else { "" })
}

/// 20261212, 20261212T120000 or with a Z. The zone is None for a date.
fn parse_time(text: &str) -> Option<(Wall, Option<Zone>)> {
    let t = text.trim();
    if !t.is_ascii() || t.len() < 8 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i32>().ok();
    let (y, m, d) = (n(0..4)?, n(4..6)?, n(6..8)?);
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    let day = day(y, m, d);
    if t.len() == 8 {
        return Some((Wall { day, sec: 0 }, None));
    }
    if &t[8..9] != "T" {
        return None;
    }
    let sec = n(9..11)? * 3600 + n(11..13)? * 60 + n(13..15).unwrap_or(0).min(59);
    (0..86_400).contains(&sec).then_some((Wall { day, sec }, Some(if t.ends_with('Z') { Zone::Utc } else { Zone::Local })))
}

/// DTSTART and its kind.
fn prop_time(p: &Prop) -> Option<(Wall, Option<Zone>)> {
    let (w, z) = parse_time(&p.value)?;
    Some((w, z.map(|z| match p.param("TZID") {
        Some(id) if z == Zone::Local => Zone::Named(id.trim_start_matches('/').into()),
        _ => z,
    })))
}

/// P1DT2H, -PT15M, P2W
fn parse_duration(text: &str) -> Option<i64> {
    let t = text.trim().to_uppercase();
    let (sign, t) = match t.strip_prefix('-') {
        Some(t) => (-1, t.to_string()),
        None => (1, t.trim_start_matches('+').to_string()),
    };
    let mut total = 0i64;
    let mut n = String::new();
    for c in t.strip_prefix('P')?.chars() {
        if c.is_ascii_digit() {
            n.push(c);
        } else if c != 'T' {
            let unit = match c { 'W' => 604_800, 'D' => 86_400, 'H' => 3600, 'M' => 60, 'S' => 1, _ => return None };
            total = total.checked_add(std::mem::take(&mut n).parse::<i64>().ok()?.checked_mul(unit)?)?;
        }
    }
    Some(sign * total)
}

/// When to remind of an event, in seconds; before it is negative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reminder {
    Start(i64),
    End(i64),
    /// one moment, however often the event repeats
    At(i64),
}

impl Reminder {
    fn read(c: &Component) -> Option<Reminder> {
        // Apple's way of saying that there is none
        if c.name != "VALARM" || c.prop("ACTION").is_some_and(|a| a.value.eq_ignore_ascii_case("NONE")) {
            return None;
        }
        let t = c.prop("TRIGGER")?;
        match parse_duration(&t.value) {
            Some(s) if t.param("RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END")) => Some(Reminder::End(s)),
            Some(s) => Some(Reminder::Start(s)),
            None => prop_time(t).map(|(w, z)| Reminder::At(z.unwrap_or(Zone::Local).unix(w))),
        }
    }

    fn write(self, title: &str) -> Component {
        let length = |s: i64| format!("{}PT{}", if s < 0 { "-" } else { "" }, if s % 60 == 0 { format!("{}M", s.abs() / 60) } else { format!("{}S", s.abs()) });
        let trigger = match self {
            Reminder::Start(s) => Prop::new("TRIGGER", length(s)),
            Reminder::End(s) => Prop { params: vec![("RELATED".into(), "END".into())], ..Prop::new("TRIGGER", length(s)) },
            Reminder::At(u) => Prop { params: vec![("VALUE".into(), "DATE-TIME".into())], ..Prop::new("TRIGGER", write_time(Zone::Utc.wall(u), &Zone::Utc)) },
        };
        let mut c = Component::new("VALARM");
        c.props.extend([Prop::new("ACTION", "DISPLAY"), trigger]);
        // it has to have one
        c.set_text("DESCRIPTION", if title.is_empty() { "Event" } else { title });
        c
    }

    /// The moment, for one time the event happens.
    pub fn unix(self, o: &Occurrence) -> i64 {
        match self {
            Reminder::Start(s) => Zone::Local.unix(o.start) + s,
            Reminder::End(s) => Zone::Local.unix(o.end) + s,
            Reminder::At(u) => u,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub location: String,
    pub notes: String,
    pub all_day: bool,
    pub zone: Zone,
    /// on the clocks of `zone`; `end` is the first moment after it
    pub start: Wall,
    pub end: Wall,
    pub rule: Option<Rule>,
    /// a rule too odd for us: shown once
    pub odd_rule: bool,
    /// starts that do not happen
    pub except: Vec<Wall>,
    /// this one takes the place of the repetition that started then (in our
    /// `zone`)
    pub instead_of: Option<Wall>,
    pub reminders: Vec<Reminder>,
}

/// One time an event happens, on the clocks here.
#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    pub start: Wall,
    pub end: Wall,
    /// the start in the event's zone: what EXDATE wants
    pub original: Wall,
}

impl Occurrence {
    /// The last day it is on.
    pub fn last_day(&self) -> i32 {
        if self.end > self.start { self.end.plus(-1).day } else { self.start.day }
    }
}

impl Event {
    pub fn read(c: &Component) -> Option<Event> {
        if Event::is_cancelled(c) { None } else { Event::read_any(c) }
    }

    pub fn is_cancelled(c: &Component) -> bool {
        c.prop("STATUS").is_some_and(|s| s.value.trim().eq_ignore_ascii_case("CANCELLED"))
    }

    /// Also one that is cancelled: it still says which repetition is off.
    pub fn read_any(c: &Component) -> Option<Event> {
        if c.name != "VEVENT" {
            return None;
        }
        let (start, z) = prop_time(c.prop("DTSTART")?)?;
        let all_day = z.is_none();
        let zone = z.unwrap_or(Zone::Local);
        let there = |p: &Prop| prop_time(p).map(|(w, z)| z.filter(|_| !all_day).map_or(w, |z| z.convert(w, &zone)));
        let end = c
            .prop("DTEND")
            .and_then(there)
            .or_else(|| Some(start.plus(parse_duration(&c.prop("DURATION")?.value)?)))
            .unwrap_or(if all_day { start.plus(86_400) } else { start });
        let rule = c.prop("RRULE").map(|r| Rule::parse(&r.value));
        let except = c
            .props
            .iter()
            .filter(|p| p.name == "EXDATE")
            .flat_map(|p| p.value.split(',').map(|v| Prop { value: v.into(), ..p.clone() }).collect::<Vec<_>>())
            .filter_map(|p| there(&p))
            .collect();
        Some(Event {
            uid: c.text("UID"),
            title: c.text("SUMMARY"),
            location: c.text("LOCATION"),
            notes: c.text("DESCRIPTION"),
            all_day,
            start,
            // the end before the start, or an all-day event without days
            end: if all_day { end.max(start.plus(86_400)) } else { end.max(start) },
            odd_rule: rule == Some(None),
            rule: rule.flatten(),
            except,
            instead_of: c.prop("RECURRENCE-ID").and_then(there),
            zone,
            reminders: c.children.iter().filter_map(Reminder::read).collect(),
        })
    }

    /// Put it in `c`, leaving alone what the event does not cover.
    pub fn write(&self, c: &mut Component) {
        let time = |name: &str, w: Wall| {
            if self.all_day {
                return Prop { params: vec![("VALUE".into(), "DATE".into())], ..Prop::new(name, write_day(w.day)) };
            }
            let params = match &self.zone {
                Zone::Named(n) => vec![("TZID".into(), n.clone())],
                _ => vec![],
            };
            Prop { params, ..Prop::new(name, write_time(w, &self.zone)) }
        };
        c.name = "VEVENT".into();
        c.set("UID", Some(Prop::new("UID", crate::ics::escape(&self.uid))));
        c.set_text("SUMMARY", &self.title);
        c.set_text("LOCATION", &self.location);
        c.set_text("DESCRIPTION", &self.notes);
        c.set("DTSTART", Some(time("DTSTART", self.start)));
        c.set("DURATION", None);
        c.set("DTEND", Some(time("DTEND", self.end)));
        if !self.odd_rule {
            c.set("RRULE", self.rule.as_ref().map(|r| Prop::new("RRULE", r.write())));
        }
        c.set("EXDATE", None);
        c.props.extend(self.except.iter().map(|w| time("EXDATE", *w)));
        // theirs stay as they are (sounds, who to mail) when nothing changed
        if c.children.iter().filter_map(Reminder::read).collect::<Vec<_>>() != self.reminders {
            c.children.retain(|a| a.name != "VALARM");
            c.children.extend(self.reminders.iter().map(|r| r.write(&self.title)));
        }
    }

    /// When it happens, as far as it touches the days `from..to` here.
    /// `moved` are the starts other events take the place of.
    pub fn occurrences(&self, from: i32, to: i32, moved: &[Wall]) -> Vec<Occurrence> {
        let length = self.end.minus(self.start);
        let local = |w: Wall| if self.all_day { w } else { self.zone.convert(w, &Zone::Local) };
        let place = |w: Wall| {
            let start = local(w);
            // the clocks here may jump while it is on
            let end = local(w.plus(length)).max(start);
            Occurrence { start, end, original: w }
        };
        let seen = |o: &Occurrence| o.start.day < to && o.last_day() >= from;
        let Some(rule) = &self.rule else { return Some(place(self.start)).filter(seen).into_iter().collect() };
        let mut out = Vec::new();
        let mut count = 0u32;
        // a day around it: the zones
        let last = to + 2;
        for k in 0..60_000 {
            let mut days = rule.period(self.start.day, k);
            if k == 0 && !days.contains(&self.start.day) {
                // the first is always one
                days.insert(0, self.start.day);
                days.sort_unstable();
            }
            let period_start = match rule.freq {
                Freq::Daily => self.start.day + k * rule.interval,
                Freq::Weekly => self.start.day + 7 * k * rule.interval - 6,
                Freq::Monthly => self.start.day + 28 * k * rule.interval - 31,
                Freq::Yearly => self.start.day + 365 * k * rule.interval - 366,
            };
            for d in days.into_iter().filter(|d| *d >= self.start.day) {
                let w = Wall { day: d, sec: self.start.sec };
                count += 1;
                let over = match rule.until {
                    Until::Forever => false,
                    Until::Count(n) => count > n,
                    Until::Day(u) => d > u,
                    Until::Unix(u) => if self.all_day { d > Zone::Utc.wall(u).day } else { self.zone.unix(w) > u },
                };
                if over || d > last {
                    return out;
                }
                // far in the past: no need to ask the zones
                if (d as i64) < from as i64 - length / 86_400 - 3 || self.except.contains(&w) || moved.contains(&w) {
                    continue;
                }
                out.extend(Some(place(w)).filter(seen));
            }
            if period_start > last {
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ics;

    fn event(lines: &str) -> Event {
        let c = ics::parse(&format!("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nSUMMARY:x\n{lines}\nEND:VEVENT\nEND:VCALENDAR")).unwrap();
        Event::read(&c.children[0]).unwrap()
    }

    /// Start days as month*100+day.
    fn days(e: &Event, from: (i32, i32, i32), to: (i32, i32, i32)) -> Vec<i32> {
        e.occurrences(day(from.0, from.1, from.2), day(to.0, to.1, to.2), &[]).iter().map(|o| date(o.start.day)).map(|(_, m, d)| m * 100 + d).collect()
    }

    const ALL: [(i32, i32, i32); 2] = [(2026, 1, 1), (2027, 1, 1)];

    fn rule(start: &str, r: &str) -> Vec<i32> {
        days(&event(&format!("DTSTART;VALUE=DATE:{start}\nRRULE:{r}")), ALL[0], ALL[1])
    }

    #[test]
    fn single_events() {
        let e = event("DTSTART:20261212T093000\nDTEND:20261212T103000");
        assert_eq!((e.all_day, e.start, e.end.minus(e.start)), (false, Wall::new(day(2026, 12, 12), 9, 30), 3600));
        assert_eq!(event("DTSTART:20261212T093000\nDURATION:PT1H30M").end.minus(e.start), 5400);
        // three days, seen from the middle one
        let e = event("DTSTART;VALUE=DATE:20261211\nDTEND;VALUE=DATE:20261214");
        assert_eq!(days(&e, (2026, 12, 12), (2026, 12, 13)), [1211]);
        assert!(days(&e, (2026, 12, 14), (2026, 12, 15)).is_empty());
        assert_eq!(event("DTSTART;VALUE=DATE:20261211").end.day, day(2026, 12, 12));
        // ends at midnight: not on the next day
        let e = event("DTSTART:20261211T220000\nDTEND:20261212T000000");
        assert!(days(&e, (2026, 12, 12), (2026, 12, 13)).is_empty());
    }

    #[test]
    fn reminders() {
        let a = |t: &str| event(&format!("DTSTART:20261212T093000Z\nBEGIN:VALARM\nACTION:AUDIO\nTRIGGER{t}\nEND:VALARM")).reminders;
        assert_eq!(a(":-PT15M"), [Reminder::Start(-900)]);
        assert_eq!(a(";RELATED=END:PT0S"), [Reminder::End(0)]);
        assert_eq!(a(";VALUE=DATE-TIME:20261212T080000Z"), [Reminder::At(1_797_062_400)]);
        assert!(a(":soon").is_empty());
        // written and read again; unchanged ones are left alone
        let mut e = event("DTSTART:20261212T093000Z\nBEGIN:VALARM\nACTION:AUDIO\nX-SOUND:bell\nTRIGGER:-PT15M\nEND:VALARM");
        let mut c = Component::new("VEVENT");
        e.write(&mut c);
        assert_eq!(Event::read(&c).unwrap().reminders, e.reminders);
        c.children[0].props.push(Prop::new("X-SOUND", "bell"));
        e.write(&mut c);
        assert!(c.children[0].prop("X-SOUND").is_some());
        e.reminders = vec![Reminder::Start(32_400), Reminder::End(-30), Reminder::At(1_797_062_400)];
        e.write(&mut c);
        assert_eq!(Event::read(&c).unwrap().reminders, e.reminders);
        assert!(c.children[0].prop("X-SOUND").is_none());
    }

    #[test]
    fn repeating() {
        assert_eq!(rule("20260130", "FREQ=DAILY;COUNT=3"), [130, 131, 201]);
        assert_eq!(rule("20260101", "FREQ=DAILY;INTERVAL=2;UNTIL=20260106"), [101, 103, 105]);
        assert_eq!(rule("20260105", "FREQ=WEEKLY;BYDAY=MO,WE;COUNT=4"), [105, 107, 112, 114]);
        assert_eq!(rule("20260107", "FREQ=WEEKLY;BYDAY=MO,WE;COUNT=3"), [107, 112, 114]);
        assert_eq!(rule("20260105", "FREQ=WEEKLY;INTERVAL=2;COUNT=3"), [105, 119, 202]);
        // months without a 31st have none
        assert_eq!(rule("20260131", "FREQ=MONTHLY;COUNT=4"), [131, 331, 531, 731]);
        // the second Tuesday, the last Friday, the last day, the last weekday
        assert_eq!(rule("20260113", "FREQ=MONTHLY;BYDAY=2TU;COUNT=3"), [113, 210, 310]);
        assert_eq!(rule("20260130", "FREQ=MONTHLY;BYDAY=-1FR;COUNT=3"), [130, 227, 327]);
        assert_eq!(rule("20260131", "FREQ=MONTHLY;BYMONTHDAY=-1;COUNT=3"), [131, 228, 331]);
        assert_eq!(rule("20260130", "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=3"), [130, 227, 331]);
        // Thanksgiving; 29 February
        assert_eq!(rule("20201126", "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH"), [1126]);
        let leap = event("DTSTART;VALUE=DATE:20240229\nRRULE:FREQ=YEARLY");
        assert!(days(&leap, ALL[0], ALL[1]).is_empty());
        assert_eq!(days(&leap, (2028, 1, 1), (2029, 1, 1)), [229]);
        // long ago, every day
        assert_eq!(days(&event("DTSTART;VALUE=DATE:19700101\nRRULE:FREQ=DAILY"), (2026, 12, 12), (2026, 12, 14)), [1212, 1213]);
    }

    #[test]
    fn exceptions_and_moves() {
        let e = event("DTSTART:20260105T090000\nRRULE:FREQ=DAILY;COUNT=4\nEXDATE:20260106T090000,20260108T090000");
        assert_eq!(days(&e, ALL[0], ALL[1]), [105, 107]);
        let moved = [Wall::new(day(2026, 1, 7), 9, 0)];
        assert_eq!(e.occurrences(day(2026, 1, 1), day(2027, 1, 1), &moved).len(), 1);
        let odd = event("DTSTART:20260105T090000\nRRULE:FREQ=HOURLY");
        assert!(odd.odd_rule && days(&odd, ALL[0], ALL[1]) == [105]);
    }

    #[test]
    fn across_summer_time() {
        // nine o'clock stays nine o'clock in its own zone
        let e = event("DTSTART;TZID=Europe/Amsterdam:20260327T090000\nDTEND;TZID=Europe/Amsterdam:20260327T100000\nRRULE:FREQ=DAILY;COUNT=4");
        let o = e.occurrences(day(2026, 3, 1), day(2026, 5, 1), &[]);
        let utc: Vec<i64> = o.iter().map(|o| e.zone.unix(o.original) % 86_400 / 3600).collect();
        assert_eq!(utc, [8, 8, 7, 7]);
    }

    #[test]
    fn ends_across_summer_time() {
        // the clocks jump during these, in one of the two zones: both ends
        // are the moments the file says
        for e in [
            event("DTSTART;TZID=Europe/Amsterdam:20260328T230000\nDTEND;TZID=Europe/Amsterdam:20260329T060000"),
            event("DTSTART:20260328T230000Z\nDTEND:20260329T050000Z"),
        ] {
            let o = e.occurrences(day(2026, 3, 1), day(2026, 5, 1), &[]).remove(0);
            assert_eq!((Zone::Local.unix(o.start), Zone::Local.unix(o.end)), (e.zone.unix(e.start), e.zone.unix(e.end)));
        }
        // the hour that comes twice: never an end before the start
        let o = event("DTSTART:20261025T003000Z\nDTEND:20261025T011500Z").occurrences(day(2026, 10, 1), day(2026, 11, 1), &[]).remove(0);
        assert!(o.end >= o.start);
    }

    #[test]
    fn writing() {
        let file = "DTSTART;TZID=Europe/Amsterdam:20260105T090000\nDTEND;TZID=Europe/Amsterdam:20260105T100000\nRRULE:FREQ=MONTHLY;INTERVAL=2;UNTIL=20261231T225959Z;BYDAY=-1FR,2MO;WKST=SU\nEXDATE;TZID=Europe/Amsterdam:20260130T090000\nX-KEEP:me";
        let mut c = ics::parse(&format!("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nSUMMARY:x\n{file}\nEND:VEVENT\nEND:VCALENDAR")).unwrap().children.remove(0);
        let e = Event::read(&c).unwrap();
        e.write(&mut c);
        assert_eq!(Event::read(&c).unwrap(), e);
        assert_eq!(c.text("X-KEEP"), "me");
        assert_eq!(c.prop("RRULE").unwrap().value, "FREQ=MONTHLY;INTERVAL=2;UNTIL=20261231T225959Z;BYDAY=-1FR,2MO;WKST=SU");
    }

    #[test]
    fn simple_rules() {
        let d = day(2026, 12, 12);
        let simple = |r: &str| Rule::parse(r).unwrap().is_simple(d);
        assert!(simple("FREQ=WEEKLY;BYDAY=SA") && simple("FREQ=YEARLY;BYMONTH=12;BYMONTHDAY=12") && simple("FREQ=DAILY;INTERVAL=3"));
        assert!(!simple("FREQ=WEEKLY;BYDAY=SA,SU") && !simple("FREQ=MONTHLY;BYDAY=2SA"));
    }

    #[test]
    fn nonsense() {
        assert!(Rule::parse("FREQ=DAILY;INTERVAL=0").is_none());
        assert!(Rule::parse("COUNT=3").is_none());
        assert!(Rule::parse("FREQ=WEEKLY;BYDAY=é").is_none());
        assert!(parse_time("20261340").is_none() && parse_time("20260230T000000").is_none() && parse_time("20260228T990000").is_none());
        // can never match: ends
        assert!(rule("20260101", "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30") == [101]);
    }
}
