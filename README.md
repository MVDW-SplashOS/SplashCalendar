# Calendar

The SplashOS calendar, written in Rust with GTK 4 and libadwaita, after
GNOME Calendar. The code is new.

- **Month and week** views, with a small calendar to jump around.
- **Several calendars**, each with a colour, shown or hidden.
- **Repeating events** (daily to yearly, until a day), deleting one day of
  them or all; everything other calendars write about repeating is
  understood too (second Tuesday, last weekday, changed and left-out days).
- **Time zones**: events keep their own and show on the clocks here.
- **Import and export** of iCalendar (`.ics`) files.

Not there yet: **reminders** (they need a notification service, which
SplashOS does not have yet; reminders in imported events are kept in the
file), online accounts, and changing a single day of a repeating event.

Each calendar is one iCalendar file in `~/.local/share/splash-calendar`.
What the app does not understand stays in the file, and changes by others
show up when the window gets the focus, so a sync tool can look after the
folder.

| File | What |
|------|------|
| `src/time.rs` | days, clocks and time zones |
| `src/ics.rs` | reading and writing iCalendar files |
| `src/event.rs` | events and when they repeat |
| `src/store.rs` | the calendars on disk |
| `src/canvas.rs` | the widget under the month and the week |
| `src/editor.rs` | the event dialog |
| `src/gui.rs` | the window |

The icon shows today's date in SplashShell (`X-SplashOS-LiveIcon`).

## Building

```sh
cargo build --release
```

Needs GTK 4.12+ and libadwaita 1.5+. On SplashOS that libadwaita is
[SplashAdwaita](https://github.com/MVDW-SplashOS/SplashAdwaita), a drop-in
replacement: the app gets the SplashOS look from it without any code of its
own. To see that look on another distribution, build against SplashShell's
`.devdeps` (see its README).

`packaging/` is the SplashBuilder recipe. `.github/workflows/package.yml`
publishes the source tarball with the vendored crates as
`v<version>`. For `configuration/upstream-sources.yml`:

```yaml
splash_calendar:
  url: "https://github.com/MVDW-SplashOS/SplashCalendar/releases/download/v{VERSION}/splash_calendar-{VERSION}.tar.xz"
  subdir: true
```

## Tests

```sh
cargo test --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test opens the real window; without unsetting `WAYLAND_DISPLAY` it
would open on your own desktop. `SPLASH_SHOTS=<dir>` saves pictures of it.

## License

GPL-3.0-or-later.
