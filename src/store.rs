//! The calendars: a folder with an iCalendar file for each. The window and the
//! service that syncs both write them: who saves takes along what changed on
//! disk in the meantime.

use crate::event::{Event, Occurrence};
use crate::ics::{self, Component, Prop};
use crate::time::{Wall, Zone};
use gtk::glib;
use std::collections::{HashMap, HashSet};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const COLORS: [&str; 8] = ["#3584e4", "#2ec27e", "#e5a50a", "#ff7800", "#e01b24", "#c061cb", "#986a44", "#5e5c64"];

/// Of calendars of an online account: which account (its id in Settings), which
/// of its calendars, and whether it can only be read.
pub const ACCOUNT: &str = "X-SPLASHOS-ACCOUNT";
pub const SOURCE: &str = "X-SPLASHOS-SOURCE";
pub const READ_ONLY: &str = "X-SPLASHOS-READONLY";

pub struct Calendar {
    pub path: PathBuf,
    pub(crate) root: Component,
    /// as it was in the file when we last read or wrote it
    base: Component,
    /// the VEVENTs: their place in the file, and what is in them
    events: Vec<(usize, Event)>,
    /// repetitions that do not happen: (UID, the zone, the start)
    cancelled: Vec<(String, Zone, Wall)>,
    written: Option<SystemTime>,
}

/// An event on some day, with what is needed to find it back.
#[derive(Clone, Debug)]
pub struct Shown {
    pub calendar: usize,
    pub index: usize,
    pub event: Event,
    pub when: Occurrence,
}

pub struct Store {
    dir: PathBuf,
    pub calendars: Vec<Calendar>,
}

pub fn default_dir() -> PathBuf {
    glib::user_data_dir().join("splash-calendar")
}

/// While it is there nobody else writes in the folder.
pub(crate) fn lock(dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".lock"))?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(f)
}

/// Things with the same key belong together: an event and its changed days.
fn key(c: &Component) -> String {
    let id = c.text(if c.name == "VTIMEZONE" { "TZID" } else { "UID" });
    if !id.is_empty() {
        return format!("{} {id}", c.name);
    }
    let mut out = String::new();
    c.write(&mut out);
    out
}

/// `mine`, with what `theirs` changed since `base`. What both changed is mine.
fn merge(base: &Component, mine: &Component, theirs: &Component) -> Component {
    fn changed<T: PartialEq>(base: &[T], mine: &[T], theirs: &[T], key: impl Fn(&T) -> String) -> HashSet<String> {
        let groups = |l: &[T]| {
            let mut m: HashMap<String, Vec<usize>> = HashMap::new();
            l.iter().enumerate().for_each(|(i, x)| m.entry(key(x)).or_default().push(i));
            m
        };
        let (b, m, t) = (groups(base), groups(mine), groups(theirs));
        let same = |k: &String, a: &HashMap<String, Vec<usize>>, al: &[T], c: &HashMap<String, Vec<usize>>, cl: &[T]| {
            let (x, y) = (a.get(k).map_or(&[][..], |v| v), c.get(k).map_or(&[][..], |v| v));
            x.len() == y.len() && x.iter().zip(y).all(|(i, j)| al[*i] == cl[*j])
        };
        b.keys().chain(t.keys()).filter(|k| !same(k, &b, base, &t, theirs) && same(k, &b, base, &m, mine)).cloned().collect()
    }
    let mut out = mine.clone();
    let props = changed(&base.props, &mine.props, &theirs.props, |p| p.name.clone());
    out.props.retain(|p| !props.contains(&p.name));
    out.props.extend(theirs.props.iter().filter(|p| props.contains(&p.name)).cloned());
    let children = changed(&base.children, &mine.children, &theirs.children, key);
    out.children.retain(|c| !children.contains(&key(c)));
    out.children.extend(theirs.children.iter().filter(|c| children.contains(&key(c))).cloned());
    out
}

pub(crate) fn empty() -> Component {
    let mut root = Component::new("VCALENDAR");
    root.props.push(Prop::new("VERSION", "2.0"));
    root.props.push(Prop::new("PRODID", "-//SplashOS//Calendar//EN"));
    root
}

impl Calendar {
    pub(crate) fn new(path: PathBuf, root: Component) -> Calendar {
        let mut c = Calendar { path, root, base: Component::default(), events: Vec::new(), cancelled: Vec::new(), written: None };
        c.index();
        c
    }

    pub(crate) fn read(path: &Path) -> Result<Calendar, String> {
        let written = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let root = ics::parse(&String::from_utf8_lossy(&bytes))?;
        let mut c = Calendar { path: path.into(), base: root.clone(), root, events: Vec::new(), cancelled: Vec::new(), written };
        c.index();
        Ok(c)
    }

    fn index(&mut self) {
        self.events = self.root.children.iter().enumerate().filter_map(|(i, c)| Some((i, Event::read(c)?))).collect();
        self.cancelled = self.root.children.iter().filter(|c| Event::is_cancelled(c)).filter_map(Event::read_any).filter_map(|e| Some((e.uid, if e.all_day { Zone::Local } else { e.zone }, e.instead_of?))).collect();
    }

    pub fn name(&self) -> String {
        Some(self.root.text("X-WR-CALNAME")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned())
    }

    /// Always #rrggbb: it ends up in a style sheet.
    pub fn color(&self) -> String {
        let c = self.root.text("X-APPLE-CALENDAR-COLOR");
        match c.get(..7) {
            Some(c) if c.starts_with('#') && c[1..].chars().all(|c| c.is_ascii_hexdigit()) => c.to_string(),
            _ => COLORS[0].into(),
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.root.text("X-SPLASHOS-HIDDEN") == "1"
    }

    /// The id of the account it is synced with, or empty.
    pub fn account(&self) -> String {
        self.root.text(ACCOUNT)
    }

    pub fn source(&self) -> String {
        self.root.text(SOURCE)
    }

    pub fn is_read_only(&self) -> bool {
        self.root.text(READ_ONLY) == "1"
    }

    /// From now on it is only here.
    pub(crate) fn detach(&mut self) {
        [ACCOUNT, SOURCE, READ_ONLY].iter().for_each(|p| self.root.set(p, None));
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        self.root.write(&mut out);
        out
    }

    fn save(&mut self) -> Result<(), String> {
        let dir = self.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let _lock = lock(&dir).map_err(|e| format!("The calendar could not be saved: {e}"))?;
        if let Some(disk) = Calendar::read(&self.path).ok().filter(|d| d.root != self.base) {
            self.root = merge(&self.base, &self.root, &disk.root);
        }
        self.write()
    }

    /// Without a look at what is there, for who has the lock.
    pub(crate) fn write(&mut self) -> Result<(), String> {
        self.index();
        let tmp = self.path.with_extension("ics.new");
        let write = || {
            std::fs::write(&tmp, self.text())?;
            std::fs::rename(&tmp, &self.path)?;
            std::fs::metadata(&self.path)?.modified()
        };
        self.written = Some(write().map_err(|e| format!("The calendar could not be saved: {e}"))?);
        self.base = self.root.clone();
        Ok(())
    }
}

impl Store {
    /// Every calendar of the folder, and what could not be read.
    pub fn open(dir: &Path) -> (Store, Vec<String>) {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "ics")).collect()).unwrap_or_default();
        paths.sort();
        let mut s = Store { dir: dir.into(), calendars: Vec::new() };
        let mut errors = Vec::new();
        for p in paths {
            match Calendar::read(&p) {
                Ok(c) => s.calendars.push(c),
                // the file stays: it may be repaired
                Err(e) => errors.push(format!("{}: {e}", p.file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        if s.calendars.is_empty() {
            let mut root = empty();
            root.set_text("X-WR-CALNAME", "Personal");
            let path = s.free_path("personal");
            s.calendars.push(Calendar::new(path, root));
        }
        (s, errors)
    }

    /// Did another program (a sync tool) write one of the files?
    pub fn is_outdated(&self) -> bool {
        let files = std::fs::read_dir(&self.dir).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|e| e == "ics")).count()).unwrap_or(0);
        self.calendars.iter().any(|c| c.written.is_some() && std::fs::metadata(&c.path).and_then(|m| m.modified()).ok() != c.written) || files > self.calendars.iter().filter(|c| c.written.is_some()).count()
    }

    pub(crate) fn free_path(&self, name: &str) -> PathBuf {
        let clean: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
        let clean = clean.trim_matches('-');
        let base = if clean.is_empty() { "calendar" } else { clean };
        (1..).map(|i| self.dir.join(if i == 1 { format!("{base}.ics") } else { format!("{base}-{i}.ics") })).find(|p| !p.exists() && !self.calendars.iter().any(|c| c.path == *p)).expect("a free name")
    }

    /// What is on from day `from` until before `to`, in order.
    pub fn shown(&self, from: i32, to: i32) -> Vec<Shown> {
        let mut out = self.list(|_| Some((from, to)));
        out.sort_by(|a, b| (a.when.start.day, !a.event.all_day, a.when.start.sec, &a.event.title).cmp(&(b.when.start.day, !b.event.all_day, b.when.start.sec, &b.event.title)));
        out
    }

    /// The events of calendars that are not hidden, on the days `range` gives
    /// for each.
    pub fn list(&self, range: impl Fn(&Event) -> Option<(i32, i32)>) -> Vec<Shown> {
        let mut out = Vec::new();
        for (ci, c) in self.calendars.iter().enumerate().filter(|(_, c)| !c.is_hidden()) {
            for (index, e) in &c.events {
                let Some((from, to)) = range(e) else { continue };
                let moved: Vec<Wall> = if e.rule.is_some() {
                    let changed = c.events.iter().filter(|(_, o)| o.uid == e.uid).filter_map(|(_, o)| Some(if o.all_day || e.all_day { o.instead_of? } else { o.zone.convert(o.instead_of?, &e.zone) }));
                    let off = c.cancelled.iter().filter(|(uid, ..)| *uid == e.uid).map(|(_, zone, w)| if e.all_day { *w } else { zone.convert(*w, &e.zone) });
                    changed.chain(off).collect()
                } else {
                    Vec::new()
                };
                out.extend(e.occurrences(from, to, &moved).into_iter().map(|when| Shown { calendar: ci, index: *index, event: e.clone(), when }));
            }
        }
        out
    }

    /// Write the event over the one at `old`, or add it.
    pub fn put(&mut self, calendar: usize, old: Option<(usize, usize)>, event: &Event) -> Result<(), String> {
        let stamp = glib::DateTime::now_utc().and_then(|t| t.format("%Y%m%dT%H%M%SZ")).map(String::from).unwrap_or_default();
        let finish = |c: &mut Component| {
            event.write(c);
            c.set("DTSTAMP", Some(Prop::new("DTSTAMP", stamp.clone())));
            c.set("LAST-MODIFIED", Some(Prop::new("LAST-MODIFIED", stamp.clone())));
        };
        match old {
            Some((from, index)) if from == calendar => finish(&mut self.calendars[from].root.children[index]),
            Some((from, index)) => {
                // with the changed repetitions that belong to it; first into
                // the new file, so that a full disk loses nothing
                finish(&mut self.calendars[from].root.children[index]);
                let mine = |c: &Component| c.name == "VEVENT" && c.text("UID") == event.uid;
                let moving: Vec<Component> = self.calendars[from].root.children.iter().filter(|c| mine(c)).cloned().collect();
                self.calendars[calendar].root.children.extend(moving);
                self.calendars[calendar].save()?;
                self.calendars[from].root.children.retain(|c| !mine(c));
                return self.calendars[from].save();
            }
            None => {
                let mut c = Component::new("VEVENT");
                finish(&mut c);
                self.calendars[calendar].root.children.push(c);
            }
        }
        self.calendars[calendar].save()
    }

    /// Take out the whole event, or only the time that started at `once`.
    pub fn remove(&mut self, s: &Shown, only_this: bool) -> Result<(), String> {
        let c = &mut self.calendars[s.calendar];
        let uid = s.event.uid.clone();
        if !only_this {
            let mut i = 0;
            c.root.children.retain(|e| {
                i += 1;
                // without a UID there is nothing else that belongs to it
                i - 1 != s.index && (uid.is_empty() || e.name != "VEVENT" || e.text("UID") != uid)
            });
            return c.save();
        }
        let master = if s.event.rule.is_some() { Some(s.index) } else { c.events.iter().find(|(_, e)| e.uid == uid && e.rule.is_some()).map(|(i, _)| *i) };
        if let Some(i) = master {
            let component = &mut c.root.children[i];
            if let Some(mut e) = Event::read(component) {
                e.except.push(s.event.instead_of.map_or(s.when.original, |w| if e.all_day { w } else { s.event.zone.convert(w, &e.zone) }));
                e.write(component);
            }
        }
        if s.event.rule.is_none() {
            c.root.children.remove(s.index);
        }
        c.save()
    }

    pub fn set_hidden(&mut self, i: usize, hidden: bool) -> Result<(), String> {
        self.calendars[i].root.set_text("X-SPLASHOS-HIDDEN", if hidden { "1" } else { "" });
        self.calendars[i].save()
    }

    pub fn rename(&mut self, i: usize, name: &str, color: &str) -> Result<(), String> {
        self.calendars[i].root.set_text("X-WR-CALNAME", name);
        self.calendars[i].root.set_text("X-APPLE-CALENDAR-COLOR", color);
        self.calendars[i].save()
    }

    /// A new calendar, with the events of `content` when there are.
    pub fn add(&mut self, name: &str, color: &str, content: Option<Component>) -> Result<usize, String> {
        let mut root = content.unwrap_or_else(empty);
        root.set_text("X-WR-CALNAME", name);
        root.set_text("X-APPLE-CALENDAR-COLOR", color);
        root.set("X-SPLASHOS-HIDDEN", None);
        let mut c = Calendar::new(self.free_path(name), root);
        // of another computer, when it was exported there
        c.detach();
        c.save()?;
        self.calendars.push(c);
        Ok(self.calendars.len() - 1)
    }

    /// The events of `content` in calendar `i`; ones it has are replaced.
    pub fn merge(&mut self, i: usize, content: Component) -> Result<(), String> {
        let uids: Vec<String> = content.children.iter().filter(|c| c.name == "VEVENT").map(|c| c.text("UID")).filter(|u| !u.is_empty()).collect();
        let c = &mut self.calendars[i];
        c.root.children.retain(|e| e.name != "VEVENT" || !uids.contains(&e.text("UID")));
        c.root.children.extend(content.children);
        c.save()
    }

    /// The whole event with its changed days, for [`Store::merge`] to bring back.
    pub fn whole(&self, s: &Shown) -> Component {
        let root = &self.calendars[s.calendar].root;
        let uid = &s.event.uid;
        let mut out = empty();
        out.children = root.children.iter().enumerate().filter(|(i, c)| *i == s.index || !uid.is_empty() && c.name == "VEVENT" && c.text("UID") == *uid).map(|(_, c)| c.clone()).collect();
        out
    }

    /// The file goes to the trash, or away when there is none.
    pub fn remove_calendar(&mut self, i: usize) -> Result<(), String> {
        use gtk::prelude::FileExt;
        let file = gtk::gio::File::for_path(&self.calendars[i].path);
        if self.calendars[i].path.exists() {
            file.trash(gtk::gio::Cancellable::NONE).map_err(|e| format!("The calendar could not be moved to the trash: {}", e.message()))?;
        }
        self.calendars.remove(i);
        Ok(())
    }
}

pub fn new_uid() -> String {
    glib::uuid_string_random().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Freq, Rule, Until};
    use crate::time::day;

    fn event(title: &str, d: i32, hour: i32) -> Event {
        let start = Wall::new(d, hour, 0);
        Event { uid: new_uid(), title: title.into(), location: String::new(), notes: String::new(), all_day: false, zone: Zone::Named("Europe/Amsterdam".into()), start, end: start.plus(3600), rule: None, odd_rule: false, except: vec![], instead_of: None, reminders: vec![] }
    }

    #[test]
    fn a_calendar_lives_in_a_file() {
        let dir = std::env::temp_dir().join(format!("splash-calendar-store-{}", std::process::id()));
        let (mut s, errors) = Store::open(&dir);
        assert!(errors.is_empty());
        assert_eq!(s.calendars[0].name(), "Personal");
        assert!(!dir.exists());
        let d = day(2026, 12, 12);
        s.put(0, None, &event("Lunch", d, 12)).unwrap();
        let mut e = event("Standup", d, 9);
        e.rule = Some(Rule::simple(Freq::Daily, 1, Until::Count(5)));
        s.put(0, None, &e).unwrap();
        let titles = |s: &Store, d: i32| s.shown(d, d + 1).iter().map(|x| x.event.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&s, d), ["Standup", "Lunch"]);

        // from disk
        let (mut s, _) = Store::open(&dir);
        assert_eq!(titles(&s, d), ["Standup", "Lunch"]);
        assert!(!s.is_outdated());

        // only Monday's
        let monday = s.shown(d + 2, d + 3).remove(0);
        s.remove(&monday, true).unwrap();
        assert!(titles(&s, d + 2).is_empty());
        assert_eq!(titles(&s, d + 3), ["Standup"]);

        // to another calendar, then gone entirely
        let work = s.add("Work & more", COLORS[4], None).unwrap();
        assert_eq!(s.calendars[work].path.file_name().unwrap(), "work---more.ics");
        let tuesday = s.shown(d + 3, d + 4).remove(0);
        s.put(work, Some((tuesday.calendar, tuesday.index)), &tuesday.event).unwrap();
        assert_eq!((s.calendars[0].len(), s.calendars[work].len()), (1, 1));
        s.set_hidden(work, true).unwrap();
        assert_eq!(titles(&s, d), ["Lunch"]);
        s.set_hidden(work, false).unwrap();
        let tuesday = s.shown(d + 3, d + 4).remove(0);
        s.remove(&tuesday, false).unwrap();
        assert!(s.calendars[work].is_empty());

        // somebody else writes
        std::fs::write(dir.join("new.ics"), "nonsense").unwrap();
        assert!(s.is_outdated());
        assert_eq!(Store::open(&dir).1.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_writers() {
        let dir = std::env::temp_dir().join(format!("splash-calendar-two-{}", std::process::id()));
        let (mut a, _) = Store::open(&dir);
        let d = day(2026, 12, 12);
        for t in ["One", "Two", "Three"] {
            a.put(0, None, &event(t, d, 12)).unwrap();
        }
        let (mut b, _) = Store::open(&dir);
        let get = |s: &Store, t: &str| s.shown(d, d + 1).into_iter().find(|x| x.event.title == t).unwrap();
        // b changes one, takes one out and adds one; a does not know
        let two = get(&b, "Two");
        b.put(0, Some((0, two.index)), &Event { title: "Two by b".into(), ..two.event }).unwrap();
        b.remove(&get(&b, "Three"), false).unwrap();
        b.put(0, None, &event("Four", d, 13)).unwrap();
        b.rename(0, "By b", COLORS[2]).unwrap();
        let one = get(&a, "One");
        let whole = a.whole(&one);
        a.remove(&one, false).unwrap();
        let titles = |s: &Store| { let mut t: Vec<_> = s.shown(d, d + 1).iter().map(|x| x.event.title.clone()).collect(); t.sort(); t };
        assert_eq!((titles(&a), a.calendars[0].name()), (vec!["Four".to_string(), "Two by b".into()], "By b".into()));
        // undo leaves what b does afterwards
        let (mut b, _) = Store::open(&dir);
        b.remove(&get(&b, "Four"), false).unwrap();
        a.merge(0, whole).unwrap();
        assert_eq!(titles(&a), ["One", "Two by b"]);
        assert_eq!(titles(&Store::open(&dir).0), titles(&a));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelled_repetitions() {
        let dir = std::env::temp_dir().join(format!("splash-calendar-cancelled-{}", std::process::id()));
        let (mut s, _) = Store::open(&dir);
        // what Exchange and Google send when one time of a series is off
        let file = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nSUMMARY:Swim\nDTSTART:20260105T090000\nDTEND:20260105T100000\nRRULE:FREQ=WEEKLY;COUNT=3\nEND:VEVENT\nBEGIN:VEVENT\nUID:a\nRECURRENCE-ID:20260112T090000\nSTATUS:CANCELLED\nSUMMARY:Swim\nDTSTART:20260112T090000\nDTEND:20260112T100000\nEND:VEVENT\nEND:VCALENDAR";
        s.merge(0, ics::parse(file).unwrap()).unwrap();
        let days: Vec<i32> = s.shown(day(2026, 1, 1), day(2026, 2, 1)).iter().map(|x| x.when.start.day - day(2026, 1, 1) + 1).collect();
        assert_eq!(days, [5, 19]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changed_repetitions() {
        let dir = std::env::temp_dir().join(format!("splash-calendar-moved-{}", std::process::id()));
        let (mut s, _) = Store::open(&dir);
        let file = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nSUMMARY:Swim\nDTSTART:20260105T090000\nDTEND:20260105T100000\nRRULE:FREQ=WEEKLY;COUNT=3\nEND:VEVENT\nBEGIN:VEVENT\nUID:a\nRECURRENCE-ID:20260112T090000\nSUMMARY:Swim late\nDTSTART:20260113T200000\nDTEND:20260113T210000\nEND:VEVENT\nEND:VCALENDAR";
        s.merge(0, ics::parse(file).unwrap()).unwrap();
        // twice is the same as once
        s.merge(0, ics::parse(file).unwrap()).unwrap();
        let all = |s: &Store| s.shown(day(2026, 1, 1), day(2026, 2, 1)).iter().map(|x| format!("{} {}", x.event.title, x.when.start.day - day(2026, 1, 1) + 1)).collect::<Vec<_>>();
        assert_eq!(all(&s), ["Swim 5", "Swim late 13", "Swim 19"]);
        // taking the moved one out does not bring the original back
        let late = s.shown(day(2026, 1, 13), day(2026, 1, 14)).remove(0);
        s.remove(&late, true).unwrap();
        assert_eq!(all(&s), ["Swim 5", "Swim 19"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
