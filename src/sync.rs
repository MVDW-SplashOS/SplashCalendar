//! Calendars of online accounts, kept the same here and on the server. Settings
//! links the accounts ([`splash_dav`]); the service that reminds does this
//! work, so the window need not be open.
//!
//! Every calendar is a file like the others, with a mark of what it belongs
//! to. Beside it we remember for each event the server's version (its etag)
//! and what it looked like here at that moment. Whatever differs from that was
//! changed since; when both were, the server's stays and ours is kept as a
//! copy. Nothing goes away here that the server does not have.

use crate::event::Event;
use crate::ics::{self, Component, Prop};
use crate::store::{self, Calendar, Store, ACCOUNT, COLORS, READ_ONLY, SOURCE};
use crate::time::{date, day, days_in_month, weekday, Wall, Zone};
use gtk::{gio, gio::prelude::*, glib};
use serde::{Deserialize, Serialize};
use splash_dav::{Account, How, Link, Login, Sent, Went};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How often to look at the server.
const EVERY: i64 = 600;
/// So many events that are all gone at once: the file is not right.
const MANY: usize = 5;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// by source
    calendars: BTreeMap<String, Known>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    /// of the server, when everything was the same
    tag: String,
    name: String,
    /// by address
    items: BTreeMap<String, Item>,
    /// what the server does not want: by UID, as it was then
    refused: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Item {
    etag: String,
    /// empty: not an event, leave it alone
    uid: String,
    /// of what was here then
    sum: String,
}

/// An event with its changed days.
#[derive(Clone, Default)]
struct Group {
    sum: String,
    parts: Vec<Component>,
}

fn sum(text: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, text).map(String::from).unwrap_or_default()
}

fn text(c: &Component) -> String {
    let mut out = String::new();
    c.write(&mut out);
    out
}

impl Group {
    fn new(parts: Vec<Component>) -> Group {
        let mut texts: Vec<String> = parts.iter().map(text).collect();
        texts.sort();
        Group { sum: sum(&texts.concat()), parts }
    }

    fn title(&self) -> String {
        self.parts.first().map(|p| p.text("SUMMARY")).filter(|t| !t.is_empty()).unwrap_or("Untitled".into())
    }

    /// Do they say the same? Servers add things of their own.
    fn same(&self, other: &Group) -> bool {
        let events = |g: &Group| {
            let mut all: Vec<_> = g.parts.iter().filter_map(Event::read).collect();
            all.sort_by_key(|e| (e.instead_of, e.start));
            all
        };
        let (a, b) = (events(self), events(other));
        a.len() == self.parts.len() && b.len() == other.parts.len() && a == b
    }
}

fn groups(root: &Component) -> BTreeMap<String, Group> {
    let mut all: BTreeMap<String, Vec<Component>> = BTreeMap::new();
    for c in root.children.iter().filter(|c| c.name == "VEVENT") {
        all.entry(c.text("UID")).or_default().push(c.clone());
    }
    all.remove("");
    all.into_iter().map(|(u, p)| (u, Group::new(p))).collect()
}

fn take(root: &mut Component, uid: &str) {
    root.children.retain(|c| c.name != "VEVENT" || c.text("UID") != uid);
}

/// The name of a calendar in our files. An address may be a secret.
fn source(url: &str) -> String {
    sum(url)[..32].to_string()
}

impl Known {
    fn is_changed(&self, uid: &str, now: &str, then: &str) -> bool {
        now != then && self.refused.get(uid).is_none_or(|r| r != now)
    }

    /// Is there something the server does not know?
    fn is_dirty(&self, here: &BTreeMap<String, Group>) -> bool {
        let known: HashMap<&str, &str> = self.items.values().filter(|i| !i.uid.is_empty()).map(|i| (i.uid.as_str(), i.sum.as_str())).collect();
        known.keys().any(|u| !here.contains_key(*u)) || here.iter().any(|(u, g)| self.is_changed(u, &g.sum, known.get(u.as_str()).unwrap_or(&"")))
    }
}

pub struct Syncer {
    dir: PathBuf,
    state: PathBuf,
}

/// What to do for one calendar.
struct Plan {
    source: String,
    tag: String,
    url: String,
    path: PathBuf,
    here: BTreeMap<String, Group>,
    known: Known,
    fetch: Vec<String>,
    /// UID and the version it is a change of
    put: Vec<(String, Option<(String, String)>)>,
    /// gone there, and their UIDs: what is here is not news
    gone: Vec<Item>,
    clean: HashSet<String>,
    delete: Vec<(String, String)>,
    /// something was left for the next time
    unfinished: bool,
}

impl Syncer {
    pub fn new(dir: PathBuf, state: PathBuf) -> Syncer {
        Syncer { dir, state }
    }

    fn state_path(&self, account: &str) -> PathBuf {
        self.state.join(format!("{}.json", source(account)))
    }

    fn load(&self, account: &str) -> State {
        // without it we compare what is here with what is there
        std::fs::read(self.state_path(account)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn keep(&self, account: &str, s: &State) -> Result<(), String> {
        let write = || {
            std::fs::create_dir_all(&self.state)?;
            let text = serde_json::to_vec(s)?;
            glib::file_set_contents_full(self.state_path(account), &text, glib::FileSetContentsFlags::CONSISTENT, 0o600).map_err(std::io::Error::other)
        };
        write().map_err(|e| format!("The state could not be saved: {e}"))
    }

    fn store(&self) -> Store {
        Store::open(&self.dir).0
    }

    /// Change a file under the lock, when there is something to change.
    fn change<T>(&self, path: &Path, f: impl FnOnce(&mut Component) -> T) -> Result<T, String> {
        let _lock = store::lock(&self.dir).map_err(|e| e.to_string())?;
        let mut c = if path.exists() { Calendar::read(path)? } else { Calendar::new(path.into(), store::empty()) };
        let old = c.root.clone();
        let out = f(&mut c.root);
        if c.root != old || !path.exists() {
            c.write()?;
        }
        Ok(out)
    }

    /// The file of a calendar, with its marks; whether it is new.
    fn file(&self, store: &mut Store, a: &Account, source: &str, name: &str, color: &str, read_only: bool, renamed: bool) -> Result<(PathBuf, bool), String> {
        let found = store.calendars.iter().find(|c| c.account() == a.id && c.source() == source && c.path.exists()).map(|c| c.path.clone());
        let new = found.is_none();
        let path = match found {
            Some(p) => p,
            None => {
                // a file that cannot be read is no reason to make a second one
                let ours = |p: &Path| std::fs::read(p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(source));
                if std::fs::read_dir(&self.dir).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x == "ics") && ours(&e.path())) {
                    return Err(format!("The file of “{name}” is damaged"));
                }
                store.free_path(name)
            }
        };
        self.change(&path, |r| {
            if new {
                let i = store.calendars.iter().filter(|c| c.path.exists()).count();
                r.set_text("X-APPLE-CALENDAR-COLOR", if color.is_empty() { COLORS[i % COLORS.len()] } else { color });
            }
            if new || renamed {
                r.set_text("X-WR-CALNAME", name);
            }
            r.set_text(ACCOUNT, &a.id);
            r.set_text(SOURCE, source);
            r.set_text(READ_ONLY, if read_only { "1" } else { "" });
            // the rest finds events by it
            for c in r.children.iter_mut().filter(|c| c.name == "VEVENT" && c.text("UID").is_empty()) {
                c.set_text("UID", &store::new_uid());
            }
        })?;
        if new {
            store.calendars.push(Calendar::read(&path)?);
        }
        Ok((path, new))
    }

    /// A calendar that is not synced any more. What the server does not have
    /// stays, as a calendar of this computer.
    fn leave(&self, c: &Calendar, known: Option<&Known>, trash: bool) -> Result<(), String> {
        let kept = !c.is_read_only() && known.is_none_or(|k| k.is_dirty(&groups(&c.root)) || !k.refused.is_empty());
        if kept || trash && gio::File::for_path(&c.path).trash(gio::Cancellable::NONE).is_err() {
            return self.change(&c.path, |r| [ACCOUNT, SOURCE, READ_ONLY].iter().for_each(|p| r.set(p, None)));
        }
        if !trash {
            std::fs::remove_file(&c.path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Everything, once. What went wrong, by account.
    pub async fn run(&self, accounts: &[Account]) -> BTreeMap<String, Result<(), String>> {
        self.run_but(accounts, &[]).await
    }

    /// Leaving the accounts `not` as they are.
    async fn run_but(&self, accounts: &[Account], not: &[String]) -> BTreeMap<String, Result<(), String>> {
        let on: Vec<&Account> = accounts.iter().filter(|a| a.on).collect();
        let left: Vec<Calendar> = self.store().calendars.into_iter().filter(|c| !c.account().is_empty() && !on.iter().any(|a| a.id == c.account())).collect();
        for c in left {
            if let Err(e) = self.leave(&c, self.load(&c.account()).calendars.get(&c.source()), false) {
                eprintln!("splash-calendar: {}: {e}", c.path.display());
            }
        }
        let states: HashSet<PathBuf> = on.iter().map(|a| self.state_path(&a.id)).collect();
        for f in std::fs::read_dir(&self.state).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json") && !states.contains(p)) {
            let _ = std::fs::remove_file(f);
        }
        let mut out = BTreeMap::new();
        for a in on.into_iter().filter(|a| !not.contains(&a.id)) {
            let r = match &a.how {
                How::CalDav(l) => self.caldav(a, l).await,
                How::Links(l) => self.links(a, l).await,
            };
            out.insert(a.id.clone(), r);
        }
        out
    }

    /// Is there something to send? Does not ask the server.
    pub fn is_dirty(&self, accounts: &[Account]) -> bool {
        let store = self.store();
        accounts.iter().filter(|a| a.on).any(|a| {
            let state = self.load(&a.id);
            let mine: Vec<&Calendar> = store.calendars.iter().filter(|c| c.account() == a.id).collect();
            state.calendars.iter().any(|(s, k)| match mine.iter().find(|c| c.source() == *s) {
                Some(c) => !c.is_read_only() && k.is_dirty(&groups(&c.root)),
                None => true,
            })
        })
    }

    async fn links(&self, a: &Account, links: &[Link]) -> Result<(), String> {
        let mut state = self.load(&a.id);
        let mut trouble = Ok(());
        let mut sources = HashSet::new();
        for l in links {
            let source = source(&l.url);
            sources.insert(source.clone());
            let content = match splash_dav::linked(&l.url).await.and_then(|t| ics::parse(&t)) {
                Ok(c) => c,
                Err(e) => {
                    trouble = Err(e);
                    continue;
                }
            };
            let known = state.calendars.entry(source.clone()).or_default();
            let name = Some(content.text("X-WR-CALNAME")).filter(|n| !n.trim().is_empty()).unwrap_or(l.name.clone());
            // the moment it was asked is not a change
            let mut children = content.children;
            children.iter_mut().for_each(|c| c.set("DTSTAMP", None));
            let tag = sum(&children.iter().map(text).collect::<String>());
            let (path, new) = self.file(&mut self.store(), a, &source, &name, "", true, known.name != name)?;
            if new || known.tag != tag {
                self.change(&path, |r| r.children = children)?;
            }
            (known.tag, known.name) = (tag, name);
        }
        for c in self.store().calendars.iter().filter(|c| c.account() == a.id && !sources.contains(&c.source())) {
            self.leave(c, None, false)?;
        }
        state.calendars.retain(|s, _| sources.contains(s));
        self.keep(&a.id, &state)?;
        trouble
    }

    async fn caldav(&self, a: &Account, l: &Login) -> Result<(), String> {
        let mut state = self.load(&a.id);
        let there = splash_dav::calendars(l).await?;
        if there.is_empty() && !state.calendars.is_empty() {
            return Err("The server says there are no calendars any more".into());
        }
        let mut trouble = Ok(());
        let mut plans = Vec::new();
        let mut store = self.store();
        for c in &there {
            let source = source(&c.url);
            let mut known = state.calendars.get(&source).cloned().unwrap_or_default();
            let (path, new) = self.file(&mut store, a, &source, &c.name, &c.color, c.read_only, known.name != c.name)?;
            if new {
                // it was taken away: everything again
                known = Known::default();
            }
            known.name = c.name.clone();
            let here = groups(&Calendar::read(&path)?.root);
            let mut p = Plan { source, tag: c.tag.clone(), url: c.url.clone(), path, here, known, fetch: vec![], put: vec![], gone: vec![], clean: HashSet::new(), delete: vec![], unfinished: false };
            if p.tag.is_empty() || p.tag != p.known.tag || p.known.is_dirty(&p.here) {
                p.compare(splash_dav::etags(l, &c.url).await?);
                plans.push(p);
            } else {
                state.calendars.insert(p.source, p.known);
            }
        }
        // first out, then in: an event that goes from one calendar to another
        // is not twice on the server
        let mut stop = None;
        for p in &mut plans {
            for (url, etag) in std::mem::take(&mut p.delete) {
                match splash_dav::delete(l, &url, &etag).await {
                    Ok(Sent::Done) => {
                        p.known.items.remove(&url);
                    }
                    Ok(Sent::Changed) => p.fetch.push(url),
                    Ok(Sent::Refused) => {
                        trouble = Err(format!("The server does not let you delete events of “{}”", p.known.name));
                        p.fetch.push(url);
                    }
                    Err(e) => stop = Some(e),
                }
                if stop.is_some() {
                    break;
                }
            }
        }
        for mut p in plans {
            if stop.is_none() {
                match self.exchange(l, &mut p).await {
                    Ok(Some(refused)) => trouble = Err(refused),
                    Ok(None) => {}
                    Err(e) => stop = Some(e),
                }
            } else {
                p.unfinished = true;
            }
            p.known.tag = if p.unfinished || stop.is_some() { String::new() } else { p.tag.clone() };
            state.calendars.insert(p.source.clone(), p.known);
            self.keep(&a.id, &state)?;
        }
        if let Some(e) = stop {
            return Err(e);
        }
        // calendars that are gone there
        let sources: HashSet<String> = there.iter().map(|c| source(&c.url)).collect();
        for c in self.store().calendars.iter().filter(|c| c.account() == a.id && !sources.contains(&c.source())) {
            self.leave(c, state.calendars.get(&c.source()), true)?;
        }
        state.calendars.retain(|s, _| sources.contains(s));
        self.keep(&a.id, &state)?;
        trouble
    }

    /// The events of one calendar. What the server refused, in words.
    async fn exchange(&self, l: &Login, p: &mut Plan) -> Result<Option<String>, String> {
        let zones: Vec<Component> = Calendar::read(&p.path)?.root.children.into_iter().filter(|c| c.name == "VTIMEZONE").collect();
        let come = splash_dav::items(l, &p.url, &p.fetch).await?;
        p.unfinished |= come.len() < p.fetch.len();
        let come: Vec<(splash_dav::Item, Component)> = come.into_iter().map(|i| { let c = ics::parse(&i.text).unwrap_or_default(); (i, c) }).collect();
        self.take_in(p, &come, false)?;

        let known: HashSet<&str> = p.known.items.values().map(|i| i.uid.as_str()).chain(p.put.iter().map(|(u, _)| u.as_str())).collect();
        let theirs: HashSet<String> = come.iter().flat_map(|(_, c)| c.children.iter().filter(|c| c.name == "VEVENT").map(|c| c.text("UID"))).collect();
        let new: Vec<String> = p.here.iter().filter(|(u, g)| !p.clean.contains(*u) && !known.contains(u.as_str()) && !theirs.contains(*u) && p.known.is_changed(u, &g.sum, "")).map(|(u, _)| u.clone()).collect();
        p.put.extend(new.into_iter().map(|u| (u, None)));

        let mut refused = None;
        let mut sent = Vec::new();
        let mut stop = None;
        for (uid, old) in std::mem::take(&mut p.put) {
            let Some(g) = p.here.get(&uid) else { continue };
            let (url, etag) = match old {
                Some((u, e)) => (u, Some(e)),
                None => (format!("{}/{}.ics", p.url.trim_end_matches('/'), file_name(&uid)), None),
            };
            match splash_dav::upload(l, &url, etag.as_deref(), to_send(&g.parts, &zones)).await {
                Ok(Sent::Done) => {
                    p.known.refused.remove(&uid);
                    sent.push(url);
                }
                Ok(Sent::Changed) => p.unfinished = true,
                Ok(Sent::Refused) => {
                    p.known.refused.insert(uid, g.sum.clone());
                    refused = Some(format!("The server does not take “{}”", g.title()));
                }
                Err(e) => {
                    stop = Some(e);
                    break;
                }
            }
        }
        // as the server keeps it, with its etag
        let come = splash_dav::items(l, &p.url, &sent).await?;
        p.unfinished |= come.len() < sent.len();
        let come: Vec<(splash_dav::Item, Component)> = come.into_iter().map(|i| { let c = ics::parse(&i.text).unwrap_or_default(); (i, c) }).collect();
        self.take_in(p, &come, true)?;
        stop.map_or(Ok(refused), Err)
    }

    /// The server's events in our file, unless somebody changed ours just now:
    /// that is for the next time. `ours`: we sent them.
    fn take_in(&self, p: &mut Plan, come: &[(splash_dav::Item, Component)], ours: bool) -> Result<(), String> {
        if come.is_empty() && p.gone.is_empty() {
            return Ok(());
        }
        let gone = std::mem::take(&mut p.gone);
        let path = p.path.clone();
        self.change(&path, |root| {
            let now = groups(root);
            for i in gone {
                if now.get(&i.uid).is_some_and(|g| g.sum == i.sum) {
                    take(root, &i.uid);
                } else {
                    // changed here: it goes back there
                    p.unfinished = true;
                }
            }
            for (i, content) in come {
                let events: Vec<Component> = content.children.iter().filter(|c| c.name == "VEVENT").cloned().collect();
                let uid = events.first().map(|e| e.text("UID")).unwrap_or_default();
                let twice = p.known.items.iter().any(|(u, o)| *u != i.url && o.uid == uid);
                if uid.is_empty() || twice || events.iter().any(|e| e.text("UID") != uid) {
                    p.known.items.insert(i.url.clone(), Item { etag: i.etag.clone(), ..Default::default() });
                    continue;
                }
                let new = Group::new(events);
                let (mine, before) = (now.get(&uid), p.here.get(&uid));
                let touched = mine.map(|g| &g.sum) != before.map(|g| &g.sum);
                if touched && !ours {
                    p.unfinished = true;
                    continue;
                }
                let then = p.known.items.insert(i.url.clone(), Item { etag: i.etag.clone(), uid: uid.clone(), sum: new.sum.clone() });
                if touched {
                    p.unfinished = true;
                    continue;
                }
                p.known.refused.remove(&uid);
                if let Some(g) = mine.filter(|g| !ours && !p.clean.contains(&uid) && then.is_none_or(|t| t.sum != g.sum) && !g.same(&new)) {
                    // both changed it
                    let copy = store::new_uid();
                    root.children.extend(g.parts.iter().cloned().map(|mut c| {
                        c.set_text("UID", &copy);
                        c.set_text("SUMMARY", format!("{} (changed on this computer)", c.text("SUMMARY")).trim());
                        c
                    }));
                    p.unfinished = true;
                }
                take(root, &uid);
                root.children.extend(new.parts);
                for z in content.children.iter().filter(|c| c.name == "VTIMEZONE") {
                    if !root.children.iter().any(|c| c.name == "VTIMEZONE" && c.text("TZID") == z.text("TZID")) {
                        root.children.push(z.clone());
                    }
                }
            }
        })
    }
}

impl Plan {
    /// What is different, from the etags of everything on the server.
    fn compare(&mut self, there: BTreeMap<String, String>) {
        let uids = self.known.items.values().filter(|i| !i.uid.is_empty());
        let lost = uids.clone().count() >= MANY && !uids.clone().any(|i| self.here.contains_key(&i.uid));
        for (url, i) in self.known.items.clone() {
            let now = there.get(&url);
            let same = now == Some(&i.etag);
            let here = self.here.get(&i.uid);
            match (here, now) {
                _ if i.uid.is_empty() => {
                    if now.is_none() {
                        self.known.items.remove(&url);
                    } else if !same {
                        self.fetch.push(url);
                    }
                }
                (None, None) => {
                    self.known.items.remove(&url);
                }
                (None, Some(_)) if same && !lost => self.delete.push((url, i.etag)),
                (None, Some(_)) => self.fetch.push(url),
                (Some(g), Some(_)) if same => {
                    if self.known.is_changed(&i.uid, &g.sum, &i.sum) {
                        self.put.push((i.uid, Some((url, i.etag))));
                    }
                }
                (Some(_), Some(_)) => self.fetch.push(url),
                (Some(g), None) => {
                    self.known.items.remove(&url);
                    // changed here: it stays, and goes there again
                    if g.sum == i.sum {
                        self.clean.insert(i.uid.clone());
                        self.gone.push(i);
                    } else {
                        self.known.refused.remove(&i.uid);
                    }
                }
            }
        }
        self.fetch.extend(there.into_keys().filter(|u| !self.known.items.contains_key(u)));
        // one that is not here any more
        self.known.refused.retain(|u, _| self.here.contains_key(u));
    }
}

fn file_name(uid: &str) -> String {
    let fine = uid.len() <= 120 && !uid.starts_with('.') && uid.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if fine { uid.into() } else { sum(uid) }
}

/// The file for the server: one event, and the zones it is in.
fn to_send(parts: &[Component], zones: &[Component]) -> String {
    let mut root = store::empty();
    let mut names: Vec<(String, i32)> = Vec::new();
    for p in parts.iter().flat_map(|c| &c.props) {
        if let Some(z) = p.param("TZID").filter(|z| !names.iter().any(|(n, _)| n == z)) {
            names.push((z.into(), p.value.get(..4).and_then(|y| y.parse().ok()).unwrap_or(2000)));
        }
    }
    for (n, year) in names {
        root.children.extend(zones.iter().find(|z| z.text("TZID") == n).cloned().or_else(|| zone(&n, year)));
    }
    root.children.extend(parts.iter().cloned().map(|mut c| {
        if c.prop("DTSTAMP").is_none() {
            let now = glib::DateTime::now_utc().and_then(|t| t.format("%Y%m%dT%H%M%SZ")).map(String::from).unwrap_or_default();
            c.set("DTSTAMP", Some(Prop::new("DTSTAMP", now)));
        }
        c
    }));
    text(&root)
}

/// The clock changes of a zone, as they are in `year` and from then on.
fn zone(name: &str, year: i32) -> Option<Component> {
    glib::TimeZone::from_identifier(Some(name))?;
    let zone = Zone::Named(name.into());
    let offset = |u: i64| (zone.wall(u).minus(Wall { day: 0, sec: 0 }) - u) as i32;
    let write = |o: i32| format!("{}{:02}{:02}", if o < 0 { '-' } else { '+' }, o.abs() / 3600, o.abs() / 60 % 60);
    let mut out = Component::new("VTIMEZONE");
    out.set_text("TZID", name);
    let start = |y: i32| day(y, 1, 1) as i64 * 86_400;
    let mut part = |kind: &str, at: Wall, from: i32, to: i32, rule: Option<String>| {
        let (y, m, d) = date(at.day);
        let mut c = Component::new(kind);
        c.props.push(Prop::new("DTSTART", format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}", at.sec / 3600, at.sec / 60 % 60, at.sec % 60)));
        c.props.push(Prop::new("TZOFFSETFROM", write(from)));
        c.props.push(Prop::new("TZOFFSETTO", write(to)));
        c.props.extend(rule.map(|r| Prop::new("RRULE", r)));
        out.children.push(c);
    };
    let days: Vec<i64> = (0..=366).map(|d| start(year) + d * 86_400).collect();
    let mut changes = Vec::new();
    for w in days.windows(2).filter(|w| offset(w[0]) != offset(w[1])) {
        let (mut a, mut b) = (w[0], w[1]);
        while b - a > 1 {
            let m = (a + b) / 2;
            if offset(m) == offset(w[0]) { a = m } else { b = m }
        }
        changes.push((b, offset(w[0]), offset(w[1])));
    }
    if changes.is_empty() {
        let o = offset(start(year));
        part("STANDARD", Wall { day: day(1970, 1, 1), sec: 0 }, o, o, None);
        return Some(out);
    }
    for (u, from, to) in changes {
        // by the clocks before it
        let at = Zone::Utc.wall(u + from as i64);
        let (y, m, d) = date(at.day);
        let n = if d + 7 > days_in_month(y, m) { -1 } else { (d - 1) / 7 + 1 };
        let rule = format!("FREQ=YEARLY;BYMONTH={m};BYDAY={n}{}", ["MO", "TU", "WE", "TH", "FR", "SA", "SU"][weekday(at.day) as usize]);
        part(if to > from { "DAYLIGHT" } else { "STANDARD" }, at, from, to, Some(rule));
    }
    Some(out)
}

// ---- the service ----

/// The window asks for a look at the server: it touches this.
fn asked() -> PathBuf {
    glib::user_state_dir().join("splash-calendar/ask")
}

/// Somebody is looking at the calendars: they should be fresh. The service
/// hears it.
pub fn ask() {
    let f = asked();
    let recent = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e < Duration::from_secs(60));
    if !recent && splash_dav::accounts().is_ok_and(|a| a.iter().any(|a| a.on)) {
        let _ = f.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&f, ""));
    }
}

struct Service {
    syncer: Syncer,
    /// look here soon; at the server too?
    soon: Cell<bool>,
    server: Cell<bool>,
    last: Cell<i64>,
    /// accounts with a wrong password: asking again could lock them
    denied: RefCell<Vec<(Account, i64)>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
}

/// On the main loop of the service that reminds.
pub fn serve() {
    let s = Rc::new(Service {
        syncer: Syncer::new(store::default_dir(), glib::user_state_dir().join("splash-calendar/sync")),
        soon: Cell::new(true),
        server: Cell::new(true),
        last: Cell::new(0),
        denied: RefCell::default(),
        monitors: RefCell::default(),
    });
    for d in [Some(store::default_dir()), splash_dav::file().parent().map(Into::into), asked().parent().map(Into::into)].into_iter().flatten() {
        let _ = std::fs::create_dir_all(&d);
        let Ok(m) = gio::File::for_path(&d).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { continue };
        let this = Rc::downgrade(&s);
        m.connect_changed(move |_, f, to, _| {
            let Some(s) = this.upgrade() else { return };
            let paths: Vec<PathBuf> = [f.path(), to.and_then(|t| t.path())].into_iter().flatten().collect();
            if paths.iter().any(|p| *p == splash_dav::file() || *p == asked()) {
                s.server.set(true);
                s.soon.set(true);
            } else if paths.iter().any(|p| p.extension().is_some_and(|e| e == "ics")) {
                s.soon.set(true);
            }
        });
        s.monitors.borrow_mut().push(m);
    }
    let this = Rc::downgrade(&s);
    gio::NetworkMonitor::default().connect_network_changed(move |_, there| {
        if let Some(s) = this.upgrade().filter(|_| there) {
            s.server.set(true);
            s.soon.set(true);
        }
    });
    glib::spawn_future_local(async move {
        loop {
            // a moment for what comes together
            glib::timeout_future(Duration::from_secs(2)).await;
            let due = (glib::real_time() / 1_000_000 - s.last.get()).abs() >= EVERY;
            if s.soon.replace(false) || due {
                s.work(due).await;
            }
        }
    });
}

impl Service {
    async fn work(&self, due: bool) {
        let accounts = match splash_dav::accounts() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("splash-calendar: {}: {e}", splash_dav::file().display());
                self.last.set(glib::real_time() / 1_000_000);
                return;
            }
        };
        if !self.server.replace(false) && !due && !self.syncer.is_dirty(&accounts) {
            return;
        }
        let now = glib::real_time() / 1_000_000;
        self.last.set(now);
        self.denied.borrow_mut().retain(|(a, t)| accounts.contains(a) && (now - t).abs() < 3600);
        let denied: Vec<String> = self.denied.borrow().iter().map(|(a, _)| a.id.clone()).collect();
        let went = self.syncer.run_but(&accounts, &denied).await;
        let mut all = splash_dav::went();
        all.retain(|id, _| accounts.iter().any(|a| a.on && a.id == *id));
        for (id, r) in went {
            let w: &mut Went = all.entry(id.clone()).or_default();
            match r {
                Ok(()) => *w = Went { when: now, error: String::new() },
                Err(e) => {
                    if e == splash_dav::DENIED {
                        self.denied.borrow_mut().extend(accounts.iter().find(|a| a.id == id).map(|a| (a.clone(), now)));
                    }
                    w.error = e;
                }
            }
        }
        if let Err(e) = splash_dav::tell(&all) {
            eprintln!("splash-calendar: {}: {e}", splash_dav::went_file().display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        let z = text(&zone("Europe/Amsterdam", 2026).unwrap());
        for l in ["TZID:Europe/Amsterdam", "BEGIN:DAYLIGHT\r\nDTSTART:20260329T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU", "BEGIN:STANDARD\r\nDTSTART:20261025T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU"] {
            assert!(z.contains(l), "{z}");
        }
        assert!(text(&zone("America/New_York", 2026).unwrap()).contains("BYMONTH=3;BYDAY=2SU"));
        let z = text(&zone("Asia/Kolkata", 2026).unwrap());
        assert!(z.contains("TZOFFSETTO:+0530") && !z.contains("DAYLIGHT"), "{z}");
        assert!(zone("Nowhere/Land", 2026).is_none());
    }

    #[test]
    fn names() {
        assert_eq!(file_name("a-B_1.x"), "a-B_1.x");
        assert!(["../x", "a/b", "é", ".x", "a@b"].iter().all(|u| file_name(u).len() == 64));
    }
}
