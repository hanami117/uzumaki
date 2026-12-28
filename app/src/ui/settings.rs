//! The Settings overlay (Ctrl+,): a modal panel with a page list (General, Account, Playback,
//! Speakers, Appearance, Now Playing, Notifications, Local Files, Sound, Keyboard, Advanced, About) and
//! a search over every row. Titles and notes come from `settings_search`'s table.

use rune::{Cx, Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};

use super::icons;
use super::settings_search::{self as search};
pub use super::settings_search::Row;
use super::widgets::{chip, slider, small_button};
use crate::appearance::{BgSource, Effect, NpBg, ShowOn, opacity_range};
use crate::backdrop::{Request, Slot};
use crate::local::dsp::{self, Preset, RgMode, Sound};
use crate::settings::{AnimatedArtwork, AppIcon, MusicSource, NowPlayingStyle, PlayerStyle, StartPage, Theme, VinylColour};
use crate::state::{CacheKind, State};
use crate::theme::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    /// Startup, the tray or menu bar icon, the sidebar.
    #[default]
    General,
    Account,
    Playback,
    /// AirPlay and Chromecast; hidden where neither exists (`Tab::shown`).
    Speakers,
    Appearance,
    /// Lyrics, animated artwork, the Now Playing background.
    NowPlaying,
    /// Song notifications and Discord.
    Notifications,
    Local,
    /// A Subsonic / OpenSubsonic server: address, sign-in, quality, scrobbles.
    Subsonic,
    /// ReplayGain, the equalizer, gapless/crossfade and speed: files on this computer only.
    Sound,
    /// Every keyboard shortcut (`ui::keys::BINDINGS`).
    Keyboard,
    /// Updates, the welcome tour, the caches.
    Advanced,
    /// Version, licences, links and Support.
    About,
}

impl Tab {
    pub(super) const ALL: [Tab; 13] = [
        Tab::General,
        Tab::Account,
        Tab::Playback,
        Tab::Speakers,
        Tab::Appearance,
        Tab::NowPlaying,
        Tab::Notifications,
        Tab::Local,
        Tab::Subsonic,
        Tab::Sound,
        Tab::Keyboard,
        Tab::Advanced,
        Tab::About,
    ];

    fn info(self) -> (&'static str, &'static str, &'static rune::Icon) {
        match self {
            Tab::General => ("settings/tab/general", "General", &icons::GEAR),
            Tab::Account => ("settings/tab/account", "Account", &icons::USER),
            Tab::Playback => ("settings/tab/playback", "Playback", &icons::SLIDERS),
            Tab::Speakers => ("settings/tab/speakers", "Speakers", &icons::SPEAKER),
            Tab::Appearance => ("settings/tab/appearance", "Appearance", &icons::IMAGE),
            Tab::NowPlaying => ("settings/tab/now-playing", "Now Playing", &icons::LYRICS),
            Tab::Notifications => ("settings/tab/notifications", "Notifications", &icons::BELL),
            Tab::Local => ("settings/tab/local", "Local Files", &icons::LOCAL_FILES),
            Tab::Subsonic => ("settings/tab/subsonic", "Subsonic", &icons::SUBSONIC_MARK),
            Tab::Sound => ("settings/tab/sound", "Sound", &icons::EQUALIZER),
            Tab::Keyboard => ("settings/tab/keyboard", "Keyboard", &icons::KEYBOARD),
            Tab::Advanced => ("settings/tab/advanced", "Advanced", &icons::WRENCH),
            Tab::About => ("settings/tab/about", "About", &icons::INFO),
        }
    }

    /// The page's name.
    pub fn title(self) -> &'static str {
        self.info().1
    }

    /// Whether the page is in the list: Speakers only where one of its rows exists (no AirPlay
    /// helper and no Chromecast on Windows today).
    pub fn shown(self, s: &State) -> bool {
        match self {
            Tab::Speakers => layout_rows(self).any(|r| exists(s, r)),
            _ => true,
        }
    }
}

/// Overlay state.
#[derive(Default)]
pub struct SettingsUi {
    /// The open page, `None` while the overlay is closed.
    pub open: Option<Tab>,
    /// The page to reopen on.
    pub last: Tab,
    /// The "really sign out?" row is showing.
    pub confirm: bool,
    /// The search field atop the page list. While it holds text, the pages give way to the rows
    /// it finds (`settings_search`).
    pub query: TextEdit,
    /// What `query` finds: indices into `settings_search::INDEX`, updated on each edit.
    pub hits: Vec<usize>,
    /// The row a search jump landed on, tinted for `FLASH` seconds; `flash_at` is when it began
    /// (set by `poll`, which has the clock).
    pub flash: Option<Row>,
    flash_at: Option<f64>,
}

/// How long a row a search jumped to stays tinted.
const FLASH: f64 = 1.4;

pub fn open(s: &mut State) {
    let last = s.ui.settings.last;
    s.ui.settings.open = Some(if last.shown(s) { last } else { Tab::General });
    s.ui.settings.confirm = false;
    s.refresh_cache_sizes();
    s.refresh_login();
}

/// Opens the overlay on `tab`.
pub fn open_tab(s: &mut State, tab: Tab) {
    open(s);
    select(s, tab);
}

pub fn close(s: &mut State) {
    s.ui.settings.open = None;
    s.ui.recording = None;
    s.ui.settings.confirm = false;
    clear_search(s);
    s.ui.settings.flash = None;
}

/// Esc while Settings is open: a search is cleared first, the next Esc closes.
pub fn escape(s: &mut State) {
    if !s.ui.settings.query.text.is_empty() {
        clear_search(s);
    } else {
        close(s);
    }
}

/// Ctrl+F while Settings is open: focus its search field (the page's own filter is behind it).
pub fn focus_search(s: &mut State) {
    s.ui.settings.query.focused = true;
}

/// True while the search field holds more than spaces.
pub fn searching(s: &State) -> bool {
    !s.ui.settings.query.text.trim().is_empty()
}

fn clear_search(s: &mut State) {
    s.ui.settings.query.clear();
    s.ui.settings.hits.clear();
}

/// The rows the search shows: its hits that exist in the app's current state, as
/// `(page, row)` in page order.
pub fn results(s: &State) -> Vec<(Tab, Row)> {
    let mut v: Vec<(Tab, Row)> = Vec::new();
    for e in s.ui.settings.hits.iter().filter_map(|&i| search::INDEX.get(i)) {
        if let Some(row) = shown_as(s, e.row)
            && !v.iter().any(|&(_, r)| r == row)
        {
            v.push((search::tab(row), row));
        }
    }
    v
}

/// Leaves the search for `tab`, scrolled to `row`, which is tinted for a moment.
fn jump(s: &mut State, tab: Tab, row: Row, tx: &mut Tx) {
    select(s, tab);
    s.ui.settings.flash = Some(row);
    s.ui.settings.flash_at = None;
    tx.scroll_center(row.key());
}

/// Enter in the search field: go to the first result.
fn jump_first(s: &mut State, tx: &mut Tx) {
    if let Some(&(tab, row)) = results(s).first() {
        jump(s, tab, row, tx);
        tx.blur();
    }
}

/// Ends the tint of a row a search jumped to. True when that changes the view.
pub fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    let st = &mut s.ui.settings;
    if st.flash.is_none() {
        return false;
    }
    let at = *st.flash_at.get_or_insert(t);
    if t - at >= FLASH {
        st.flash = None;
        st.flash_at = None;
        return true;
    }
    tx.wake_after(std::time::Duration::from_secs_f64(FLASH - (t - at)));
    false
}

pub fn toggle(s: &mut State) {
    if s.ui.settings.open.is_some() {
        close(s);
    } else {
        open(s);
    }
}

fn select(s: &mut State, tab: Tab) {
    s.ui.settings.open = Some(tab);
    s.ui.settings.last = tab;
    s.ui.settings.confirm = false;
    clear_search(s);
}

/// "0 B", "820 KB", "3.4 MB", "1.2 GB".
pub fn fmt_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    let f = n as f64;
    if f < KB {
        format!("{n} B")
    } else if f < KB * KB {
        format!("{:.0} KB", f / KB)
    } else if f < KB * KB * KB {
        format!("{:.1} MB", f / (KB * KB))
    } else {
        format!("{:.1} GB", f / (KB * KB * KB))
    }
}

// ---- controls ----

fn segment(key: &'static str, label: &str, on: bool) -> El {
    let (bg, fg) = if on { (crate::theme::seg_on(), PAL.text) } else { (rune::Color::TRANSPARENT, PAL.muted) };
    let e = el().key(key).role("button").label(label).focusable(true).h(30.0).px(14.0).radius(8.0).center().fill(bg)
        .cursor(Cursor::Pointer);
    let e = if on { e } else { e.hover(crate::theme::ov(0.05)) };
    e.child(text(label).font(rune::TextStyle::new(13.0, 500.0)).color(fg))
}

fn segmented(key: &'static str, segs: Vec<El>) -> El {
    row().key(key).padding(3.0).gap(2.0).radius(11.0).fill(PAL.chip).shrink().children(segs)
}

/// One App icon choice: the icon itself, 64 pt, over its name (Follow theme: dark and light
/// halves). The chosen one has a coral ring;
/// the ring's place is reserved (transparent) on the others so nothing moves.
fn icon_tile(which: AppIcon, on: bool) -> El {
    let label = which.label();
    let key = match which {
        AppIcon::Dark => "settings/app-icon/dark",
        AppIcon::Light => "settings/app-icon/light",
        AppIcon::Coral => "settings/app-icon/coral",
        AppIcon::Auto => "settings/app-icon/auto",
    };
    let ring = if on { PAL.accent } else { rune::Color::TRANSPARENT };
    let tile = col().key(key).role("button").label(format!("{label} app icon")).focusable(true).w(98.0).py(8.0).gap(6.0).items_center()
        .radius(16.0).border(2.0, ring).cursor(Cursor::Pointer);
    let tile = if on { tile } else { tile.hover(crate::theme::ov(0.05)) };
    tile.child(super::widgets::app_icon_preview(which, 64.0))
        .child(text(label).font(rune::TextStyle::new(13.0, if on { 600.0 } else { 500.0 })).color(if on { PAL.text } else { PAL.muted }))
        .on_press(move |s: &mut State| s.set_app_icon(which))
}

fn switch(key: &'static str, label: &'static str, on: bool, enabled: bool, set: impl Fn(&mut State, bool) + 'static) -> El {
    let knob = el().size(18.0, 18.0).radius(9.0).fill(rune::Color::WHITE);
    let track = row().key(key).role("switch").label(label).focusable(enabled).w(40.0).h(24.0).px(3.0).center_y().radius(12.0)
        .fill(if on { PAL.accent } else { PAL.track });
    let track = if on { track.justify_end() } else { track }.child(knob);
    if enabled {
        track.cursor(Cursor::Pointer).on_press(move |s: &mut State| set(s, !on))
    } else {
        track.opacity(0.4).cursor(Cursor::NotAllowed)
    }
}

fn danger_button(key: &'static str, label: &'static str, solid: bool) -> El {
    let (bg, fg) = if solid { (PAL.danger_text, PAL.ink) } else { (PAL.danger_bg, PAL.danger_text) };
    el().key(key).role("button").label(label).focusable(true).h(30.0).px(14.0).radius(15.0).center().fill(bg)
        .hover(crate::theme::ov(0.06)).press(crate::theme::ov(0.1)).cursor(Cursor::Pointer)
        .child(text(label).font(rune::TextStyle::new(13.0, 600.0)).color(fg))
}

// ---- rows ----

fn divider() -> El {
    el().w_full().h(1.0).fill(PAL.divider)
}

/// A settings row: title + description left, control right (below them when `narrow`).
fn setting(narrow: bool, title: &str, desc: Option<String>, control: El) -> El {
    setting_titled(narrow, text(title.to_string()).font(BODY14).color(PAL.text).wrap(), desc, control)
}

/// `setting` with a ready-made title element (the Support row's heart).
fn setting_titled(narrow: bool, title: El, desc: Option<String>, control: El) -> El {
    let mut info = col().gap(4.0).grow(1.0).min_w(0.0).child(title);
    if let Some(d) = desc {
        info = info.child(text(d).font(SMALL13).color(PAL.dim).wrap());
    }
    if narrow {
        col().w_full().py(16.0).gap(12.0).items_start().child(info).child(control)
    } else {
        row().w_full().py(16.0).gap(24.0).center_y().child(info).child(el().shrink().child(control))
    }
}

/// A small muted "Beta" pill beside a row's title (Subsonic, until it is tested on more servers;
/// Chromecast wore it before).
fn beta_chip(key: &str) -> El {
    row().key(key).label("Beta").px(6.0).h(17.0).radius(8.5).center().fill(PAL.chip_hover).shrink()
        .child(text("BETA").font(TextStyle::new(10.0, 600.0).tracking(0.6)).color(PAL.dim))
}

// ---- rows, by id (the pages and search build the same ones) ----

/// What a row needs to build itself.
struct Rx<'a> {
    s: &'a State,
    cx: &'a Cx<State>,
    narrow: bool,
    /// Built for the search results, out of its page's headings: titles say what they belong to.
    search: bool,
}

/// Whether `row` exists in this copy and mode: local only mode has no Apple rows, App icon is on
/// Linux and the Mac, Spotlight on the Mac, AirPlay needs its helper, Chromecast is Unix only.
fn exists(s: &State, row: Row) -> bool {
    match row {
        Row::AppleMusic | Row::ExplicitContent | Row::Quality | Row::Lyrics | Row::AutoPlay => !s.local_only(),
        Row::AppIcon => cfg!(any(target_os = "linux", target_os = "macos")),
        Row::Spotlight => cfg!(target_os = "macos"),
        // No cliairplay helper (Linux for now): no AirPlay anywhere, the setting included.
        Row::AirPlay => s.airplay.available,
        Row::Chromecast => crate::cast::SUPPORTED,
        Row::Binding(i) => i < super::keys::BINDINGS.len(),
        _ => true,
    }
}

/// The row a dependent row hides behind while that one is off: Discord's choices behind Show on
/// Discord, the background's rows behind Background, and so on. `None` for a row that stands alone.
fn parent(row: Row) -> Option<Row> {
    match row {
        Row::DiscordStatus | Row::DiscordArtwork | Row::DiscordButtons | Row::DiscordHidePaused | Row::DiscordHideTitle => Some(Row::Discord),
        Row::Picture | Row::Effect | Row::ShowOn | Row::CardStrength | Row::Fade => Some(Row::Background),
        Row::ListStrength => Some(Row::ShowOn),
        Row::StartHidden => Some(Row::StartAtLogin),
        Row::CloseToTray => Some(Row::Tray),
        Row::LrclibSave | Row::LrclibAll => Some(Row::Lrclib),
        Row::NpCoverEffect => Some(Row::NpBackground),
        Row::VinylColour => Some(Row::NpStyle),
        // Vinyl mode has no AutoPlay, and its Now Playing is always the record.
        Row::VinylFlip | Row::NeedleSounds | Row::AutoPlay | Row::NpStyle => Some(Row::VinylMode),
        Row::NeedleVolume | Row::NeedleCrackle => Some(Row::NeedleSounds),
        Row::RgPreamp | Row::RgClipGuard => Some(Row::ReplayGain),
        Row::EqPreset | Row::EqBands => Some(Row::Equalizer),
        Row::SubsonicQuality | Row::SubsonicScrobble => Some(Row::SubsonicServer),
        _ => None,
    }
}

/// Whether `row` shows now: it exists and, for a dependent row, the choice it depends on is made
/// (dependent rows are hidden, not dimmed).
fn available(s: &State, row: Row) -> bool {
    let ap = &s.settings.appearance;
    exists(s, row)
        && match row {
            Row::DiscordStatus | Row::DiscordArtwork | Row::DiscordButtons | Row::DiscordHidePaused | Row::DiscordHideTitle => s.settings.discord.enabled,
            Row::Picture => ap.source == BgSource::Picture,
            Row::Effect | Row::ShowOn | Row::CardStrength | Row::Fade => ap.source != BgSource::Off,
            Row::ListStrength => ap.source != BgSource::Off && ap.show_on == ShowOn::All,
            Row::StartHidden => s.login.on,
            Row::CloseToTray => s.settings.tray_icon,
            Row::LrclibSave | Row::LrclibAll => s.settings.lrclib,
            Row::NpCoverEffect => ap.np == NpBg::Cover,
            Row::VinylColour => super::now_playing::vinyl::on(s),
            Row::VinylFlip | Row::NeedleSounds => s.vinyl_mode(),
            Row::NeedleVolume | Row::NeedleCrackle => s.vinyl_mode() && s.settings.needle_sounds,
            Row::AutoPlay | Row::NpStyle => !s.vinyl_mode(),
            Row::RgPreamp | Row::RgClipGuard => s.settings.sound.replaygain != RgMode::Off,
            Row::EqPreset | Row::EqBands => s.settings.sound.eq,
            Row::SubsonicQuality | Row::SubsonicScrobble => s.settings.subsonic.enabled,
            _ => true,
        }
}

/// Where search shows `row`: itself when it shows, else the nearest row it depends on that does
/// (a search for "album cover" with Discord off finds Show on Discord), else nowhere.
fn shown_as(s: &State, mut row: Row) -> Option<Row> {
    loop {
        if available(s, row) {
            return Some(row);
        }
        if !exists(s, row) {
            return None;
        }
        row = parent(row)?;
    }
}

/// `row` in its keyed wrapper (search scrolls to it), tinted coral while a search jump flashes
/// it, or `None` where it doesn't exist.
fn item(r: &Rx, row: Row) -> Option<El> {
    if !available(r.s, row) {
        return None;
    }
    let tint = if r.s.ui.settings.flash == Some(row) { PAL.accent.alpha(0.13) } else { rune::Color::TRANSPARENT };
    Some(col().key(row.key()).mx(-12.0).px(12.0).radius(10.0).fill(tint).child(row_el(r, row)))
}

/// The rows that exist of `rows`, a divider between each two.
fn rows(r: &Rx, rows: &[Row]) -> Vec<El> {
    let mut v = Vec::new();
    for e in rows.iter().filter_map(|&row| item(r, row)) {
        if !v.is_empty() {
            v.push(divider());
        }
        v.push(e);
    }
    v
}

fn row_el(r: &Rx, id: Row) -> El {
    let (s, narrow) = (r.s, r.narrow);
    let ap = &s.settings.appearance;
    let d = &s.settings.discord;
    // The row's title and note on this system (`settings_search::SPECS`, which search reads too).
    let (title, note) = (search::title(id), search::note(id));
    let desc = || Some(note.to_string());
    match id {
        Row::MusicSource => music_source(s, narrow),
        Row::SubsonicServer => {
            let on = s.settings.subsonic.enabled;
            let heading = row().gap(8.0).center_y().child(text(title).font(BODY14).color(PAL.text).wrap()).child(beta_chip("settings/subsonic/beta"));
            col().w_full()
                .child(setting_titled(narrow, heading, desc(), switch("settings/subsonic/on", title, on, true, |s, on| s.subsonic_set_enabled(on))))
                .child(super::subsonic::settings_block(s, narrow))
        }
        Row::SubsonicQuality => setting(narrow, title, desc(), super::subsonic::quality_control(s)),
        Row::SubsonicScrobble => {
            setting(narrow, title, desc(), switch("settings/subsonic/scrobble", title, s.settings.subsonic.scrobble, true, |s, on| s.subsonic_set_scrobble(on)))
        }
        Row::AppleMusic => apple_music(s, narrow),
        Row::ExplicitContent => setting(
            narrow,
            title,
            desc(),
            small_button("settings/explicit-help", "Open music.apple.com").help(crate::state::restricted::HELP_STEPS).on_press_tx(
                |s: &mut State, tx: &mut rune::Tx| {
                    if tx.open_url(crate::state::restricted::HELP_URL).is_err() {
                        s.toast = Some("Couldn't open the link.".into());
                    }
                },
            ),
        ),
        Row::Quality => {
            let saver = s.settings.data_saver;
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/quality",
                    vec![
                        segment("settings/quality/best", "High \u{b7} 256 kbps", !saver).on_press(|s: &mut State| s.set_data_saver(false)),
                        segment("settings/quality/saver", "Data saver \u{b7} 64 kbps", saver).on_press(|s: &mut State| s.set_data_saver(true)),
                    ],
                ),
            )
        }
        Row::AutoPlay => setting(narrow, title, desc(), switch("settings/autoplay", title, s.settings.autoplay, true, |s, on| s.set_autoplay(on))),
        Row::Resume => setting(narrow, title, desc(), switch("settings/resume", title, s.settings.resume_playback, true, |s, on| s.set_resume_playback(on))),
        Row::AirPlay => setting(narrow, title, desc(), switch("settings/airplay", title, s.airplay.prefs.reconnect, true, |s, on| s.set_airplay_reconnect(on))),
        Row::Chromecast => setting(narrow, title, desc(), switch("settings/chromecast", title, s.settings.chromecast, true, |s, on| s.set_chromecast(on))),
        Row::Lyrics => {
            let words = s.settings.lyrics_words;
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/lyrics",
                    vec![
                        segment("settings/lyrics/words", "Words", words).on_press(|s: &mut State| s.set_lyrics_words(true)),
                        segment("settings/lyrics/lines", "Lines", !words).on_press(|s: &mut State| s.set_lyrics_words(false)),
                    ],
                ),
            )
        }
        Row::Theme => {
            let system_light = !crate::native_theme::os_dark(s.settings.theme, r.cx.system_dark());
            let theme_seg = |key: &'static str, label: &str, v: Theme| {
                segment(key, label, s.settings.theme == v).on_press(move |s: &mut State| s.set_theme(v))
            };
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/theme",
                    vec![
                        theme_seg("settings/theme/system", &format!("System ({})", if system_light { "Light" } else { "Dark" }), Theme::System),
                        theme_seg("settings/theme/light", "Light", Theme::Light),
                        theme_seg("settings/theme/dark", "Dark", Theme::Dark),
                    ],
                ),
            )
        }
        // Linux: the installed icon files (`app_icon.rs`). macOS: the Dock (`dock_icon.rs`) and
        // the installed .app (`bundle_icon.rs`); the menu bar keeps the template swirl. Four tiles
        // leave the title no room beside them: always stacked.
        Row::AppIcon => setting(
            true,
            title,
            desc(),
            row().key("settings/app-icon").gap(4.0).children(AppIcon::ALL.map(|i| icon_tile(i, s.settings.app_icon == i))),
        ),
        Row::Player => {
            let style_seg = |key: &'static str, label: &'static str, v: PlayerStyle| {
                segment(key, label, s.settings.player_style == v).on_press(move |s: &mut State| s.set_player_style(v))
            };
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/player/style",
                    vec![
                        style_seg("settings/player/docked", "Docked", PlayerStyle::Docked),
                        style_seg("settings/player/floating", "Floating", PlayerStyle::Floating),
                    ],
                ),
            )
        }
        Row::StartupAnimation => setting(
            narrow,
            title,
            desc(),
            row().gap(10.0).center_y()
                .child(small_button("settings/intro/preview", "Preview").on_press(|s: &mut State| super::intro::preview(s)))
                .child(switch("settings/intro", title, s.settings.startup_animation, true, |s, v| s.set_startup_animation(v))),
        ),
        Row::Background => {
            let seg = |key: &'static str, label: &'static str, v: BgSource| {
                segment(key, label, ap.source == v).on_press(move |s: &mut State| s.set_bg_source(v))
            };
            // Four segments under the title, so the note keeps its width.
            setting(
                true,
                title,
                desc(),
                segmented(
                    "settings/bg/source",
                    vec![
                        seg("settings/bg/off", "Off", BgSource::Off),
                        seg("settings/bg/builtin", "Uzumaki", BgSource::Builtin),
                        seg("settings/bg/picture", "Picture", BgSource::Picture),
                        seg("settings/bg/cover", "Cover", BgSource::Cover),
                    ],
                ),
            )
        }
        Row::Picture => {
            let picture = match &ap.picture {
                Some(p) => p.file_name().map_or_else(|| tilde(p), |n| n.to_string_lossy().into_owned()),
                None => "No picture chosen".into(),
            };
            let choose = small_button("settings/bg/choose", if ap.picture.is_some() { "Change\u{2026}" } else { "Choose Picture\u{2026}" })
                .on_press_tx(|_s: &mut State, tx: &mut rune::Tx| {
                    tx.open_file(
                        rune::FileDialogOptions { title: "Choose a background picture".into(), ..Default::default() }
                            .filter("Pictures", crate::picture::EXTENSIONS),
                        |s: &mut State, result: rune::FileDialogResult, _tx: &mut rune::Tx| match result {
                            Ok(Some(path)) => s.set_bg_picture(path),
                            Ok(None) => {} // cancelled
                            Err(e) => s.toast = Some(format!("Couldn't open the file picker: {e}")),
                        },
                    );
                });
            let mut controls = row().gap(8.0).child(choose);
            if ap.picture.is_some() {
                let remove = el().key("settings/bg/remove").role("button").label("Remove picture").focusable(true).h(30.0).px(14.0)
                    .radius(15.0).center().fill(PAL.chip).hover(crate::theme::ov(0.06)).cursor(Cursor::Pointer)
                    .on_press(|s: &mut State| s.remove_picture())
                    .child(text("Remove").font(rune::TextStyle::new(13.0, 600.0)).color(PAL.danger_text));
                controls = controls.child(remove);
            }
            setting(narrow, title, Some(picture), controls)
        }
        Row::Effect => block(title, ap.effect.description(), effect_chips("settings/bg/effect", ap.effect, |s, e| s.set_bg_effect(e))),
        Row::ShowOn => {
            let show_seg = |key: &'static str, label: &'static str, v: ShowOn| {
                segment(key, label, ap.show_on == v).on_press(move |s: &mut State| s.set_show_on(v))
            };
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/bg/show-on",
                    vec![
                        show_seg("settings/bg/show-cards", "Card pages", ShowOn::Cards),
                        show_seg("settings/bg/show-all", "All pages", ShowOn::All),
                    ],
                ),
            )
        }
        Row::CardStrength => setting(
            narrow,
            title,
            Some(format!("{note} {}", theme_note())),
            strength("settings/bg/opacity", narrow, ap.opacity_for(is_light()), |s, v| s.set_bg_opacity(is_light(), v)),
        ),
        Row::ListStrength => setting(
            narrow,
            title,
            Some(format!("{note} {}", theme_note())),
            strength("settings/bg/list-opacity", narrow, ap.list_opacity_for(is_light()), |s, v| s.set_bg_list_opacity(is_light(), v)),
        ),
        Row::Fade => setting(narrow, title, desc(), switch("settings/bg/fade", title, ap.fade, true, |s, on| s.set_bg_fade(on))),
        Row::NpStyle => {
            let seg = |key: &'static str, label: &'static str, v: NowPlayingStyle| {
                segment(key, label, s.settings.now_playing_style == v).on_press(move |s: &mut State| s.set_now_playing_style(v))
            };
            setting(narrow, title, desc(), segmented("settings/np/style", vec![
                seg("settings/np/style/cover", "Cover", NowPlayingStyle::Cover),
                seg("settings/np/style/vinyl", "Vinyl", NowPlayingStyle::Vinyl),
            ]))
        }
        Row::VinylMode => setting(narrow, title, desc(), switch("settings/vinyl-mode", title, s.settings.vinyl_mode, true, |s, on| s.set_vinyl_mode(on))),
        Row::VinylFlip => setting(narrow, title, desc(), switch("settings/vinyl-flip", title, s.settings.vinyl_flip, true, |s, on| s.set_vinyl_flip(on))),
        Row::NeedleSounds => setting(narrow, title, desc(), switch("settings/needle-sounds", title, s.settings.needle_sounds, true, |s, on| s.set_needle_sounds(on))),
        Row::NeedleVolume => {
            let v = s.settings.needle_volume;
            setting(narrow, title, desc(), value_slider("settings/needle-volume", narrow, v, format!("{}%", (v * 100.0).round()), |s, f, done| s.set_needle_volume(f, done)))
        }
        Row::NeedleCrackle => setting(narrow, title, desc(), switch("settings/needle-crackle", title, s.settings.needle_crackle, true, |s, on| s.set_needle_crackle(on))),
        Row::VinylColour => {
            let seg = |key: &'static str, label: &'static str, v: VinylColour| {
                segment(key, label, s.settings.vinyl_colour == v).on_press(move |s: &mut State| s.set_vinyl_colour(v))
            };
            setting(narrow, title, desc(), segmented("settings/np/vinyl", vec![
                seg("settings/np/vinyl/black", "Black", VinylColour::Black),
                seg("settings/np/vinyl/cover", "Cover colour", VinylColour::Cover),
            ]))
        }
        Row::NpBackground => {
            let np_seg = |key: &'static str, label: &'static str, v: NpBg| {
                segment(key, label, ap.np == v).on_press(move |s: &mut State| s.set_np_bg(v))
            };
            setting(
                // Three wide segments: under the title, so the note keeps its width.
                true,
                title,
                desc(),
                segmented(
                    "settings/np/bg",
                    vec![
                        np_seg("settings/np/tint", "Colour", NpBg::Tint),
                        np_seg("settings/np/cover", "Cover", NpBg::Cover),
                        np_seg("settings/np/app", "App background", NpBg::App),
                    ],
                ),
            )
        }
        Row::AnimatedArtwork => {
            let seg = |key: &'static str, v: AnimatedArtwork| {
                segment(key, v.label(), s.settings.animated_artwork == v).on_press(move |s: &mut State| s.set_animated_artwork(v))
            };
            setting(
                // Three wide segments: under the title, so the note keeps its width.
                true,
                title,
                desc(),
                segmented(
                    "settings/motion",
                    vec![
                        seg("settings/motion/always", AnimatedArtwork::Always),
                        seg("settings/motion/now-playing", AnimatedArtwork::NowPlaying),
                        seg("settings/motion/off", AnimatedArtwork::Off),
                    ],
                ),
            )
        }
        Row::NpCoverEffect => block(title, ap.np_effect.description(), effect_chips("settings/np/effect", ap.np_effect, |s, e| s.set_np_effect(e))),
        Row::Sidebar => block(title, note, sidebar_chips(s)),
        Row::OpenOn => {
            let last = s.settings.start_page == StartPage::Last;
            setting(
                narrow,
                title,
                desc(),
                segmented(
                    "settings/start",
                    vec![
                        segment("settings/start/home", "Home", !last).on_press(|s: &mut State| s.set_start_page(StartPage::Home)),
                        segment("settings/start/last", "Last page", last).on_press(|s: &mut State| s.set_start_page(StartPage::Last)),
                    ],
                ),
            )
        }
        Row::StartAtLogin => {
            let l = &s.login;
            let note = match (l.unavailable, l.needs_approval) {
                (Some(why), _) => why.to_string(),
                (None, true) => "Waiting for your OK in System Settings \u{203a} General \u{203a} Login Items.".to_string(),
                _ => note.to_string(),
            };
            let sw = switch("settings/start-at-login", title, l.on, l.available() && !s.login_busy, |s, on| s.set_start_at_login(on));
            let control = if l.needs_approval {
                row().gap(12.0).center_y().child(small_button("settings/login-items", "Open Login Items").on_press(|s: &mut State| s.open_login_items())).child(sw)
            } else {
                sw
            };
            setting(narrow, title, Some(note), control)
        }
        Row::StartHidden => {
            let mut note = note.to_string();
            if !s.settings.tray_icon {
                note.push_str(if MAC { " The menu bar icon is off, so open Uzumaki again to see it." } else { " The tray icon is off, so open Uzumaki again to see it." });
            }
            let enabled = s.login.available() && !s.login_busy;
            setting(narrow, title, Some(note), switch("settings/start-hidden", title, s.settings.start_hidden, enabled, |s, on| s.set_start_hidden(on)))
        }
        Row::Tray => setting(narrow, title, desc(), switch("settings/tray", title, s.settings.tray_icon, true, |s, on| s.set_tray_icon(on))),
        Row::CloseToTray => setting(
            narrow,
            title,
            Some(super::keys::hint(s, note.trim_end_matches('.'), super::keys::Action::Quit) + "."),
            switch("settings/close-tray", title, s.settings.close_to_tray, true, |s, on| s.set_close_to_tray(on)),
        ),
        Row::Spotlight => setting(narrow, title, desc(), switch("settings/spotlight", title, s.settings.spotlight, true, |s, on| s.set_spotlight(on))),
        Row::Notify => setting(narrow, title, desc(), switch("settings/notify", title, s.settings.notify_song_change, true, |s, on| s.set_notify_song_change(on))),
        Row::Discord => {
            let mut note = note.to_string();
            // Only a build of one's own lacks the app's id; users never see this.
            if !d.available() && cfg!(debug_assertions) {
                note.push_str(" This copy has no Discord application (docs/DISCORD.md), so it shows nothing.");
            }
            setting(narrow, title, Some(note), switch("settings/discord", title, d.enabled, true, |s, on| s.set_discord_enabled(on)))
        }
        Row::DiscordArtwork => setting(narrow, title, desc(), switch("settings/discord-artwork", title, d.artwork, true, |s, on| s.set_discord_artwork(on))),
        Row::DiscordButtons => setting(narrow, title, desc(), switch("settings/discord-buttons", title, d.buttons, true, |s, on| s.set_discord_buttons(on))),
        Row::DiscordHidePaused => {
            setting(narrow, title, desc(), switch("settings/discord-hide-paused", title, d.hide_when_paused, true, |s, on| s.set_discord_hide_paused(on)))
        }
        Row::DiscordHideTitle => {
            setting(narrow, title, desc(), switch("settings/discord-hide-title", title, d.hide_title, true, |s, on| s.set_discord_hide_title(on)))
        }
        Row::DiscordStatus => {
            use crate::discord::StatusDisplay as S;
            let segs = S::ALL
                .iter()
                .map(|&v| {
                    let key = match v {
                        S::Name => "settings/discord-show/name",
                        S::Title => "settings/discord-show/title",
                        S::Artist => "settings/discord-show/artist",
                        S::TitleArtist => "settings/discord-show/title-artist",
                    };
                    segment(key, v.label(), d.status == v).on_press(move |s: &mut State| s.set_discord_status(v))
                })
                .collect();
            // Four segments under the title, so the note keeps its width.
            setting(true, title, desc(), segmented("settings/discord-status-bar", segs))
        }
        Row::CheckUpdates => {
            let st = &s.update_check;
            let mut last = crate::update::last_checked(st.last_check);
            if let Some(n) = s.update.as_ref().filter(|n| n.required) {
                last = format!("{} {last}", n.message());
            } else if let Some(result) = &st.result {
                last = format!("{result} {last}");
            }
            let button = if st.running {
                small_button("settings/check-now", "Checking\u{2026}").opacity(0.6)
            } else {
                small_button("settings/check-now", "Check now").on_press(|s: &mut State| s.check_updates_now())
            };
            setting(
                narrow,
                title,
                Some(format!("{note} {last}.")),
                row().gap(12.0).center_y().child(button)
                    .child(switch("settings/check-updates", title, s.settings.check_updates, true, |s, on| s.set_check_updates(on))),
            )
        }
        Row::About => {
            let version = format!("Version {} (build {}{})", crate::VERSION, crate::BUILD, uzumaki_ctl::dev_suffix());
            row().w_full().py(16.0).gap(16.0).items_start()
                .child(super::widgets::logo_tile(56.0))
                .child(
                    col().grow(1.0).min_w(0.0).gap(4.0)
                        .child(text("Uzumaki").font(rune::TextStyle::new(17.0, 600.0)).color(PAL.text))
                        .child(text(version).font(SMALL13.features("'tnum' 1")).color(PAL.muted).wrap())
                        .child(text(ABOUT_LINE).font(BODY14).color(PAL.text2).wrap().mt(4.0))
                        .child(text(format!("{}. Free software under the GNU General Public License, version 3 or later.", crate::COPYRIGHT)).font(SMALL13).color(PAL.dim).wrap()),
                )
        }
        Row::Licences => col().w_full().py(16.0).gap(6.0)
            .child(text(title).font(BODY14).color(PAL.text))
            .child(text(LICENCES).font(SMALL13).color(PAL.dim).wrap()),
        Row::Links => row().w_full().py(16.0).gap(20.0).center_y()
            .child(link("settings/website", "getuzumaki.app", "https://getuzumaki.app"))
            .child(link("settings/source", "Source code (GitHub)", "https://github.com/hanami117/uzumaki")),
        Row::Support => {
            let heading = text(title).font(BODY14).color(PAL.text).wrap();
            let heading = if r.search { heading } else { row().gap(8.0).center_y().child(icon(&icons::HEART, 15.0).color(PAL.accent)).child(heading) };
            setting_titled(
                narrow,
                heading,
                desc(),
                small_button("settings/support", "Support on Ko-fi").on_press_tx(|s: &mut State, tx: &mut Tx| {
                    if tx.open_url(crate::SUPPORT_URL).is_err() {
                        s.toast = Some("Couldn't open the link.".into());
                    }
                }),
            )
        }
        Row::Tour => setting(narrow, title, desc(), small_button("settings/tour", "Show again").on_press(|s: &mut State| super::onboarding::replay(s))),
        Row::ArtCache => cache_row(s, narrow, CacheKind::Art, title, "settings/clear/art"),
        Row::LibraryCache => cache_row(s, narrow, CacheKind::Library, title, "settings/clear/library"),
        Row::ListeningLog => setting(narrow, title, desc(), switch("settings/listening-log", title, s.settings.listening_log, true, |s, on| s.set_listening_log(on))),
        Row::ListeningClear => listening_clear(s, narrow, title, desc()),
        Row::MusicFolders => music_folders(s, narrow),
        Row::ReplayGain => {
            let mode = s.settings.sound.replaygain;
            let segs = RgMode::ALL
                .into_iter()
                .map(|m| {
                    let key = match m {
                        RgMode::Off => "settings/rg/off",
                        RgMode::Track => "settings/rg/track",
                        RgMode::Album => "settings/rg/album",
                    };
                    segment(key, m.label(), m == mode).on_press(move |s: &mut State| s.set_sound(|x| x.replaygain = m))
                })
                .collect();
            setting(narrow, title, desc(), segmented("settings/rg", segs))
        }
        Row::RgPreamp => {
            let v = s.settings.sound.rg_preamp;
            let label = if v == 0.0 { "0 dB".to_string() } else { format!("{v:+.1} dB") };
            setting(narrow, title, desc(), value_slider("settings/rg/preamp", narrow, (v + dsp::MAX_PREAMP) / (2.0 * dsp::MAX_PREAMP), label, |s, f, save| {
                let db = ((f * 2.0 - 1.0) * dsp::MAX_PREAMP * 2.0).round() / 2.0;
                s.set_sound_opt(|x| x.rg_preamp = db, save)
            }))
        }
        Row::RgClipGuard => setting(narrow, title, desc(), switch("settings/rg/clip", title, s.settings.sound.rg_clip_guard, true, |s, on| s.set_sound(|x| x.rg_clip_guard = on))),
        Row::Equalizer => setting(narrow, title, desc(), switch("settings/eq", title, s.settings.sound.eq, true, |s, on| s.set_sound(|x| x.eq = on))),
        Row::EqPreset => {
            let cur = s.settings.sound.eq_preset;
            let mut chips = row().key("settings/eq/presets").w_full().flex_wrap().gap(8.0);
            for p in Preset::ALL {
                chips = chips.child(chip(format!("settings/eq/preset/{}", p.id()), p.label(), p == cur).on_press(move |s: &mut State| s.set_sound(|x| x.eq_preset = p)));
            }
            block(title, note, chips)
        }
        Row::EqBands => block(title, note, eq_bands(s)),
        Row::Gapless => setting(narrow, title, desc(), switch("settings/gapless", title, s.settings.sound.gapless, true, |s, on| s.set_sound(|x| x.gapless = on))),
        Row::Crossfade => {
            let v = s.settings.sound.crossfade;
            let label = if v <= 0.0 { "Off".to_string() } else { format!("{v:.1} s").replace(".0 s", " s") };
            setting(narrow, title, desc(), value_slider("settings/crossfade", narrow, v / dsp::MAX_CROSSFADE, label, |s, f, save| {
                let secs = (f * dsp::MAX_CROSSFADE * 2.0).round() / 2.0;
                s.set_sound_opt(|x| x.crossfade = secs, save)
            }))
        }
        Row::Speed => {
            let v = s.settings.sound.speed;
            let range = dsp::MAX_SPEED - dsp::MIN_SPEED;
            let slider = value_slider("settings/speed", narrow, (v - dsp::MIN_SPEED) / range, Sound::speed_label(v), move |s, f, save| {
                let x = ((dsp::MIN_SPEED + f * range) * 20.0).round() / 20.0;
                s.set_sound_opt(|snd| snd.speed = x, save)
            });
            let reset = small_button("settings/speed/reset", "1\u{d7}").on_press(|s: &mut State| s.set_sound(|x| x.speed = 1.0));
            let control = if v == 1.0 { slider } else { row().gap(10.0).center_y().child(slider).child(reset) };
            setting(narrow, title, desc(), control)
        }
        Row::Lrclib => setting(narrow, title, desc(), switch("settings/lrclib", title, s.settings.lrclib, true, |s, on| s.set_lrclib(on))),
        Row::LrclibSave => setting(narrow, title, desc(), switch("settings/lrclib-save", title, s.settings.lrclib_save, true, |s, on| s.set_lrclib_save(on))),
        Row::LrclibAll => lrclib_all(s, narrow, title, desc()),
        Row::NumberKeys => number_keys(s, narrow),
        Row::Binding(i) => binding(s, i),
    }
}

/// About's one-line description.
pub const ABOUT_LINE: &str = "A native Apple Music client for Linux, macOS and Windows.";

/// Account → Music source: Apple Music, or local files only (switching keeps the sign-in and
/// the caches).
fn music_source(s: &State, narrow: bool) -> El {
    let local = s.local_only();
    let desc = if local { search::MUSIC_SOURCE_LOCAL } else { search::note(Row::MusicSource) };
    setting(
        narrow,
        search::title(Row::MusicSource),
        Some(desc.into()),
        segmented(
            "settings/source",
            vec![
                segment("settings/source/apple", "Apple Music", !local).on_press(|s: &mut State| s.switch_to_apple()),
                segment("settings/source/local", "Local files only", local).on_press(|s: &mut State| {
                    s.set_music_source(MusicSource::LocalOnly);
                }),
            ],
        ),
    )
}

/// Account → Apple Music: the sign-in state, Sign in / Sign out, and the "really sign out?" box.
fn apple_music(s: &State, narrow: bool) -> El {
    let ses = &s.session;
    let status = if s.engine_needs_restart() {
        "Playback engine stopped".to_string()
    } else if !ses.bridge_up {
        "Playback engine starting\u{2026}".to_string()
    } else if ses.authorized {
        // Read-only: the account's store, saved after sign-in.
        match &s.settings.storefront {
            Some(f) => format!("Signed in \u{b7} Store: {}", f.label()),
            None => "Signed in".to_string(),
        }
    } else if ses.login_window {
        "Finish signing in in the Apple Music window".to_string()
    } else {
        "Not signed in".to_string()
    };
    let control = if s.engine_needs_restart() {
        row().child(small_button("settings/restart-engine", "Restart").on_press(|s: &mut State| s.restart_engine()))
    } else if !ses.bridge_up {
        row()
    } else if ses.signing_out {
        row().child(text("Signing out\u{2026}").font(SMALL13).color(PAL.dim))
    } else if ses.authorized {
        if s.ui.settings.confirm {
            row()
        } else {
            // Sync Library, as in the menu and on the library pages (every source).
            let sync = small_button("settings/sync", s.sync_label());
            let sync = if s.lib_sync.running() { sync.opacity(0.5) } else { sync.on_press(|s: &mut State| {
                s.sync_now();
            }) };
            row().gap(8.0).child(sync)
                .child(danger_button("settings/sign-out", "Sign out", false).on_press(|s: &mut State| s.ui.settings.confirm = true))
        }
    } else if ses.login_window {
        row().child(small_button("settings/hide-login", "Hide window").on_press(|s: &mut State| s.show_login(false)))
    } else {
        row().child(small_button("settings/sign-in", "Sign in").on_press(|s: &mut State| s.sign_in()))
    };
    let mut v = col().w_full().child(setting(narrow, search::title(Row::AppleMusic), Some(status), control));
    if ses.authorized && s.ui.settings.confirm && !ses.signing_out {
        v = v.child(
            col().key("settings/confirm").w_full().padding(14.0).gap(12.0).radius(10.0).fill(PAL.danger_bg).items_start().mb(8.0)
                .child(
                    text("Signing out removes Uzumaki's copy of your library. You'll need your Apple ID password to sign in again.")
                        .font(SMALL13).color(PAL.danger_text).wrap(),
                )
                .child(
                    row().gap(8.0)
                        .child(small_button("settings/cancel-sign-out", "Cancel").on_press(|s: &mut State| s.ui.settings.confirm = false))
                        .child(danger_button("settings/confirm-sign-out", "Sign out", true).on_press(|s: &mut State| {
                            s.ui.settings.confirm = false;
                            s.sign_out();
                        })),
                ),
        );
    }
    v
}

/// Local Files → Music folders: Add Folder and Rescan, then the folders.
fn music_folders(s: &State, narrow: bool) -> El {
    let rescan = small_button("settings/rescan", "Rescan");
    let rescan = if s.local_lib.scanning {
        rescan.opacity(0.4).cursor(Cursor::NotAllowed)
    } else {
        rescan.on_press(|s: &mut State| s.rescan_local())
    };
    let buttons = row().gap(8.0).child(
        small_button("settings/add-folder", "Add Folder\u{2026}")
            .on_press_tx(|_s: &mut State, tx: &mut rune::Tx| super::local_files::pick_folder(tx)),
    ).child(rescan);
    let mut v = col().w_full()
        .child(setting(narrow, search::title(Row::MusicFolders), Some(search::note(Row::MusicFolders).into()), buttons));
    let folders = &s.settings.music_folders;
    if folders.is_empty() {
        v = v.child(text("No folders yet.").font(SMALL13).color(PAL.dim).mb(8.0));
    }
    for (i, f) in folders.iter().enumerate() {
        // An unmounted drive: its songs are kept from the last scan until it is back.
        let offline = s.local_lib.view.offline.contains(f);
        v = v.child(
            row().key(format!("settings/folder/{i}")).w_full().min_h(40.0).px(12.0).gap(10.0).center_y().radius(8.0).fill(PAL.chip).mb(6.0)
                .child(icon(&icons::LOCAL_FILES, 16.0).color(PAL.dim))
                .child(text(tilde(f)).font(BODY14).color(if offline { PAL.dim } else { PAL.text2 }).truncate().grow(1.0).min_w(0.0))
                .children(offline.then(|| text("Not connected").font(SMALL13).color(PAL.dim)))
                .child(
                    el().key(format!("settings/folder-x/{i}")).role("button").label("Remove folder").focusable(true).size(28.0, 28.0)
                        .radius(14.0).center().hover(crate::theme::ov(0.1)).cursor(Cursor::Pointer)
                        .on_press(move |s: &mut State| s.remove_music_folder(i))
                        .child(icon(&icons::CLOSE, 14.0).color(PAL.muted)),
                ),
        );
    }
    v
}

/// Keyboard → Number keys 1–9: the modifier, and pins or pages.
fn number_keys(s: &State, narrow: bool) -> El {
    use super::keys;
    use crate::settings::{NumberKeys, NumberMod};
    let (nm, nk) = (s.settings.number_mod, s.settings.number_keys);
    setting(
        narrow,
        search::title(Row::NumberKeys),
        Some({
            let targets: Vec<String> = (1..=9u8).filter_map(|n| keys::slot_target(s, n).map(|t| format!("{n} {t}"))).collect();
            match (nm, nk) {
                (NumberMod::Off, _) => "Off.".into(),
                (_, NumberKeys::Pins) if targets.is_empty() => {
                    "Your sidebar pins, top to bottom. Pin an album, playlist or artist to use them.".into()
                }
                (_, NumberKeys::Pins) => format!("Your pins: {}", targets.join(" \u{b7} ")),
                (_, NumberKeys::Pages) => targets.join(" \u{b7} "),
            }
        }),
        col().gap(8.0).items_end()
            .child(segmented(
                "settings/numbers/mod",
                vec![
                    segment("settings/numbers/ctrl", "Ctrl", nm == NumberMod::Ctrl).on_press(move |s: &mut State| s.set_number_shortcuts(NumberMod::Ctrl, nk)),
                    segment("settings/numbers/alt", "Alt", nm == NumberMod::Alt).on_press(move |s: &mut State| s.set_number_shortcuts(NumberMod::Alt, nk)),
                    segment("settings/numbers/off", "Off", nm == NumberMod::Off).on_press(move |s: &mut State| s.set_number_shortcuts(NumberMod::Off, nk)),
                ],
            ))
            .child(segmented(
                "settings/numbers/target",
                vec![
                    segment("settings/numbers/pages", "Pages", nk == NumberKeys::Pages).on_press(move |s: &mut State| s.set_number_shortcuts(nm, NumberKeys::Pages)),
                    segment("settings/numbers/pins", "Pins", nk == NumberKeys::Pins).on_press(move |s: &mut State| s.set_number_shortcuts(nm, NumberKeys::Pins)),
                ],
            )),
    )
}

/// Keyboard → one shortcut (`keys::BINDINGS[i]`): click its keys to record new ones, ↺ resets.
fn binding(s: &State, i: usize) -> El {
    use super::keys;
    let b = &keys::BINDINGS[i];
    let recording = s.ui.recording == Some(i);
    let mut keys_el = row().key(format!("kb/{i}/keys")).role("button").label(b.label).focusable(true)
        .gap(4.0).center_y().shrink().px(6.0).py(4.0).radius(7.0)
        .hover(crate::theme::ov(0.05)).cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| keys::start_recording(s, i));
    if recording {
        keys_el = keys_el.fill(PAL.nav_active)
            .child(text("Press the new keys…").font(rune::TextStyle::new(12.0, 600.0)).color(PAL.accent));
    } else {
        match keys::label(s, i) {
            Some(chord) => {
                for k in chord.split('+') {
                    keys_el = keys_el.child(keycap(k));
                }
            }
            None => keys_el = keys_el.child(text("Not set").font(SMALL13).color(PAL.dim)),
        }
    }
    let mut r = row().key(format!("kb/{i}")).w_full().min_h(36.0).py(2.0).gap(10.0).center_y()
        .child(text(b.label).font(BODY14).color(PAL.text).grow(1.0).min_w(0.0).wrap());
    if keys::is_custom(s, i) && !recording {
        let id = b.action.id();
        r = r.child(
            el().key(format!("kb/{i}/reset")).role("button").label("Reset to default").focusable(true)
                .size(26.0, 26.0).radius(7.0).center().hover(crate::theme::ov(0.06)).cursor(Cursor::Pointer)
                .help(format!("Reset to {}", rune::Chord::parse(b.chord).map(|c| c.label()).unwrap_or_default()))
                .on_press(move |s: &mut State| s.reset_keybind(id))
                .child(text("↺").font(rune::TextStyle::new(15.0, 500.0)).color(PAL.muted)),
        );
    }
    r.child(keys_el)
}

// ---- pages ----

/// The rows of each page made of plain rows, in order; a `Heading` starts a group under a small
/// uppercase title. (The order matches `settings_search::SPECS`, a test checks.)
#[derive(Clone, Copy)]
enum Part {
    Row(Row),
    Heading(&'static str),
}

use Part::{Heading as H, Row as R};

const GENERAL: &[Part] = &[R(Row::OpenOn), R(Row::StartAtLogin), R(Row::StartHidden), R(Row::Tray), R(Row::CloseToTray), R(Row::Spotlight), R(Row::Sidebar)];
const ACCOUNT: &[Part] = &[R(Row::MusicSource), R(Row::AppleMusic), R(Row::ExplicitContent)];
const PLAYBACK: &[Part] = &[R(Row::Quality), R(Row::AutoPlay), R(Row::Resume), R(Row::VinylMode), R(Row::VinylFlip), R(Row::NeedleSounds), R(Row::NeedleVolume), R(Row::NeedleCrackle)];
const SPEAKERS: &[Part] = &[R(Row::AirPlay), R(Row::Chromecast)];
const SUBSONIC: &[Part] = &[R(Row::SubsonicServer), R(Row::SubsonicQuality), R(Row::SubsonicScrobble)];
const APPEARANCE: &[Part] = &[
    R(Row::Theme),
    R(Row::Player),
    R(Row::AppIcon),
    R(Row::StartupAnimation),
    H("Background"),
    R(Row::Background),
    R(Row::Picture),
    R(Row::Effect),
    R(Row::ShowOn),
    R(Row::CardStrength),
    R(Row::ListStrength),
    R(Row::Fade),
];
const NOW_PLAYING: &[Part] = &[R(Row::NpStyle), R(Row::VinylColour), R(Row::Lyrics), R(Row::AnimatedArtwork), R(Row::NpBackground), R(Row::NpCoverEffect)];
const NOTIFICATIONS: &[Part] = &[
    R(Row::Notify),
    H("Discord"),
    R(Row::Discord),
    R(Row::DiscordStatus),
    R(Row::DiscordArtwork),
    R(Row::DiscordButtons),
    R(Row::DiscordHidePaused),
    R(Row::DiscordHideTitle),
];
const SOUND: &[Part] = &[
    H("Volume levelling"),
    R(Row::ReplayGain),
    R(Row::RgPreamp),
    R(Row::RgClipGuard),
    H("Equalizer"),
    R(Row::Equalizer),
    R(Row::EqPreset),
    R(Row::EqBands),
    H("Between songs"),
    R(Row::Gapless),
    R(Row::Crossfade),
    H("Speed"),
    R(Row::Speed),
];
const ADVANCED: &[Part] = &[
    R(Row::CheckUpdates),
    R(Row::Tour),
    H("Listening history"),
    R(Row::ListeningLog),
    R(Row::ListeningClear),
    H("Storage"),
    R(Row::ArtCache),
    R(Row::LibraryCache),
];

/// The plain-row pages' layouts (the others are built by hand).
fn layout(tab: Tab) -> &'static [Part] {
    match tab {
        Tab::General => GENERAL,
        Tab::Account => ACCOUNT,
        Tab::Playback => PLAYBACK,
        Tab::Speakers => SPEAKERS,
        Tab::Appearance => APPEARANCE,
        Tab::NowPlaying => NOW_PLAYING,
        Tab::Notifications => NOTIFICATIONS,
        Tab::Advanced => ADVANCED,
        Tab::Sound => SOUND,
        Tab::Subsonic => SUBSONIC,
        Tab::Local | Tab::Keyboard | Tab::About => &[],
    }
}

/// The rows of `tab`'s layout, headings aside.
fn layout_rows(tab: Tab) -> impl Iterator<Item = Row> {
    layout(tab).iter().filter_map(|p| match p {
        Part::Row(r) => Some(*r),
        Part::Heading(_) => None,
    })
}

/// A small uppercase heading over a group of rows (Keyboard's group style).
fn heading(t: &str) -> El {
    text(t.to_uppercase()).font(SECTION11).color(PAL.dim).pt(22.0).pb(2.0)
}

/// A page from its layout: the rows that exist, a divider between two rows of a group, and each
/// heading (with its group, if any row of it exists). `before` adds a page's extra element above
/// a row (Appearance's preview above Background).
fn page(r: &Rx, tab: Tab, before: impl Fn(Row) -> Option<El>) -> Vec<El> {
    let mut v = Vec::new();
    let mut pending: Option<&str> = None;
    let mut group_open = false;
    for part in layout(tab) {
        match *part {
            Part::Heading(t) => {
                pending = Some(t);
                group_open = false;
            }
            Part::Row(row) => {
                let Some(e) = item(r, row) else { continue };
                if let Some(t) = pending.take() {
                    v.push(heading(t));
                } else if group_open {
                    v.push(divider());
                }
                v.extend(before(row));
                v.push(e);
                group_open = true;
            }
        }
    }
    v
}

fn plain(r: &Rx, tab: Tab) -> Vec<El> {
    page(r, tab, |_| None)
}

fn appearance(r: &Rx) -> Vec<El> {
    let mut v = page(r, Tab::Appearance, |row| (row == Row::Background).then(|| preview(r.s, r.cx).mt(8.0)));
    if let Some(e) = r.s.backdrops.error(Slot::App) {
        v.push(text(format!("Couldn't show the background: {e}")).font(SMALL13).color(PAL.danger_text).wrap().mb(8.0));
    }
    v
}

fn advanced(r: &Rx) -> Vec<El> {
    let mut v = plain(r, Tab::Advanced);
    v.push(text("Cleared files are downloaded again when needed.").font(SMALL13).color(PAL.dim).wrap().mt(4.0));
    v
}

fn cache_row(s: &State, narrow: bool, kind: CacheKind, title: &str, key: &'static str) -> El {
    let size = match s.cache_sizes {
        Some(c) => fmt_bytes(c.of(kind)),
        None => "Measuring\u{2026}".into(),
    };
    let control = row().gap(14.0).center_y()
        .child(text(size).font(SMALL13.features("'tnum' 1")).color(PAL.muted))
        .child(small_button(key, "Clear").on_press(move |s: &mut State| s.clear_cache(kind)));
    setting(narrow, title, None, control)
}

/// Settings → Advanced → Clear listening history: how much is kept, then Clear (asks first).
fn listening_clear(s: &State, narrow: bool, title: &str, desc: Option<String>) -> El {
    let l = &s.listening;
    let kept = if !l.loaded {
        String::new()
    } else if l.records.is_empty() {
        "Empty".into()
    } else {
        format!("{} kept", uzumaki_ctl::listening::fmt_hm(l.records.iter().map(|r| r.s).sum()))
    };
    let mut control = row().gap(10.0).center_y().child(text(kept).font(SMALL13.features("'tnum' 1")).color(PAL.muted));
    if l.confirm_clear {
        control = control
            .child(small_button("settings/listening-keep", "Keep").on_press(|s: &mut State| s.listening.confirm_clear = false))
            .child(danger_button("settings/listening-clear", "Clear everything", true).on_press(|s: &mut State| s.clear_listening()));
    } else {
        control = control.child(danger_button("settings/listening-clear", "Clear", false).on_press(|s: &mut State| s.clear_listening()));
    }
    setting(narrow, title, desc, control)
}

/// Settings → About: the header card (icon, name, version, licence), the licences, the links, and
/// the Support card below.
fn about(r: &Rx) -> Vec<El> {
    let mut v: Vec<El> = rows(r, &[Row::About, Row::Licences, Row::Links]);
    v.extend(item(r, Row::Support).map(|e| card(e).mt(20.0)));
    v
}

/// A bordered card around one row (About's Support).
fn card(inner: El) -> El {
    col().w_full().px(16.0).radius(12.0).fill(PAL.field).border(1.0, PAL.field_border).child(inner)
}

/// An accent text link that opens `url` in the browser.
fn link(key: &'static str, label: &'static str, url: &'static str) -> El {
    text(label).key(key).role("link").label(label).focusable(true).font(rune::TextStyle::new(13.0, 600.0)).color(PAL.accent)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            if tx.open_url(url).is_err() {
                s.toast = Some("Couldn't open the link.".into());
            }
        })
}

/// About's licence text.
const LICENCES: &str = "Uzumaki is free software under the GNU General Public License, version 3 or later (GPL-3.0-or-later). \
Playback in Apple Music mode runs in a hidden castLabs Electron window, which brings Widevine; local files play with \
symphonia and rodio. The interface is drawn with Rune, in Inter and IBM Plex Mono. Each keeps its own licence: see \
THIRD_PARTY_NOTICES.md in the source. Uzumaki is not affiliated with Apple.";

/// Local Files → Download lyrics for all local songs: the button, Stop and the progress while
/// it runs, then what it came to.
fn lrclib_all(s: &State, narrow: bool, title: &str, desc: Option<String>) -> El {
    let b = &s.lrclib_batch;
    let n = super::local_files::thousands;
    let (desc, control) = match b.running {
        Some(p) => (
            Some(format!("Checked {} of {} songs \u{b7} lyrics for {}", n(p.done), n(p.total), n(p.found))),
            small_button("settings/lrclib-stop", "Stop").on_press(|s: &mut State| s.lrclib_stop()),
        ),
        None => {
            let go = small_button("settings/lrclib-all", "Download");
            let go = if s.local_lib.scanning || s.local_lib.songs.is_empty() {
                go.opacity(0.4).cursor(Cursor::NotAllowed)
            } else {
                go.on_press(|s: &mut State| s.lrclib_all())
            };
            (b.note.clone().or(desc), go)
        }
    };
    setting(narrow, title, desc, control)
}

fn local(r: &Rx) -> Vec<El> {
    let lib = &r.s.local_lib;
    let status = if lib.scanning {
        format!("Scanning\u{2026} {} files", super::local_files::thousands(lib.scanned))
    } else if lib.songs.is_empty() && !lib.loaded {
        "Not scanned yet".to_string()
    } else {
        format!("{} songs", super::local_files::thousands(lib.songs.len()))
    };
    let mut v: Vec<El> = item(r, Row::MusicFolders).into_iter().collect();
    v.push(divider());
    v.push(text(status).font(BODY14).color(PAL.muted).mt(14.0));
    v.push(
        text("Plays FLAC, MP3, AAC/ALAC (M4A), Ogg Vorbis and WAV. Files stay on this computer.")
            .font(SMALL13).color(PAL.dim).wrap().mt(6.0),
    );
    v.push(heading("Lyrics"));
    v.extend(rows(r, &[Row::Lrclib, Row::LrclibSave, Row::LrclibAll]));
    v
}

/// Settings → Keyboard: the number shortcuts, then every shortcut from `keys::BINDINGS` by
/// group. Click a shortcut to record new keys; ↺ puts back the default.
fn keyboard(r: &Rx) -> Vec<El> {
    use super::keys;
    let mut v = vec![
        text("Click a shortcut, then press the new keys. Esc cancels, Backspace removes it. Shortcuts don't fire while you type in a text field.")
            .font(SMALL13).color(PAL.dim).wrap().pb(4.0),
    ];
    v.extend(item(r, Row::NumberKeys));
    for group in keys::GROUPS {
        v.push(text(group).font(SECTION11).color(PAL.dim).pt(18.0).pb(6.0));
        for (i, _) in keys::BINDINGS.iter().enumerate().filter(|(_, b)| b.group == group) {
            v.extend(item(r, Row::Binding(i)));
        }
        v.push(divider());
    }
    v.pop();
    if !r.s.settings.keybinds.is_empty() {
        v.push(
            row().pt(18.0).child(
                el().key("kb/reset-all").role("button").label("Reset all shortcuts").focusable(true).h(30.0).px(14.0).radius(15.0)
                    .center().fill(PAL.chip).hover(crate::theme::ov(0.06)).cursor(Cursor::Pointer)
                    .on_press(|s: &mut State| s.reset_keybinds())
                    .child(text("Reset all shortcuts").font(rune::TextStyle::new(13.0, 600.0)).color(PAL.text)),
            ),
        );
    }
    v
}

// ---- search ----

/// The field atop the page list. Enter goes to the first result; Esc clears it, then closes.
fn search_box(s: &State) -> El {
    let field = text_input(&s.ui.settings.query, TextStyle::new(13.0, 400.0))
        .key("settings/search").grow(1.0).min_w(0.0).single_line().color(PAL.text).placeholder("Search", PAL.dim)
        .on_edit(|s: &mut State| &mut s.ui.settings.query)
        .on_input_change(|s: &mut State, _tx: &mut Tx| s.ui.settings.hits = search::find(&s.ui.settings.query.text))
        .on_submit(jump_first)
        // The field would take Esc for itself (it only drops focus).
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            if s.ui.settings.query.text.is_empty() {
                close(s);
                tx.blur();
            } else {
                clear_search(s);
            }
            true
        });
    let field = super::caret::ink(field);
    let mut b = row().key("settings/search-box").role("textbox").w_full().h(30.0).pl(9.0).pr(5.0).gap(7.0).center_y().radius(8.0)
        .fill(PAL.field).border(1.0, PAL.field_border).cursor(Cursor::Text)
        .child(icon(&icons::SEARCH, 13.0).color(PAL.dim))
        .child(field);
    if !s.ui.settings.query.text.is_empty() {
        b = b.child(
            el().key("settings/search-clear").role("button").label("Clear search").size(20.0, 20.0).radius(10.0).center()
                .hover(crate::theme::ov(0.1)).cursor(Cursor::Pointer)
                .on_press(clear_search)
                .child(icon(&icons::CLOSE, 10.0).color(PAL.dim)),
        );
    }
    b
}

/// A page's name over its rows in the results; a press opens the page at its first one.
fn group_head(tab: Tab, first: Row, top: bool) -> El {
    let (key, title, ic) = tab.info();
    row().key(key.replace("/tab/", "/group/")).role("button").label(format!("Go to {title}")).focusable(true)
        .mt(if top { 2.0 } else { 18.0 }).ml(-8.0).px(8.0).py(5.0).gap(7.0).center_y().radius(7.0)
        .hover(crate::theme::ov(0.05)).press(crate::theme::ov(0.08)).cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| jump(s, tab, first, tx))
        .child(icon(ic, 13.0).color(PAL.accent))
        .child(text(title.to_uppercase()).font(SECTION11).color(PAL.dim))
        .child(text("\u{203a}").font(rune::TextStyle::new(13.0, 500.0)).color(PAL.dim))
}

/// The rows the search finds, by page, or a note when there are none.
fn search_results(r: &Rx) -> Vec<El> {
    let found = results(r.s);
    if found.is_empty() {
        let q = r.s.ui.settings.query.text.trim();
        return vec![
            col().key("settings/no-results").w_full().pt(72.0).gap(6.0).items_center()
                .child(text(format!("No settings match \u{201c}{q}\u{201d}")).font(BODY14).color(PAL.text2).wrap())
                .child(text("Try \u{201c}theme\u{201d}, \u{201c}lyrics\u{201d} or \u{201c}shortcuts\u{201d}.").font(SMALL13).color(PAL.dim)),
        ];
    }
    let mut v = Vec::new();
    let mut last = None;
    for (tab, row) in found {
        if last != Some(tab) {
            v.push(group_head(tab, row, last.is_none()));
            last = Some(tab);
        } else {
            v.push(divider());
        }
        v.extend(item(r, row));
    }
    v
}

fn tab_row(tab: Tab, active: bool) -> El {
    let (key, label, ic) = tab.info();
    let (bg, fg) = if active { (PAL.nav_active, PAL.text) } else { (rune::Color::TRANSPARENT, PAL.nav_text) };
    row().key(key).role("button").label(label).focusable(true).w_full().h(34.0).px(10.0).gap(11.0).center_y().radius(8.0)
        .fill(bg).hover(crate::theme::ov(0.05)).press(crate::theme::ov(0.08)).cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| select(s, tab))
        .child(icon(ic, 17.0).color(PAL.accent))
        .child(text(label).font(NAV).color(fg))
}

/// The overlay, or `None` while closed. `win` is the window size in points.
pub fn overlay(s: &State, cx: &Cx<State>, win: [f32; 2]) -> Option<El> {
    // In local only mode Playback holds only Resume (its other rows are Apple Music's).
    let tab = s.ui.settings.open?;
    let tab = if tab.shown(s) { tab } else { Tab::General };
    let w = 760.0_f32.min(win[0] - 48.0).max(320.0);
    let h = 540.0_f32.min(win[1] - 48.0).max(240.0);
    let narrow = w < 700.0;
    let searching = searching(s);
    let r = Rx { s, cx, narrow, search: searching };

    let (title, items) = if searching {
        ("Search", search_results(&r))
    } else {
        let items = match tab {
            Tab::Appearance => appearance(&r),
            Tab::Advanced => advanced(&r),
            Tab::General | Tab::Account | Tab::Playback | Tab::Speakers | Tab::NowPlaying | Tab::Notifications | Tab::Subsonic => plain(&r, tab),
            Tab::Local => local(&r),
            Tab::Sound => sound(&r),
            Tab::Keyboard => keyboard(&r),
            Tab::About => about(&r),
        };
        (tab.title(), items)
    };

    let mut side = col().w(200.0).h_full().fill(PAL.sidebar).px(10.0).pt(24.0).gap(2.0)
        .child(text("Settings").font(H2).color(PAL.text).px(10.0).pb(12.0))
        .child(search_box(s).mb(10.0));
    // The list scrolls if the window is too short for all its pages.
    let mut list = col().w_full().gap(2.0).pb(12.0);
    for t in Tab::ALL.into_iter().filter(|t| t.shown(s)) {
        list = list.child(tab_row(t, !searching && t == tab));
    }
    side = side.child(col().key("settings/pages").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list));

    let head = row().w_full().px(28.0).pt(22.0).pb(8.0).center_y()
        .child(text(title).font(H2).color(PAL.text).grow(1.0))
        .child(
            el().key("settings/close").role("button").label("Close settings").focusable(true).size(30.0, 30.0).radius(15.0).center()
                .hover(crate::theme::ov(0.08)).cursor(Cursor::Pointer)
                .on_press(|s: &mut State| close(s))
                .child(icon(&icons::CLOSE, 15.0).color(PAL.muted)),
        );
    let body = col().key(format!("settings/body/{title}")).w_full().grow(1.0).min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().w_full().px(28.0).pb(24.0).children(items));
    let main = col().grow(1.0).min_w(0.0).h_full().child(head).child(body);

    let panel = row().key("settings/panel").absolute((win[0] - w) / 2.0, (win[1] - h) / 2.0).size(w, h).radius(14.0)
        .clip_rounded(14.0).fill(PAL.player).border(1.0, PAL.field_border).shadow(12.0, 40.0, crate::theme::shadow(0.5))
        // Presses on the panel's empty space stop here instead of reaching the scrim (which closes).
        .on_press(|_: &mut State| {})
        .child(side)
        .child(el().w(1.0).h_full().fill(PAL.divider))
        .child(main);

    Some(
        el().key("settings-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(
                el().key("settings/scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(crate::theme::scrim(0.55))
                    .on_press(|s: &mut State| close(s)),
            )
            .child(panel),
    )
}

/// Scenes and tests: put `q` in the search field, as typing it would.
pub fn set_query(s: &mut State, q: &str) {
    s.ui.settings.query = TextEdit::new(q);
    s.ui.settings.hits = search::find(q);
}

/// A row of effect chips (they wrap).
fn effect_chips(prefix: &'static str, current: Effect, set: fn(&mut State, Effect)) -> El {
    let mut r = row().key(prefix).w_full().flex_wrap().gap(8.0);
    for e in Effect::ALL {
        r = r.child(chip(format!("{prefix}/{}", e.label()), e.label(), e == current).on_press(move |s: &mut State| set(s, e)));
    }
    r
}

/// True while the Appearance preview tile has something to draw (so `ui::view` knows when to free
/// the slot).
pub fn preview_active(s: &State) -> bool {
    s.ui.settings.open == Some(Tab::Appearance)
        && super::backdrop::themed_app_plan(&s.settings.appearance, s.playback.song.as_ref()).is_some()
}

/// The tray settings read differently on the Mac (menu bar, Dock icon).
const MAC: bool = cfg!(target_os = "macos");

const PREVIEW_KEY: &str = "settings/bg/preview";

/// The preview tile: the background at the card-page strength over the plain background, drawn
/// through `Slot::Preview` at the tile's own size.
fn preview(s: &State, cx: &Cx<State>) -> El {
    let ap = &s.settings.appearance;
    let tile = el().key(PREVIEW_KEY).w_full().h(150.0).radius(12.0).clip_rounded(12.0).fill(PAL.bg)
        .border(1.0, PAL.field_border);
    let full = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let Some(plan) = super::backdrop::themed_app_plan(ap, s.playback.song.as_ref()) else {
        let msg = match ap.source {
            BgSource::Off => "No background",
            BgSource::Picture => "No picture chosen",
            _ => "Shows the playing song's cover",
        };
        return tile.center().child(text(msg).font(SMALL13).color(PAL.muted));
    };
    // The first frame has no layout yet: just the empty tile.
    let Some(size) = cx.layout_size(PREVIEW_KEY) else { return tile };
    let pct = (plan.opacity * 100.0).round();
    let req = Request {
        source: plan.source,
        effect: plan.effect,
        ground: super::backdrop::ground(),
        target: super::backdrop::target(size, cx.env().scale),
    };
    let tile = match s.backdrops.show(Slot::Preview, &req) {
        Some(shown) => tile.child(full().key("preview-bg").child(super::backdrop::picture(&shown, plan.opacity))),
        None => tile,
    };
    tile.child(
        el().pin(Some(12.0), None, None, Some(10.0)).px(8.0).py(3.0).radius(6.0).fill(rune::Color::BLACK.alpha(0.45))
            .child(text(format!("Preview at {pct}%")).font(SMALL13.features("'tnum' 1")).color(if is_light() { rune::Color::WHITE } else { PAL.text2 })),
    )
}

/// Under the strength sliders: the light and dark themes each keep their own strengths, and the
/// sliders show the one in force.
fn theme_note() -> &'static str {
    if is_light() { "For the light theme (dark has its own)." } else { "For the dark theme (light has its own)." }
}

/// A strength slider (0..=1 of the opacity range of the theme in force) with its percentage.
/// Moves apply live; the release saves.
fn strength(key: &'static str, narrow: bool, value: f32, set: fn(&mut State, f32)) -> El {
    let (min, max) = opacity_range(is_light());
    let frac = (value - min) / (max - min);
    row().w(if narrow { 260.0 } else { 220.0 }).gap(12.0).center_y()
        .child(el().grow(1.0).child(slider(key, frac, PAL.accent, move |s, f, phase, cancelled, _tx| {
            if !(phase == rune::Phase::Up && cancelled) {
                set(s, min + f * (max - min));
            }
            if phase == rune::Phase::Up {
                s.save_appearance();
            }
        })))
        .child(text(format!("{}%", (value * 100.0).round())).font(SMALL13.features("'tnum' 1")).color(PAL.muted).w(36.0))
}

/// Settings → Sound: a line saying what it applies to, then its rows.
fn sound(r: &Rx) -> Vec<El> {
    let mut v = vec![
        row().key("settings/sound/scope").w_full().gap(10.0).mt(6.0).px(14.0).py(10.0).radius(10.0).fill(PAL.chip).center_y()
            .child(icon(&icons::LOCAL_FILES, 16.0).color(PAL.accent))
            .child(text("Applies to files on this computer. Apple Music songs always play as Apple sends them.").font(SMALL13).color(PAL.text2).wrap().grow(1.0).min_w(0.0)),
    ];
    v.extend(page(r, Tab::Sound, |_| None));
    v
}

/// A horizontal slider with its value beside it. `set` gets the fraction and whether to save
/// (at the end of a drag).
fn value_slider(key: &'static str, narrow: bool, frac: f32, label: String, set: impl Fn(&mut State, f32, bool) + 'static) -> El {
    row().w(if narrow { 260.0 } else { 220.0 }).gap(12.0).center_y()
        .child(el().grow(1.0).child(slider(key, frac, PAL.accent, move |s, f, phase, cancelled, _tx| {
            if !(phase == rune::Phase::Up && cancelled) {
                set(s, f, phase == rune::Phase::Up);
            } else {
                s.save_settings();
            }
        })))
        .child(text(label).font(SMALL13.features("'tnum' 1")).color(PAL.muted).w(52.0))
}

/// The ten bands: a vertical slider each, its gain above and its frequency below.
fn eq_bands(s: &State) -> El {
    let gains = s.settings.sound.shown_gains();
    let mut r = row().key("settings/eq/bands").w_full().gap(4.0).justify_between();
    for (i, g) in gains.iter().copied().enumerate() {
        let frac = ((g + dsp::MAX_DB) / (2.0 * dsp::MAX_DB)).clamp(0.0, 1.0);
        let label = if g == 0.0 { "0".to_string() } else { format!("{g:+.1}").replace(".0", "") };
        let knob = el().size(14.0, 14.0).radius(7.0).fill(PAL.accent);
        let lane = col().w(28.0).h(120.0).items_center()
            .child(el().w(4.0).grow(1.0 - frac).radius(2.0).fill(PAL.track))
            .child(knob)
            .child(el().w(4.0).grow(frac).radius(2.0).fill(PAL.accent.alpha(0.6)));
        let hit = col().key(format!("settings/eq/band/{i}")).role("slider").label(format!("{} Hz", dsp::BAND_LABELS[i])).focusable(true)
            .w(32.0).h(120.0).items_center().cursor(Cursor::Pointer)
            .range_value(f64::from(frac), 0.0, 1.0)
            .on_drag(move |s: &mut State, d: &mut rune::Drag, _tx: &mut Tx| {
                if d.phase == rune::Phase::Up && d.cancelled() {
                    return s.save_settings();
                }
                let f = if d.h > 0.0 { 1.0 - (d.y / d.h).clamp(0.0, 1.0) } else { 0.5 };
                s.set_eq_band_opt(i, -dsp::MAX_DB + f * 2.0 * dsp::MAX_DB, d.phase == rune::Phase::Up);
            })
            .child(lane);
        r = r.child(
            col().gap(6.0).items_center()
                .child(text(label).font(SMALL13.features("'tnum' 1")).color(PAL.muted))
                .child(hit)
                .child(text(dsp::BAND_LABELS[i]).font(SMALL13).color(PAL.dim)),
        );
    }
    r
}

/// A titled block with an optional muted description, then full-width content (effect chips).
fn block(title: &str, desc: &str, content: El) -> El {
    col().w_full().py(16.0).gap(12.0)
        .child(col().gap(4.0).child(text(title.to_string()).font(BODY14).color(PAL.text))
            .child(text(desc.to_string()).font(SMALL13).color(PAL.dim).wrap()))
        .child(content)
}


/// A path for display, with the home folder as `~`.
pub fn tilde(path: &std::path::Path) -> String {
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() { "~".into() } else { format!("~/{}", rest.display()) };
        }
    }
    path.display().to_string()
}


/// One key of a chord, drawn as a small keycap.
fn keycap(k: &str) -> El {
    el().h(22.0).min_w(22.0).px(7.0).radius(5.0).center().fill(PAL.chip).border(1.0, PAL.field_border)
        .child(text(k.to_string()).font(rune::TextStyle::new(12.0, 500.0)).color(PAL.text2))
}


/// Settings → General → Sidebar: one chip per entry; a lit chip shows in the sidebar.
fn sidebar_chips(s: &State) -> El {
    let mut chips = row().key("settings/sidebar").w_full().gap(8.0).flex_wrap();
    // Local only mode: the Apple entries are hidden anyway (their choices are kept).
    let local = s.local_only();
    for (id, label) in super::sidebar::nav_choices(local) {
        let on = !s.nav_hidden(id);
        let (bg, fg) = if on { (PAL.nav_active, PAL.text) } else { (rune::Color::TRANSPARENT, PAL.dim) };
        chips = chips.child(
            row().key(format!("settings/sidebar/{id}")).role("switch").label(label).focusable(true).h(30.0).px(12.0).gap(6.0)
                .center_y().radius(15.0).fill(bg).border(1.0, PAL.chip_hover).hover(crate::theme::ov(0.05))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| s.set_nav_hidden(id, on))
                .child(text(if on { "\u{2713}" } else { "+" }).font(rune::TextStyle::new(12.0, 600.0)).color(if on { PAL.accent } else { PAL.dim }))
                .child(text(label).font(rune::TextStyle::new(13.0, 500.0)).color(fg)),
        );
    }
    chips
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key, KeyEvent, Runtime};

    #[test]
    fn bytes() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(820 * 1024), "820 KB");
        assert_eq!(fmt_bytes(3_565_158), "3.4 MB");
        assert_eq!(fmt_bytes(1_288_490_189), "1.2 GB");
    }

    /// Settings open on Account over the home scene, in a headless window with the app's keys.
    fn window() -> Runtime<State> {
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == "settings-account").unwrap().1)(&mut s);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, (1360.0, 860.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.on_key = Some(crate::ui::on_key);
        rt.poll = Some(crate::ui::poll);
        settle(&mut rt, 30);
        rt
    }

    fn settle(rt: &mut Runtime<State>, frames: usize) {
        rt.frame(0.0);
        for _ in 0..frames {
            rt.frame(1.0 / 60.0);
        }
    }

    fn press(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent { key, mods: Default::default() });
        settle(rt, 30);
    }

    fn type_text(rt: &mut Runtime<State>, t: &str) {
        for c in t.chars() {
            rt.key(KeyEvent { key: Key::Text(c.to_string()), mods: Default::default() });
            rt.frame(1.0 / 60.0);
        }
        settle(rt, 10);
    }

    fn focus_field(rt: &mut Runtime<State>) {
        rt.update(|s, _| focus_search(s));
        settle(rt, 5);
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let r = rt.presented(key).unwrap_or_else(|| panic!("{key} on screen")).0;
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt, 30);
    }

    #[test]
    fn typing_shows_the_real_rows_by_page() {
        let mut rt = window();
        assert!(rt.presented("settings/search").is_some());
        assert!(rt.presented(&Row::MusicSource.key()).is_some(), "an empty query shows the page");
        focus_field(&mut rt);
        type_text(&mut rt, "Lyrics");
        assert!(searching(&rt.state));
        assert!(rt.presented(&Row::Lyrics.key()).is_some(), "Now Playing's row");
        assert!(rt.presented("settings/lyrics/words").is_some(), "with its working control");
        assert!(rt.presented("settings/group/now-playing").is_some());
        assert!(rt.presented("settings/group/keyboard").is_some(), "shortcuts too");
        assert!(rt.presented(&Row::MusicSource.key()).is_none(), "the page gave way");
        // The control works from the results.
        let before = rt.state.settings.lyrics_words;
        click(&mut rt, if before { "settings/lyrics/lines" } else { "settings/lyrics/words" });
        assert_eq!(rt.state.settings.lyrics_words, !before);
        assert!(searching(&rt.state), "still searching");
    }

    #[test]
    fn no_results_says_so() {
        let mut rt = window();
        rt.update(|s, _| set_query(s, "xylophone"));
        settle(&mut rt, 10);
        assert!(rt.presented("settings/no-results").is_some());
    }

    #[test]
    fn esc_clears_the_search_then_closes() {
        // From the focused field.
        let mut rt = window();
        focus_field(&mut rt);
        type_text(&mut rt, "tray");
        press(&mut rt, Key::Escape);
        assert!(rt.state.ui.settings.query.text.is_empty(), "the first Esc clears");
        assert!(rt.state.ui.settings.open.is_some(), "Settings stays open");
        assert!(rt.presented(&Row::MusicSource.key()).is_some(), "back to the page");
        press(&mut rt, Key::Escape);
        assert!(rt.state.ui.settings.open.is_none(), "the second Esc closes");

        // With the focus elsewhere (a control in the results was clicked).
        let mut rt = window();
        rt.update(|s, _| set_query(s, "tray"));
        settle(&mut rt, 10);
        click(&mut rt, "settings/tray");
        press(&mut rt, Key::Escape);
        assert!(rt.state.ui.settings.query.text.is_empty());
        assert!(rt.state.ui.settings.open.is_some());
        press(&mut rt, Key::Escape);
        assert!(rt.state.ui.settings.open.is_none());
    }

    #[test]
    fn enter_opens_the_first_result_and_flashes_it() {
        let mut rt = window();
        rt.update(|s, _| s.settings.appearance.source = BgSource::Builtin);
        focus_field(&mut rt);
        type_text(&mut rt, "fade");
        let first = results(&rt.state)[0];
        assert_eq!(first, (Tab::Appearance, Row::Fade));
        rt.key(KeyEvent { key: Key::Enter, mods: Default::default() });
        settle(&mut rt, 40);
        let st = &rt.state.ui.settings;
        assert_eq!(st.open, Some(Tab::Appearance));
        assert!(st.query.text.is_empty(), "the search is over");
        assert_eq!(st.flash, Some(Row::Fade));
        // Scrolled to it: the row sits inside the page's viewport (it starts well below it).
        let row = rt.presented(&Row::Fade.key()).expect("fade row").0;
        let body = rt.presented("settings/body/Appearance").expect("body").0;
        assert!(row[1] >= body[1] - 0.5 && row[1] + row[3] <= body[1] + body[3] + 0.5, "{row:?} in {body:?}");
        // The tint goes after a moment.
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.ui.settings.flash, None);
    }

    #[test]
    fn a_page_header_opens_that_page() {
        let mut rt = window();
        rt.update(|s, _| set_query(s, "tray"));
        settle(&mut rt, 10);
        click(&mut rt, "settings/group/general");
        let st = &rt.state.ui.settings;
        assert_eq!(st.open, Some(Tab::General));
        assert!(st.query.text.is_empty());
        // Open in the background names the tray, but hides while Open at login is off: the row
        // it hides behind stands in for it.
        assert_eq!(st.flash, Some(Row::StartAtLogin), "its first match");
    }

    #[test]
    fn show_on_discord_is_found_by_search_and_its_choices_wait_for_the_switch() {
        let mut rt = window();
        rt.update(|s, _| set_query(s, "discord"));
        settle(&mut rt, 10);
        let found = |rt: &Runtime<State>| -> Vec<Row> { results(&rt.state).iter().map(|(_, r)| *r).collect() };
        assert!(!rt.state.settings.discord.enabled, "off by default");
        assert_eq!(found(&rt), vec![Row::Discord], "its choices hide behind the switch");
        assert!(rt.presented("settings/discord-artwork").is_none());
        assert_eq!(rt.state.settings.discord.status, crate::discord::StatusDisplay::TitleArtist, "the default");
        click(&mut rt, "settings/discord");
        assert!(rt.state.settings.discord.enabled);
        let order = found(&rt);
        for r in [Row::Discord, Row::DiscordStatus, Row::DiscordArtwork, Row::DiscordButtons, Row::DiscordHidePaused, Row::DiscordHideTitle] {
            assert!(order.contains(&r), "{r:?} in {order:?}");
        }
        // "Status text" is the row right below the switch.
        let at = |r: Row| order.iter().position(|x| *x == r).unwrap();
        assert_eq!(at(Row::DiscordStatus), at(Row::Discord) + 1, "{order:?}");
        click(&mut rt, "settings/discord-show/artist");
        assert_eq!(rt.state.settings.discord.status, crate::discord::StatusDisplay::Artist);
        click(&mut rt, "settings/discord-artwork");
        // The last rows sit under the player bar: scroll the results up first.
        let r = rt.presented("settings/discord-buttons").unwrap().0;
        rt.wheel_event(rune::WheelEvent::new(0.0, -4000.0).at(r[0], r[1]));
        settle(&mut rt, 30);
        click(&mut rt, "settings/discord-buttons");
        click(&mut rt, "settings/discord-hide-paused");
        click(&mut rt, "settings/discord-hide-title");
        let d = &rt.state.settings.discord;
        assert!(d.hide_title && !d.artwork && !d.hide_when_paused && !d.buttons, "{d:?}");
        let r = rt.presented("settings/discord-buttons").unwrap().0;
        rt.wheel_event(rune::WheelEvent::new(0.0, 4000.0).at(r[0], r[1]));
        settle(&mut rt, 30);
        click(&mut rt, "settings/discord");
        assert!(!rt.state.settings.discord.enabled);
        assert_eq!(found(&rt), vec![Row::Discord], "hidden again, their choices kept");
        assert!(rt.state.settings.discord.hide_title);
    }

    /// A search for a row that hides behind a switch shows that switch's row, once.
    #[test]
    fn a_hidden_row_is_found_through_the_row_it_hides_behind() {
        let mut s = State::offline();
        s.settings.discord.enabled = false;
        set_query(&mut s, "discord album cover");
        assert_eq!(results(&s), vec![(Tab::Notifications, Row::Discord)]);
        set_query(&mut s, "discord");
        assert_eq!(results(&s), vec![(Tab::Notifications, Row::Discord)], "five hidden rows, one stand-in");
        s.settings.discord.enabled = true;
        set_query(&mut s, "discord album cover");
        assert_eq!(results(&s), vec![(Tab::Notifications, Row::DiscordArtwork)]);
        // Two levels: Strength on song lists → Show on → Background.
        s.settings.appearance.source = BgSource::Off;
        set_query(&mut s, "song list strength");
        assert_eq!(results(&s), vec![(Tab::Appearance, Row::Background)]);
        s.settings.appearance.source = BgSource::Builtin;
        s.settings.appearance.show_on = ShowOn::Cards;
        set_query(&mut s, "song list strength");
        assert_eq!(results(&s), vec![(Tab::Appearance, Row::ShowOn)]);
        s.settings.appearance.show_on = ShowOn::All;
        set_query(&mut s, "song list strength");
        assert_eq!(results(&s), vec![(Tab::Appearance, Row::ListStrength)]);
        // A row this copy lacks stays out (no parent stands in for it).
        s.settings.music_source = MusicSource::LocalOnly;
        set_query(&mut s, "highlight lyrics");
        assert!(results(&s).iter().all(|(t, _)| *t == Tab::Keyboard), "{:?}", results(&s));
    }

    /// Settings open on `tab` in a window of `size`.
    fn page_window(tab: Tab, size: (f32, f32), set: impl FnOnce(&mut State)) -> Runtime<State> {
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == "settings-account").unwrap().1)(&mut s);
        set(&mut s);
        s.ui.settings.open = Some(tab);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, size, rune::Env { system_dark: true, scale: 1.0 });
        rt.on_key = Some(crate::ui::on_key);
        rt.poll = Some(crate::ui::poll);
        settle(&mut rt, 30);
        rt
    }

    fn on_page(rt: &Runtime<State>, row: Row) -> bool {
        rt.presented(&row.key()).is_some()
    }

    #[test]
    fn rows_that_depend_on_a_switch_hide_while_it_is_off() {
        let mut rt = page_window(Tab::Notifications, (1360.0, 860.0), |_| {});
        assert!(on_page(&rt, Row::Notify) && on_page(&rt, Row::Discord));
        assert!(!on_page(&rt, Row::DiscordStatus) && !on_page(&rt, Row::DiscordArtwork), "Discord is off");
        click(&mut rt, "settings/discord");
        assert!(on_page(&rt, Row::DiscordStatus) && on_page(&rt, Row::DiscordArtwork));

        let mut rt = page_window(Tab::Appearance, (1360.0, 860.0), |_| {});
        rt.update(|_, tx| tx.scroll_center(Row::Background.key()));
        settle(&mut rt, 30);
        assert!(!on_page(&rt, Row::Effect) && !on_page(&rt, Row::Fade) && !on_page(&rt, Row::Picture), "the background is off");
        click(&mut rt, "settings/bg/builtin");
        rt.update(|_, tx| tx.scroll_center(Row::Effect.key()));
        settle(&mut rt, 30);
        assert!(on_page(&rt, Row::Effect) && !on_page(&rt, Row::Picture), "Picture only with Picture");
        click(&mut rt, "settings/bg/picture");
        assert!(on_page(&rt, Row::Picture));

        let mut rt = page_window(Tab::General, (1360.0, 860.0), |s| s.settings.tray_icon = false);
        assert!(!on_page(&rt, Row::CloseToTray) && !on_page(&rt, Row::StartHidden));
        click(&mut rt, "settings/tray");
        assert!(on_page(&rt, Row::CloseToTray));
    }

    #[test]
    fn chromecast_is_off_by_default_and_no_longer_beta() {
        assert!(!crate::settings::Settings::default().chromecast, "a new user");
        assert!(!crate::settings::Settings::from_json(br#"{"autoplay": true}"#).chromecast, "a settings file from before Chromecast");
        if crate::cast::SUPPORTED {
            let rt = page_window(Tab::Speakers, (1360.0, 860.0), |_| {});
            assert!(rt.presented("settings/chromecast").is_some(), "the switch");
            assert!(rt.presented("settings/chromecast/beta").is_none(), "no Beta tag any more");
        }
    }

    #[test]
    fn subsonic_is_beta() {
        let rt = page_window(Tab::Subsonic, (1360.0, 860.0), |_| {});
        assert!(rt.presented("settings/subsonic/on").is_some(), "the switch");
        assert!(rt.presented("settings/subsonic/beta").is_some(), "the Beta tag");
        let rt = page_window(Tab::Speakers, (1360.0, 860.0), |_| {});
        assert!(rt.presented("settings/chromecast/beta").is_none(), "only Subsonic wears it");
    }

    #[test]
    fn speakers_shows_only_where_it_has_a_row() {
        let mut s = State::offline();
        s.airplay.available = false;
        assert_eq!(Tab::Speakers.shown(&s), crate::cast::SUPPORTED, "Chromecast is Unix only");
        s.airplay.available = true;
        assert!(Tab::Speakers.shown(&s));
        // Reopening on a page that went away lands on General.
        s.airplay.available = false;
        s.ui.settings.last = Tab::Speakers;
        open(&mut s);
        assert_eq!(s.ui.settings.open, Some(if crate::cast::SUPPORTED { Tab::Speakers } else { Tab::General }));
    }

    /// Each page lists its rows in the table's order (`settings_search::SPECS`), and every row of
    /// the table is on its page.
    #[test]
    fn pages_follow_the_table() {
        for tab in Tab::ALL {
            let table = search::rows_of(tab);
            let page: Vec<Row> = match tab {
                Tab::Local => vec![Row::MusicFolders, Row::Lrclib, Row::LrclibSave, Row::LrclibAll],
                Tab::Keyboard => vec![Row::NumberKeys],
                Tab::About => vec![Row::About, Row::Licences, Row::Links, Row::Support],
                _ => layout_rows(tab).collect(),
            };
            assert_eq!(page, table, "{tab:?}");
            for r in page {
                assert_eq!(search::tab(r), tab, "{r:?}");
            }
        }
    }

    /// The smallest window (640×500): the panel is narrow and short, and the page list scrolls
    /// to its last page.
    #[test]
    fn the_smallest_window_reaches_every_page() {
        let mut rt = page_window(Tab::General, (640.0, 500.0), |_| {});
        let panel = rt.presented("settings/panel").unwrap().0;
        assert!(panel[2] < 700.0 && panel[3] <= 452.5, "{panel:?}");
        rt.update(|_, tx| tx.scroll_center("settings/tab/about"));
        settle(&mut rt, 30);
        let about = rt.presented("settings/tab/about").expect("About in the list").0;
        assert!(about[1] + about[3] <= panel[1] + panel[3] + 0.5, "{about:?} in {panel:?}");
        click(&mut rt, "settings/tab/about");
        assert_eq!(rt.state.ui.settings.open, Some(Tab::About));
    }

    /// Tab walks the page list in order, after the search field.
    #[test]
    fn tab_walks_the_page_list() {
        let mut rt = page_window(Tab::General, (1360.0, 860.0), |_| {});
        focus_field(&mut rt);
        let focus = |rt: &Runtime<State>| rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
        let mut seen = Vec::new();
        for _ in 0..Tab::ALL.len() + 1 {
            rt.key(KeyEvent { key: Key::Tab, mods: Default::default() });
            settle(&mut rt, 5);
            seen.extend(focus(&rt));
        }
        let shown: Vec<String> = Tab::ALL.iter().filter(|t| t.shown(&rt.state)).map(|t| t.info().0.to_string()).collect();
        assert_eq!(seen[..shown.len()], shown[..], "{seen:?}");
    }

    #[test]
    fn rows_missing_in_local_only_mode_dont_show() {
        let mut s = State::offline();
        s.settings.music_source = MusicSource::LocalOnly;
        set_query(&mut s, "lyrics");
        // Apple's lyrics row is gone; the shortcuts and LRCLIB's rows (local files) stay.
        assert!(results(&s).iter().all(|(t, _)| matches!(t, Tab::Keyboard | Tab::Local)), "{:?}", results(&s));
        assert!(results(&s).iter().any(|(t, _)| *t == Tab::Local), "{:?}", results(&s));
    }

    #[test]
    fn about_is_the_last_page_and_search_leads_to_it() {
        assert_eq!(Tab::ALL.last(), Some(&Tab::About));
        let mut s = State::offline();
        for (q, row) in [("donate", Row::Support), ("licence", Row::Licences), ("github", Row::Links), ("copyright", Row::About)] {
            set_query(&mut s, q);
            assert!(results(&s).contains(&(Tab::About, row)), "{q}: {:?}", results(&s));
        }
        set_query(&mut s, "ko-fi");
        assert!(results(&s).iter().all(|(t, _)| *t == Tab::About), "General holds none of them now");
    }

    #[test]
    fn the_airplay_row_shows_only_with_a_helper() {
        let mut s = State::offline();
        s.airplay.available = false;
        set_query(&mut s, "airplay");
        assert!(results(&s).iter().all(|(_, r)| *r != Row::AirPlay), "{:?}", results(&s));
        s.airplay.available = true;
        set_query(&mut s, "airplay");
        assert!(results(&s).iter().any(|(_, r)| *r == Row::AirPlay), "{:?}", results(&s));
    }

    fn general_window(login: crate::login::Login) -> Runtime<State> {
        let mut rt = window();
        rt.update(move |s, _| {
            s.login = login;
            select(s, Tab::General);
        });
        settle(&mut rt, 30);
        rt
    }

    #[test]
    fn the_start_at_login_switches_turn_on_in_order() {
        // No handle in tests: the switches move, nothing on the system is touched.
        let mut rt = general_window(crate::login::Login::default());
        assert!(rt.presented(&Row::StartAtLogin.key()).is_some());
        assert!(rt.presented(&Row::StartHidden.key()).is_none(), "the background start shows once Open at login is on");
        click(&mut rt, "settings/start-at-login");
        assert!(rt.state.login.on && !rt.state.login_busy);
        click(&mut rt, "settings/start-hidden");
        assert!(rt.state.settings.start_hidden);
        if cfg!(any(target_os = "linux", windows)) {
            assert_eq!(rt.state.login.hidden, Some(true), "the entry gets --hidden");
        }
        click(&mut rt, "settings/start-at-login");
        assert!(!rt.state.login.on);
        assert!(rt.state.settings.start_hidden, "kept for the next time");
        assert!(rt.presented(&Row::StartHidden.key()).is_none());
    }

    #[test]
    fn a_copy_that_cant_start_at_login_says_why_and_stays_off() {
        let why = "Only in the app (Uzumaki.app). This copy runs from a build folder.";
        let mut rt = general_window(crate::login::Login::unavailable(why));
        click(&mut rt, "settings/start-at-login");
        assert!(!rt.state.login.on, "the switch is disabled");
        assert_eq!(rt.state.login.unavailable, Some(why));
    }

    #[test]
    fn the_systems_hidden_flag_wins_over_the_saved_one() {
        let mut s = State::offline();
        s.read_login(crate::login::Login { on: true, hidden: Some(true), ..Default::default() });
        assert!(s.settings.start_hidden, "Linux: --hidden in the entry");
        s.read_login(crate::login::Login { on: true, hidden: Some(false), ..Default::default() });
        assert!(!s.settings.start_hidden);
        s.settings.start_hidden = true;
        s.read_login(crate::login::Login { on: true, hidden: None, ..Default::default() });
        assert!(s.settings.start_hidden, "macOS: the setting is the truth");
    }

    #[test]
    fn closing_forgets_the_search() {
        let mut s = State::offline();
        open(&mut s);
        set_query(&mut s, "tray");
        close(&mut s);
        open(&mut s);
        assert!(!searching(&s) && s.ui.settings.hits.is_empty());
    }
}
