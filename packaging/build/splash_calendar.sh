# splash-calendar - SplashOS Calendar. Needs gtk4, splash_adwaita.
# Crates are vendored in the release tarball: offline build.
export CARGO_HOME="$PWD/.cargo-home"
cargo build --release --offline

install -v -D -m755 target/release/splash-calendar /usr/bin/splash-calendar
install -v -D -m644 data/com.splashos.Calendar.desktop /usr/share/applications/com.splashos.Calendar.desktop
install -v -D -m644 data/com.splashos.Calendar.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Calendar.svg
install -v -D -m644 data/com.splashos.Calendar-face.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Calendar-face.svg

# the service that sends the reminders, for every user
install -v -D -m644 data/splash-calendar-reminders.service /usr/lib/systemd/user/splash-calendar-reminders.service
install -v -d /usr/lib/systemd/user/default.target.wants
ln -svf ../splash-calendar-reminders.service /usr/lib/systemd/user/default.target.wants/

# an older cache would hide the icon
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor

# the file types it opens
update-desktop-database -q /usr/share/applications
