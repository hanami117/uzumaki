//! User settings that persist across launches: sidebar pins, layout choices, playback and
//! window preferences (the Settings overlay, Ctrl+,).
//! Stored as JSON in `$XDG_CONFIG_HOME/uzumaki/settings.json` (else `~/.config/uzumaki/`).
//! Unknown or missing fields fall back to defaults, so old files keep loading.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::models::Artwork;
use crate::state::{Repeat, Route};

/// How the player bar sits at the bottom of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerStyle {
    /// Full width, edge to edge.
    #[default]
    Docked,
    /// A rounded capsule floating above the bottom edge, like Apple Music's.
    Floating,
}

/// Where the music comes from (chosen in the first-run onboarding; Settings → Account later).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MusicSource {
    /// Apple Music through the bridge; music folders still work.
    #[default]
    Apple,
    /// Music folders only: no Apple account. The Apple pages are hidden and Electron never
    /// starts.
    LocalOnly,
}

/// The Apple Music storefront (country store) of the signed-in account, read from MusicKit after
/// the guided sign-in. Shown read-only in Settings → Account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Storefront {
    /// Apple's id, the country code: "it".
    pub id: String,
    /// Apple's name for it ("Italy"), once looked up.
    #[serde(default)]
    pub name: Option<String>,
}

impl Storefront {
    /// "Italy", or "IT" until the name is known.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.id.to_uppercase())
    }
}

/// The colour theme (Settings → Appearance).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    Dark,
    Light,
    /// Follows the computer's appearance (`Cx::system_dark`).
    #[default]
    System,
}

impl Theme {
    /// Whether the light palette is in force, given the OS appearance.
    pub fn is_light(self, system_dark: bool) -> bool {
        match self {
            Theme::Dark => false,
            Theme::Light => true,
            Theme::System => !system_dark,
        }
    }
}

/// Which app icon the desktop shows (Settings → Appearance → App icon): the dock or taskbar, the
/// menu and the tray on Linux; the Dock, the Finder and the menu bar on macOS. This is the stored
/// choice; `resolve` turns it into the icon actually shown (`IconVariant`). The sidebar logo
/// follows the theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppIcon {
    /// The coral swirl on a dark tile: the icon `hicolor/` holds and `install.sh` installs.
    #[default]
    Dark,
    /// The swirl on a white tile.
    Light,
    /// A pale coral tile with a deep coral swirl; sits well on both light and dark docks.
    Coral,
    /// Follow theme: the Dark icon with the dark theme, the Light one with the light theme
    /// (with Theme = System, the computer's appearance).
    #[serde(alias = "auto")]
    Auto,
}

impl AppIcon {
    /// The Settings tiles, in order.
    pub const ALL: [AppIcon; 4] = [AppIcon::Dark, AppIcon::Light, AppIcon::Coral, AppIcon::Auto];

    pub fn label(self) -> &'static str {
        match self {
            AppIcon::Dark => "Dark",
            AppIcon::Light => "Light",
            AppIcon::Coral => "Coral",
            AppIcon::Auto => "Follow theme",
        }
    }

    /// The icon to show, given the theme and the OS appearance (`None` until the first frame
    /// reports it). `None` only when that is still unknown and the choice depends on it.
    pub fn resolve(self, theme: Theme, system_dark: Option<bool>) -> Option<IconVariant> {
        match self {
            AppIcon::Dark => Some(IconVariant::Dark),
            AppIcon::Light => Some(IconVariant::Light),
            AppIcon::Coral => Some(IconVariant::Coral),
            AppIcon::Auto => {
                let light = match theme {
                    Theme::Dark => false,
                    Theme::Light => true,
                    Theme::System => !system_dark?,
                };
                Some(if light { IconVariant::Light } else { IconVariant::Dark })
            }
        }
    }
}

/// An icon the desktop can actually show: one set of files under `assets/icons/variants/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconVariant {
    Dark,
    Light,
    Coral,
}

// Windows has no "App icon" setting yet: the list and the folder names go unused there.
#[cfg_attr(windows, allow(dead_code))]
impl IconVariant {
    pub const ALL: [IconVariant; 3] = [IconVariant::Dark, IconVariant::Light, IconVariant::Coral];

    /// The folder name under `assets/icons/variants/` (and `share/uzumaki/icons/`).
    pub fn dir(self) -> &'static str {
        match self {
            IconVariant::Dark => "dark",
            IconVariant::Light => "light",
            IconVariant::Coral => "coral",
        }
    }
}

/// What full-screen Now Playing looks like (Settings → Now Playing → Style).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NowPlayingStyle {
    /// The cover, with the controls under it.
    #[default]
    Cover,
    /// The album as a record on a turntable (`vinyl`, `ui::now_playing::vinyl`).
    Vinyl,
}

/// The record's colour on the vinyl page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VinylColour {
    #[default]
    Black,
    /// Pressed in the cover's colour.
    Cover,
}

/// Where Apple's animated artwork (the video loop of an album's cover) plays (Settings → Now Playing
/// → Animated artwork; `motion`). Whatever the choice, Reduce Motion keeps the covers still.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimatedArtwork {
    /// Full-screen Now Playing and the cover at the top of an album page.
    #[default]
    Always,
    /// Full-screen Now Playing only: album pages show the still cover.
    NowPlaying,
    /// Still covers everywhere. Nothing about the loops is asked for or downloaded.
    Off,
}

impl AnimatedArtwork {
    pub fn label(self) -> &'static str {
        match self {
            AnimatedArtwork::Always => "Always",
            AnimatedArtwork::NowPlaying => "Now Playing only",
            AnimatedArtwork::Off => "Off",
        }
    }

    /// The loop may play in full-screen Now Playing, so its clips may be asked for and fetched.
    /// Every place that plays loops includes this one: false means nothing is fetched at all.
    pub fn in_now_playing(self) -> bool {
        self != AnimatedArtwork::Off
    }

    /// The loop may play in an album page's cover.
    pub fn on_album_pages(self) -> bool {
        self == AnimatedArtwork::Always
    }
}

/// `animated_artwork` was a yes/no switch (with `album_page_motion` beside it) before it became
/// the three choices: `true` reads as Always, `false` as Off.
fn animated_artwork_or_legacy<'de, D: serde::Deserializer<'de>>(d: D) -> Result<AnimatedArtwork, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Legacy(bool),
        Choice(AnimatedArtwork),
    }
    Ok(match Stored::deserialize(d)? {
        Stored::Legacy(true) => AnimatedArtwork::Always,
        Stored::Legacy(false) => AnimatedArtwork::Off,
        Stored::Choice(c) => c,
    })
}

/// The modifier of the number shortcuts (1–9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberMod {
    #[default]
    Ctrl,
    Alt,
    /// No number shortcuts.
    Off,
}

/// What the number shortcuts open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberKeys {
    /// Home, Albums, Songs, … (`ui::keys::PAGES`).
    #[default]
    Pages,
    /// The sidebar's pins, top to bottom.
    Pins,
}

/// What the right sidebar (Ctrl+Shift+B) shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RightTab {
    #[default]
    Lyrics,
    Queue,
}

/// Which page the app opens on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartPage {
    #[default]
    Home,
    /// The page that was showing when the app last ran (`Settings::last_route`).
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinKind {
    Album,
    Playlist,
    Artist,
    Station,
}

/// The lyrics choices remembered for one language (`Settings::lyrics_show`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LyricsShow {
    pub roman: crate::lyrics::RomanMode,
    pub translation: bool,
}

/// Something pinned to the sidebar's Pins group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub kind: PinKind,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artwork: Option<Artwork>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub pins: Vec<Pin>,
    /// Sidebar shrunk to an icon rail (Ctrl+B).
    pub sidebar_collapsed: bool,
    /// The Pins group is expanded.
    pub pins_open: bool,
    /// Full-screen Now Playing shows lyrics beside the cover (else the cover alone).
    pub now_playing_lyrics: bool,
    /// Full-screen Now Playing shows Up Next in that column instead (over `now_playing_lyrics`).
    pub now_playing_queue: bool,
    /// The look of full-screen Now Playing: the cover, or a record on a turntable.
    pub now_playing_style: NowPlayingStyle,
    /// That record's colour.
    pub vinyl_colour: VinylColour,
    /// Vinyl mode: whole albums only, from the first song to the last (`state/vinyl_mode.rs`).
    pub vinyl_mode: bool,
    /// In vinyl mode the music stops at the end of a side until the record is turned over (Play).
    pub vinyl_flip: bool,
    /// Vinyl mode's own sounds (`needle_sound`): the needle, the groove, the run-out.
    pub needle_sounds: bool,
    /// How loud, 0..1 (`needle_sound::loudness`).
    pub needle_volume: f32,
    /// Crackle under the music too.
    pub needle_crackle: bool,
    /// Word-by-word highlight when Apple has word timing (else whole lines light up).
    pub lyrics_words: bool,
    /// Lyrics in other scripts, by language ("ja", "ko", "zh"; `Lyrics::lang_key`): Original,
    /// Romaji or Both, and whether Apple's translation shows. Set from the controls over the
    /// lyrics (and `uzu`'s lyrics screen); a language not listed shows the original alone.
    pub lyrics_show: BTreeMap<String, LyricsShow>,
    /// Stream at 64 kbps instead of 256 kbps AAC.
    pub data_saver: bool,
    pub start_page: StartPage,
    /// The page showing last, kept while `start_page` is `Last`.
    pub last_route: Option<Route>,
    /// Show the icon in the system tray.
    pub tray_icon: bool,
    /// Closing the window keeps the app (and music) running in the tray. Needs `tray_icon`.
    pub close_to_tray: bool,
    /// "Start in the background": a start at login opens no window (Linux: `--hidden` in the
    /// autostart entry, which is what Settings shows when there is one; macOS: decided at launch,
    /// `login::watch_launch`). Whether the app starts at login at all is the system's (`login.rs`).
    pub start_hidden: bool,
    /// macOS: albums, artists and playlists are found in Spotlight (`state/spotlight.rs`).
    pub spotlight: bool,
    /// Shuffle and repeat, as last set in the player bar.
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Folders scanned for local files (Settings → Local files), absolute.
    pub music_folders: Vec<PathBuf>,
    /// The right sidebar is showing (Ctrl+Shift+B), and on which tab.
    pub right_panel: bool,
    pub right_tab: RightTab,
    /// Changed shortcuts: action id (`ui::keys::Action::id`) → chord in Rune syntax ("alt+1");
    /// "" means no shortcut. Actions not listed keep their default.
    pub keybinds: BTreeMap<String, String>,
    /// The number shortcuts: modifier, and whether they open pages or pins.
    pub number_mod: NumberMod,
    pub number_keys: NumberKeys,
    /// Songs-table choices (view as Songs, sorts), remembered.
    pub table: crate::ui::TableView,
    /// Sidebar entries the user hid (Settings → General → Sidebar, or right-click → Hide): their ids,
    /// see `ui::sidebar::NAV_IDS`.
    pub hidden_nav: Vec<String>,
    /// Docked or floating player bar (Settings → Appearance).
    pub player_style: PlayerStyle,
    /// Dark, light, or follow the system (Settings → Appearance).
    pub theme: Theme,
    /// The app icon on the desktop (Settings → Appearance → App icon).
    pub app_icon: AppIcon,
    /// Background picture, effect and Now Playing background (Settings → Appearance).
    pub appearance: crate::appearance::Appearance,
    /// The swirl that twists open at launch (Settings → Appearance; `ui::intro`). The first
    /// library sync shows its screen either way.
    pub startup_animation: bool,
    /// Apple's video loop of the album in the full-screen Now Playing cover and the cover at the
    /// top of an album page, when it has one (Settings → Now Playing; `motion`). Never with
    /// Reduce Motion. A file from when this was a switch still loads (`from_json`).
    #[serde(deserialize_with = "animated_artwork_or_legacy")]
    pub animated_artwork: AnimatedArtwork,
    /// A desktop notification (title, artist and album, cover) when a new song starts while
    /// the window isn't in front (Settings → Notifications; `notify.rs`). Off by default.
    pub notify_song_change: bool,
    /// Discord Rich Presence: "Listening to …" on the user's Discord profile (Settings → Notifications;
    /// `discord/`). Off by default.
    pub discord: crate::discord::Prefs,
    /// Once per UTC day, ask updates.getuzumaki.app for the latest version (sending the version,
    /// OS, architecture and install channel, which the server counts) and show a notice when a
    /// newer one is out (Settings → Advanced; `update.rs`). On by default; off sends nothing.
    pub check_updates: bool,
    /// Resume where you left off: the last song, its position and the queue come back paused
    /// at the next start (Settings → Playback; `resume.rs`). On by default.
    pub resume_playback: bool,
    /// AutoPlay: when the queue ends, similar songs keep playing (Settings → Playback, the ∞
    /// button in Up Next; `state/autoplay.rs`). On by default, as in Apple Music.
    pub autoplay: bool,
    /// Chromecast: Cast devices in the AirPlay picker (Settings → Speakers; `state/cast.rs`).
    /// Off by default: while off, nothing looks for them on the network.
    pub chromecast: bool,
    /// Lyrics from lrclib.net for local files and Subsonic songs without their own (Settings → Local Files;
    /// `local::lrclib`): sends title, artist, album and length. On by default.
    pub lrclib: bool,
    /// Also write what LRCLIB finds beside the song (`.lrc`, `.txt` for plain lyrics), never over
    /// an existing file. Off by default: nothing is written into the music folders.
    pub lrclib_save: bool,
    /// Pictures the user chose for playlists, by playlist id: shown only in Uzumaki (Apple's
    /// web API can't change a playlist's artwork). `file://` artwork in `playlist_art_dir`.
    pub playlist_art: BTreeMap<String, Artwork>,
    /// Apple Music, or local files only (`ui::onboarding`'s Choice step).
    pub music_source: MusicSource,
    /// The first-run onboarding (`ui::onboarding`): `None` until it is finished or skipped, then
    /// the tour version it ran. Settings files written before it existed load as `Some(0)`
    /// (`Settings::from_json`), so existing users never see it.
    pub onboarded: Option<u32>,
    /// The signed-in account's storefront; `None` signed out or not known yet.
    pub storefront: Option<Storefront>,
    /// Keep the listening history (Settings → Advanced; `listening.rs`): on by default, kept on
    /// this computer only. Off pauses it.
    pub listening_log: bool,
    /// Settings → Sound: ReplayGain, equalizer, crossfade, gapless and speed for local files
    /// (`local::dsp`). Apple Music songs are never affected.
    pub sound: crate::local::dsp::Sound,
    /// Settings → Subsonic: the server, the account name, quality. The password or API key is
    /// in the OS credential store (`subsonic::secret`), never here.
    pub subsonic: crate::subsonic::Config,
}

/// `$XDG_DATA_HOME/uzumaki/playlist-art`, else `~/.local/share/uzumaki/playlist-art`: kept
/// apart from the caches, which Settings can clear.
pub fn playlist_art_dir() -> PathBuf {
    #[cfg(windows)]
    return uzumaki_ctl::paths::dir(uzumaki_ctl::paths::Kind::Data).join("playlist-art");
    #[cfg(not(windows))]
    {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("uzumaki").join("playlist-art")
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pins: Vec::new(),
            sidebar_collapsed: false,
            pins_open: true,
            now_playing_lyrics: true,
            now_playing_queue: false,
            now_playing_style: NowPlayingStyle::Cover,
            vinyl_colour: VinylColour::Black,
            vinyl_mode: false,
            vinyl_flip: false,
            needle_sounds: true,
            needle_volume: 0.5,
            needle_crackle: false,
            lyrics_words: true,
            lyrics_show: BTreeMap::new(),
            data_saver: false,
            start_page: StartPage::Home,
            last_route: None,
            tray_icon: true,
            close_to_tray: false,
            start_hidden: false,
            spotlight: true,
            shuffle: false,
            repeat: Repeat::Off,
            music_folders: Vec::new(),
            right_panel: false,
            right_tab: RightTab::Lyrics,
            keybinds: BTreeMap::new(),
            number_mod: NumberMod::Ctrl,
            number_keys: NumberKeys::Pages,
            table: crate::ui::TableView::default(),
            hidden_nav: Vec::new(),
            player_style: PlayerStyle::Docked,
            theme: Theme::System,
            app_icon: AppIcon::Dark,
            appearance: Default::default(),
            startup_animation: true,
            animated_artwork: AnimatedArtwork::Always,
            notify_song_change: false,
            discord: Default::default(),
            check_updates: true,
            resume_playback: true,
            autoplay: true,
            chromecast: false,
            lrclib: true,
            lrclib_save: false,
            playlist_art: BTreeMap::new(),
            music_source: MusicSource::Apple,
            onboarded: None,
            storefront: None,
            listening_log: true,
            sound: Default::default(),
            subsonic: Default::default(),
        }
    }
}

/// Saves run on background threads; this keeps them in order (and writing one at a time).
static SAVED_GEN: Mutex<u64> = Mutex::new(0);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
/// Set when settings.json exists but couldn't be read: nothing is saved this session.
static READ_ONLY: AtomicBool = AtomicBool::new(false);

/// `$XDG_CONFIG_HOME/uzumaki` (else `~/.config/uzumaki`), on macOS too: settings and hooks live here.
pub(crate) fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    return Some(uzumaki_ctl::paths::dir(uzumaki_ctl::paths::Kind::Config));
    #[cfg(not(windows))]
    {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("uzumaki"))
    }
}

fn path() -> Option<PathBuf> {
    Some(config_dir()?.join("settings.json"))
}

impl Settings {
    /// Reads the file; defaults when it is missing. A file that can't be read (permissions, I/O)
    /// gives defaults and turns saving off for this session, so it is never overwritten. A file
    /// with values this version doesn't understand (a newer version's, or a typo) keeps every
    /// other value; the original is copied to `settings.json.bak` before anything is written.
    pub fn load() -> Self {
        let Some(path) = path() else { return Self::default() };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                eprintln!("[settings] can't read {}: {e}; settings won't be saved this session", path.display());
                READ_ONLY.store(true, Ordering::Relaxed);
                return Self::default();
            }
        };
        let (s, lossy) = Self::parse(&bytes);
        if lossy {
            let bak = path.with_extension("json.bak");
            eprintln!("[settings] some values in {} weren't understood and use their default; the original is kept as {}", path.display(), bak.display());
            if std::fs::copy(&path, &bak).is_err() {
                // Without a copy, keep the original as it is rather than drop what we don't know.
                READ_ONLY.store(true, Ordering::Relaxed);
            }
        }
        s
    }

    /// Parses a settings file; defaults when it is unreadable. A file with no `onboarded` key was
    /// written before onboarding existed: that is an existing install, so it counts as done
    /// (`Some(0)`, written back on the next save).
    #[cfg(test)]
    pub fn from_json(bytes: &[u8]) -> Self {
        Self::parse(bytes).0
    }

    /// `from_json`, plus whether anything in the file was dropped (a value that didn't parse,
    /// or a file that isn't JSON at all).
    fn parse(bytes: &[u8]) -> (Self, bool) {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else { return (Self::default(), true) };
        let old = value.as_object().is_some_and(|o| !o.contains_key("onboarded"));
        // The switch "Also on album pages" (off) beside an on "Animated artwork" is Now Playing only.
        let page_motion_off = value.get("album_page_motion").and_then(serde_json::Value::as_bool) == Some(false);
        let (mut s, lossy) = match serde_json::from_value::<Self>(value.clone()) {
            Ok(s) => (s, false),
            Err(_) => (Self::lenient(&value), true),
        };
        if old && s.onboarded.is_none() {
            s.onboarded = Some(0);
        }
        if page_motion_off && s.animated_artwork == AnimatedArtwork::Always {
            s.animated_artwork = AnimatedArtwork::NowPlaying;
        }
        (s, lossy)
    }

    /// Builds settings from a file that didn't parse as a whole: starts from the defaults and
    /// takes the file's values one by one (inside nested objects too), keeping each that still
    /// parses. Only the bad values fall back to their default.
    fn lenient(file: &serde_json::Value) -> Self {
        let Some(file) = file.as_object() else { return Self::default() };
        let Ok(mut merged) = serde_json::to_value(Self::default()) else { return Self::default() };
        let ok = |v: &serde_json::Value| serde_json::from_value::<Self>(v.clone()).is_ok();
        fn merge(merged: &mut serde_json::Value, at: &[&str], file: &serde_json::Map<String, serde_json::Value>, ok: &dyn Fn(&serde_json::Value) -> bool) {
            for (key, value) in file {
                let mut path = at.to_vec();
                path.push(key);
                let mut candidate = merged.clone();
                let Some(slot) = slot_at(&mut candidate, &path) else { continue };
                let before = slot.clone();
                *slot = value.clone();
                if ok(&candidate) {
                    *merged = candidate;
                } else if let (Some(inner), true) = (value.as_object(), before.is_object()) {
                    merge(merged, &path, inner, ok);
                } else if let (Some(items), true) = (value.as_array(), before.is_array()) {
                    // A list (pins, folders): keep the items that parse, drop the others.
                    let mut kept = Vec::new();
                    for item in items {
                        let mut candidate = merged.clone();
                        let Some(slot) = slot_at(&mut candidate, &path) else { break };
                        let mut list = kept.clone();
                        list.push(item.clone());
                        *slot = serde_json::Value::Array(list.clone());
                        if ok(&candidate) {
                            kept = list;
                            *merged = candidate;
                        }
                    }
                }
            }
        }
        /// The value at `path` (the last key inserted if missing), when every parent is an object.
        fn slot_at<'a>(v: &'a mut serde_json::Value, path: &[&str]) -> Option<&'a mut serde_json::Value> {
            let (last, parents) = path.split_last()?;
            let mut v = v;
            for key in parents {
                v = v.as_object_mut()?.get_mut(*key)?;
            }
            Some(v.as_object_mut()?.entry(last.to_string()).or_insert(serde_json::Value::Null))
        }
        merge(&mut merged, &[], file, &ok);
        serde_json::from_value(merged).unwrap_or_default()
    }

    /// Writes atomically on a background thread. Saves never interleave, and a save that
    /// lost the race to a newer one is dropped (the file never goes back to an older copy).
    pub fn save(&self) {
        if READ_ONLY.load(Ordering::Relaxed) {
            return;
        }
        let Some(path) = path() else { return };
        let Ok(json) = serde_json::to_vec_pretty(self) else { return };
        let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let mut saved = SAVED_GEN.lock().unwrap_or_else(|e| e.into_inner());
            if generation < *saved {
                return;
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                *saved = generation;
            } else {
                // Full disk or read-only folder: don't leave a partial copy behind.
                let _ = std::fs::remove_file(&tmp);
                eprintln!("[settings] couldn't save {}", path.display());
            }
        });
    }

    /// Whether closing the window should hide it to the tray instead of quitting.
    pub fn closes_to_tray(&self) -> bool {
        self.tray_icon && self.close_to_tray
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pins.iter().any(|p| p.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animated_artwork_defaults_to_always_and_gates_each_place() {
        assert_eq!(Settings::default().animated_artwork, AnimatedArtwork::Always);
        assert_eq!(AnimatedArtwork::default(), AnimatedArtwork::Always);
        // (Now Playing, album pages) per choice; Now Playing is also what allows any fetching.
        for (mode, np, pages) in [
            (AnimatedArtwork::Always, true, true),
            (AnimatedArtwork::NowPlaying, true, false),
            (AnimatedArtwork::Off, false, false),
        ] {
            assert_eq!((mode.in_now_playing(), mode.on_album_pages()), (np, pages), "{mode:?}");
        }
    }

    #[test]
    fn the_now_playing_style_is_the_cover_until_chosen_and_round_trips() {
        let load = |json: &str| {
            let s = Settings::from_json(json.as_bytes());
            (s.now_playing_style, s.vinyl_colour)
        };
        assert_eq!(load(r#"{"onboarded": 1}"#), (NowPlayingStyle::Cover, VinylColour::Black), "an old file: as before");
        let s = Settings { now_playing_style: NowPlayingStyle::Vinyl, vinyl_colour: VinylColour::Cover, ..Settings::default() };
        assert_eq!(load(&serde_json::to_string(&s).unwrap()), (NowPlayingStyle::Vinyl, VinylColour::Cover));
    }

    #[test]
    fn animated_artwork_loads_from_old_files_and_round_trips() {
        let load = |json: &str| Settings::from_json(json.as_bytes()).animated_artwork;
        assert_eq!(load("{}"), AnimatedArtwork::Always, "no key: today's behaviour");
        assert_eq!(load(r#"{"onboarded": 1}"#), AnimatedArtwork::Always);
        // The two switches it replaces.
        assert_eq!(load(r#"{"animated_artwork": true, "album_page_motion": true}"#), AnimatedArtwork::Always);
        assert_eq!(load(r#"{"animated_artwork": true}"#), AnimatedArtwork::Always);
        assert_eq!(load(r#"{"animated_artwork": true, "album_page_motion": false}"#), AnimatedArtwork::NowPlaying);
        assert_eq!(load(r#"{"animated_artwork": false, "album_page_motion": true}"#), AnimatedArtwork::Off);
        assert_eq!(load(r#"{"animated_artwork": false, "album_page_motion": false}"#), AnimatedArtwork::Off);
        assert_eq!(load(r#"{"album_page_motion": false}"#), AnimatedArtwork::NowPlaying, "the old default was on");
        // The new form, and one that doesn't parse falls back with the rest of the file.
        for mode in [AnimatedArtwork::Always, AnimatedArtwork::NowPlaying, AnimatedArtwork::Off] {
            let json = serde_json::to_string(&Settings { animated_artwork: mode, ..Settings::default() }).unwrap();
            assert_eq!(load(&json), mode, "{json}");
            assert!(!json.contains("album_page_motion"));
        }
        assert_eq!(load(r#"{"animated_artwork": "Off", "album_page_motion": false}"#), AnimatedArtwork::Off, "the new key wins");
        assert_eq!(load(r#"{"animated_artwork": "NowPlaying", "album_page_motion": false}"#), AnimatedArtwork::NowPlaying);
        assert_eq!(load(r#"{"animated_artwork": "sometimes"}"#), AnimatedArtwork::Always);
        // And the rest of an old file still loads.
        let s = Settings::from_json(br#"{"animated_artwork": false, "shuffle": true}"#);
        assert!(s.shuffle && s.animated_artwork == AnimatedArtwork::Off);
    }

    #[test]
    fn theme_defaults_to_system_and_resolves() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.theme, Theme::System, "old files follow the system");
        assert!(Theme::System.is_light(false) && !Theme::System.is_light(true));
        assert!(Theme::Light.is_light(true) && !Theme::Dark.is_light(false));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&Settings { theme: Theme::Light, ..s }).unwrap()).unwrap();
        assert_eq!(back.theme, Theme::Light);
    }

    #[test]
    fn app_icon_defaults_to_dark_and_round_trips() {
        assert_eq!(Settings::default().app_icon, AppIcon::Dark);
        let old: Settings = serde_json::from_str(r#"{"theme":"Light"}"#).unwrap();
        assert_eq!(old.app_icon, AppIcon::Dark, "old files keep today's icon");
        for icon in AppIcon::ALL {
            let s = Settings { app_icon: icon, ..Settings::default() };
            let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert_eq!(back.app_icon, icon);
        }
        let coral: Settings = serde_json::from_str(r#"{"app_icon":"Coral"}"#).unwrap();
        assert_eq!(coral.app_icon, AppIcon::Coral);
        // Follow theme is stored as the choice itself, never as the icon it resolved to.
        let auto = Settings { app_icon: AppIcon::Auto, ..Settings::default() };
        let json = serde_json::to_string(&auto).unwrap();
        assert!(json.contains(r#""app_icon":"Auto""#), "{json}");
        for text in [r#"{"app_icon":"Auto"}"#, r#"{"app_icon":"auto"}"#] {
            assert_eq!(serde_json::from_str::<Settings>(text).unwrap().app_icon, AppIcon::Auto);
        }
    }

    #[test]
    fn follow_theme_resolves_to_the_dark_or_light_icon() {
        use super::IconVariant as V;
        let r = |i: AppIcon, t: Theme, sys: Option<bool>| i.resolve(t, sys);
        // Fixed choices ignore the theme and need no appearance.
        for t in [Theme::Dark, Theme::Light, Theme::System] {
            for sys in [None, Some(true), Some(false)] {
                assert_eq!(r(AppIcon::Dark, t, sys), Some(V::Dark));
                assert_eq!(r(AppIcon::Light, t, sys), Some(V::Light));
                assert_eq!(r(AppIcon::Coral, t, sys), Some(V::Coral));
            }
        }
        // A forced theme decides alone.
        for sys in [None, Some(true), Some(false)] {
            assert_eq!(r(AppIcon::Auto, Theme::Dark, sys), Some(V::Dark));
            assert_eq!(r(AppIcon::Auto, Theme::Light, sys), Some(V::Light));
        }
        // Theme = System follows the OS, and waits until it is known.
        assert_eq!(r(AppIcon::Auto, Theme::System, Some(true)), Some(V::Dark));
        assert_eq!(r(AppIcon::Auto, Theme::System, Some(false)), Some(V::Light));
        assert_eq!(r(AppIcon::Auto, Theme::System, None), None);
    }

    #[test]
    fn song_notifications_are_off_by_default_and_old_files_load() {
        assert!(!Settings::default().notify_song_change);
        let s: Settings = serde_json::from_str(r#"{"tray_icon":false}"#).unwrap();
        assert!(!s.notify_song_change);
        let on: Settings = serde_json::from_str(r#"{"notify_song_change":true}"#).unwrap();
        assert!(on.notify_song_change);
    }

    #[test]
    fn discord_is_off_by_default_with_its_choices_and_old_files_load() {
        let d = Settings::default().discord;
        assert!(!d.enabled && d.artwork && d.buttons && d.hide_when_paused && !d.hide_title && d.client_id.is_none());
        assert_eq!(d.status, crate::discord::StatusDisplay::TitleArtist);
        let old: Settings = serde_json::from_str(r#"{"tray_icon":false}"#).unwrap();
        assert_eq!(old.discord, d);
        let s: Settings = serde_json::from_str(r#"{"discord":{"enabled":true,"hide_title":true,"client_id":"123456789012345678"}}"#).unwrap();
        assert!(s.discord.enabled && s.discord.hide_title && s.discord.artwork, "unnamed choices keep their defaults");
        assert_eq!(s.discord.status, crate::discord::StatusDisplay::TitleArtist, "a file without the choice gets Title \u{2013} Artist");
        assert_eq!(s.discord.client_id.as_deref(), Some("123456789012345678"));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.discord, s.discord);
        let a: Settings = serde_json::from_str(r#"{"discord":{"status":"artist"}}"#).unwrap();
        assert_eq!(a.discord.status, crate::discord::StatusDisplay::Artist);
        let t: Settings = serde_json::from_str(r#"{"discord":{"status":"title"}}"#).unwrap();
        assert_eq!(t.discord.status, crate::discord::StatusDisplay::Title, "the song alone is still a choice");
        let ta: Settings = serde_json::from_str(r#"{"discord":{"status":"title_artist"}}"#).unwrap();
        assert_eq!(ta.discord.status, crate::discord::StatusDisplay::TitleArtist);
        assert_eq!(serde_json::to_value(crate::discord::StatusDisplay::TitleArtist).unwrap(), "title_artist");
    }

    #[test]
    fn old_or_partial_files_still_load() {
        let s: Settings = serde_json::from_str(r#"{"pins":[{"kind":"Playlist","id":"p.1","title":"Mix"}]}"#).unwrap();
        assert_eq!(s.pins.len(), 1);
        assert!(s.pins_open, "missing fields take defaults");
        assert!(s.now_playing_lyrics && !s.now_playing_queue);
        assert!(s.is_pinned("p.1"));
        assert!(!s.data_saver && s.tray_icon && !s.close_to_tray);
        assert_eq!(s.start_page, StartPage::Home);
    }

    #[test]
    fn onboarding_fields_load_and_round_trip() {
        // No file: a new install.
        let fresh = Settings::default();
        assert_eq!(fresh.onboarded, None);
        assert_eq!(fresh.music_source, MusicSource::Apple);
        // A file from before onboarding existed: an existing install, never shown it.
        let old = Settings::from_json(br#"{"tray_icon":false,"pins":[]}"#);
        assert_eq!(old.onboarded, Some(0));
        assert_eq!(old.music_source, MusicSource::Apple);
        assert!(!old.tray_icon);
        // A file with the key keeps it, whatever it says.
        assert_eq!(Settings::from_json(br#"{"onboarded":null}"#).onboarded, None);
        assert_eq!(Settings::from_json(br#"{"onboarded":3}"#).onboarded, Some(3));
        // A broken file gives defaults (the launch rule's cache checks cover that machine).
        assert_eq!(Settings::from_json(b"{not json").onboarded, None);
        // Round trips, through the same reader the app uses.
        for (src, done) in [(MusicSource::LocalOnly, Some(1)), (MusicSource::Apple, None), (MusicSource::Apple, Some(1))] {
            let s = Settings { music_source: src, onboarded: done, ..Settings::default() };
            let back = Settings::from_json(&serde_json::to_vec_pretty(&s).unwrap());
            assert_eq!(back, s);
        }
        assert!(serde_json::to_string(&Settings::default()).unwrap().contains(r#""onboarded":null"#), "saved, so the next load knows");
    }

    #[test]
    fn the_storefront_loads_and_round_trips() {
        assert_eq!(Settings::default().storefront, None);
        assert_eq!(Settings::from_json(br#"{"onboarded":1}"#).storefront, None, "older files have none");
        let s = Settings::from_json(br#"{"onboarded":1,"storefront":{"id":"it"}}"#);
        let f = s.storefront.clone().unwrap();
        assert_eq!((f.id.as_str(), f.name.as_deref(), f.label().as_str()), ("it", None, "IT"));
        let s = Settings { storefront: Some(Storefront { id: "it".into(), name: Some("Italy".into()) }), ..s };
        let back = Settings::from_json(&serde_json::to_vec_pretty(&s).unwrap());
        assert_eq!(back, s);
        assert_eq!(back.storefront.unwrap().label(), "Italy");
    }

    #[test]
    fn the_last_route_round_trips() {
        use crate::models::CollectionKind;
        let s = Settings {
            start_page: StartPage::Last,
            last_route: Some(Route::Collection { kind: CollectionKind::Playlist, id: "p.9".into() }),
            repeat: Repeat::One,
            ..Settings::default()
        };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

#[cfg(test)]
mod review_edges {
    use super::*;

    /// A settings.json written by a newer Uzumaki (a Theme it doesn't know) must not throw away
    /// the user's other settings, nor send an onboarded user back through onboarding.
    #[test]
    fn one_unknown_value_keeps_the_rest_of_the_file() {
        let s = Settings::from_json(
            br#"{"onboarded": 2, "shuffle": true, "music_folders": ["/music"], "theme": "Sepia"}"#,
        );
        assert_eq!(s.onboarded, Some(2), "onboarding would run again");
        assert!(s.shuffle, "shuffle lost");
        assert_eq!(s.music_folders, vec![PathBuf::from("/music")], "music folders lost");
        assert_eq!(s.theme, Settings::default().theme, "only the bad value is defaulted");
    }

    /// A bad value inside a nested object only defaults that value, and a file that parses
    /// whole isn't reported as lossy (no .bak for it).
    #[test]
    fn a_bad_nested_value_keeps_its_siblings() {
        let mut v = serde_json::to_value(Settings { shuffle: true, ..Settings::default() }).unwrap();
        let (good, lossy) = Settings::parse(&serde_json::to_vec(&v).unwrap());
        assert!(good.shuffle && !lossy);
        v["shuffle"] = serde_json::json!("yes please");
        v["onboarded"] = serde_json::json!(4);
        let (s, lossy) = Settings::parse(&serde_json::to_vec(&v).unwrap());
        assert!(lossy);
        assert_eq!((s.shuffle, s.onboarded), (false, Some(4)));
        assert!(Settings::parse(b"[1, 2]").1, "not an object: defaults, reported");
        // A pin of a kind this version doesn't know drops that pin only.
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        let pin = serde_json::json!({"kind": "Playlist", "id": "p.1", "title": "Mine"});
        let mut future = pin.clone();
        future["kind"] = serde_json::json!("Hologram");
        v["pins"] = serde_json::json!([pin, future]);
        v["appearance"]["no_such_field"] = serde_json::json!(1);
        let (s, lossy) = Settings::parse(&serde_json::to_vec(&v).unwrap());
        assert!(lossy);
        assert_eq!(s.pins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["p.1"]);
    }
}
