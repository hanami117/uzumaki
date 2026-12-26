//! macOS: the native chrome follows Uzumaki's Theme setting (Settings → Appearance). Forcing
//! Light while macOS is Dark (or the reverse) used to leave the traffic lights, native dialogs
//! (open panel, alerts), tooltips and AppKit's own menus in the computer's appearance. Setting
//! `NSApplication.appearance` fixes all of them at once: Light is Aqua, Dark is DarkAqua, System
//! is none, so AppKit follows the computer again.
//!
//! A forced appearance also changes what the window reports as "the OS appearance" (winit reads
//! the window's effective appearance, which is now ours). `os_dark` is the real one: the app's
//! own effective appearance while System, the global `AppleInterfaceStyle` while forced. It
//! feeds the "System (Dark)" label, Follow theme for the app icon, and the palette itself.
//! Nothing headless.
//!
//! Linux has no native chrome to follow, but `os_dark` has its own answer there: Rune draws dark
//! when the desktop states no preference (GNOME's Light does that, and so does a desktop without
//! the XDG Settings portal), and its report doesn't tell that from a real dark. `watch` asks the
//! portal itself: only a desktop that asks for dark gets it.

use crate::settings::Theme;

/// The two AppKit appearances Uzumaki ever asks for. System is "none" (no override).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Look {
    Aqua,
    DarkAqua,
}

/// The appearance to force for a theme setting; None leaves AppKit on the computer's.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn look(theme: Theme) -> Option<Look> {
    match theme {
        Theme::Light => Some(Look::Aqua),
        Theme::Dark => Some(Look::DarkAqua),
        Theme::System => None,
    }
}

/// `AppleInterfaceStyle` is "Dark" in dark mode and missing in light mode.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn style_is_dark(style: Option<&str>) -> bool {
    style.is_some_and(|s| s.eq_ignore_ascii_case("dark"))
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{look, style_is_dark, Look, Theme};
    use objc2::{rc::Retained, MainThreadMarker};
    use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication};
    use objc2_foundation::{ns_string, NSArray, NSUserDefaults};
    use std::cell::Cell;

    thread_local! {
        /// The override last applied (`None` inside: System), so a frame does nothing unless it changed.
        static APPLIED: Cell<Option<Option<Look>>> = const { Cell::new(None) };
    }

    fn app() -> Option<Retained<NSApplication>> {
        Some(NSApplication::sharedApplication(MainThreadMarker::new()?))
    }

    pub fn sync(theme: Theme) {
        if rune::is_headless() {
            return;
        }
        let want = look(theme);
        if APPLIED.get() == Some(want) {
            return;
        }
        let Some(app) = app() else { return };
        // SAFETY: the appearance names are AppKit's own constants.
        let appearance = want.and_then(|l| unsafe {
            NSAppearance::appearanceNamed(match l {
                Look::Aqua => NSAppearanceNameAqua,
                Look::DarkAqua => NSAppearanceNameDarkAqua,
            })
        });
        app.setAppearance(appearance.as_deref());
        APPLIED.set(Some(want));
    }

    /// The app's effective appearance is dark. Right after `sync(System)` it is the computer's.
    fn app_dark() -> Option<bool> {
        let app = app()?;
        // SAFETY: the appearance names are AppKit's own constants.
        let names = unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
        let best = app.effectiveAppearance().bestMatchFromAppearancesWithNames(&names)?;
        // SAFETY: as above.
        Some(unsafe { best.isEqualToString(NSAppearanceNameDarkAqua) })
    }

    fn style_dark() -> bool {
        let style = NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleInterfaceStyle"));
        style_is_dark(style.map(|s| s.to_string()).as_deref())
    }

    pub fn os_dark(theme: Theme, reported: bool) -> bool {
        if rune::is_headless() {
            return reported;
        }
        match theme {
            Theme::System => app_dark().unwrap_or(reported),
            Theme::Light | Theme::Dark => style_dark(),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::atomic::{AtomicU8, Ordering};
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedValue, Value};

    pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
    pub const PATH: &str = "/org/freedesktop/portal/desktop";
    pub const SETTINGS: &str = "org.freedesktop.portal.Settings";
    pub const NAMESPACE: &str = "org.freedesktop.appearance";
    pub const KEY: &str = "color-scheme";

    const UNKNOWN: u8 = 0;
    const DARK: u8 = 1;
    const LIGHT: u8 = 2;
    /// What the desktop asks for; UNKNOWN until it answered (then Rune's report stands, so a dark
    /// desktop never starts with a light flash).
    static DESKTOP: AtomicU8 = AtomicU8::new(UNKNOWN);

    pub fn os_dark(reported: bool) -> bool {
        match DESKTOP.load(Ordering::Relaxed) {
            DARK => true,
            LIGHT => false,
            _ => reported,
        }
    }

    /// `color-scheme` is 0 for no preference, 1 for dark and 2 for light; unknown numbers count as
    /// no preference (the portal's rule), and no preference is light. `Read`, the older call,
    /// wraps the value twice.
    pub fn asks_for_dark(value: &Value<'_>) -> bool {
        match value {
            Value::U32(n) => *n == 1,
            Value::Value(inner) => asks_for_dark(inner),
            _ => false,
        }
    }

    /// Tells `report` whether the desktop asks for dark: now, and at each change until the bus goes.
    pub fn follow(bus: &Connection, mut report: impl FnMut(bool)) -> zbus::Result<()> {
        let portal = Proxy::new(bus, PORTAL, PATH, SETTINGS)?;
        // Subscribed first, so a change between the two isn't lost.
        let changes = portal.receive_signal("SettingChanged")?;
        let now = portal
            .call::<_, _, OwnedValue>("ReadOne", &(NAMESPACE, KEY))
            .or_else(|_| portal.call::<_, _, OwnedValue>("Read", &(NAMESPACE, KEY)));
        report(now.is_ok_and(|v| asks_for_dark(&v)));
        for change in changes {
            let body = change.body();
            if let Ok((NAMESPACE, KEY, value)) = body.deserialize::<(&str, &str, Value<'_>)>() {
                report(asks_for_dark(&value));
            }
        }
        Ok(())
    }

    pub fn watch(changed: impl Fn() + Send + 'static) {
        // `--theme light|dark` (Rune's switch) forces the report: leave it alone.
        if rune::is_headless() || std::env::args().any(|a| a.starts_with("--theme")) {
            return;
        }
        let set = move |dark: bool| {
            let new = if dark { DARK } else { LIGHT };
            if DESKTOP.swap(new, Ordering::Relaxed) != new {
                changed();
            }
        };
        let _ = std::thread::Builder::new().name("desktop-theme".into()).spawn(move || {
            let followed = Connection::session().and_then(|bus| follow(&bus, &set));
            // No session bus, so nobody asks for dark. (An answer given before the bus went stays.)
            if followed.is_err() && DESKTOP.load(Ordering::Relaxed) == UNKNOWN {
                set(false);
            }
        });
    }
}

/// Linux: starts following the desktop's light or dark setting. `changed` runs on its thread
/// when `os_dark` has a new answer (redraw then). Call it once, before the window exists.
#[cfg(target_os = "linux")]
pub fn watch(changed: impl Fn() + Send + 'static) {
    imp::watch(changed);
}

/// Puts the native chrome in the theme's appearance; cheap when nothing changed. Call it from
/// the UI thread before the frame reads the OS appearance (`ui::view`, first thing) and once at
/// start, before the window exists.
#[cfg(target_os = "macos")]
pub fn sync(theme: Theme) {
    imp::sync(theme);
}
#[cfg(not(target_os = "macos"))]
pub fn sync(_theme: Theme) {}

/// The computer's real light/dark appearance. `reported` is `Cx::system_dark`, which is what
/// the window says: wrong on macOS while a theme is forced, and dark on Linux when the desktop has
/// no preference (see the top). On Windows it is the answer.
#[cfg(target_os = "macos")]
pub fn os_dark(theme: Theme, reported: bool) -> bool {
    imp::os_dark(theme, reported)
}
#[cfg(target_os = "linux")]
pub fn os_dark(_theme: Theme, reported: bool) -> bool {
    imp::os_dark(reported)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn os_dark(_theme: Theme, reported: bool) -> bool {
    reported
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_picks_the_appearance_and_system_picks_none() {
        assert_eq!(look(Theme::Light), Some(Look::Aqua));
        assert_eq!(look(Theme::Dark), Some(Look::DarkAqua));
        assert_eq!(look(Theme::System), None, "System must clear the override so AppKit follows the computer");
    }

    #[test]
    fn the_global_style_says_dark_only_for_dark() {
        assert!(style_is_dark(Some("Dark")));
        assert!(!style_is_dark(None), "light mode has no AppleInterfaceStyle");
        assert!(!style_is_dark(Some("")));
    }

    #[test]
    fn off_macos_the_window_report_is_the_answer() {
        if !cfg!(target_os = "macos") {
            assert!(os_dark(Theme::Light, true));
            assert!(!os_dark(Theme::Dark, false));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_desktop_that_asks_for_dark_gets_it() {
        use zbus::zvariant::Value;
        let asks = |n: u32| imp::asks_for_dark(&Value::U32(n));
        assert!(asks(1));
        assert!(!asks(0), "no preference: GNOME's Light");
        assert!(!asks(2));
        assert!(!asks(7), "numbers from a later portal are no preference");
        assert!(imp::asks_for_dark(&Value::Value(Box::new(Value::U32(1)))), "Read wraps it twice");
        assert!(!imp::asks_for_dark(&Value::from("dark")));
    }

    /// A stand-in for the desktop's portal: `ReadOne` answers `scheme`, or fails when `old` (the
    /// portals before it have `Read` alone).
    #[cfg(target_os = "linux")]
    struct Portal {
        scheme: u32,
        old: bool,
    }
    #[cfg(target_os = "linux")]
    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Portal {
        fn read_one(&self, namespace: &str, key: &str) -> zbus::fdo::Result<zbus::zvariant::OwnedValue> {
            assert_eq!((namespace, key), (imp::NAMESPACE, imp::KEY));
            if self.old {
                return Err(zbus::fdo::Error::UnknownMethod("ReadOne".into()));
            }
            Ok(self.scheme.into())
        }
        fn read(&self, _namespace: &str, _key: &str) -> zbus::fdo::Result<zbus::zvariant::OwnedValue> {
            use zbus::zvariant::Value;
            Ok(Value::Value(Box::new(Value::U32(self.scheme))).try_to_owned().unwrap())
        }
    }

    /// A bus of the test's own that can't start services, so the desktop's real portal never answers.
    #[cfg(target_os = "linux")]
    struct Bus {
        daemon: std::process::Child,
        address: String,
    }
    #[cfg(target_os = "linux")]
    impl Bus {
        /// None where there is no `dbus-daemon` to run.
        fn start() -> Option<Self> {
            use std::io::BufRead;
            let config = std::env::temp_dir().join(format!("uzumaki-theme-bus-{}.conf", std::process::id()));
            let rules = r#"<policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy>"#;
            std::fs::write(&config, format!("<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>{rules}</busconfig>")).unwrap();
            let daemon = std::process::Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(std::process::Stdio::piped())
                .spawn();
            let Ok(mut daemon) = daemon else {
                let _ = std::fs::remove_file(config);
                return None;
            };
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
            let _ = std::fs::remove_file(config); // read before the address is printed
            Some(Self { daemon, address: address.trim().to_string() })
        }
        fn connect(&self) -> zbus::blocking::connection::Builder<'_> {
            zbus::blocking::connection::Builder::address(self.address.as_str()).unwrap()
        }
    }
    #[cfg(target_os = "linux")]
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_portal_is_read_and_followed() {
        use std::sync::mpsc;
        use std::time::Duration;
        use zbus::zvariant::Value;
        let Some(bus) = Bus::start() else {
            eprintln!("no dbus-daemon here: skipping");
            return;
        };
        let start = || {
            let (tx, rx) = mpsc::channel();
            let app = bus.connect().build().unwrap();
            std::thread::spawn(move || {
                let _ = imp::follow(&app, |dark| {
                    let _ = tx.send(dark);
                });
            });
            move |what: &str| rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("no answer: {what}"))
        };
        assert!(!start()("a bus without a portal"), "no portal is light");

        for (scheme, old, dark) in [(0, false, false), (1, false, true), (2, false, false), (1, true, true), (0, true, false)] {
            let portal = bus.connect().name(imp::PORTAL).unwrap().serve_at(imp::PATH, Portal { scheme, old }).unwrap().build().unwrap();
            let next = start();
            assert_eq!(next("the first read"), dark, "scheme {scheme}, old portal {old}");
            let change = |namespace: &str, key: &str, value: u32| {
                portal.emit_signal(None::<&str>, imp::PATH, imp::SETTINGS, "SettingChanged", &(namespace, key, Value::U32(value))).unwrap();
            };
            change(imp::NAMESPACE, "contrast", 1); // another setting: not ours
            change(imp::NAMESPACE, imp::KEY, 1);
            assert!(next("dark"));
            change(imp::NAMESPACE, imp::KEY, 0); // GNOME: Dark switched back to Light
            assert!(!next("no preference"));
            portal.close().unwrap();
        }
    }
}
