//! Reminders: a service of the user's session (`splash-calendar
//! --reminders`, without a window) that tells the desktop's notification
//! service when an event is near. What came up while the computer was off or
//! nobody was logged in comes at the next login, if it is not over by then.

use crate::event::{Event, Occurrence, Reminder};
use crate::store::{self, Store};
use crate::time::{self, Wall, Zone};
use crate::APP_ID;
use gtk::{gio, gio::prelude::*, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const SNOOZE: i64 = 600;
const WEEK: i64 = 604_800;
/// Further away than this from its event, a reminder is a mistake.
const FARTHEST: i64 = 366 * 86_400;

#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub unix: i64,
    pub title: String,
    pub location: String,
    pub all_day: bool,
    pub start: Wall,
    /// when the event is over
    pub end: i64,
}

/// The reminders after `after`, up to `until`, the first one first.
pub fn due(store: &Store, after: i64, until: i64) -> Vec<Due> {
    let day = |u: i64| Zone::Local.wall(u).day;
    let days = |e: &Event| {
        let length = e.end.minus(e.start);
        let far = |r: &Reminder| match r {
            Reminder::Start(s) => Some((*s, *s)),
            Reminder::End(s) => Some((*s, *s + length)),
            // the first time of the event carries it
            Reminder::At(_) => None,
        };
        let all: Vec<(i64, i64)> = e.reminders.iter().filter_map(far).filter(|(a, b)| a.abs() < FARTHEST && b.abs() < FARTHEST).collect();
        let once = e.reminders.iter().any(|r| matches!(r, Reminder::At(u) if (after + 1..=until).contains(u))).then_some((e.start.day - 1, e.start.day + 2));
        // one day more: the zones
        let near = all.iter().map(|x| x.0).min().zip(all.iter().map(|x| x.1).max()).map(|(least, most)| (day(after - most) - 1, day(until - least) + 2));
        match (once, near) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        }
    };
    let mut out: Vec<Due> = Vec::new();
    for s in store.list(days) {
        let o: &Occurrence = &s.when;
        for r in &s.event.reminders {
            let unix = r.unix(o);
            if unix > after && unix <= until {
                let d = Due { unix, title: s.event.title.clone(), location: s.event.location.clone(), all_day: s.event.all_day, start: o.start, end: Zone::Local.unix(o.end) };
                let same = |x: &Due| x.unix == d.unix && x.title == d.title && (x.start == d.start || matches!(r, Reminder::At(_)));
                if !out.iter().any(same) {
                    out.push(d);
                }
            }
        }
    }
    out.sort_by_key(|d| d.unix);
    out
}

/// "Tomorrow, 10:00" and the place; markup, as the body of a notification is.
pub fn text(d: &Due, now: Wall, h24: bool) -> String {
    let day = match d.start.day - now.day {
        0 => "Today".to_string(),
        1 => "Tomorrow".into(),
        -1 => "Since yesterday".into(),
        _ => time::format(d.start.day, "%A %-d %B"),
    };
    let mut t = if d.all_day { day } else if d.start.day == now.day { time::clock(d.start.sec, h24) } else { format!("{day}, {}", time::clock(d.start.sec, h24)) };
    if !d.location.is_empty() {
        t += &format!("\n{}", d.location);
    }
    glib::markup_escape_text(&t).into()
}

struct Service {
    bus: gio::DBusConnection,
    store: RefCell<Store>,
    /// reminders up to here are done
    done: RefCell<i64>,
    /// asked to come again
    snoozed: RefCell<Vec<Due>>,
    shown: RefCell<HashMap<u32, Due>>,
}

pub fn serve() -> glib::ExitCode {
    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("splash-calendar: no session bus: {e}");
            return glib::ExitCode::FAILURE;
        }
    };
    let now = now();
    // the first time there is nothing to catch up on
    let done = std::fs::read_to_string(state_file()).ok().and_then(|t| t.trim().parse().ok()).filter(|t| *t <= now).unwrap_or(now).max(now - WEEK);
    let s = Rc::new(Service { bus, store: RefCell::new(Store::open(&store::default_dir()).0), done: RefCell::new(done), snoozed: RefCell::default(), shown: RefCell::default() });
    let weak = Rc::downgrade(&s);
    s.bus.signal_subscribe(Some(NAME), Some(NAME), None, Some(PATH), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, signal, args| {
        let (Some(s), Some(id)) = (weak.upgrade(), args.try_child_value(0).and_then(|v| v.get::<u32>())) else { return };
        match signal {
            "ActionInvoked" if args.child_value(1).str() == Some("snooze") => {
                if let Some(d) = s.shown.borrow_mut().remove(&id) {
                    s.snoozed.borrow_mut().push(Due { unix: self::now() + SNOOZE, ..d });
                }
            }
            "NotificationClosed" => {
                // the action comes first
                s.shown.borrow_mut().remove(&id);
            }
            _ => {}
        }
    });
    s.tick();
    crate::sync::serve();
    glib::MainLoop::new(None, false).run();
    glib::ExitCode::SUCCESS
}

impl Service {
    fn tick(self: &Rc<Self>) {
        let wait = self.work();
        let this = self.clone();
        // at most a minute: the clock may jump, the computer may sleep, the
        // calendars may change
        glib::timeout_add_local_once(Duration::from_millis(wait.clamp(200, 60_000) as u64), move || this.tick());
    }

    /// Show what is due; the milliseconds until the next.
    fn work(&self) -> i64 {
        // nobody to tell yet: the desktop is starting
        let there = self.bus.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", Some(&(NAME,).to_variant()), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE);
        if !there.is_ok_and(|v| v.get::<(bool,)>() == Some((true,))) {
            return 10_000;
        }
        if self.store.borrow().is_outdated() {
            self.store.replace(Store::open(&store::default_dir()).0);
        }
        let now = now();
        // set back: do not wait for the old time to come again
        let after = (*self.done.borrow()).min(now);
        let (come, next): (Vec<Due>, Vec<Due>) = due(&self.store.borrow(), after, now + 120).into_iter().partition(|d| d.unix <= now);
        let again: Vec<Due> = {
            let mut s = self.snoozed.borrow_mut();
            let (a, b) = s.drain(..).partition(|d| d.unix <= now);
            *s = b;
            a
        };
        for d in come.into_iter().filter(|d| d.end > now || d.unix > now - 600).chain(again) {
            self.show(d);
        }
        if now != *self.done.borrow() {
            self.done.replace(now);
            let f = state_file();
            if let Err(e) = f.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&f, now.to_string())) {
                eprintln!("splash-calendar: {}: {e}", f.display());
            }
        }
        let first = next.iter().map(|d| d.unix).chain(self.snoozed.borrow().iter().map(|d| d.unix)).min();
        first.map_or(60_000, |u| u * 1000 - glib::real_time() / 1000)
    }

    fn show(&self, d: Due) {
        let title = if d.title.trim().is_empty() { "Event" } else { d.title.trim() };
        let args = message(title, &text(&d, time::now(), crate::gui::h24()));
        match self.bus.call_sync(Some(NAME), PATH, NAME, "Notify", Some(&args), None, gio::DBusCallFlags::NO_AUTO_START, 5000, gio::Cancellable::NONE) {
            Ok(r) => {
                if let Some((id,)) = r.get::<(u32,)>() {
                    self.shown.borrow_mut().insert(id, d);
                }
            }
            Err(e) => eprintln!("splash-calendar: the reminder of “{title}” was not shown: {e}"),
        }
    }
}

/// What Notify is called with.
fn message(title: &str, body: &str) -> glib::Variant {
    let hints = HashMap::from([("desktop-entry", APP_ID.to_variant()), ("category", "x-calendar.reminder".to_variant())]);
    // no "default" action: then the desktop opens the app
    ("Calendar", 0u32, "", title, body, vec!["snooze", "Again in 10 Minutes"], hints, -1i32).to_variant()
}

fn now() -> i64 {
    glib::real_time() / 1_000_000
}

fn state_file() -> PathBuf {
    glib::user_state_dir().join("splash-calendar").join("reminded")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::day;

    #[test]
    fn message_has_the_type_of_notify() {
        assert_eq!(message("a", "b").type_().as_str(), "(susssasa{sv}i)");
    }

    #[test]
    fn what_is_due() {
        let dir = std::env::temp_dir().join(format!("splash-remind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let event = |uid: &str, lines: &str, triggers: &[&str]| format!("BEGIN:VEVENT\nUID:{uid}\nSUMMARY:{uid}\n{lines}\n{}END:VEVENT\n", triggers.iter().map(|t| format!("BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER{t}\nEND:VALARM\n")).collect::<String>());
        let file = |hidden: &str, e: String| format!("BEGIN:VCALENDAR\n{hidden}{e}END:VCALENDAR\n");
        std::fs::write(
            dir.join("a.ics"),
            file("", [
                event("daily", "DTSTART:20200101T100000\nDTEND:20200101T110000\nRRULE:FREQ=DAILY", &[":-PT15M", ":-PT15M"]),
                event("week-before", "DTSTART;VALUE=DATE:20261219", &[":-PT9540M"]),
                event("at-the-end", "DTSTART:20261210T080000\nDTEND:20261212T120000", &[";RELATED=END:PT0S"]),
                event("once", "DTSTART:20261201T080000\nRRULE:FREQ=DAILY;COUNT=2", &[";VALUE=DATE-TIME:20261212T130000"]),
                event("silent", "DTSTART:20261212T100000", &[]),
                event("absurd", "DTSTART:20261212T100000", &[":-P9999999W"]),
            ].concat()),
        ).unwrap();
        std::fs::write(dir.join("b.ics"), file("X-SPLASHOS-HIDDEN:1\n", event("hidden", "DTSTART:20261212T100000", &[":PT0S"]))).unwrap();
        let s = Store::open(&dir).0;
        std::fs::remove_dir_all(&dir).unwrap();
        let at = |h, m| Zone::Local.unix(Wall::new(day(2026, 12, 12), h, m));
        let names = |a, b| due(&s, a, b).into_iter().map(|d| (d.title, d.unix)).collect::<Vec<_>>();
        assert_eq!(names(at(0, 0), at(23, 59)), [("week-before".into(), at(9, 0)), ("daily".into(), at(9, 45)), ("at-the-end".to_string(), at(12, 0)), ("once".into(), at(13, 0))]);
        // the moment itself belongs to one of two ranges next to each other
        assert_eq!(names(at(9, 30), at(9, 45)).len() + names(at(9, 45), at(10, 0)).len(), 1);

        let d = due(&s, at(9, 40), at(9, 50)).remove(0);
        assert_eq!(text(&d, Wall::new(day(2026, 12, 12), 9, 45), true), "10:00");
        let d = Due { location: "Café <1> & co".into(), ..d };
        assert_eq!(text(&d, Wall::new(day(2026, 12, 11), 9, 45), false), "Tomorrow, 10:00 AM\nCafé &lt;1&gt; &amp; co");
    }
}
