# splash-calendar - SplashOS Calendar. Needs gtk4, splash_adwaita.
# Crates are vendored in the release tarball: offline build.
export CARGO_HOME="$PWD/.cargo-home"
cargo build --release --offline

install -v -D -m755 target/release/splash-calendar /usr/bin/splash-calendar
install -v -D -m644 data/com.splashos.Calendar.desktop /usr/share/applications/com.splashos.Calendar.desktop
install -v -D -m644 data/com.splashos.Calendar.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Calendar.svg
install -v -D -m644 data/com.splashos.Calendar-face.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Calendar-face.svg

# an older cache would hide the icon
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor

# the file types it opens
update-desktop-database -q /usr/share/applications
