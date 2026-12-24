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

- **Reminders**: before the event, or at nine for all-day events. They come
  from a small service of your session (`splash-calendar --reminders`), so
  the window need not be open; a click opens the calendar, "Again in 10
  Minutes" repeats it. What came up while the computer was off comes at the
  next login, if the event is not over. Hidden calendars do not remind.

- **Online accounts** of Settings → Accounts. Apple, Nextcloud and other
  CalDAV servers go both ways; calendars of Google and Outlook come by the
  address they give out, only to read, because they let only registered apps
  do more. The reminder service does the syncing (`src/sync.rs`): every ten
  minutes, when you change something and when you open the window. When an
  event was changed here and there, both stay. Nothing goes away here that
  the server does not have.

Not there yet: changing a single day of a repeating event.

Each calendar is one iCalendar file in `~/.local/share/splash-calendar`.
What the app does not understand stays in the file, and changes by others
show up by themselves and are not overwritten, so another sync tool can look
after the folder too. What syncing remembers is in
`~/.local/state/splash-calendar/sync`; it can go, then everything is compared
again.

| File | What |
|------|------|
| `src/time.rs` | days, clocks and time zones |
| `src/ics.rs` | reading and writing iCalendar files |
| `src/event.rs` | events and when they repeat |
| `src/store.rs` | the calendars on disk |
| `src/sync.rs` | online accounts, through SplashKit's `splash-dav` |
| `src/remind.rs` | the reminder service |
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
RADICALE=$(command -v radicale) cargo test --test sync   # a real CalDAV server
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test opens the real window; without unsetting `WAYLAND_DISPLAY` it
would open on your own desktop. `SPLASH_SHOTS=<dir>` saves pictures of it.

## License

GPL-3.0-or-later.
