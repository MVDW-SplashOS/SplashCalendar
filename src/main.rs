use gtk::prelude::*;
use splash_calendar::{gui, ui, APP_ID};

fn main() -> gtk::glib::ExitCode {
    // the service that reminds of events, also without a window
    if std::env::args().nth(1).as_deref() == Some("--reminders") {
        return splash_calendar::remind::serve();
    }
    let app = ui::application(APP_ID, gtk::gio::ApplicationFlags::HANDLES_OPEN);
    app.connect_startup(gui::startup);
    app.connect_activate(|app| gui::activate(app, &[]));
    app.connect_open(|app, files, _| gui::activate(app, files));
    app.run()
}
