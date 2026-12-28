//! "Your 2026": the yearly recap, a full-window overlay of slides over the year's listening
//! (total time, top artist, top five songs, top album, the listening clock, the longest streak,
//! then a summary card). Each slide sits on its cover's colour (Apple's `bg` for the artwork,
//! else the cover tile's tint) and slides in. ← → (also Space, Enter) move, Esc closes.
//!
//! **Save as image** renders the summary card as a PNG with the app's own headless renderer: it
//! runs this binary with `--snap … --scene recap-share` and hands it the year's history and the
//! covers already on disk in a temporary file (`UZUMAKI_RECAP_FILE`). The picture goes to the
//! Pictures folder. Nothing is downloaded or sent anywhere.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use rune::{Cursor, El, Key, KeyEvent, Transition, Tx, col, el, oklch, row, text};
use uzumaki_ctl::listening::{self as log, Period, Ranked, Record, Summary};

use super::stats::{artwork, clock_chart};
use super::widgets::{Size, art};
use crate::state::State;
use crate::theme::*;

/// The share picture's size in points (rendered at scale 1: 1080 × 1350 pixels).
pub const SHARE_W: f32 = 1080.0;
pub const SHARE_H: f32 = 1350.0;

#[derive(Clone, Debug, Default)]
pub struct Recap {
    pub year: i32,
    pub slide: usize,
    /// The last move went back (slides come in from the left).
    pub back: bool,
    pub saving: bool,
    /// Only the share card, window-sized (the headless render of Save as image).
    pub share_only: bool,
    /// Covers decoded for the headless render, by artwork link (it downloads nothing).
    pub images: HashMap<String, rune::Image>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slide {
    Total,
    Artist,
    Songs,
    Album,
    Clock,
    Streak,
    Summary,
}

impl Slide {
    fn id(self) -> &'static str {
        match self {
            Slide::Total => "total",
            Slide::Artist => "artist",
            Slide::Songs => "songs",
            Slide::Album => "album",
            Slide::Clock => "clock",
            Slide::Streak => "streak",
            Slide::Summary => "summary",
        }
    }
}

/// The slides a year has (no album slide without albums, and so on).
fn slides(sum: &Summary) -> Vec<Slide> {
    let mut v = vec![Slide::Total];
    if !sum.artists.is_empty() {
        v.push(Slide::Artist);
    }
    if !sum.songs.is_empty() {
        v.push(Slide::Songs);
    }
    if !sum.albums.is_empty() {
        v.push(Slide::Album);
    }
    v.push(Slide::Clock);
    if sum.longest > 1 {
        v.push(Slide::Streak);
    }
    v.push(Slide::Summary);
    v
}

pub fn open(s: &mut State, year: i32) {
    s.ui.recap = Some(Recap { year, ..Recap::default() });
}

pub fn active(s: &State) -> bool {
    s.ui.recap.is_some()
}

fn summary(s: &State, year: i32) -> Rc<Summary> {
    s.listening.summary(Period::YearOf(year))
}

fn go(s: &mut State, delta: isize) {
    let Some(r) = s.ui.recap.as_ref() else { return };
    let n = slides(&summary(s, r.year)).len();
    let Some(r) = s.ui.recap.as_mut() else { return };
    let next = r.slide as isize + delta;
    if next < 0 || next >= n as isize {
        return;
    }
    r.slide = next as usize;
    r.back = delta < 0;
}

/// Keys while the recap is open: it takes them all but Cmd/Ctrl chords (quit, settings…).
pub fn key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Command(_) => return false,
        Key::Right | Key::Enter => go(s, 1),
        Key::Text(t) if t == " " => go(s, 1),
        Key::Left => go(s, -1),
        Key::Escape => s.ui.recap = None,
        _ => {}
    }
    true
}

// ---------------------------------------------------------------- colours

fn hex(bg: &str) -> Option<rune::Color> {
    rune::color::hex(&format!("#{}", bg.trim_start_matches('#')))
}

fn hash(s: &str) -> u32 {
    s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

/// A slide's colour: the cover's own (darkened so white text reads), else the tile's hue.
fn tint(r: Option<&Ranked>) -> rune::Color {
    match r {
        Some(r) => match r.bg.as_deref().and_then(hex) {
            Some(c) => c.mix(rune::Color::BLACK, 0.45),
            None => oklch(0.36, 0.09, (hash(&r.title) % 360) as f32),
        },
        None => oklch(0.36, 0.1, 10.0),
    }
}

fn backdrop(top: rune::Color) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).gradient(top, rune::color::hex("#0b0b0e").unwrap_or(rune::Color::BLACK))
}

// ---------------------------------------------------------------- pieces

/// A cover: the headless render's decoded file, else the art cache's.
fn cover(s: &State, r: &Ranked, side: f32, radius: f32) -> El {
    if let Some(img) = s.ui.recap.as_ref().and_then(|rc| r.art.as_ref().and_then(|a| rc.images.get(a))) {
        return el().size(side, side).radius(radius).fill(PAL.card_hover).pixels_fit(img.pixels(), rune::SurfaceFit::Fill);
    }
    // An artist with no cover at all: the round letter avatar the app uses for artists.
    if r.art.is_none() && radius * 2.0 >= side {
        return super::widgets::avatar(&r.title, side);
    }
    art(s, artwork(r).as_ref(), &r.title, Size::Fixed(side), radius, side * 0.3)
}

fn kicker(t: &str) -> El {
    text(t.to_uppercase()).font(rune::TextStyle::new(13.0, 600.0).tracking(1.6)).color(rune::Color::WHITE.alpha(0.7))
}

fn huge(t: String) -> El {
    text(t).font(rune::TextStyle::new(64.0, 600.0).tracking(-1.8)).color(rune::Color::WHITE).wrap()
}

fn line(t: String) -> El {
    text(t).font(rune::TextStyle::new(18.0, 500.0)).color(rune::Color::WHITE.alpha(0.82)).wrap()
}

fn hours(secs: f64) -> String {
    let h = secs / 3600.0;
    if h >= 10.0 { format!("{} hours", log::group(h.round() as u32)) } else { log::fmt_hm(secs) }
}

fn listener(clock: &[f64; 24]) -> (&'static str, usize) {
    let (h, _) = clock.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap_or((0, &0.0));
    let word = match h {
        5..=10 => "Early bird",
        11..=16 => "Daytime listener",
        17..=21 => "Evening listener",
        _ => "Night owl",
    };
    (word, h)
}

fn best_month(sum: &Summary) -> Option<(u32, f64)> {
    sum.months.iter().filter(|m| m.2 > 0.0).max_by(|a, b| a.2.total_cmp(&b.2)).map(|m| (m.1, m.2))
}

// ---------------------------------------------------------------- slides

fn slide(s: &State, sum: &Summary, year: i32, which: Slide, win: [f32; 2]) -> (El, rune::Color) {
    let w = win[0];
    let content_w = (w - 120.0).clamp(280.0, 720.0);
    let c = col().w(content_w).gap(14.0).items_start();
    match which {
        Slide::Total => (
            c.child(kicker(&format!("Your {year} in music")))
                .child(huge(hours(sum.secs)))
                .child(line("of music you actually heard. Not paused, not skipped.".into()))
                .child(line(format!(
                    "{} \u{b7} {} songs \u{b7} {} artists",
                    log::fmt_plays(sum.plays),
                    log::group(sum.distinct_songs),
                    log::group(sum.distinct_artists)
                ))),
            tint(sum.songs.first()),
        ),
        Slide::Artist => {
            let a = &sum.artists[0];
            let mut c = c.child(kicker("Your top artist")).child(cover(s, a, 220.0, 110.0).mt(8.0)).child(huge(a.title.clone()))
                .child(line(format!("{} \u{b7} {} \u{b7} {}", log::fmt_hm(a.secs), log::fmt_plays(a.plays), a.sub)));
            if let Some(b) = sum.artists.get(1) {
                c = c.child(text(format!("Then {}{}", b.title, sum.artists.get(2).map_or(String::new(), |c| format!(" and {}", c.title))))
                    .font(BODY14).color(rune::Color::WHITE.alpha(0.6)).wrap());
            }
            (c, tint(Some(a)))
        }
        Slide::Songs => {
            let mut list = col().w_full().gap(10.0).mt(8.0);
            for (i, r) in sum.songs.iter().take(5).enumerate() {
                list = list.child(
                    row().key(format!("recap/song/{i}")).w_full().gap(16.0).center_y()
                        .child(text(format!("{}", i + 1)).font(rune::TextStyle::new(28.0, 600.0).features("'tnum' 1")).color(PAL.accent).w(30.0))
                        .child(cover(s, r, 64.0, 8.0))
                        .child(
                            col().grow(1.0).min_w(0.0).gap(2.0)
                                .child(text(r.title.clone()).font(rune::TextStyle::new(19.0, 600.0)).color(rune::Color::WHITE).truncate())
                                .child(text(r.sub.clone()).font(BODY14).color(rune::Color::WHITE.alpha(0.65)).truncate()),
                        )
                        .child(
                            col().items_end().gap(2.0)
                                .child(text(log::fmt_hm(r.secs)).font(rune::TextStyle::new(15.0, 600.0).features("'tnum' 1")).color(rune::Color::WHITE))
                                .child(text(log::fmt_plays(r.plays)).font(SMALL13.features("'tnum' 1")).color(rune::Color::WHITE.alpha(0.65))),
                        ),
                );
            }
            (c.child(kicker("Your top songs")).child(list), tint(sum.songs.first()))
        }
        Slide::Album => {
            let a = &sum.albums[0];
            (
                c.child(kicker("Your top album")).child(cover(s, a, 260.0, 12.0).mt(8.0))
                    .child(text(a.title.clone()).font(rune::TextStyle::new(40.0, 600.0).tracking(-1.0)).color(rune::Color::WHITE).wrap())
                    .child(line(format!("{} \u{b7} {} \u{b7} {}", a.sub, log::fmt_hm(a.secs), log::fmt_plays(a.plays)))),
                tint(Some(a)),
            )
        }
        Slide::Clock => {
            let (word, h) = listener(&sum.clock);
            (
                c.child(kicker("When you listen")).child(huge(word.into()))
                    .child(line(format!("Most of your music played around {h:02}:00.")))
                    .child(crate::theme::dark_scope(|| clock_chart(&sum.clock, 160.0)).w_full().mt(12.0)),
                oklch(0.32, 0.08, 280.0),
            )
        }
        Slide::Streak => {
            let mut c = c.child(kicker("Your longest streak")).child(huge(log::fmt_days(sum.longest)))
                .child(line(format!("in a row with music. You listened on {} of {year}.", log::fmt_days(sum.days))));
            if let Some((m, secs)) = best_month(sum) {
                c = c.child(line(format!("Your biggest month was {}: {}.", log::MONTHS[(m - 1) as usize], log::fmt_hm(secs))));
            }
            (c, oklch(0.34, 0.09, 150.0))
        }
        Slide::Summary => {
            // Fits between the top bar and the arrows, with room for the button under it.
            let scale = ((w - 160.0) / SHARE_W).min((win[1] - 270.0) / SHARE_H).clamp(0.15, 0.42);
            (
                col().items_center().gap(18.0)
                    .child(share_card(s, sum, year, scale))
                    .child(save_button(s)),
                tint(sum.songs.first()),
            )
        }
    }
}

fn save_button(s: &State) -> El {
    let saving = s.ui.recap.as_ref().is_some_and(|r| r.saving);
    let label = if saving { "Saving\u{2026}" } else { "Save as image" };
    let b = row().key("recap/save").role("button").label(label).focusable(true).h(44.0).px(22.0).center().radius(22.0)
        .fill(rune::Color::WHITE).child(text(label).font(BUTTON).color(PAL.ink));
    if saving { b.opacity(0.6) } else { b.cursor(Cursor::Pointer).hover(rune::Color::BLACK.alpha(0.08)).on_press_tx(|s: &mut State, tx: &mut Tx| save_image(s, tx)) }
}

/// The picture Save as image writes, at `k` times its size (1 in the headless render).
pub fn share_card(s: &State, sum: &Summary, year: i32, k: f32) -> El {
    let p = |v: f32| v * k;
    let font = |size: f32, weight: f32| rune::TextStyle::new(size * k, weight);
    let white = rune::Color::WHITE;
    let mut lists = row().w_full().gap(p(48.0)).mt(p(40.0));
    let mut artists = col().grow(1.0).min_w(0.0).gap(p(14.0)).child(text("TOP ARTISTS").font(font(22.0, 600.0).tracking(2.0 * k)).color(white.alpha(0.65)));
    for (i, a) in sum.artists.iter().take(5).enumerate() {
        artists = artists.child(
            row().gap(p(18.0)).center_y()
                .child(text(format!("{}", i + 1)).font(font(30.0, 600.0)).color(PAL.accent).w(p(30.0)))
                .child(cover(s, a, p(64.0), p(32.0)))
                .child(text(a.title.clone()).font(font(30.0, 600.0)).color(white).truncate().grow(1.0).min_w(0.0)),
        );
    }
    let mut songs = col().grow(1.0).min_w(0.0).gap(p(14.0)).child(text("TOP SONGS").font(font(22.0, 600.0).tracking(2.0 * k)).color(white.alpha(0.65)));
    for (i, r) in sum.songs.iter().take(5).enumerate() {
        songs = songs.child(
            row().gap(p(18.0)).center_y()
                .child(text(format!("{}", i + 1)).font(font(30.0, 600.0)).color(PAL.accent).w(p(30.0)))
                .child(cover(s, r, p(64.0), p(8.0)))
                .child(
                    col().grow(1.0).min_w(0.0)
                        .child(text(r.title.clone()).font(font(28.0, 600.0)).color(white).truncate())
                        .child(text(r.sub.clone()).font(font(22.0, 400.0)).color(white.alpha(0.65)).truncate()),
                ),
        );
    }
    lists = lists.child(artists).child(songs);
    let (word, h) = listener(&sum.clock);
    let mut facts = row().w_full().gap(p(24.0)).mt(p(44.0));
    let fact = |big: String, small: String| {
        col().grow(1.0).min_w(0.0).gap(p(4.0)).padding(p(22.0)).radius(p(18.0)).fill(white.alpha(0.08))
            .child(text(big).font(font(36.0, 600.0)).color(white).truncate())
            .child(text(small).font(font(21.0, 400.0)).color(white.alpha(0.65)).truncate())
    };
    if let Some(a) = sum.albums.first() {
        facts = facts.child(
            row().grow(2.2).min_w(0.0).gap(p(18.0)).padding(p(22.0)).radius(p(18.0)).fill(white.alpha(0.08)).center_y()
                .child(cover(s, a, p(92.0), p(10.0)))
                .child(
                    col().grow(1.0).min_w(0.0).gap(p(4.0))
                        .child(text("Top album").font(font(21.0, 400.0)).color(white.alpha(0.65)))
                        .child(text(a.title.clone()).font(font(30.0, 600.0)).color(white).truncate())
                        .child(text(a.sub.clone()).font(font(21.0, 400.0)).color(white.alpha(0.65)).truncate()),
                ),
        );
    }
    facts = facts.child(fact(log::fmt_days(sum.longest), "longest streak".into())).child(fact(format!("{h:02}:00"), word.to_lowercase()));
    // Month by month, January to December.
    let max = sum.months.iter().map(|m| m.2).fold(0.0, f64::max);
    let mut months = row().w_full().h(p(150.0)).gap(p(10.0)).items_end().mt(p(44.0));
    let mut initials = row().w_full().gap(p(10.0)).mt(p(10.0));
    for m in &sum.months {
        let frac = if max > 0.0 { (m.2 / max) as f32 } else { 0.0 };
        let best = m.2 > 0.0 && m.2 >= max;
        months = months.child(el().grow(1.0).h(p(150.0) * frac.max(0.03)).radius(p(6.0)).fill(if best { PAL.accent } else { white.alpha(0.22) }));
        initials = initials.child(el().grow(1.0).child(text(&log::month_short(m.1)[..1]).font(font(20.0, 500.0)).color(white.alpha(0.55))));
    }
    col().key("recap/card").w(p(SHARE_W)).h(p(SHARE_H)).padding(p(72.0)).radius(if k < 1.0 { p(36.0) } else { 0.0 }).clip_rounded(if k < 1.0 { p(36.0) } else { 0.0 })
        .gradient(tint(sum.songs.first()), rune::color::hex("#0b0b0e").unwrap_or(rune::Color::BLACK))
        .child(text(format!("MY {year} IN MUSIC")).font(font(26.0, 600.0).tracking(3.0 * k)).color(white.alpha(0.7)))
        .child(text(hours(sum.secs)).font(font(120.0, 600.0).tracking(-3.0 * k)).color(white).mt(p(18.0)))
        .child(text(format!("{} \u{b7} {} songs \u{b7} {} artists", log::fmt_plays(sum.plays), log::group(sum.distinct_songs), log::group(sum.distinct_artists))).font(font(28.0, 500.0)).color(white.alpha(0.8)))
        .child(lists)
        .child(facts)
        .child(months)
        .child(initials)
        .child(el().grow(1.0))
        .child(
            row().w_full().center_y().gap(p(14.0))
                .child(super::widgets::logo_tile(p(44.0)))
                .child(text("Uzumaki").font(font(26.0, 600.0)).color(white))
                .child(el().grow(1.0))
                .child(text("time actually played").font(font(21.0, 400.0)).color(white.alpha(0.55))),
        )
}

// ---------------------------------------------------------------- the overlay

pub fn overlay(s: &State, win: [f32; 2], reduced: bool) -> Option<El> {
    let r = s.ui.recap.as_ref()?;
    let sum = summary(s, r.year);
    if r.share_only {
        return Some(el().key("recap").w_full().h_full().child(share_card(s, &sum, r.year, 1.0)));
    }
    let list = slides(&sum);
    let i = r.slide.min(list.len() - 1);
    let which = list[i];
    let (content, color) = slide(s, &sum, r.year, which, win);
    let sign = if r.back { -1.0 } else { 1.0 };
    let (enter, exit) = if reduced {
        (Transition::opacity(), Transition::opacity())
    } else {
        (Transition::offset(48.0 * sign, 0.0).combined(Transition::opacity()), Transition::offset(-48.0 * sign, 0.0).combined(Transition::opacity()))
    };
    let mut progress = row().key("recap/progress").w_full().gap(6.0).px(28.0).pt(22.0);
    for k in 0..list.len() {
        progress = progress.child(el().grow(1.0).h(4.0).radius(2.0).fill(rune::Color::WHITE.alpha(if k <= i { 0.9 } else { 0.25 })));
    }
    let arrow = |key: &'static str, label: &'static str, glyph: &'static str, enabled: bool, delta: isize| {
        let b = el().key(key).role("button").label(label).focusable(enabled).size(48.0, 48.0).radius(24.0).center()
            .fill(rune::Color::WHITE.alpha(0.12))
            .child(text(glyph).font(rune::TextStyle::new(26.0, 500.0)).color(rune::Color::WHITE));
        if enabled {
            b.cursor(Cursor::Pointer).hover(rune::Color::WHITE.alpha(0.1)).on_press(move |s: &mut State| go(s, delta))
        } else {
            b.opacity(0.3)
        }
    };
    let close = el().key("recap/close").role("button").label("Close").focusable(true).size(40.0, 40.0).radius(20.0).center()
        .fill(rune::Color::WHITE.alpha(0.12)).hover(rune::Color::WHITE.alpha(0.1)).cursor(Cursor::Pointer)
        .child(text("\u{2715}").font(rune::TextStyle::new(17.0, 500.0)).color(rune::Color::WHITE))
        .on_press(|s: &mut State| s.ui.recap = None);
    let top = col().w_full()
        .child(progress)
        .child(row().w_full().px(28.0).pt(14.0).center_y()
            .child(text(format!("Your {}", r.year)).font(rune::TextStyle::new(15.0, 600.0)).color(rune::Color::WHITE.alpha(0.8)).grow(1.0))
            .child(close));
    let stage = col().key("recap/stage").grow(1.0).min_h(0.0).w_full().center().child_exit(exit)
        .child(content.key(format!("recap/slide/{}", which.id())).transition(enter));
    let nav = row().w_full().px(28.0).pb(26.0).center_y()
        .child(arrow("recap/prev", "Previous", "\u{2039}", i > 0, -1))
        .child(text(format!("{} / {}", i + 1, list.len())).font(SMALL13.features("'tnum' 1")).color(rune::Color::WHITE.alpha(0.6)).grow(1.0).align(rune::Align::Center))
        .child(arrow("recap/next", "Next", "\u{203a}", i + 1 < list.len(), 1));
    Some(
        el().key("recap").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(rune::Color::BLACK)
            .child(backdrop(color).key(format!("recap/bg/{}", which.id())).transition(Transition::opacity()))
            .child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(top).child(stage).child(nav)),
    )
}

// ---------------------------------------------------------------- Save as image

#[derive(serde::Serialize, serde::Deserialize)]
struct Payload {
    year: i32,
    now: i64,
    records: Vec<Record>,
    /// Cover link → a file on disk (the art cache's, or a local song's).
    covers: HashMap<String, PathBuf>,
}

/// Where the picture goes: the Pictures folder (XDG's on Linux), else home.
fn pictures_dir() -> PathBuf {
    let home = uzumaki_ctl::paths::home_dir().unwrap_or_else(std::env::temp_dir);
    if let Some(p) = std::env::var_os("XDG_PICTURES_DIR").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir()) {
        return p;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dirs = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join("user-dirs.dirs");
        if let Ok(text) = std::fs::read_to_string(dirs) {
            for l in text.lines() {
                if let Some(v) = l.trim().strip_prefix("XDG_PICTURES_DIR=") {
                    let v = v.trim_matches('"').replace("$HOME", &home.to_string_lossy());
                    let p = PathBuf::from(v);
                    if p.is_dir() {
                        return p;
                    }
                }
            }
        }
    }
    let p = home.join("Pictures");
    if p.is_dir() { p } else { home }
}

/// A free name: `Uzumaki 2026.png`, else `Uzumaki 2026 (2).png`, …
fn free_name(dir: &std::path::Path, year: i32) -> PathBuf {
    let first = dir.join(format!("Uzumaki {year}.png"));
    if !first.exists() {
        return first;
    }
    (2..1000).map(|n| dir.join(format!("Uzumaki {year} ({n}).png"))).find(|p| !p.exists()).unwrap_or(first)
}

fn save_image(s: &mut State, _tx: &mut Tx) {
    let Some(r) = s.ui.recap.as_mut() else { return };
    if r.saving {
        return;
    }
    let year = r.year;
    let sum = s.listening.summary(Period::YearOf(year));
    let records: Vec<Record> = s.listening.records.iter().filter(|r| log::local(r.t).year == year).cloned().collect();
    let mut covers = HashMap::new();
    for x in sum.songs.iter().take(5).chain(sum.artists.iter().take(5)).chain(sum.albums.iter().take(1)) {
        if let (Some(link), Some(a)) = (x.art.clone(), artwork(x))
            && let Some(f) = crate::art::cached_file(&a)
        {
            covers.insert(link, f);
        }
    }
    let payload = Payload { year, now: s.listening.now(), records, covers };
    let Some(handle) = s.app_handle().cloned() else {
        s.toast = Some("Save as image works in the app window.".into());
        return;
    };
    if let Some(r) = s.ui.recap.as_mut() {
        r.saving = true;
    }
    std::thread::spawn(move || {
        let result = render(&payload, year);
        handle.update(move |s: &mut State, _| {
            if let Some(r) = s.ui.recap.as_mut() {
                r.saving = false;
            }
            s.toast = Some(match result {
                Ok(p) => format!("Saved {}", super::settings::tilde(&p)),
                Err(e) => format!("Couldn't save the picture: {e}"),
            });
        });
    });
}

/// Runs the headless render; returns the picture's path.
fn render(payload: &Payload, year: i32) -> Result<PathBuf, String> {
    let tmp = std::env::temp_dir().join(format!("uzumaki-recap-{}.json", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(payload).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let out = free_name(&pictures_dir(), year);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let size = format!("{}x{}", SHARE_W as u32, SHARE_H as u32);
    let status = std::process::Command::new(exe)
        .arg("--snap").arg(&out).args(["--scene", "recap-share", "--size", &size, "--scale", "1", "--theme", "dark"])
        .env("UZUMAKI_RECAP_FILE", &tmp)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped())
        .output();
    let _ = std::fs::remove_file(&tmp);
    let status = status.map_err(|e| e.to_string())?;
    if !status.status.success() || !out.is_file() {
        let err = String::from_utf8_lossy(&status.stderr);
        return Err(err.lines().last().unwrap_or("the renderer failed").to_string());
    }
    Ok(out)
}

/// The `recap-share` scene: the payload Save as image wrote (else the scene's own fake year),
/// its covers decoded here, the card window-sized.
pub fn share_scene(s: &mut State, fallback: impl FnOnce(&mut State) -> i32) {
    let loaded = std::env::var_os("UZUMAKI_RECAP_FILE")
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<Payload>(&b).ok());
    let (year, covers) = match loaded {
        Some(p) => {
            s.listening_for_scene(p.records, p.now);
            (p.year, p.covers)
        }
        None => (fallback(s), HashMap::new()),
    };
    let mut images = HashMap::new();
    if !covers.is_empty() {
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        for (link, path) in covers {
            if let Ok(bytes) = std::fs::read(&path) {
                let img = cache.load(bytes);
                if img.wait().is_ok() {
                    images.insert(link, img);
                }
            }
        }
    }
    s.ui.recap = Some(Recap { year, share_only: true, images, ..Recap::default() });
}

/// Scenes: the recap of `year` on slide `slide`.
pub fn scene(s: &mut State, year: i32, slide: usize) {
    s.ui.recap = Some(Recap { year, slide, ..Recap::default() });
}

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent, Runtime};

    use crate::state::{Route, State};

    fn window(scene: &str) -> Runtime<State> {
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == scene).unwrap().1)(&mut s);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, (1360.0, 860.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.on_key = Some(crate::ui::on_key);
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<State>) {
        rt.frame(0.0);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn press(rt: &mut Runtime<State>, key: Key) {
        rt.key(KeyEvent { key, mods: Default::default() });
        settle(rt);
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let r = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} on screen")).rect;
        rt.pointer_down(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.pointer_up(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        settle(rt);
    }

    fn shown(rt: &Runtime<State>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    #[test]
    fn arrows_move_through_the_slides_and_escape_closes() {
        let mut rt = window("recap-total");
        assert!(shown(&rt, "recap/slide/total"));
        press(&mut rt, Key::Left);
        assert_eq!(rt.state.ui.recap.as_ref().unwrap().slide, 0, "nothing before the first");
        press(&mut rt, Key::Right);
        assert!(shown(&rt, "recap/slide/artist"));
        press(&mut rt, Key::Text(" ".into()));
        assert!(shown(&rt, "recap/slide/songs"));
        click(&mut rt, "recap/prev");
        assert!(shown(&rt, "recap/slide/artist"));
        for _ in 0..10 {
            press(&mut rt, Key::Right);
        }
        assert!(shown(&rt, "recap/slide/summary") && shown(&rt, "recap/save"));
        press(&mut rt, Key::Escape);
        assert!(rt.state.ui.recap.is_none());
        assert!(!shown(&rt, "recap"));
    }

    #[test]
    fn the_stats_page_switches_period_and_opens_the_recap() {
        let mut rt = window("stats");
        assert_eq!(rt.state.route, Route::Stats);
        click(&mut rt, "stats/period/This year");
        assert_eq!(rt.state.ui.stats_period, uzumaki_ctl::listening::Period::Year);
        // The scene's "now" is 30 November 2026: last year's recap is offered, this year's not yet.
        assert!(!shown(&rt, "stats/recap/2026"));
        click(&mut rt, "stats/recap/2025");
        assert_eq!(rt.state.ui.recap.as_ref().map(|r| r.year), Some(2025));
    }
}
