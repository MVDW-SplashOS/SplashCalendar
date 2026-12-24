//! The dialog that makes and changes events.

use crate::event::{Event, Freq, Reminder, Rule, Until};
use crate::store::{self, Shown};
use crate::time::{self, Wall, Zone};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What to do when the dialog is done.
pub enum Outcome {
    Save(usize, Event),
    Remove { only_this: bool },
}

const REPEATS: [(&str, Option<(Freq, i32)>); 6] = [
    ("Never", None),
    ("Every Day", Some((Freq::Daily, 1))),
    ("Every Week", Some((Freq::Weekly, 1))),
    ("Every Two Weeks", Some((Freq::Weekly, 2))),
    ("Every Month", Some((Freq::Monthly, 1))),
    ("Every Year", Some((Freq::Yearly, 1))),
];

/// Seconds from the start.
const REMINDERS: [(&str, i64); 7] = [("At the Start", 0), ("5 Minutes Before", -300), ("15 Minutes Before", -900), ("30 Minutes Before", -1800), ("1 Hour Before", -3600), ("1 Day Before", -86_400), ("1 Week Before", -604_800)];
const DAY_REMINDERS: [(&str, i64); 3] = [("That Day at 9:00", 32_400), ("The Day Before at 9:00", -54_000), ("A Week Before at 9:00", -572_400)];

fn reminders(all_day: bool) -> &'static [(&'static str, i64)] {
    if all_day { &DAY_REMINDERS } else { &REMINDERS }
}

/// A button with the date that opens a calendar.
#[derive(Clone)]
pub struct DateButton {
    pub button: gtk::MenuButton,
    day: Rc<Cell<i32>>,
    changed: Rc<RefCell<Box<dyn Fn(i32)>>>,
}

impl DateButton {
    fn new(day: i32) -> DateButton {
        let picker = gtk::Calendar::new();
        let popover = gtk::Popover::builder().child(&picker).build();
        let button = gtk::MenuButton::builder().popover(&popover).valign(gtk::Align::Center).build();
        let b = DateButton { button, day: Rc::new(Cell::new(day)), changed: Rc::new(RefCell::new(Box::new(|_| ()))) };
        b.set(day);
        let (d, p) = (b.day.clone(), picker.clone());
        popover.connect_show(move |_| select(&p, d.get()));
        let this = b.clone();
        picker.connect_day_selected(move |c| {
            let t = c.date();
            let new = time::day(t.year(), t.month(), t.day_of_month());
            if this.day.get() != new {
                this.set(new);
                (this.changed.borrow())(new);
                // another month is leafing, not choosing
                popover.popdown();
            }
        });
        b
    }

    pub fn set(&self, day: i32) {
        self.day.set(day);
        self.button.set_label(&time::format(day, "%a %-d %b %Y"));
    }

    pub fn get(&self) -> i32 {
        self.day.get()
    }
}

pub fn select(c: &gtk::Calendar, day: i32) {
    let (y, m, d) = time::date(day);
    if let Ok(t) = glib::DateTime::from_local(y, m, d, 12, 0, 0.0) {
        c.select_day(&t);
    }
}

pub struct Editor {
    pub dialog: adw::Dialog,
    pub title: adw::EntryRow,
    pub all_day: adw::SwitchRow,
    pub start: gtk::Entry,
    pub end: gtk::Entry,
    pub start_day: DateButton,
    pub end_day: DateButton,
    pub repeat: adw::ComboRow,
    pub save: gtk::Button,
    pub remind: adw::ComboRow,
    ends: adw::SwitchRow,
    until: DateButton,
    until_row: adw::ActionRow,
    calendar: adw::ComboRow,
    location: adw::EntryRow,
    notes: gtk::TextView,
    old: Event,
    /// the rule is more than the choices can say: kept as it is
    custom: bool,
    h24: bool,
}

impl Editor {
    /// `shown`: the event to change; without it `start` (and `all_day`) are
    /// for a new one. `calendars` are those it can go to: without any it is
    /// only to look at.
    pub fn open(parent: &impl IsA<gtk::Widget>, calendars: &[String], calendar: usize, shown: Option<&Shown>, start: Wall, all_day: bool, h24: bool, done: impl Fn(Outcome) + 'static) -> Rc<Editor> {
        let is_new = shown.is_none();
        let read_only = calendars.is_empty();
        let old = shown.map(|s| s.event.clone()).unwrap_or_else(|| Event {
            uid: store::new_uid(),
            title: String::new(),
            location: String::new(),
            notes: String::new(),
            all_day,
            zone: local_zone(),
            start,
            end: start.plus(if all_day { 86_400 } else { 3600 }),
            rule: None,
            odd_rule: false,
            except: vec![],
            instead_of: None,
            reminders: vec![],
        });
        // on the clocks here, whatever its zone; an all-day event that gets
        // a time starts at nine
        let (from, to) = if old.all_day {
            (Wall::new(old.start.day, 9, 0), Wall::new(old.end.day - 1, 10, 0))
        } else {
            (old.zone.convert(old.start, &Zone::Local), old.zone.convert(old.end, &Zone::Local))
        };

        let title = adw::EntryRow::builder().title("Title").text(&old.title).build();
        let location = adw::EntryRow::builder().title("Location").text(&old.location).build();
        let first = adw::PreferencesGroup::new();
        first.add(&title);
        first.add(&location);

        let all = adw::SwitchRow::builder().title("All Day").active(old.all_day).build();
        let when = |title: &str, w: Wall| {
            let day = DateButton::new(w.day);
            let clock = gtk::Entry::builder().text(time::clock(w.sec, h24)).width_chars(8).max_width_chars(8).valign(gtk::Align::Center).build();
            clock.update_property(&[gtk::accessible::Property::Label(&format!("{title} time"))]);
            let row = adw::ActionRow::builder().title(title).build();
            row.add_suffix(&day.button);
            row.add_suffix(&clock);
            (row, day, clock)
        };
        let (start_row, start_day, start_clock) = when("Starts", from);
        let (end_row, end_day, end_clock) = when("Ends", to);
        let times = adw::PreferencesGroup::new();
        times.add(&all);
        times.add(&start_row);
        times.add(&end_row);

        let custom = old.odd_rule || old.rule.as_ref().is_some_and(|r| !r.is_simple(old.start.day) || !REPEATS.iter().any(|(_, f)| *f == Some((r.freq, r.interval))));
        let mut names: Vec<&str> = REPEATS.iter().map(|(n, _)| *n).collect();
        if custom {
            names.push("Custom");
        }
        let repeat = adw::ComboRow::builder().title("Repeat").model(&gtk::StringList::new(&names)).build();
        repeat.set_selected(if custom { 6 } else { REPEATS.iter().position(|(_, f)| *f == old.rule.as_ref().map(|r| (r.freq, r.interval))).unwrap_or(0) as u32 });
        let last = match old.rule.as_ref().map(|r| r.until) {
            Some(Until::Day(d)) => Some(d),
            Some(Until::Unix(u)) => Some(old.zone.wall(u).day),
            // the day of the last one
            Some(Until::Count(_)) if !custom => old.occurrences(old.start.day, old.start.day + 60_000, &[]).last().map(|o| o.original.day),
            _ => None,
        };
        let ends = adw::SwitchRow::builder().title("Stop Repeating").active(last.is_some()).build();
        let until = DateButton::new(last.unwrap_or(from.day + 90));
        let until_row = adw::ActionRow::builder().title("Last Day").build();
        until_row.add_suffix(&until.button);
        let remind = adw::ComboRow::builder().title("Reminder").build();
        let repeating = adw::PreferencesGroup::new();
        repeating.add(&repeat);
        repeating.add(&ends);
        repeating.add(&until_row);
        repeating.add(&remind);

        let choice = adw::ComboRow::builder().title("Calendar").model(&gtk::StringList::new(&calendars.iter().map(String::as_str).collect::<Vec<_>>())).selected(calendar as u32).build();
        let notes = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).top_margin(10).bottom_margin(10).left_margin(12).right_margin(12).height_request(90).accepts_tab(false).build();
        notes.buffer().set_text(&old.notes);
        notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
        notes.add_css_class("notes");
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("card");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.append(&notes);
        let more = adw::PreferencesGroup::new();
        more.add(&choice);
        let noted = adw::PreferencesGroup::builder().title("Notes").build();
        noted.add(&frame);

        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(18).margin_start(12).margin_end(12).build();
        if read_only || old.rule.is_some() || old.odd_rule {
            let l = gtk::Label::builder().label(if read_only { "This calendar can only be read here." } else { "This event repeats: changes are for all of its days." }).wrap(true).css_classes(["dim-label", "caption"]).build();
            column.append(&l);
        }
        for g in [&first, &times, &repeating, &more, &noted] {
            column.append(g);
        }
        if read_only {
            [&first, &times, &repeating].iter().for_each(|g| g.set_sensitive(false));
            notes.set_editable(false);
            more.set_visible(false);
        }
        let cancel = gtk::Button::with_label(if read_only { "Close" } else { "Cancel" });
        let save = gtk::Button::with_label(if is_new { "Add" } else { "Save" });
        save.add_css_class("suggested-action");
        let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
        header.pack_start(&cancel);
        save.set_visible(!read_only);
        header.pack_end(&save);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().child(&column).build()).build()));
        let dialog = adw::Dialog::builder().title(if is_new { "New Event" } else { "Event" }).content_width(460).content_height(620).child(&view).default_widget(&save).build();

        let e = Rc::new(Editor { dialog, title, all_day: all, start: start_clock, end: end_clock, start_day, end_day, repeat, save, remind, ends, until, until_row, calendar: choice, location, notes, custom, h24, old });
        e.wire();

        let done = Rc::new(done);
        if !is_new && !read_only {
            let removes: &[(&str, bool)] = if e.old.rule.is_some() || e.old.instead_of.is_some() { &[("Delete Only This Day", true), ("Delete All Days", false)] } else { &[("Delete Event", false)] };
            let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
            for (label, only_this) in removes {
                let b = gtk::Button::with_label(label);
                b.add_css_class("pill");
                if !only_this {
                    b.add_css_class("destructive-action");
                }
                let (dialog, done, only_this) = (e.dialog.clone(), done.clone(), *only_this);
                b.connect_clicked(move |_| {
                    dialog.close();
                    done(Outcome::Remove { only_this });
                });
                buttons.append(&b);
            }
            column.append(&buttons);
        }
        let d = e.dialog.clone();
        cancel.connect_clicked(move |_| {
            d.close();
        });
        let this = Rc::downgrade(&e);
        e.save.connect_clicked(move |_| {
            if let Some((e, event)) = this.upgrade().and_then(|e| e.result().map(|r| (e, r))) {
                e.dialog.close();
                done(Outcome::Save(e.calendar.selected() as usize, event));
            }
        });
        // the dialog keeps the editor, the editor goes with it
        let keep = RefCell::new(Some(e.clone()));
        e.dialog.connect_closed(move |_| {
            keep.take();
        });
        e.dialog.present(Some(parent));
        e.title.grab_focus();
        e
    }

    /// Does the old event say more about reminders than the choices can?
    fn odd_reminders(&self, all_day: bool) -> bool {
        all_day == self.old.all_day && match self.old.reminders.as_slice() {
            [] => false,
            [Reminder::Start(s)] => !reminders(all_day).iter().any(|(_, x)| x == s),
            _ => true,
        }
    }

    /// The choices for all-day events are others.
    fn fill_reminders(&self) {
        let all_day = self.all_day.is_active();
        let mut names = vec!["None"];
        names.extend(reminders(all_day).iter().map(|(n, _)| *n));
        let at = match self.old.reminders.as_slice() {
            [] => 0,
            _ if self.odd_reminders(all_day) => {
                names.push("Custom");
                names.len() - 1
            }
            [Reminder::Start(s)] => reminders(all_day).iter().position(|(_, x)| x == s).map_or(1, |i| i + 1),
            _ => 1,
        };
        // a choice made here already: something like it
        let chosen = self.remind.model().is_some().then(|| self.remind.selected());
        self.remind.set_model(Some(&gtk::StringList::new(&names)));
        self.remind.set_selected(match chosen {
            Some(0) => 0,
            Some(_) if at == 0 => 1,
            _ => at as u32,
        });
    }

    fn wire(self: &Rc<Self>) {
        self.fill_reminders();
        let weak = Rc::downgrade(self);
        self.all_day.connect_active_notify(move |_| {
            if let Some(e) = weak.upgrade() {
                e.fill_reminders();
            }
        });
        let update = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(e) = weak.upgrade() {
                    e.update();
                }
            }
        };
        update();
        let f = update.clone();
        self.all_day.connect_active_notify(move |_| f());
        let f = update.clone();
        self.repeat.connect_selected_notify(move |_| f());
        let f = update.clone();
        self.ends.connect_active_notify(move |_| f());
        let f = update.clone();
        self.end.connect_changed(move |_| f());
        // the end follows the start, as far apart as they were
        let last = Rc::new(Cell::new((self.start_day.get(), time::parse_clock(&self.start.text()).unwrap_or(0))));
        let follow = {
            let (weak, update) = (Rc::downgrade(self), update.clone());
            move || {
                let Some(e) = weak.upgrade() else { return };
                if let Some(sec) = time::parse_clock(&e.start.text()) {
                    let new = (e.start_day.get(), sec);
                    let old = last.replace(new);
                    if let Some(end) = time::parse_clock(&e.end.text()) {
                        let moved = Wall { day: e.end_day.get(), sec: end }.plus(Wall { day: new.0, sec: new.1 }.minus(Wall { day: old.0, sec: old.1 }));
                        e.end_day.set(moved.day);
                        if moved.sec != end {
                            e.end.set_text(&time::clock(moved.sec, e.h24));
                        }
                    }
                }
                update();
            }
        };
        let f = follow.clone();
        *self.start_day.changed.borrow_mut() = Box::new(move |_| f());
        self.start.connect_changed(move |_| follow());
        *self.end_day.changed.borrow_mut() = Box::new(move |_| update());
        // tidy what was typed: 930 becomes 09:30
        for entry in [&self.start, &self.end] {
            let focus = gtk::EventControllerFocus::new();
            let (weak, h24) = (entry.downgrade(), self.h24);
            focus.connect_leave(move |_| {
                if let Some(e) = weak.upgrade() {
                    if let Some(s) = time::parse_clock(&e.text()).map(|s| time::clock(s, h24)).filter(|s| *s != e.text()) {
                        e.set_text(&s);
                    }
                }
            });
            entry.add_controller(focus);
            entry.set_activates_default(true);
        }
    }

    fn update(&self) {
        let all_day = self.all_day.is_active();
        self.start.set_visible(!all_day);
        self.end.set_visible(!all_day);
        let repeats = (1..6).contains(&self.repeat.selected());
        self.ends.set_visible(repeats);
        self.until_row.set_visible(repeats && self.ends.is_active());
        for e in [&self.start, &self.end] {
            if time::parse_clock(&e.text()).is_none() { e.add_css_class("error") } else { e.remove_css_class("error") }
        }
        let ok = self.result().is_some();
        self.save.set_sensitive(ok);
        // the usual mistake gets an explanation
        let backwards = !ok && (all_day || (time::parse_clock(&self.start.text()).is_some() && time::parse_clock(&self.end.text()).is_some()));
        self.save.set_tooltip_text(backwards.then_some("The event ends before it starts"));
    }

    /// The event as it is filled in, when that makes sense.
    pub fn result(&self) -> Option<Event> {
        let all_day = self.all_day.is_active();
        let mut e = self.old.clone();
        e.title = self.title.text().trim().to_string();
        e.location = self.location.text().trim().to_string();
        let b = self.notes.buffer();
        e.notes = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
        e.all_day = all_day;
        let (start, end);
        if all_day {
            e.zone = Zone::Local;
            start = Wall { day: self.start_day.get(), sec: 0 };
            end = Wall { day: self.end_day.get() + 1, sec: 0 };
            if end <= start {
                return None;
            }
        } else {
            if self.old.all_day {
                e.zone = local_zone();
            }
            let from = Wall { day: self.start_day.get(), sec: time::parse_clock(&self.start.text())? };
            let to = Wall { day: self.end_day.get(), sec: time::parse_clock(&self.end.text())? };
            if to < from {
                return None;
            }
            (start, end) = (Zone::Local.convert(from, &e.zone), Zone::Local.convert(to, &e.zone));
        }
        if start != self.old.start || all_day != self.old.all_day {
            // the days left out move along
            let shift = start.minus(self.old.start);
            e.except = if all_day == self.old.all_day { e.except.iter().map(|w| w.plus(shift)).collect() } else { vec![] };
        }
        (e.start, e.end) = (start, end);
        e.reminders = match self.remind.selected() as usize {
            0 => vec![],
            i => match reminders(all_day).get(i - 1) {
                Some((_, s)) => vec![Reminder::Start(*s)],
                // Custom: as it was
                None => e.reminders,
            },
        };
        if let Some((_, f)) = REPEATS.get(self.repeat.selected() as usize) {
            let until = if self.ends.is_active() { Until::Day(self.until.get().max(start.day)) } else { Until::Forever };
            // as DTSTART is a moment, so must the end be
            let until = match until {
                Until::Day(d) if !all_day => Until::Unix(e.zone.unix(Wall { day: d, sec: 86_399 })),
                u => u,
            };
            let unchanged = self.old.rule.as_ref().is_some_and(|r| !self.custom && Some((r.freq, r.interval)) == *f && matches!(r.until, Until::Count(_)) && self.ends.is_active() && start.day == self.old.start.day && Some(self.until.get()) == self.old.occurrences(start.day, start.day + 60_000, &[]).last().map(|o| o.original.day));
            if !unchanged {
                e.rule = f.map(|(freq, interval)| Rule::simple(freq, interval, until));
            }
            e.odd_rule = false;
        }
        if e.rule.is_none() && !e.odd_rule {
            e.except.clear();
        }
        Some(e)
    }
}

/// The zone here by name, so that the event stays put when you travel.
fn local_zone() -> Zone {
    let id = glib::TimeZone::local().identifier().to_string();
    let link = || std::fs::read_link("/etc/localtime").ok()?.to_str()?.split_once("zoneinfo/").map(|(_, z)| z.to_string());
    let name = Some(id).filter(|i| i.contains('/') && !i.starts_with('/')).or_else(link);
    match name {
        Some(n) if glib::TimeZone::from_identifier(Some(&n)).is_some() => Zone::Named(n),
        _ => Zone::Local,
    }
}
