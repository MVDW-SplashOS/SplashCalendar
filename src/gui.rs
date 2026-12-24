//! The window: the month or the week, and the calendars beside it.

use crate::canvas::{self, Canvas, Place};
use crate::editor::{self, Editor, Outcome};
use crate::store::{self, Shown, Store, COLORS};
use crate::time::{self, Wall};
use crate::{ics, sync, ui, APP_ID};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

const HOUR: i32 = 52;
const GUTTER: i32 = 56;
const CHIP: i32 = 23;

pub fn startup(app: &adw::Application) {
    ui::style(include_str!("style.css"));
    ui::about!(app, APP_ID, "Calendar");
    let a = app.clone();
    ui::action(app, app, "app", "quit", &["<Control>q"], move || a.quit());
    app.set_accels_for_action("window.close", &["<Control>w"]);
}

thread_local! {
    static WINDOW: RefCell<Weak<Window>> = const { RefCell::new(Weak::new()) };
}

pub fn activate(app: &adw::Application, files: &[gio::File]) {
    let w = WINDOW.with_borrow(Weak::upgrade).unwrap_or_else(|| {
        let w = Window::new(app, store::default_dir());
        WINDOW.set(Rc::downgrade(&w));
        w
    });
    w.window.present();
    for f in files {
        w.import(f);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    Month,
    Week,
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub store: RefCell<Store>,
    pub title: gtk::Label,
    pub month: Canvas,
    pub week: Canvas,
    pub calendars: gtk::ListBox,
    stack: gtk::Stack,
    month_head: gtk::Box,
    week_head: gtk::Grid,
    week_scroll: gtk::ScrolledWindow,
    picker: gtk::Calendar,
    split: adw::OverlaySplitView,
    toasts: adw::ToastOverlay,
    colors: gtk::CssProvider,
    settings: RefCell<ui::Settings>,
    dir: PathBuf,
    view: Cell<View>,
    /// the day the view is about
    day: Cell<i32>,
    /// what "today" was when it was drawn
    today: Cell<i32>,
    /// setting the picker, not using it
    quiet: Cell<bool>,
    h24: bool,
    sunday: bool,
    open: Cell<bool>,
    /// who else writes the files
    monitor: RefCell<Option<gio::FileMonitor>>,
}

/// The online accounts: their id and name.
fn accounts() -> Vec<(String, String)> {
    splash_dav::accounts().unwrap_or_default().into_iter().map(|a| (a.id, a.name)).collect()
}

/// The desktop's clock format; 24 hours without its schema.
pub fn h24() -> bool {
    const ID: &str = "org.gnome.desktop.interface";
    gio::SettingsSchemaSource::default().and_then(|s| s.lookup(ID, true)).filter(|s| s.has_key("clock-format")).is_none_or(|_| gio::Settings::new(ID).string("clock-format") == "24h")
}

impl Window {
    pub fn new(app: &adw::Application, dir: PathBuf) -> Rc<Window> {
        let (store, errors) = Store::open(&dir);
        let settings = ui::Settings::open("splash-calendar");
        let view = if settings.string("view").as_deref() == Some("week") { View::Week } else { View::Month };

        // ---- the side ----
        let picker = gtk::Calendar::builder().margin_top(6).margin_start(10).margin_end(10).build();
        let calendars = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).margin_top(12).build();
        calendars.add_css_class("navigation-sidebar");
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.append(&picker);
        side.append(&calendars);
        let side_view = adw::ToolbarView::new();
        let side_header = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Calendar", "")).build();
        let add_calendar = ui::icon_button("list-add-symbolic", "New Calendar");
        add_calendar.set_action_name(Some("win.new-calendar"));
        side_header.pack_start(&add_calendar);
        side_view.add_top_bar(&side_header);
        side_view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&side).build()));

        // ---- the header ----
        let header = adw::HeaderBar::new();
        let side_button = gtk::ToggleButton::builder().icon_name("sidebar-show-symbolic").tooltip_text("Calendars").build();
        let today = gtk::Button::builder().label("Today").action_name("win.today").build();
        let arrows = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        for (icon, tip, action) in [("go-previous-symbolic", "Earlier", "win.previous"), ("go-next-symbolic", "Later", "win.next")] {
            let b = ui::icon_button(icon, tip);
            b.add_css_class("flat");
            b.set_action_name(Some(action));
            arrows.append(&b);
        }
        header.pack_start(&side_button);
        header.pack_start(&today);
        header.pack_start(&arrows);
        let title = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["month-title"]).build();
        header.set_title_widget(Some(&title));
        let menu = gio::Menu::new();
        for section in [&[("_Month", "win.view::month"), ("_Week", "win.view::week"), ("_Today", "win.today")][..], &[("_Import…", "win.import"), ("New _Calendar…", "win.new-calendar")], &[("_About Calendar", "app.about")]] {
            let m = gio::Menu::new();
            section.iter().for_each(|(l, a)| m.append(Some(l), Some(a)));
            menu.append_section(None, &m);
        }
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Main Menu").primary(true).build());
        let new = ui::icon_button("list-add-symbolic", "New Event");
        new.set_action_name(Some("win.new"));
        header.pack_end(&new);
        let views = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        views.add_css_class("linked");
        for (label, target) in [("Month", "month"), ("Week", "week")] {
            views.append(&gtk::ToggleButton::builder().label(label).action_name("win.view").action_target(&target.to_variant()).build());
        }
        header.pack_end(&views);

        // ---- the month ----
        let month_head = gtk::Box::builder().homogeneous(true).build();
        let month = Canvas::new(6 * 54, 7, 6);
        month.set_vexpand(true);
        let month_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        month_page.append(&month_head);
        month_page.append(&month);

        // ---- the week ----
        let week_head = gtk::Grid::builder().column_homogeneous(true).margin_start(GUTTER).row_spacing(2).margin_bottom(4).build();
        let week = Canvas::new(24 * HOUR, 7, 24);
        let gutter = gtk::Fixed::builder().width_request(GUTTER).build();
        let h24 = h24();
        for h in 1..24 {
            let l = gtk::Label::builder().label(time::clock(h * 3600, h24)).css_classes(["hour", "numeric"]).xalign(1.0).width_request(GUTTER - 8).build();
            gutter.put(&l, 0.0, (h * HOUR - 9) as f64);
        }
        let week_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        week_box.append(&gutter);
        week_box.append(&week);
        let week_scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&week_box).build();
        let week_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        week_page.append(&week_head);
        week_page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        week_page.append(&week_scroll);

        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        stack.add_named(&month_page, Some("month"));
        stack.add_named(&week_page, Some("week"));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let content = adw::ToolbarView::new();
        content.add_top_bar(&header);
        content.set_content(Some(&toasts));
        let split = adw::OverlaySplitView::builder().sidebar(&side_view).content(&content).min_sidebar_width(260.0).max_sidebar_width(280.0).build();
        split.bind_property("show-sidebar", &side_button, "active").bidirectional().sync_create().build();

        let window = adw::ApplicationWindow::builder().application(app).title("Calendar").default_width(1080).default_height(720).width_request(380).height_request(400).content(&split).build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 860.0, adw::LengthUnit::Sp));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);
        let small = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 620.0, adw::LengthUnit::Sp));
        small.add_setter(&split, "collapsed", Some(&true.to_value()));
        // these are in the menu and on the keyboard too
        small.add_setter(&views, "visible", Some(&false.to_value()));
        small.add_setter(&today, "visible", Some(&false.to_value()));
        window.add_breakpoint(small);

        let colors = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(&WidgetExt::display(&window), &colors, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let t = time::now().day;
        let w = Rc::new(Window {
            window, title, month, week, calendars, stack, month_head, week_head, week_scroll, picker, split, toasts, colors, dir,
            store: RefCell::new(store), settings: RefCell::new(settings),
            view: Cell::new(view), day: Cell::new(t), today: Cell::new(t), quiet: Cell::new(false),
            h24, sunday: time::week_starts_sunday(), open: Cell::new(true), monitor: RefCell::default(),
        });
        w.actions(app);
        w.wire();
        w.fill_calendars();
        w.show();
        // the working day in view, the first time
        let fresh = Cell::new(true);
        w.week_scroll.vadjustment().connect_upper_notify(move |a| {
            if a.upper() >= (24 * HOUR) as f64 && fresh.replace(false) {
                let a = a.clone();
                glib::idle_add_local_once(move || a.set_value((HOUR * 8 - HOUR / 2) as f64));
            }
        });
        errors.iter().for_each(|e| w.say(e));
        w
    }

    fn actions(self: &Rc<Self>, app: &adw::Application) {
        let on = |name: &str, keys: &[&str], f: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            ui::action(app, &self.window, "win", name, keys, move || {
                if let Some(w) = weak.upgrade() {
                    f(&w);
                }
            });
        };
        on("new", &["<Control>n"], |w| {
            let now = time::now();
            let hour = if w.day.get() == now.day { (now.sec / 3600 + 1).min(23) } else { 9 };
            w.create(Wall::new(w.day.get(), hour, 0), false);
        });
        on("today", &["<Alt>Home", "<Control>t"], |w| w.go(time::now().day));
        on("previous", &["<Alt>Left", "Page_Up"], |w| w.step(-1));
        on("next", &["<Alt>Right", "Page_Down"], |w| w.step(1));
        on("new-calendar", &[], |w| w.calendar_dialog(None, None));
        on("import", &["<Control>o"], |w| {
            let w = w.clone();
            glib::spawn_future_local(async move {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some("Calendar Files"));
                filter.add_mime_type("text/calendar");
                filter.add_suffix("ics");
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);
                if let Ok(f) = gtk::FileDialog::builder().title("Import").filters(&filters).build().open_future(Some(&w.window)).await {
                    w.import(&f);
                }
            });
        });
        let state = if self.view.get() == View::Week { "week" } else { "month" };
        let view = gio::SimpleAction::new_stateful("view", Some(glib::VariantTy::STRING), &state.to_variant());
        let weak = Rc::downgrade(self);
        view.connect_activate(move |a, v| {
            if let (Some(w), Some(v)) = (weak.upgrade(), v) {
                a.set_state(v);
                w.view.set(if v.str() == Some("week") { View::Week } else { View::Month });
                w.settings.borrow_mut().set_string("view", v.str().unwrap_or("month"));
                w.show();
            }
        });
        self.window.add_action(&view);
        app.set_accels_for_action("win.view::month", &["<Alt>1"]);
        app.set_accels_for_action("win.view::week", &["<Alt>2"]);
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.picker.connect_day_selected(move |c| {
            if let Some(w) = weak.upgrade().filter(|w| !w.quiet.get()) {
                let d = c.date();
                w.go(time::day(d.year(), d.month(), d.day_of_month()));
            }
        });
        let weak = Rc::downgrade(self);
        self.month.connect_resized(move || {
            if let Some(w) = weak.upgrade().filter(|w| w.view.get() == View::Month) {
                w.show_month();
            }
        });
        // an empty hour makes an event there
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |g, _, x, y| {
            let Some(w) = weak.upgrade() else { return };
            g.set_state(gtk::EventSequenceState::Claimed);
            let column = (x / w.week.width().max(1) as f64 * 7.0) as i32;
            let half = ((y / HOUR as f64 * 2.0) as i32).clamp(0, 47);
            w.create(Wall::new(w.week_start(w.day.get()) + column.clamp(0, 6), half / 2, half % 2 * 30), false);
        });
        self.week.add_controller(click);
        // the wheel leafs through the months
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE);
        let weak = Rc::downgrade(self);
        wheel.connect_scroll(move |_, _, dy| {
            if let Some(w) = weak.upgrade().filter(|_| dy != 0.0) {
                w.step(dy.signum() as i32);
            }
            glib::Propagation::Stop
        });
        self.month.add_controller(wheel);
        // the service that syncs may have written the files, or another program
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            if let Some(w) = weak.upgrade().filter(|_| win.is_active()) {
                sync::ask();
                w.reload();
            }
        });
        if let Ok(m) = gio::File::for_path(&self.dir).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            let weak = Rc::downgrade(self);
            let waiting = Rc::new(Cell::new(false));
            m.connect_changed(move |_, _, _, _| {
                if waiting.replace(true) {
                    return;
                }
                let (weak, waiting) = (weak.clone(), waiting.clone());
                glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                    waiting.set(false);
                    if let Some(w) = weak.upgrade().filter(|w| w.open.get()) {
                        w.reload();
                    }
                });
            });
            self.monitor.replace(Some(m));
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(30, move || match weak.upgrade().filter(|w| w.open.get()) {
            Some(w) => {
                w.tick();
                // what came while a dialog was open
                w.reload();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let keep = RefCell::new(Some(self.clone()));
        self.window.connect_destroy(move |win| {
            if let Some(w) = keep.take() {
                w.open.set(false);
                gtk::style_context_remove_provider_for_display(&WidgetExt::display(win), &w.colors);
            }
        });
    }

    fn say(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    /// A change to the store: show it, or say why not.
    fn change<T>(self: &Rc<Self>, f: impl FnOnce(&mut Store) -> Result<T, String>) -> Option<T> {
        let r = f(&mut self.store.borrow_mut());
        if r.is_err() {
            // what is in the files, not what could not be written
            self.store.replace(Store::open(&self.dir).0);
        }
        self.fill_calendars();
        self.show();
        r.map_err(|e| self.say(&e)).ok()
    }

    pub fn reload(self: &Rc<Self>) {
        // never under an open dialog: it knows events by their place
        if self.window.visible_dialog().is_none() && self.store.borrow().is_outdated() {
            let (store, errors) = Store::open(&self.dir);
            self.store.replace(store);
            errors.iter().for_each(|e| self.say(e));
            self.fill_calendars();
            self.show();
        }
    }

    fn tick(&self) {
        let now = time::now();
        // midnight: follow the day, unless you were looking elsewhere
        let old = self.today.replace(now.day);
        if old != now.day {
            if self.day.get() == old {
                self.day.set(now.day);
            }
            self.show();
        }
        self.show_now();
    }

    // ---- going places ----

    pub fn go(&self, day: i32) {
        self.day.set(day);
        self.show();
    }

    fn step(&self, n: i32) {
        let d = self.day.get();
        self.go(match self.view.get() {
            View::Week => d + 7 * n,
            View::Month => {
                let (y, m, dd) = time::date(d);
                let (y, m) = time::add_months(y, m, n);
                time::day(y, m, dd.min(time::days_in_month(y, m)))
            }
        });
    }

    fn week_start(&self, day: i32) -> i32 {
        if self.sunday { day - (time::weekday(day) + 1) % 7 } else { day - time::weekday(day) }
    }

    fn show(self: &Window) {
        let day = self.day.get();
        self.quiet.set(true);
        editor::select(&self.picker, day);
        self.quiet.set(false);
        let month = time::format(day, "%B %Y");
        // some languages write months small
        let mut chars = month.chars();
        let month: String = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
        match self.view.get() {
            View::Month => {
                self.title.set_label(&month);
                self.stack.set_visible_child_name("month");
                self.show_month();
            }
            View::Week => {
                // the week's number is that of its Thursday
                let first = self.week_start(day);
                let monday = if self.sunday { first + 1 } else { first };
                self.title.set_label(&format!("{month}, week {}", time::format(monday, "%-V")));
                self.stack.set_visible_child_name("week");
                self.show_week();
            }
        }
    }

    /// An event as a button, in its calendar's colour.
    fn chip(self: &Window, s: &Shown, text: &str) -> gtk::Button {
        let label = gtk::Label::builder().label(text).xalign(0.0).yalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let b = gtk::Button::builder().child(&label).css_classes(["event".to_string(), format!("calendar-{}", s.calendar)]).build();
        if s.when.end.max(s.when.start) < time::now() {
            b.add_css_class("past");
        }
        b.set_tooltip_text(Some(&self.describe(s)));
        let s = s.clone();
        b.connect_clicked(move |b| {
            // through the window: the chip itself does not live long
            let Some(w) = WINDOW_OF.with_borrow(|l| l.iter().filter_map(Weak::upgrade).find(|w| b.root().and_downcast_ref::<adw::ApplicationWindow>() == Some(&w.window))) else { return };
            if let Some(p) = b.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                p.popdown();
            }
            w.edit(&s);
        });
        b
    }

    fn describe(&self, s: &Shown) -> String {
        let clock = |w: Wall| time::clock(w.sec, self.h24);
        let when = match (s.event.all_day, s.when.last_day() > s.when.start.day) {
            (true, false) => "All day".to_string(),
            (true, true) => format!("{} to {}", time::format(s.when.start.day, "%-d %B"), time::format(s.when.last_day(), "%-d %B")),
            (false, false) => format!("{} to {}", clock(s.when.start), clock(s.when.end)),
            (false, true) => format!("{} {} to {} {}", time::format(s.when.start.day, "%-d %B"), clock(s.when.start), time::format(s.when.end.day, "%-d %B"), clock(s.when.end)),
        };
        [title_of(s), &when, &s.event.location].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join("\n")
    }

    fn chip_on(&self, s: &Shown, day: i32) -> gtk::Button {
        let text = if s.event.all_day || s.when.start.day < day { title_of(s).to_string() } else { format!("{} {}", time::clock(s.when.start.sec, self.h24), title_of(s)) };
        self.chip(s, &text)
    }

    fn show_month(&self) {
        while let Some(c) = self.month_head.first_child() {
            self.month_head.remove(&c);
        }
        let (y, m, _) = time::date(self.day.get());
        let first = self.week_start(time::day(y, m, 1));
        for i in 0..7 {
            self.month_head.append(&gtk::Label::builder().label(time::format(first + i, "%a")).css_classes(["weekday"]).build());
        }
        // five weeks when they are enough
        let weeks = if first + 35 >= time::day(y, m, 1) + time::days_in_month(y, m) { 5 } else { 6 };
        let events = self.store.borrow().shown(first, first + weeks * 7);
        let room = (self.month.height() / weeks - 32).max(0) / CHIP;
        let today = time::now().day;
        let mut cells = Vec::new();
        for i in 0..weeks * 7 {
            let day = first + i;
            let cell = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["day"]).build();
            let (_, month, d) = time::date(day);
            if month != m {
                cell.add_css_class("outside");
            }
            if time::weekday(day) >= 5 {
                cell.add_css_class("weekend");
            }
            let number = gtk::Label::builder().label(d.to_string()).halign(gtk::Align::End).css_classes(["number", "numeric"]).build();
            if day == today {
                cell.add_css_class("today");
            }
            cell.append(&number);
            let on: Vec<&Shown> = events.iter().filter(|s| s.when.start.day <= day && s.when.last_day() >= day).collect();
            // the last line says how many more, unless all fit
            let fit = if on.len() as i32 <= room { on.len() } else { (room - 1).max(0) as usize };
            for s in &on[..fit] {
                cell.append(&self.chip_on(s, day));
            }
            if fit < on.len() {
                let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).width_request(220).build();
                list.append(&gtk::Label::builder().label(time::format(day, "%A %-d %B")).css_classes(["heading"]).margin_bottom(4).build());
                on.iter().for_each(|s| list.append(&self.chip_on(s, day)));
                let more = gtk::MenuButton::builder().label(if fit == 0 { format!("{}", on.len()) } else { format!("{} more", on.len() - fit) }).popover(&gtk::Popover::builder().child(&list).build()).build();
                more.add_css_class("flat");
                if let Some(b) = more.first_child() {
                    b.add_css_class("more");
                }
                cell.append(&more);
            }
            let click = gtk::GestureClick::new();
            let window = self.window.downgrade();
            click.connect_released(move |g, _, _, _| {
                g.set_state(gtk::EventSequenceState::Claimed);
                if let Some(w) = WINDOW_OF.with_borrow(|l| l.iter().filter_map(Weak::upgrade).find(|w| Some(&w.window) == window.upgrade().as_ref())) {
                    w.day.set(day);
                    w.create(Wall::new(day, 9, 0), true);
                }
            });
            cell.add_controller(click);
            let (column, row) = ((i % 7) as f64, (i / 7) as f64);
            cells.push((cell.upcast(), Place { x: column / 7.0, y: row / weeks as f64, w: 1.0 / 7.0, h: 1.0 / weeks as f64 }));
        }
        self.month.set_rows(weeks);
        self.month.fill(cells);
    }

    fn show_week(&self) {
        while let Some(c) = self.week_head.first_child() {
            self.week_head.remove(&c);
        }
        let first = self.week_start(self.day.get());
        let today = time::now().day;
        for i in 0..7 {
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).halign(gtk::Align::Center).margin_bottom(4).build();
            b.append(&gtk::Label::builder().label(time::format(first + i, "%a")).css_classes(["weekday"]).build());
            let n = gtk::Label::builder().label(time::date(first + i).2.to_string()).css_classes(["number", "numeric"]).build();
            if first + i == today {
                n.add_css_class("today");
            }
            b.append(&n);
            self.week_head.attach(&b, i, 0, 1, 1);
        }
        let events = self.store.borrow().shown(first, first + 7);
        // whole days, and what takes longer than one, go on top
        let long = |s: &&Shown| s.event.all_day || s.when.end.minus(s.when.start) >= 86_400;
        let mut rows: Vec<i32> = Vec::new();
        for s in events.iter().filter(long) {
            let (from, to) = ((s.when.start.day - first).max(0), (s.when.last_day() - first).min(6));
            let row = rows.iter().position(|end| *end < from).unwrap_or_else(|| {
                rows.push(-1);
                rows.len() - 1
            });
            rows[row] = to;
            let chip = self.chip(s, title_of(s));
            chip.set_margin_start(1);
            chip.set_margin_end(1);
            self.week_head.attach(&chip, from, row as i32 + 1, to - from + 1, 1);
        }
        let mut children = Vec::new();
        for i in 0..7 {
            let day = first + i;
            let on: Vec<&Shown> = events.iter().filter(|s| !long(s) && s.when.start.day <= day && s.when.last_day() >= day).collect();
            let spans: Vec<(i32, i32)> = on
                .iter()
                .map(|s| {
                    let from = if s.when.start.day < day { 0 } else { s.when.start.sec };
                    let to = if s.when.end.day > day { 86_400 } else { s.when.end.sec };
                    // half an hour at least: it has to be readable
                    (from.min(86_400 - 1800), to.max(from.min(86_400 - 1800) + 1800))
                })
                .collect();
            for ((s, span), (column, of)) in on.iter().zip(&spans).zip(canvas::columns(&spans)) {
                let tall = span.1 - span.0 >= 3000;
                let clock = time::clock(s.when.start.sec, self.h24);
                let chip = self.chip(s, &if tall { format!("{}\n{clock}", title_of(s)) } else { title_of(s).to_string() });
                chip.add_css_class("timed");
                let w = 1.0 / 7.0 / of as f64;
                children.push((chip.upcast(), Place { x: i as f64 / 7.0 + w * column as f64, y: span.0 as f64 / 86_400.0, w, h: (span.1 - span.0) as f64 / 86_400.0 }));
            }
        }
        self.week.fill(children);
        self.show_now();
    }

    fn show_now(&self) {
        let now = time::now();
        let column = now.day - self.week_start(self.day.get());
        self.week.set_now((0..7).contains(&column).then_some((column, now.sec as f64 / 86_400.0)));
    }

    // ---- events ----

    /// The calendars you can put something in: where they are, and their names.
    fn writable(&self) -> (Vec<usize>, Vec<String>) {
        let accounts = accounts();
        let s = self.store.borrow();
        let all: Vec<_> = s.calendars.iter().enumerate().filter(|(_, c)| !c.is_read_only()).map(|(i, c)| (i, c.name(), c.account())).collect();
        let twice = |n: &str| all.iter().filter(|(_, o, _)| o == n).count() > 1;
        // "Home" is a name that many have
        let name = |n: &String, a: &str| match accounts.iter().find(|(id, _)| id == a) {
            Some((_, a)) if twice(n) => format!("{n} ({a})"),
            _ => n.clone(),
        };
        (all.iter().map(|(i, ..)| *i).collect(), all.iter().map(|(_, n, a)| name(n, a)).collect())
    }

    pub fn create(self: &Rc<Self>, start: Wall, all_day: bool) -> Rc<Editor> {
        let start = if all_day { Wall { day: start.day, sec: 0 } } else { start };
        // the one used last
        let last = self.settings.borrow().string("calendar");
        let (places, names) = self.writable();
        if places.is_empty() {
            // only calendars to look at: one for this then
            self.change(|s| s.add("Personal", COLORS[0], None));
            return self.create(start, all_day);
        }
        let at = names.iter().position(|n| Some(n) == last.as_ref()).unwrap_or(0);
        let this = self.clone();
        Editor::open(&self.window, &names.clone(), at, None, start, all_day, self.h24, move |o| {
            if let Outcome::Save(c, e) = o {
                this.settings.borrow_mut().set_string("calendar", &names[c]);
                this.change(|s| s.put(places[c], None, &e));
            }
        })
    }

    pub fn edit(self: &Rc<Self>, shown: &Shown) -> Rc<Editor> {
        let (this, s) = (self.clone(), shown.clone());
        let (places, names) = if self.store.borrow().calendars[shown.calendar].is_read_only() { Default::default() } else { self.writable() };
        let at = places.iter().position(|i| *i == shown.calendar).unwrap_or(0);
        Editor::open(&self.window, &names, at, Some(shown), shown.event.start, false, self.h24, move |o| match o {
            Outcome::Save(c, e) => {
                this.change(|st| st.put(places[c], Some((s.calendar, s.index)), &e));
            }
            Outcome::Remove { only_this } => {
                let (whole, path) = (this.store.borrow().whole(&s), this.store.borrow().calendars[s.calendar].path.clone());
                if this.change(|st| st.remove(&s, only_this)).is_some() {
                    let toast = adw::Toast::builder().title(glib::markup_escape_text(&format!("“{}” deleted", title_of(&s)))).button_label("Undo").build();
                    let w = this.clone();
                    toast.connect_button_clicked(move |_| {
                        let whole = whole.clone();
                        w.change(|st| {
                            let i = st.calendars.iter().position(|c| c.path == path).ok_or("The event could not be brought back")?;
                            st.merge(i, whole)
                        });
                    });
                    this.toasts.add_toast(toast);
                }
            }
        })
    }

    // ---- calendars ----

    fn fill_calendars(self: &Rc<Self>) {
        WINDOW_OF.with_borrow_mut(|l| {
            l.retain(|w| w.strong_count() > 0);
            if !l.iter().any(|w| w.ptr_eq(&Rc::downgrade(self))) {
                l.push(Rc::downgrade(self));
            }
        });
        self.calendars.remove_all();
        let mut css = String::new();
        let accounts = accounts();
        for (i, c) in self.store.borrow().calendars.iter().enumerate() {
            let color = c.color();
            css += &format!(
                "button.event.calendar-{i} {{ background-color: color-mix(in srgb, {color} 22%, transparent); border-left: 3px solid {color}; }}\n\
                 button.event.calendar-{i}:hover {{ background-color: color-mix(in srgb, {color} 34%, transparent); }}\n\
                 .swatch.calendar-{i} {{ background-color: {color}; }}\n"
            );
            let row = gtk::Box::builder().spacing(10).build();
            let check = gtk::CheckButton::builder().active(!c.is_hidden()).tooltip_text("Show This Calendar").build();
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |b| {
                let hidden = !b.is_active();
                let weak = weak.clone();
                // the row it is in is made anew
                glib::idle_add_local_once(move || {
                    if let Some(w) = weak.upgrade() {
                        w.change(|s| s.set_hidden(i, hidden));
                    }
                });
            });
            row.append(&check);
            row.append(&gtk::Box::builder().css_classes(["swatch".to_string(), format!("calendar-{i}")]).valign(gtk::Align::Center).build());
            let names = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
            names.append(&gtk::Label::builder().label(c.name()).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
            if let Some((_, a)) = accounts.iter().find(|(id, _)| *id == c.account()).filter(|(_, a)| *a != c.name()) {
                names.append(&gtk::Label::builder().label(a).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["caption", "dim-label"]).build());
            }
            row.append(&names);
            if c.is_read_only() {
                row.append(&gtk::Image::builder().icon_name("changes-prevent-symbolic").tooltip_text("Can only be read here").css_classes(["dim-label"]).build());
            }
            let edit = ui::icon_button("document-edit-symbolic", "Edit Calendar");
            edit.add_css_class("flat");
            let weak = Rc::downgrade(self);
            edit.connect_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.calendar_dialog(Some(i), None);
                }
            });
            row.append(&edit);
            self.calendars.append(&gtk::ListBoxRow::builder().child(&row).activatable(false).build());
        }
        self.colors.load_from_string(&css);
    }

    /// Make a calendar (from `content`, when importing) or change one.
    pub fn calendar_dialog(self: &Rc<Self>, at: Option<usize>, content: Option<(String, ics::Component)>) {
        let (name, color) = match (at, &content) {
            (Some(i), _) => (self.store.borrow().calendars[i].name(), self.store.borrow().calendars[i].color()),
            (None, c) => (c.as_ref().map(|c| c.0.clone()).unwrap_or_default(), COLORS[self.store.borrow().calendars.len() % COLORS.len()].to_string()),
        };
        let group = adw::PreferencesGroup::new();
        // an import can also go into a calendar there is
        let target = adw::ComboRow::builder().title("Add To").build();
        if content.is_some() {
            let mut names = vec!["New Calendar".to_string()];
            names.extend(self.writable().1);
            target.set_model(Some(&gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>())));
            group.add(&target);
        }
        let entry = adw::EntryRow::builder().title("Name").text(&name).activates_default(true).build();
        group.add(&entry);
        let colors = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).margin_top(8).margin_bottom(8).build();
        let chosen = Rc::new(RefCell::new(color.clone()));
        let mut first: Option<gtk::CheckButton> = None;
        let mut choices: Vec<String> = COLORS.iter().map(|c| c.to_string()).collect();
        if !choices.contains(&color) {
            choices.push(color.clone());
        }
        for c in choices {
            let b = gtk::CheckButton::builder().active(c == color).tooltip_text(&c).build();
            b.set_group(first.as_ref());
            first.get_or_insert(b.clone());
            let dot = gtk::DrawingArea::builder().content_width(20).content_height(20).build();
            if let Ok(rgba) = gdk::RGBA::parse(&c) {
                dot.set_draw_func(move |_, cr, w, h| {
                    cr.set_source_rgb(rgba.red() as f64, rgba.green() as f64, rgba.blue() as f64);
                    cr.arc(w as f64 / 2.0, h as f64 / 2.0, w.min(h) as f64 / 2.0, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                });
            }
            b.set_child(Some(&dot));
            let chosen = chosen.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    chosen.replace(c.clone());
                }
            });
            colors.append(&b);
        }
        let color_row = gtk::ListBoxRow::builder().activatable(false).child(&colors).build();
        group.add(&color_row);
        let (heading, ok) = match (at, &content) {
            (Some(_), _) => ("Edit Calendar".to_string(), "_Save"),
            (_, Some((_, c))) => {
                let n = c.children.iter().filter(|c| c.name == "VEVENT").count();
                (format!("Import {n} Event{}?", if n == 1 { "" } else { "s" }), "_Import")
            }
            _ => ("New Calendar".to_string(), "_Add"),
        };
        let synced = at.map(|i| self.store.borrow().calendars[i].account()).filter(|a| !a.is_empty());
        let account = synced.as_ref().and_then(|s| accounts().into_iter().find(|(id, _)| id == s)).map(|(_, a)| a);
        let d = adw::AlertDialog::new(Some(&heading), account.map(|a| format!("Synced with {a}. The name and the colour are changed only here.")).as_deref());
        d.set_extra_child(Some(&group));
        d.add_response("cancel", "_Cancel");
        if at.is_some() {
            d.add_response("export", "_Export…");
            // that is for Settings, or for the account itself
            if synced.is_none() && self.store.borrow().calendars.len() > 1 {
                d.add_response("remove", "_Delete");
                d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
            }
        }
        d.add_response("ok", ok);
        d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("ok"));
        d.set_close_response("cancel");
        let check = {
            let (d, entry, target, color_row) = (d.downgrade(), entry.clone(), target.clone(), color_row.clone());
            move || {
                let existing = target.model().is_some() && target.selected() > 0;
                entry.set_visible(!existing);
                color_row.set_visible(!existing);
                if let Some(d) = d.upgrade() {
                    d.set_response_enabled("ok", existing || !entry.text().trim().is_empty());
                }
            }
        };
        check();
        let f = check.clone();
        entry.connect_changed(move |_| f());
        target.connect_selected_notify(move |_| check());

        let w = self.clone();
        let content = RefCell::new(content.map(|c| c.1));
        d.connect_response(None, move |_, r| {
            let (name, color) = (entry.text().trim().to_string(), chosen.borrow().clone());
            match (r, at) {
                ("ok", Some(i)) => {
                    w.change(|s| s.rename(i, &name, &color));
                }
                ("ok", None) => {
                    let content = content.take();
                    let first = content.as_ref().and_then(|c| c.children.iter().find_map(crate::event::Event::read)).map(|e| e.start.day);
                    let into = (target.model().is_some() && target.selected() > 0).then(|| w.writable().0[target.selected() as usize - 1]);
                    let done = w.change(|s| match (into, content) {
                        (Some(i), Some(c)) => s.merge(i, c),
                        (_, c) => s.add(&name, &color, c).map(|_| ()),
                    });
                    if let (Some(()), Some(day)) = (done, first) {
                        w.go(day);
                    }
                }
                ("remove", Some(i)) => {
                    if w.change(|s| s.remove_calendar(i)).is_some() {
                        w.say("The calendar is in the trash");
                    }
                }
                ("export", Some(i)) => {
                    let (w, text) = (w.clone(), w.store.borrow().calendars[i].text());
                    glib::spawn_future_local(async move {
                        let dialog = gtk::FileDialog::builder().title("Export").initial_name(format!("{}.ics", name.replace('/', "-"))).build();
                        if let Ok(f) = dialog.save_future(Some(&w.window)).await {
                            if let Err((_, e)) = f.replace_contents_future(text.into_bytes(), None, false, gio::FileCreateFlags::NONE).await {
                                w.say(&format!("The calendar could not be exported: {}", e.message()));
                            }
                        }
                    });
                }
                _ => {}
            }
        });
        d.present(Some(&self.window));
    }

    pub fn import(self: &Rc<Self>, file: &gio::File) {
        let (w, file) = (self.clone(), file.clone());
        glib::spawn_future_local(async move {
            let name = file.basename().map(|n| n.with_extension("").to_string_lossy().into_owned()).unwrap_or_default();
            let content = match file.load_contents_future().await {
                Ok((bytes, _)) => ics::parse(&String::from_utf8_lossy(&bytes)),
                Err(e) => Err(e.message().to_string()),
            };
            match content {
                Ok(c) if c.children.iter().any(|c| c.name == "VEVENT") => {
                    let name = Some(c.text("X-WR-CALNAME")).filter(|n| !n.trim().is_empty()).unwrap_or(name);
                    w.calendar_dialog(None, Some((name, c)));
                }
                Ok(_) => w.say("There are no events in this file"),
                Err(e) => w.say(&e),
            }
        });
    }

    pub fn set_sidebar(&self, show: bool) {
        self.split.set_show_sidebar(show);
    }

    /// For the tests: what is on `day`.
    pub fn on(&self, day: i32) -> Vec<Shown> {
        self.store.borrow().shown(day, day + 1)
    }
}

thread_local! {
    /// The windows there are: a chip finds its own by the widget tree.
    static WINDOW_OF: RefCell<Vec<Weak<Window>>> = const { RefCell::new(Vec::new()) };
}

fn title_of(s: &Shown) -> &str {
    if s.event.title.is_empty() { "Untitled" } else { &s.event.title }
}

