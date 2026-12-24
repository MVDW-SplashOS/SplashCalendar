//! Syncing with a real CalDAV server, Radicale: `RADICALE=<its command>`,
//! otherwise there is nothing to test. The test itself is the other device.

use gtk::glib;
use splash_calendar::event::{Event, Freq, Rule, Until};
use splash_calendar::store::{self, Store};
use splash_calendar::sync::Syncer;
use splash_calendar::time::{day, Wall, Zone};
use splash_dav::{Account, How, Link, Login};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn now<T>(f: impl std::future::Future<Output = T>) -> T {
    glib::MainContext::default().block_on(f)
}

fn event(title: &str, hour: i32) -> Event {
    let start = Wall::new(day(2026, 12, 12), hour, 0);
    Event { uid: store::new_uid(), title: title.into(), location: String::new(), notes: String::new(), all_day: false, zone: Zone::Named("Europe/Amsterdam".into()), start, end: start.plus(3600), rule: None, odd_rule: false, except: vec![], instead_of: None, reminders: vec![] }
}

struct Test {
    login: Login,
    account: Account,
    syncer: Syncer,
    dir: PathBuf,
    state: PathBuf,
}

impl Test {
    fn store(&self) -> Store {
        let (s, errors) = Store::open(&self.dir);
        assert!(errors.is_empty(), "{errors:?}");
        s
    }

    fn at(&self, s: &Store, name: &str) -> usize {
        s.calendars.iter().position(|c| c.name() == name).unwrap_or_else(|| panic!("no {name}"))
    }

    fn sync(&self) {
        self.result().unwrap();
    }

    fn result(&self) -> Result<(), String> {
        now(self.syncer.run(std::slice::from_ref(&self.account))).remove("a").unwrap_or(Ok(()))
    }

    /// The titles here, in all calendars.
    fn here(&self) -> Vec<String> {
        let d = day(2026, 12, 12);
        let mut t: Vec<String> = self.store().shown(d, d + 1).into_iter().map(|s| s.event.title).collect();
        t.sort();
        t
    }

    fn add(&self, calendar: &str, e: &Event) {
        let mut s = self.store();
        let i = self.at(&s, calendar);
        s.put(i, None, e).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        let mut s = self.store();
        let d = day(2026, 12, 12);
        let x = s.shown(d, d + 1).into_iter().find(|x| x.event.title == from).unwrap();
        s.put(x.calendar, Some((x.calendar, x.index)), &Event { title: to.into(), ..x.event }).unwrap();
    }

    fn remove(&self, title: &str) {
        let mut s = self.store();
        let d = day(2026, 12, 12);
        let x = s.shown(d, d + 1).into_iter().find(|x| x.event.title == title).unwrap();
        s.remove(&x, false).unwrap();
    }

    // ---- the other device ----

    fn there(&self, calendar: &str) -> BTreeMap<String, splash_dav::Item> {
        let url = format!("{}max/{calendar}/", self.login.url);
        let tags = now(splash_dav::etags(&self.login, &url)).unwrap();
        let urls: Vec<String> = tags.into_keys().collect();
        now(splash_dav::items(&self.login, &url, &urls)).unwrap().into_iter().map(|i| (title(&i.text), i)).collect()
    }

    fn titles(&self, calendar: &str) -> Vec<String> {
        self.there(calendar).into_keys().collect()
    }

    fn change(&self, calendar: &str, from: &str, to: &str) {
        let i = self.there(calendar).remove(from).unwrap();
        let t = i.text.replace(&format!("SUMMARY:{from}"), &format!("SUMMARY:{to}"));
        assert_eq!(now(splash_dav::upload(&self.login, &i.url, Some(&i.etag), t)), Ok(splash_dav::Sent::Done));
    }

    fn drop(&self, calendar: &str, title: &str) {
        let i = self.there(calendar).remove(title).unwrap();
        assert_eq!(now(splash_dav::delete(&self.login, &i.url, &i.etag)), Ok(splash_dav::Sent::Done));
    }
}

fn title(text: &str) -> String {
    text.lines().find_map(|l| l.strip_prefix("SUMMARY:")).unwrap_or("").trim().to_string()
}

fn curl(args: &[&str]) {
    assert!(Command::new("curl").args(["-q", "-sSf"]).args(args).status().unwrap().success());
}

fn serve(radicale: &str, home: &Path) -> (Server, String) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::fs::write(home.join("users"), "max:se cret:é\n").unwrap();
    let rights = home.join("rights");
    std::fs::write(&rights, "[all]\nuser: .+\ncollection: .*\npermissions: RrWwi\n[ro]\nuser: .+\ncollection: nothing\npermissions: r\n").unwrap();
    let config = home.join("config");
    std::fs::write(&config, format!("[server]\nhosts = 127.0.0.1:{port}\n[auth]\ntype = htpasswd\nhtpasswd_filename = {}\nhtpasswd_encryption = plain\n[storage]\nfilesystem_folder = {}\n[logging]\nlevel = error\n", home.join("users").display(), home.join("server").display())).unwrap();
    let s = Server(Command::new(radicale).args(["--config", config.to_str().unwrap()]).spawn().unwrap());
    let url = format!("http://127.0.0.1:{port}/");
    assert!((0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    }));
    (s, url)
}

fn main() {
    let Ok(radicale) = std::env::var("RADICALE") else {
        println!("sync: no RADICALE, not tested");
        return;
    };
    let home = std::env::temp_dir().join(format!("splash-calendar-sync-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // nothing of the user's
    for v in ["XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CONFIG_HOME"] {
        std::env::set_var(v, home.join(v));
    }
    let (server, url) = serve(&radicale, &home);
    for (n, name, kind) in [("work", "Work &amp; more", "VEVENT"), ("home", "Home", "VEVENT"), ("tasks", "Tasks", "VTODO")] {
        curl(&["-u", "max:se cret:é", "-X", "MKCALENDAR", "-H", "Content-Type: application/xml", "-d", &format!(r##"<?xml version="1.0"?><C:mkcalendar xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/"><set><prop><displayname>{name}</displayname><A:calendar-color>#E01B24FF</A:calendar-color><C:supported-calendar-component-set><C:comp name="{kind}"/></C:supported-calendar-component-set></prop></set></C:mkcalendar>"##), &format!("{url}max/{n}/")]);
    }
    let login = Login { url: url.clone(), user: "max".into(), pass: "se cret:é".into() };
    let (dir, state) = (home.join("calendars"), home.join("state"));
    let account = Account { id: "a".into(), name: "Radicale".into(), how: How::CalDav(login.clone()), on: true };
    let mut t = Test { login: login.clone(), account, syncer: Syncer::new(dir.clone(), state.clone()), dir, state };

    // a wrong password says so, and changes nothing
    let bad = Account { how: How::CalDav(Login { pass: "no".into(), ..login.clone() }), ..t.account.clone() };
    assert_eq!(now(t.syncer.run(&[bad]))["a"], Err(splash_dav::DENIED.into()));

    // ---- the first time ----
    t.sync();
    let s = t.store();
    let mut names: Vec<_> = s.calendars.iter().map(|c| c.name()).collect();
    names.sort();
    assert_eq!(names, ["Home", "Work & more"]);
    assert_eq!((s.calendars[0].color().as_str(), s.calendars[0].account().as_str(), s.calendars[0].is_read_only()), ("#e01b24", "a", false));
    const WORK: &str = "Work & more";

    // ---- both ways ----
    let mut standup = event("Standup", 9);
    standup.rule = Some(Rule::simple(Freq::Daily, 1, Until::Count(5)));
    t.add(WORK, &standup);
    t.add(WORK, &Event { uid: "odd/uid@é".into(), ..event("Lunch", 12) });
    t.add("Home", &event("Dinner", 18));
    assert!(t.syncer.is_dirty(std::slice::from_ref(&t.account)));
    t.sync();
    assert_eq!((t.titles("work"), t.titles("home")), (vec!["Lunch".to_string(), "Standup".into()], vec!["Dinner".to_string()]));
    assert!(t.there("work")["Lunch"].text.contains("BEGIN:VTIMEZONE"));
    // our own work is not news
    assert!(!t.syncer.is_dirty(std::slice::from_ref(&t.account)));
    let files = || -> Vec<_> { std::fs::read_dir(&t.dir).unwrap().flatten().map(|e| (e.path(), e.metadata().unwrap().modified().unwrap())).collect() };
    let before = files();
    t.sync();
    assert_eq!(files(), before);

    t.change("work", "Lunch", "Late lunch");
    t.rename("Dinner", "Late dinner");
    let new = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:n1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:20261212T200000Z\r\nDTEND:20261212T210000Z\r\nSUMMARY:Film\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    now(splash_dav::upload(&login, &format!("{url}max/home/n1.ics"), None, new.into())).unwrap();
    t.sync();
    assert_eq!(t.here(), ["Film", "Late dinner", "Late lunch", "Standup"]);
    assert_eq!(t.titles("home"), ["Film", "Late dinner"]);

    // ---- taking away, both ways ----
    t.drop("work", "Late lunch");
    t.remove("Film");
    t.sync();
    assert_eq!((t.here(), t.titles("home")), (vec!["Late dinner".to_string(), "Standup".into()], vec!["Late dinner".to_string()]));

    // one day of a repeating event
    let mut s = t.store();
    let x = s.shown(day(2026, 12, 13), day(2026, 12, 14)).remove(0);
    s.remove(&x, true).unwrap();
    t.sync();
    assert!(t.there("work")["Standup"].text.contains("EXDATE"));

    // ---- both changed ----
    t.change("home", "Late dinner", "Dinner at home");
    t.rename("Late dinner", "Dinner in town");
    t.sync();
    let both = ["Dinner at home", "Dinner in town (changed on this computer)", "Standup"];
    assert_eq!(t.here(), both);
    t.sync();
    assert_eq!((t.here().len(), t.titles("home")), (3, both[..2].iter().map(|s| s.to_string()).collect()));

    // changed there, away here: it comes back; and the other way around
    t.change("home", both[1], "Pizza");
    t.remove(both[1]);
    t.rename("Dinner at home", "Soup");
    t.drop("home", "Dinner at home");
    t.sync();
    assert_eq!((t.here(), t.titles("home")), (vec!["Pizza".to_string(), "Soup".into(), "Standup".into()], vec!["Pizza".to_string(), "Soup".into()]));

    // ---- from one calendar to another ----
    let mut s = t.store();
    let d = day(2026, 12, 12);
    let x = s.shown(d, d + 1).into_iter().find(|x| x.event.title == "Soup").unwrap();
    let work = t.at(&s, WORK);
    s.put(work, Some((x.calendar, x.index)), &x.event).unwrap();
    t.sync();
    assert_eq!((t.titles("work"), t.titles("home")), (vec!["Soup".to_string(), "Standup".into()], vec!["Pizza".to_string()]));

    // ---- accidents ----
    for i in 0..6 {
        t.add("Home", &event(&format!("E{i}"), 8));
    }
    t.sync();
    let all = t.here();
    let path = |t: &Test, n: &str| { let s = t.store(); s.calendars[t.at(&s, n)].path.clone() };
    // the file is gone
    std::fs::remove_file(path(&t, "Home")).unwrap();
    t.sync();
    assert_eq!((t.here(), t.titles("home").len()), (all.clone(), 7));
    // its events are gone
    let f = path(&t, "Home");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, text[..text.find("BEGIN:V").and_then(|_| text.find("BEGIN:VEVENT")).unwrap()].to_string() + "END:VCALENDAR\r\n").unwrap();
    t.sync();
    assert_eq!((t.here(), t.titles("home").len()), (all.clone(), 7));
    // it is cut off
    let f = path(&t, "Home");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, &text[..text.len() / 2]).unwrap();
    assert!(t.result().unwrap_err().contains("damaged"));
    std::fs::write(&f, &text).unwrap();
    // what we remember is gone: nothing double
    std::fs::remove_dir_all(&t.state).unwrap();
    t.sync();
    t.sync();
    assert_eq!((t.here(), t.titles("home").len(), t.titles("work").len()), (all.clone(), 7, 2));

    // ---- without the server ----
    drop(server);
    t.rename("Pizza", "Pasta");
    assert!(t.result().unwrap_err().contains("reached"));
    assert_eq!(t.here().len(), all.len());
    let (server, url) = serve(&radicale, &home);
    // it is on another port now: a new address, everything again; what was
    // not sent stays as a calendar of this computer
    t.login.url = url.clone();
    t.account.how = How::CalDav(t.login.clone());
    t.sync();
    assert_eq!(t.titles("home").len(), 7);
    let s = t.store();
    assert_eq!(s.calendars.iter().map(|c| (c.name(), c.account())).collect::<std::collections::BTreeSet<_>>(), [("Home".into(), "".into()), ("Home".into(), "a".into()), (WORK.into(), "a".into())].into_iter().chain((s.calendars.iter().filter(|c| c.name() == WORK).count() > 1).then_some((WORK.into(), "".into()))).collect());
    assert!(t.here().contains(&"Pasta".to_string()));

    // ---- a calendar that goes away there ----
    curl(&["-u", "max:se cret:é", "-X", "DELETE", &format!("{url}max/work/")]);
    t.sync();
    assert!(!t.store().calendars.iter().any(|c| c.name() == WORK && c.account() == "a"));

    // ---- a link ----
    let link = home.join("link.ics");
    std::fs::write(&link, new.replace("BEGIN:VEVENT", "X-WR-CALNAME:Matches\r\nBEGIN:VEVENT").replace("Film", "Match")).unwrap();
    let linked = Account { id: "l".into(), name: "Google".into(), how: How::Links(vec![Link { url: format!("file://{}", link.display()), name: "x".into() }]), on: true };
    let l = now(t.syncer.run(&[t.account.clone(), linked.clone()]));
    // a file is no answer of a server
    assert!(l["l"].is_err() && l["a"].is_ok());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let web = Server(Command::new("python3").args(["-I", "-m", "http.server", "--bind", "127.0.0.1", "--directory", home.to_str().unwrap(), &port.to_string()]).stderr(std::process::Stdio::null()).spawn().unwrap());
    std::thread::sleep(std::time::Duration::from_secs(1));
    let linked = Account { how: How::Links(vec![Link { url: format!("http://127.0.0.1:{port}/link.ics"), name: "x".into() }]), ..linked };
    let run = || now(t.syncer.run(&[t.account.clone(), linked.clone()]));
    assert_eq!(run()["l"], Ok(()));
    let s = t.store();
    let m = &s.calendars[t.at(&s, "Matches")];
    assert!(m.is_read_only() && m.len() == 1 && !m.text().contains("127.0.0.1"));
    std::fs::write(&link, new.replace("Film", "Replay")).unwrap();
    run().remove("l").unwrap().unwrap();
    assert!(t.here().contains(&"Replay".to_string()) && !t.here().contains(&"Match".to_string()));
    // out of order: what was there stays
    std::fs::write(&link, "<html>").unwrap();
    assert!(run()["l"].is_err() && t.here().contains(&"Replay".to_string()));

    // ---- signed out: everything is there, nothing stays here ----
    t.sync();
    let local = t.store().calendars.iter().filter(|c| c.account().is_empty()).count();
    t.account.on = false;
    assert!(t.result().is_ok());
    let s = t.store();
    assert!(s.calendars.iter().all(|c| c.account().is_empty()) && s.calendars.len() == local, "only what was only here");
    t.account.on = true;
    assert_eq!(t.titles("home").len(), 7);
    drop((server, web));
    std::fs::remove_dir_all(home).unwrap();
    println!("sync: all passed");
}
