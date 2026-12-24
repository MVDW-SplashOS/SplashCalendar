//! The window under Xvfb, on calendars of its own.

use adw::prelude::*;
use gtk::{gio, glib};
use splash_calendar::gui::{self, Window};
use splash_calendar::time::{day, Wall};
use splash_calendar::ui;

fn settle(ms: u64) {
    let ctx = glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        while ctx.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `SPLASH_SHOTS=<dir>`: keep pictures of the windows.
fn shot(w: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        w.queue_draw();
        assert!((0..40).any(|_| {
            settle(50);
            ui::screenshot(w, &path)
        }));
    }
}

/// Warnings and criticals from GTK fail the test.
fn strict() {
    glib::log_set_writer_func(|level, fields| {
        if matches!(level, glib::LogLevel::Critical | glib::LogLevel::Warning) {
            let msg = fields.iter().find(|f| f.key() == "MESSAGE").and_then(|f| f.value_str()).unwrap_or("").to_string();
            // the test display has no portals and no notification daemon
            if !["portal", "Vulkan", "EGL", "a11y", "accessib", "dconf", "org.freedesktop.Notifications"].iter().any(|s| msg.contains(s)) {
                eprintln!("GTK complained: {msg}");
                std::process::abort();
            }
        }
        glib::LogWriterOutput::Handled
    });
}

/// Run a window action: `win.name`.
fn act(w: &adw::ApplicationWindow, name: &str, arg: Option<&str>) {
    gtk::prelude::WidgetExt::activate_action(w, name, arg.map(|a| a.to_variant()).as_ref()).unwrap_or_else(|_| panic!("no action {name}"));
}

fn children(w: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut c = w.as_ref().first_child();
    while let Some(x) = c {
        c = x.next_sibling();
        out.extend(children(&x));
        out.push(x);
    }
    out
}

fn chips(w: &impl IsA<gtk::Widget>) -> Vec<gtk::Button> {
    children(w).into_iter().filter(|c| c.has_css_class("event")).filter_map(|c| c.downcast().ok()).collect()
}

fn button(w: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
    children(w).into_iter().filter_map(|c| c.downcast::<gtk::Button>().ok()).find(|b| b.label().as_deref() == Some(label)).unwrap_or_else(|| panic!("no button {label}"))
}

fn main() {
    strict();
    let home = std::env::temp_dir().join(format!("splash-calendar-{}", std::process::id()));
    std::env::set_var("XDG_CONFIG_HOME", home.join("config"));
    std::env::set_var("XDG_DATA_HOME", home.join("data"));
    std::env::set_var("XDG_STATE_HOME", home.join("state"));
    adw::init().expect("a display");
    let app = adw::Application::builder().application_id("com.splashos.Calendar.Test").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    let dir = home.join("calendars");
    std::fs::create_dir_all(&dir).unwrap();
    let event = |uid: &str, lines: &str| format!("BEGIN:VEVENT\nUID:{uid}\n{lines}\nEND:VEVENT\n");
    let file = |name: &str, color: &str, events: String| format!("BEGIN:VCALENDAR\nVERSION:2.0\nX-WR-CALNAME:{name}\nX-APPLE-CALENDAR-COLOR:{color}\n{events}END:VCALENDAR\n");
    std::fs::write(dir.join("personal.ics"), file("Personal", "#3584e4",
        event("1", "SUMMARY:Dentist\nDTSTART:20261209T140000\nDTEND:20261209T143000") + &event("2", "SUMMARY:Holiday\nDTSTART;VALUE=DATE:20261224\nDTEND;VALUE=DATE:20261229") + &event("3", "SUMMARY:Dinner with Robin\nDTSTART:20261212T190000\nDTEND:20261212T220000\nLOCATION:Station"))).unwrap();
    std::fs::write(dir.join("work.ics"), file("Work", "#e5a50a",
        event("4", "SUMMARY:Standup\nDTSTART:20261201T093000\nDTEND:20261201T094500\nRRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR") + &event("5", "SUMMARY:Review\nDTSTART:20261209T133000\nDTEND:20261209T150000"))).unwrap();

    let w = Window::new(&app, dir.clone());
    w.window.present();
    let d = day(2026, 12, 12);
    w.go(d);
    settle(500);
    assert!(w.title.label().ends_with("2026"));
    // 5 days of holiday, 23 standups and the rest, from 30 November to 3 January
    let standups = 24;
    assert_eq!(chips(&w.month).len(), 5 + standups + 3);
    shot(&w.window, "month");

    // a new event by filling in the dialog
    let e = w.create(Wall::new(d, 11, 0), false);
    settle(400);
    e.title.set_text("Market");
    // the end follows the start, also past midnight
    e.start.set_text("23:30");
    assert_eq!((e.end.text().as_str(), e.end_day.get()), ("00:30", d + 1));
    e.start.set_text("nonsense");
    assert!(!e.save.is_sensitive());
    e.start.set_text("9");
    assert_eq!((e.end.text().as_str(), e.end_day.get()), ("10:00", d));
    e.end.set_text("8:00");
    assert!(!e.save.is_sensitive());
    e.end.set_text("10:30");
    e.repeat.set_selected(2);
    settle(200);
    shot(&w.window, "editor");
    e.save.emit_clicked();
    settle(400);
    assert_eq!(w.on(d).iter().map(|s| s.event.title.as_str()).collect::<Vec<_>>(), ["Market", "Dinner with Robin"]);
    assert_eq!(w.on(d + 7).len(), 1);

    // click an event, delete one day of it, and undo that
    chips(&w.month).iter().find(|b| b.tooltip_text().unwrap().starts_with("Market")).unwrap().emit_clicked();
    settle(400);
    let dialog = w.window.visible_dialog().expect("the event");
    button(&dialog, "Delete Only This Day").emit_clicked();
    settle(500);
    assert_eq!((w.on(d).len(), w.on(d + 7).len()), (1, 1));
    button(&w.window, "Undo").emit_clicked();
    settle(300);
    assert_eq!(w.on(d).len(), 2);

    // all day: the last day is part of it
    let e = w.create(Wall::new(d + 1, 9, 0), true);
    settle(300);
    e.title.set_text("Fair");
    // that day at nine
    e.remind.set_selected(1);
    shot(&w.window, "reminder");
    e.end_day.set(d + 2);
    e.save.emit_clicked();
    settle(300);
    assert!(w.on(d + 2).iter().any(|s| s.event.title == "Fair") && !w.on(d + 3).iter().any(|s| s.event.title == "Fair"));
    assert!(std::fs::read_to_string(dir.join("personal.ics")).unwrap().contains("DTEND;VALUE=DATE:20261215"));
    assert!(std::fs::read_to_string(dir.join("personal.ics")).unwrap().contains("TRIGGER:PT540M"));

    // the week
    w.go(d - 3);
    act(&w.window, "win.view", Some("week"));
    settle(500);
    shot(&w.window, "week");
    let all = chips(&w.week);
    assert_eq!(all.len(), 5 + 2 + 2);
    let width = |t: &str| all.iter().find(|b| b.tooltip_text().unwrap().starts_with(t)).unwrap().width();
    assert!(width("Dentist") * 2 <= width("Standup") + 8, "overlapping ones share the width");

    // another program changes a file; hiding a calendar
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(dir.join("work.ics"), file("Job", "#e5a50a", String::new())).unwrap();
    w.reload();
    assert_eq!(chips(&w.week).len(), 3);
    let check = children(&w.calendars).into_iter().filter_map(|c| c.downcast::<gtk::CheckButton>().ok()).next().unwrap();
    check.set_active(false);
    settle(200);
    assert!(chips(&w.week).is_empty());

    // import into a calendar of its own
    let ics = home.join("trip.ics");
    std::fs::write(&ics, format!("BEGIN:VCALENDAR\n{}END:VCALENDAR", event("9", "SUMMARY:Train\nDTSTART;TZID=America/New_York:20270105T080000\nDTEND;TZID=America/New_York:20270105T100000"))).unwrap();
    w.import(&gio::File::for_path(&ics));
    settle(500);
    shot(&w.window, "import");
    let question = w.window.visible_dialog().expect("the import question").downcast::<adw::AlertDialog>().unwrap();
    assert_eq!(question.heading().unwrap(), "Import 1 Event?");
    question.emit_by_name::<()>("response", &[&"ok"]);
    question.force_close();
    settle(400);
    assert_eq!(w.store.borrow().calendars.len(), 3);
    let train = w.on(day(2027, 1, 5)).remove(0);
    // eight in New York, on the clocks here
    let here = glib::DateTime::from_unix_local(1799154000).unwrap();
    assert_eq!(train.when.start, Wall::new(day(2027, 1, 5), here.hour(), here.minute()));

    // calendars of an account; the window sees the file by itself
    let account = splash_dav::Account { id: "g".into(), name: "Google Work".into(), how: splash_dav::How::Links(vec![]), on: true };
    splash_dav::put(account).unwrap();
    std::fs::write(dir.join("team.ics"), file("Team", "#2ec27e", "X-SPLASHOS-ACCOUNT:g\nX-SPLASHOS-SOURCE:x\nX-SPLASHOS-READONLY:1\n".to_string() + &event("t", "SUMMARY:Offsite\nDTSTART:20270106T100000\nDTEND:20270106T160000\nDESCRIPTION:Bring lunch"))).unwrap();
    settle(1200);
    assert_eq!(w.on(day(2027, 1, 6)).len(), 1);
    w.window.set_default_size(1080, 720);
    shot(&w.window, "account");
    // only to look at
    let e = w.edit(&w.on(day(2027, 1, 6))[0]);
    settle(400);
    shot(&w.window, "read-only");
    assert!(!e.save.is_visible() && !e.title.is_sensitive());
    e.dialog.force_close();
    settle(300);
    // and nothing new goes there
    let e = w.create(Wall::new(day(2027, 1, 7), 11, 0), false);
    settle(300);
    e.title.set_text("Call");
    e.save.emit_clicked();
    settle(300);
    assert!(!std::fs::read_to_string(dir.join("team.ics")).unwrap().contains("Call") && std::fs::read_to_string(dir.join("personal.ics")).unwrap().contains("Call"));
    let team = w.store.borrow().calendars.iter().position(|c| c.name() == "Team").unwrap();
    w.calendar_dialog(Some(team), None);
    settle(400);
    shot(&w.window, "synced");
    let d = w.window.visible_dialog().unwrap().downcast::<adw::AlertDialog>().unwrap();
    assert!(d.body().contains("Google Work") && !d.has_response("remove") && d.has_response("export"));
    d.force_close();
    settle(300);

    // small, and today
    act(&w.window, "win.view", Some("month"));
    w.window.set_default_size(400, 560);
    act(&w.window, "win.today", None);
    settle(400);
    shot(&w.window, "narrow");
    w.window.destroy();
    settle(100);
    assert!(app.windows().is_empty());
    let _ = std::fs::remove_dir_all(home);
    println!("gui: all passed");
}
