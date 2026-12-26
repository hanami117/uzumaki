//! The vinyl look of full-screen Now Playing (Settings → Now Playing → Style): which record is on
//! the platter and where the needle is (`Record`), and the pictures it is drawn with (`Press`).
//! The page itself, and how it moves, is `ui::now_playing::vinyl`.
//!
//! An album played from start to end is one record: its songs are the bands between the grooves,
//! each as wide as the song is long, on as many sides as an LP would need. Anything else (a
//! playlist, a shuffled list, a station) puts each song on as a single of its own.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use image::RgbaImage;
use rune::Pixels;

use crate::models::Song;
use crate::state::{Handle, PlayQueue, State};

/// What one side of an LP holds, in seconds, before another side is needed.
const SIDE_SECS: f64 = 25.0 * 60.0;
/// The most sides a record has (the letters A to Z).
const MAX_SIDES: usize = 26;

// Radii as fractions of the record's: real LP proportions (302 mm across, the music between
// 146 and about 65 mm from the middle, the label 50 mm).
/// Where the first groove is (the needle's place at the start of a side).
pub const OUTER: f32 = 0.955;
/// Where the last one is.
pub const INNER: f32 = 0.43;
/// Where the needle ends up after the last one, going round beside the label.
pub const RUN_OUT: f32 = 0.38;
pub const LABEL: f32 = 0.335;
/// A needle put down by hand further out than this is beside the record.
pub const RIM: f32 = 1.05;
/// How near the gap before a song it finds the gap: 25 minutes are only as wide as a hand.
const GAP: f32 = 0.014;
pub const HOLE: f32 = 0.0225;

/// One song on a record.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    pub title: String,
    pub secs: f64,
}

/// The record that is on, and where the needle is.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub sides: Vec<Vec<Cut>>,
    /// The side playing, and the song on it.
    pub side: usize,
    pub cut: usize,
    /// Seconds into that song.
    pub into: f64,
    /// Names the record: the same number while the same album (or single) is on.
    pub id: u64,
}

impl Record {
    /// The record for what is playing: `song`, `at` seconds in, of `duration`.
    pub fn of(queue: &PlayQueue, song: &Song, at: f64, duration: f64) -> Record {
        let secs = if duration > 0.0 { duration } else { song.duration };
        if let Some(run) = album_run(queue, song) {
            let songs = &queue.context[run.clone()];
            let here = queue.pos - run.start;
            // The album's own times, not the player's (a little different, and known one song at
            // a time): the record is the same one from the first song to the last.
            let lens: Vec<f64> = songs.iter().map(|s| s.duration).collect();
            if lens.iter().all(|s| *s > 0.0) {
                let sides = split(&lens);
                let side = sides.iter().position(|r| r.contains(&here)).unwrap_or(0);
                return Record {
                    cut: here - sides[side].start,
                    side,
                    into: if secs > 0.0 { (at / secs).clamp(0.0, 1.0) * lens[here] } else { 0.0 },
                    id: id_of(&[&songs[0].id, &songs[songs.len() - 1].id, &songs.len().to_string()]),
                    sides: sides.into_iter().map(|r| r.map(|i| Cut { title: songs[i].title.clone(), secs: lens[i] }).collect()).collect(),
                };
            }
        }
        // A length nobody knows (a live stream): the needle stays at the start.
        let known = secs > 0.0;
        Record {
            sides: vec![vec![Cut { title: song.title.clone(), secs: if known { secs } else { 1.0 } }]],
            side: 0,
            cut: 0,
            into: if known { at.clamp(0.0, secs) } else { 0.0 },
            id: id_of(&[&song.id]),
        }
    }

    /// An album (more than one song), not a single.
    pub fn is_album(&self) -> bool {
        self.sides.len() > 1 || self.sides[0].len() > 1
    }

    /// Seconds of music on the side playing.
    pub fn side_secs(&self) -> f64 {
        self.sides[self.side].iter().map(|c| c.secs).sum()
    }

    /// Seconds of that side already played.
    pub fn side_at(&self) -> f64 {
        self.sides[self.side][..self.cut].iter().map(|c| c.secs).sum::<f64>() + self.into
    }

    /// Where each song of `side` ends, as a fraction (0..1) of the side.
    pub fn ends(&self, side: usize) -> Vec<f32> {
        let total: f64 = self.sides[side].iter().map(|c| c.secs).sum();
        let mut t = 0.0;
        self.sides[side].iter().map(|c| { t += c.secs; (t / total.max(1e-6)) as f32 }).collect()
    }

    /// The needle's distance from the middle, as a fraction of the record's radius.
    pub fn needle(&self) -> f32 {
        radius_at((self.side_at() / self.side_secs().max(1e-6)) as f32)
    }

    /// The song of the side playing whose band is `r` (a fraction of the radius) from the middle.
    pub fn cut_at(&self, r: f32) -> Option<usize> {
        if !(INNER..=OUTER).contains(&r) {
            return None;
        }
        self.ends(self.side).iter().position(|end| r >= radius_at(*end) - 1e-4)
    }

    /// Where the needle is when it is put down by hand `r` from the middle: the song of the side
    /// that is up, and the seconds into it. On the edge it is the start of the side, on the gap
    /// before a song (or nearly) that song's. None: beside the record.
    pub fn put_down(&self, r: f32) -> Option<(usize, f64)> {
        if r > RIM {
            return None;
        }
        let r = r.clamp(INNER, OUTER);
        let ends = self.ends(self.side);
        let start = |i: usize| radius_at(if i == 0 { 0.0 } else { ends[i - 1] });
        let off = |i: usize| (start(i) - r).abs();
        if let Some(i) = (0..ends.len()).filter(|&i| off(i) <= GAP).min_by(|&a, &b| off(a).total_cmp(&off(b))) {
            return Some((i, 0.0));
        }
        let cut = self.cut_at(r).unwrap_or(ends.len() - 1);
        let into = ((start(cut) - r) / (OUTER - INNER)) as f64 * self.side_secs();
        Some((cut, into.clamp(0.0, (self.sides[self.side][cut].secs - 1.0).max(0.0))))
    }

    /// Which song of the album the song `cut` of `side` is.
    pub fn index(&self, side: usize, cut: usize) -> usize {
        self.sides[..side].iter().map(Vec::len).sum::<usize>() + cut
    }
}

/// "A", "B", …
pub fn side_name(side: usize) -> char {
    (b'A' + side.min(MAX_SIDES - 1) as u8) as char
}

/// The distance from the middle of what is `f` (0..1) of the way through a side.
pub fn radius_at(f: f32) -> f32 {
    OUTER - (OUTER - INNER) * f.clamp(0.0, 1.0)
}

fn id_of(parts: &[&str]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// How many songs of the playing list are the album that is on (`album_run`).
pub fn album_len(queue: &PlayQueue, song: &Song) -> Option<usize> {
    album_run(queue, song).map(|run| run.len())
}

/// The index in the playing list of the last song on the side playing, when another side follows.
pub fn side_end(queue: &PlayQueue, song: &Song) -> Option<usize> {
    let rec = Record::of(queue, song, 0.0, 0.0);
    let songs = rec.sides[rec.side].len();
    (rec.side + 1 < rec.sides.len()).then(|| queue.pos + songs - 1 - rec.cut)
}

/// The songs of the playing list that are one album played in its order: from the list's first
/// song on (AutoPlay's songs may follow). None for a playlist, a shuffled list, a station or a
/// song queued by hand.
fn album_run(queue: &PlayQueue, song: &Song) -> Option<Range<usize>> {
    if queue.shuffled || queue.station.is_some() || queue.user_playing.is_some() || !queue.current()?.same_track(song) {
        return None;
    }
    let first = queue.context.first()?;
    let n = queue.context.windows(2).take_while(|w| same_album(first, &w[1]) && follows(&w[0], &w[1])).count() + 1;
    (n > 1 && queue.pos < n).then_some(0..n)
}

fn same_album(a: &Song, b: &Song) -> bool {
    match (&a.album_id, &b.album_id) {
        (Some(a), Some(b)) => a == b,
        _ => {
            let named = |s: &Song| !s.album_is_fallback && !s.album.trim().is_empty();
            // The names alone, not the artists: a compilation has a different one on every song.
            named(a) && named(b) && a.album == b.album
        }
    }
}

/// `b` comes after `a` on the album (unknown numbers are taken on trust).
fn follows(a: &Song, b: &Song) -> bool {
    match (a.track_number, b.track_number) {
        (Some(x), Some(y)) => (a.disc_number.unwrap_or(1), x) < (b.disc_number.unwrap_or(1), y),
        _ => true,
    }
}

/// Cuts an album into sides: one up to `SIDE_SECS`, else as many as it needs (an even number, as
/// on real records), with the longest side as short as it can be. In order, none empty.
fn split(secs: &[f64]) -> Vec<Range<usize>> {
    let total: f64 = secs.iter().sum();
    let mut n = (total / SIDE_SECS).ceil().max(1.0) as usize;
    if n > 2 {
        n += n % 2;
    }
    let n = n.min(secs.len()).min(MAX_SIDES);
    let cut = |cap: f64| {
        let mut sides = Vec::new();
        let (mut from, mut t) = (0, 0.0);
        for (i, s) in secs.iter().enumerate() {
            if i > from && t + s > cap {
                sides.push(from..i);
                (from, t) = (i, 0.0);
            }
            t += s;
        }
        sides.push(from..secs.len());
        sides
    };
    // The shortest longest side that still fits on `n`: between the longest song and everything.
    let (mut lo, mut hi) = (secs.iter().fold(0.0f64, |a, b| a.max(*b)), total + 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if cut(mid).len() <= n { hi = mid } else { lo = mid }
    }
    cut(hi)
}

// ---- the pictures ---------------------------------------------------------------------------

/// The record's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vinyl {
    Black,
    /// Pressed in this colour (the cover's, `coloured`).
    Colour([u8; 3]),
}

/// A cover's colour as vinyl: deeper and richer than on paper, never so pale that the grooves
/// vanish or so dark that it is just black.
pub fn coloured(rgb: [u8; 3]) -> Vinyl {
    let [r, g, b] = rgb.map(|v| v as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
    let (new_sat, new_max) = ((sat * 1.55).min(0.9), (max * 0.72).clamp(0.30, 0.66));
    let scale = |v: f32| {
        // Where the channel sits between the darkest and the brightest one, kept.
        let k = if max > min { (v - min) / (max - min) } else { 1.0 };
        let lo = new_max * (1.0 - new_sat);
        ((lo + (new_max - lo) * k) * 255.0).round() as u8
    };
    Vinyl::Colour([scale(r), scale(g), scale(b)])
}

/// One side of a record, as pressed: what `Press` draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Disc {
    /// Where the songs end (`Record::ends`).
    pub ends: Vec<f32>,
    pub vinyl: Vinyl,
    /// The cover on the label, and the colour there until it is loaded (or without one).
    pub art: Option<String>,
    pub label: [u8; 3],
    /// Device pixels across.
    pub px: u32,
}

impl Disc {
    /// The same side of the same record, whatever its size and colours.
    fn same(&self, other: &Disc) -> bool {
        self.ends == other.ends && self.art == other.art
    }
}

/// The parts that are the same for every record, `k` device pixels per point of the drawing.
#[derive(Clone)]
pub struct Parts {
    /// The light on the grooves, over the turning record.
    pub light: Pixels,
    pub arm: Pixels,
    pub arm_shadow: Pixels,
    pub base: Pixels,
}

/// The arm's drawing, in points: its size, and where in it the pivot is. The needle is `ARM_LEN`
/// straight under the pivot.
pub const ARM_BOX: [f32; 2] = [72.0, 392.0];
pub const ARM_PIVOT: [f32; 2] = [36.0, 72.0];
pub const ARM_LEN: f32 = 305.0;
/// The pivot's round base, across, with room for its shadow.
pub const BASE_BOX: f32 = 96.0;

enum Job {
    /// `redraw`: `into` shows this side already, in another size or colour, and does until the
    /// new picture is complete. Dropped when `asked` has moved on from `turn`.
    Disc { disc: Disc, into: Pixels, redraw: bool, asked: Arc<AtomicU64>, turn: u64 },
    Parts { epoch: u64, scale: f32 },
}

/// Draws the record's pictures off the UI thread (at once, without covers from the network, in
/// headless runs) and keeps those on screen. `hide` lets them go.
pub struct Press {
    jobs: Option<Sender<Job>>,
    headless: bool,
    /// Bumped by `hide`: work asked for before it is dropped.
    epoch: Arc<AtomicU64>,
    inner: RefCell<Pressed>,
}

#[derive(Default)]
struct Pressed {
    /// The latest discs asked for, newest last: the side on the platter and the next one.
    discs: Vec<Side>,
    parts: Option<(u32, Parts)>,
    asked: Option<u32>,
}

struct Side {
    disc: Disc,
    pixels: Pixels,
    /// Counts what was asked for this side: only the latest is drawn.
    asked: Arc<AtomicU64>,
}

impl Drop for Side {
    fn drop(&mut self) {
        self.asked.fetch_add(1, Ordering::AcqRel);
    }
}

/// Discs kept: the side playing, the next one, and one being faded out.
const KEEP: usize = 3;

impl Press {
    pub fn new(handle: Option<Handle>) -> Press {
        let epoch = Arc::new(AtomicU64::new(0));
        let headless = handle.is_none();
        let jobs = handle.and_then(|h| {
            let (tx, rx) = mpsc::channel();
            let epoch = epoch.clone();
            std::thread::Builder::new().name("vinyl".into()).spawn(move || worker(rx, epoch, h)).ok().map(|_| tx)
        });
        Press { jobs, headless, epoch, inner: RefCell::default() }
    }

    /// The picture of `disc`, from the view. Asked for once; empty until it is drawn, and it
    /// fills in by itself then (and again with the cover on its label). Another size or colour
    /// of a side it has is drawn over the old picture, which shows until then.
    pub fn disc(&self, disc: &Disc) -> Pixels {
        let mut inner = self.inner.borrow_mut();
        let had = inner.discs.iter().position(|s| s.disc.same(disc)).map(|i| inner.discs.remove(i));
        let redraw = had.is_some();
        let (side, ask) = match had {
            Some(side) if side.disc == *disc => (side, false),
            Some(mut side) => {
                side.disc = disc.clone();
                (side, true)
            }
            None => (Side { disc: disc.clone(), pixels: Pixels::new(), asked: Arc::default() }, true),
        };
        let pixels = side.pixels.clone();
        if ask {
            let turn = side.asked.fetch_add(1, Ordering::AcqRel) + 1;
            if self.headless {
                press(disc, true, redraw, &pixels, || true);
            } else if let Some(tx) = &self.jobs {
                let _ = tx.send(Job::Disc { disc: disc.clone(), into: pixels.clone(), redraw, asked: side.asked.clone(), turn });
            }
        }
        inner.discs.push(side);
        let extra = inner.discs.len().saturating_sub(KEEP);
        inner.discs.drain(..extra);
        pixels
    }

    /// The arm, its base and the light, drawn for `scale` device pixels a point (the last ones
    /// drawn while a new size is on its way).
    pub fn parts(&self, scale: f32) -> Option<Parts> {
        // Steps of a tenth, so a window being resized doesn't draw them for every pixel.
        let step = (scale * 10.0).ceil().clamp(4.0, 60.0) as u32;
        let mut inner = self.inner.borrow_mut();
        if inner.asked != Some(step) {
            inner.asked = Some(step);
            if self.headless {
                inner.parts = draw_parts(step as f32 / 10.0).map(|p| (step, p));
            } else if let Some(tx) = &self.jobs {
                let _ = tx.send(Job::Parts { epoch: self.epoch.load(Ordering::Acquire), scale: step as f32 / 10.0 });
            }
        }
        inner.parts.as_ref().map(|(_, p)| p.clone())
    }

    /// Now Playing closed, or it has another style: the pictures go.
    pub fn hide(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.asked.is_none() && inner.discs.is_empty() {
            return; // called every frame while off
        }
        *inner = Pressed::default();
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// UI thread: the parts are drawn.
    fn finished(&mut self, epoch: u64, scale: f32, parts: Option<Parts>) {
        let step = (scale * 10.0).round() as u32;
        let inner = self.inner.get_mut();
        if self.epoch.load(Ordering::Acquire) == epoch && inner.asked == Some(step) {
            inner.parts = parts.map(|p| (step, p));
        }
    }
}

fn worker(rx: Receiver<Job>, epoch: Arc<AtomicU64>, handle: Handle) {
    while let Ok(job) = rx.recv() {
        match job {
            Job::Disc { disc, into, redraw, asked, turn } => press(&disc, false, redraw, &into, || asked.load(Ordering::Acquire) == turn),
            Job::Parts { epoch: e, scale } if epoch.load(Ordering::Acquire) == e => {
                let parts = draw_parts(scale);
                handle.update(move |s: &mut State, _tx| s.vinyl.finished(e, scale, parts));
            }
            Job::Parts { .. } => {}
        }
    }
}

/// Draws `disc` into `into`: first with a plain label, unless it is a `redraw`, then with its
/// cover. `wanted` says whether anyone still waits for it.
fn press(disc: &Disc, headless: bool, redraw: bool, into: &Pixels, wanted: impl Fn() -> bool) {
    if !wanted() {
        return;
    }
    let bare = draw_disc(disc);
    let Some(url) = &disc.art else {
        return into.set(disc.px, disc.px, label_on(bare, disc, None));
    };
    if !headless && !redraw {
        into.set(disc.px, disc.px, label_on(bare.clone(), disc, None));
    }
    let bytes = if headless && !url.starts_with("file://") { Err("offline".into()) } else { crate::art::bytes_blocking(url) };
    let side = label_px(disc.px);
    let cover = bytes.and_then(|b| crate::picture::decode(&b, false)).ok()
        .map(|img| img.resize_to_fill(side, side, image::imageops::FilterType::Triangle).into_rgba8());
    if wanted() && (cover.is_some() || headless || redraw) {
        into.set(disc.px, disc.px, label_on(bare, disc, cover.as_ref()));
    }
}

fn label_px(px: u32) -> u32 {
    (px as f32 * LABEL).ceil() as u32
}

/// xorshift: the same record always gets the same grooves.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
}

/// Device pixels from one groove to the next: far coarser than real ones, which no screen could
/// show, and never so fine that they turn into moiré while the record spins.
const GROOVE_PX: f32 = 2.6;

/// The record without its label: straight-alpha RGBA, clear outside the disc.
fn draw_disc(disc: &Disc) -> Vec<u8> {
    let n = disc.px.max(1) as usize;
    let radius = n as f32 / 2.0;
    let mut rng = Rng(0x9e37_79b9 ^ disc.ends.iter().fold(7u32, |h, e| h.wrapping_mul(31).wrapping_add((e * 4096.0) as u32)));

    // Everything but the light depends on the distance from the middle alone: a colour for every
    // half pixel of it.
    const PER_PX: f32 = 2.0;
    let steps = (radius * PER_PX) as usize + 2;
    let mut loud = 0.5f32;
    let mut groove = -1i32;
    let ends: Vec<f32> = disc.ends.iter().map(|e| radius_at(*e) * radius).collect();
    let gap = (radius * 0.006).max(1.2);
    let mut profile: Vec<[f32; 3]> = Vec::with_capacity(steps);
    for i in 0..steps {
        let r = i as f32 / PER_PX;
        let f = r / radius;
        let (mut rgb, light, shade) = match disc.vinyl {
            Vinyl::Black => ([13.0, 12.0, 16.0], [255.0; 3], [0.0; 3]),
            Vinyl::Colour(c) => (c.map(|v| v as f32), [255.0; 3], c.map(|v| v as f32 * 0.35)),
        };
        let black = disc.vinyl == Vinyl::Black;
        let mut mix = |to: [f32; 3], a: f32| for k in 0..3 { rgb[k] += (to[k] - rgb[k]) * a.clamp(0.0, 1.0) };
        if (INNER..=OUTER).contains(&f) {
            let g = (r / GROOVE_PX) as i32;
            if g != groove {
                groove = g;
                loud = (loud + (rng.next() - 0.5) * 0.42).clamp(0.0, 1.0);
            }
            let wave = 0.5 + 0.5 * (r / GROOVE_PX * std::f32::consts::TAU).cos();
            if black { mix(light, (0.018 + 0.05 * loud) * (0.45 + 1.1 * wave)) } else { mix(shade, (0.12 + 0.3 * loud) * wave) }
        }
        // The smooth band between two songs, with a glint on it, and the first groove's edge.
        for end in ends.iter().chain([&(OUTER * radius)]) {
            let d = (r - end).abs();
            if d < gap * 1.5 {
                let a = (1.5 - d / gap).clamp(0.0, 1.0);
                if black { mix(shade, a * 0.8) } else { mix(light, a * 0.22) }
                mix(light, (1.0 - d / (gap * 0.45)).max(0.0) * 0.2);
            }
        }
        // The run-out grooves by the label, and the rim.
        for at in [0.405, 0.378] {
            mix(light, (1.0 - (r - at * radius).abs()).max(0.0) * 0.13);
        }
        mix(light, (1.0 - (radius - r) / (radius * 0.012)).clamp(0.0, 1.0) * 0.16);
        profile.push(rgb);
    }

    // A little unevenness round the record, so its turning shows in the grooves too.
    let uneven: Vec<f32> = (0..32).map(|_| rng.next()).collect();
    let mut out = vec![0u8; n * n * 4];
    for y in 0..n {
        let dy = y as f32 + 0.5 - radius;
        for x in 0..n {
            let dx = x as f32 + 0.5 - radius;
            let r = (dx * dx + dy * dy).sqrt();
            let cover = (radius - r).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let at = r * PER_PX;
            let (i, t) = (at as usize, at.fract());
            let (a, b) = (profile[i.min(steps - 1)], profile[(i + 1).min(steps - 1)]);
            let mut extra = 0.0;
            if (INNER * radius..OUTER * radius).contains(&r) {
                let turn = (dy.atan2(dx) / std::f32::consts::TAU + 0.5) * uneven.len() as f32;
                let (j, u) = (turn as usize % uneven.len(), turn.fract());
                let u = u * u * (3.0 - 2.0 * u);
                extra = (uneven[j] + (uneven[(j + 1) % uneven.len()] - uneven[j]) * u) * 0.045;
            }
            let px = &mut out[(y * n + x) * 4..][..4];
            for k in 0..3 {
                let v = a[k] + (b[k] - a[k]) * t;
                px[k] = (v + (255.0 - v) * extra).round() as u8;
            }
            px[3] = (cover * 255.0).round() as u8;
        }
    }
    out
}

/// Puts the label (the cover, else its colour) and the hole in the middle of a drawn record.
fn label_on(mut out: Vec<u8>, disc: &Disc, cover: Option<&RgbaImage>) -> Vec<u8> {
    let n = disc.px.max(1) as usize;
    let mid = n as f32 / 2.0;
    let (label, hole) = (LABEL * mid, (HOLE * mid).max(2.0));
    let from = (mid - label - 2.0).max(0.0) as usize;
    let to = ((mid + label + 2.0) as usize + 1).min(n);
    for y in from..to {
        for x in from..to {
            let (dx, dy) = (x as f32 + 0.5 - mid, y as f32 + 0.5 - mid);
            let r = (dx * dx + dy * dy).sqrt();
            let a = (label - r + 0.5).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let mut rgb = match cover {
                Some(img) => {
                    let at = |d: f32, side: u32| ((d / label * 0.5 + 0.5) * side as f32).clamp(0.0, side as f32 - 1.0) as u32;
                    let p = img.get_pixel(at(dx, img.width()), at(dy, img.height())).0;
                    // A see-through cover sits on the label's colour.
                    let o = p[3] as f32 / 255.0;
                    std::array::from_fn(|k| disc.label[k] as f32 + (p[k] as f32 - disc.label[k] as f32) * o)
                }
                None => disc.label.map(|v| v as f32),
            };
            // A dark ring round the hole, then the spindle's metal in it, lit from the top left.
            let dark = (hole + 1.5 - r).clamp(0.0, 1.0) * 0.55;
            let metal = (hole - r + 0.5).clamp(0.0, 1.0);
            let shine = 205.0 - 45.0 * ((dx + dy) / (hole * 1.5)).clamp(-1.0, 1.0);
            for v in &mut rgb {
                *v += (0.0 - *v) * dark;
                *v += (shine - *v) * metal;
            }
            let px = &mut out[(y * n + x) * 4..][..4];
            for k in 0..3 {
                px[k] = (px[k] as f32 + (rgb[k] - px[k] as f32) * a).round() as u8;
            }
        }
    }
    out
}

/// The light on the grooves: bright wedges across the record, which stay put while it turns.
/// White, as see-through as the light is weak.
fn draw_light(n: u32) -> Vec<u8> {
    /// (where, degrees clockwise from the top; half width; strength)
    const WEDGES: [(f32, f32, f32); 4] = [(43.0, 27.0, 0.21), (137.0, 25.0, 0.06), (224.0, 28.0, 0.16), (319.0, 26.0, 0.05)];
    let mid = n as f32 / 2.0;
    let mut out = vec![0u8; (n * n * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - mid, y as f32 + 0.5 - mid);
            let f = (dx * dx + dy * dy).sqrt() / mid;
            let on = ((f - INNER) / 0.03).clamp(0.0, 1.0) * ((OUTER + 0.015 - f) / 0.03).clamp(0.0, 1.0);
            if on <= 0.0 {
                continue;
            }
            let deg = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
            let a: f32 = WEDGES.iter().map(|(at, half, a)| {
                let d = (deg - at).abs();
                let k = (1.0 - d.min(360.0 - d) / half).max(0.0);
                k * k * (3.0 - 2.0 * k) * a
            }).sum();
            let px = &mut out[((y * n + x) * 4) as usize..][..4];
            px.copy_from_slice(&[232, 228, 255, (a * on * 255.0).round() as u8]);
        }
    }
    out
}

/// The arm, its shadow and its base, `scale` device pixels a point.
fn draw_parts(scale: f32) -> Option<Parts> {
    let picture = |svg: &str| {
        let (w, h, rgba) = raster(svg, scale)?;
        let p = Pixels::new();
        p.set(w, h, rgba);
        Some(p)
    };
    let light = Pixels::new();
    // Soft all over: it needs no more than this at any size.
    light.set(512, 512, draw_light(512));
    Some(Parts {
        light,
        arm: picture(include_str!("../../assets/vinyl/arm.svg"))?,
        arm_shadow: picture(include_str!("../../assets/vinyl/arm-shadow.svg"))?,
        base: picture(include_str!("../../assets/vinyl/base.svg"))?,
    })
}

/// An SVG drawn `scale` times its size: (width, height, straight-alpha RGBA).
fn raster(svg: &str, scale: f32) -> Option<(u32, u32, Vec<u8>)> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let (w, h) = ((tree.size().width() * scale).round() as u32, (tree.size().height() * scale).round() as u32);
    let mut map = tiny_skia::Pixmap::new(w, h)?;
    let fit = tiny_skia::Transform::from_scale(w as f32 / tree.size().width(), h as f32 / tree.size().height());
    resvg::render(&tree, fit, &mut map.as_mut());
    let rgba = map.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect();
    Some((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, album: &str, duration: f64, track: Option<u32>) -> Song {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "artist": "Artist", "album": album, "duration": duration,
            "track_number": track, "disc_number": 1, "explicit": false, "playable": true,
        })).unwrap()
    }

    /// An album of songs this many seconds long, playing from its song `pos`.
    fn queue(secs: &[f64], pos: usize) -> PlayQueue {
        let songs: Vec<Song> = secs.iter().enumerate().map(|(i, d)| song(&format!("s{i}"), "Record", *d, Some(i as u32 + 1))).collect();
        PlayQueue::start(&songs, pos, false, "Record", Default::default())
    }

    fn record(q: &PlayQueue, at: f64, duration: f64) -> Record {
        Record::of(q, q.current().unwrap(), at, duration)
    }

    #[test]
    fn a_short_album_is_one_side_and_a_long_one_has_even_sides() {
        assert_eq!(split(&[200.0; 7]), [0..7]);
        assert_eq!(split(&[240.0; 10]), [0..5, 5..10]);
        // 66 minutes: three sides' worth, so two records.
        assert_eq!(split(&[330.0; 12]), [0..3, 3..6, 6..9, 9..12]);
        // The sides are as even as the songs allow, and nothing is lost.
        let long = [600.0, 100.0, 100.0, 100.0, 700.0, 300.0];
        let sides = split(&long);
        assert_eq!(sides, [0..4, 4..6]);
        // One endless song can't be cut.
        assert_eq!(split(&[7200.0]), [0..1]);
        // As many sides as songs at most.
        assert_eq!(split(&[3000.0, 3000.0]), [0..1, 1..2]);
    }

    #[test]
    fn the_needle_goes_from_the_edge_to_the_label_side_by_side() {
        let secs = [240.0; 10];
        let start = record(&queue(&secs, 0), 0.0, 240.0);
        assert_eq!((start.side, start.cut, start.sides.len()), (0, 0, 2));
        assert_eq!(start.needle(), OUTER);
        let end = record(&queue(&secs, 4), 240.0, 240.0);
        assert_eq!((end.side, end.cut), (0, 4));
        assert!((end.needle() - INNER).abs() < 1e-5);
        let b = record(&queue(&secs, 5), 0.0, 240.0);
        assert_eq!((b.side, b.cut, b.needle()), (1, 0, OUTER));
        assert_eq!(start.id, b.id, "the same record on both sides");
        // It only ever moves inwards on a side.
        let mut last = f32::MAX;
        for pos in 0..5 {
            for at in [0.0, 100.0, 239.0] {
                let r = record(&queue(&secs, pos), at, 240.0).needle();
                assert!(r < last);
                last = r;
            }
        }
    }

    /// A needle put down by hand plays what `needle` would show there; near a gap, the song after it.
    #[test]
    fn the_needle_put_down_by_hand() {
        let secs = [200.0, 300.0, 240.0, 400.0];
        for (pos, at) in [(0, 60.0), (1, 150.0), (2, 100.0), (3, 200.0), (3, 340.0)] {
            let rec = record(&queue(&secs, pos), at, 0.0);
            let (cut, into) = record(&queue(&secs, 0), 0.0, 0.0).put_down(rec.needle()).unwrap();
            assert_eq!(cut, pos);
            assert!((into - at).abs() < 0.1, "{into} for {at}");
        }
        let rec = record(&queue(&secs, 2), 50.0, 0.0);
        let gap = radius_at(500.0 / 1140.0);
        for (r, want) in [
            (OUTER, Some((0, 0.0))), (1.0, Some((0, 0.0))), (1.2, None), (OUTER - 0.01, Some((0, 0.0))),
            (gap, Some((2, 0.0))), (gap + 0.01, Some((2, 0.0))), (gap - 0.01, Some((2, 0.0))),
            // Not on the label: the last second of the side.
            (INNER, Some((3, 399.0))), (0.1, Some((3, 399.0))),
        ] {
            assert_eq!(rec.put_down(r), want, "{r}");
        }
        assert_eq!(rec.put_down(gap + 0.03).unwrap().0, 1);
        // A single: anywhere in its song.
        let single = Record::of(&PlayQueue::default(), &queue(&secs, 0).context[0], 0.0, 200.0);
        assert_eq!(single.put_down((OUTER + INNER) / 2.0).map(|(cut, into)| (cut, into.round())), Some((0, 100.0)));
    }

    #[test]
    fn the_players_own_length_moves_the_needle_but_not_the_bands() {
        let q = queue(&[240.0; 4], 1);
        let (as_listed, as_played) = (record(&q, 120.0, 240.0), record(&q, 121.0, 242.0));
        assert_eq!(as_listed.ends(0), as_played.ends(0));
        assert!((as_listed.needle() - as_played.needle()).abs() < 1e-5, "both are half way through");
        assert_eq!(record(&q, 120.0, 0.0), as_listed, "until the player knows the length");
        assert_eq!(record(&q, 999.0, 240.0).side_at(), 480.0, "never past the song");
    }

    #[test]
    fn the_song_under_the_pointer() {
        let r = record(&queue(&[100.0, 300.0], 0), 0.0, 100.0);
        assert_eq!(r.cut_at(OUTER - 0.001), Some(0));
        assert_eq!(r.cut_at(radius_at(0.24)), Some(0));
        assert_eq!(r.cut_at(radius_at(0.26)), Some(1));
        assert_eq!(r.cut_at(INNER), Some(1));
        assert_eq!((r.cut_at(0.99), r.cut_at(LABEL)), (None, None));
    }

    #[test]
    fn only_an_album_in_its_order_is_a_record() {
        let q = queue(&[200.0; 5], 2);
        assert!(record(&q, 0.0, 200.0).is_album());

        let mut shuffled = q.clone();
        shuffled.shuffled = true;
        assert!(!record(&shuffled, 0.0, 200.0).is_album());

        let mut mix = q.clone();
        for (i, s) in mix.context.iter_mut().enumerate() { s.album = format!("Album {i}"); }
        assert!(!record(&mix, 0.0, 200.0).is_album());

        // Sorted some other way in a playlist: not the album's order.
        let mut reversed = q.clone();
        reversed.context.reverse();
        assert!(!record(&reversed, 0.0, 200.0).is_album());

        // AutoPlay's songs after the album don't press a longer record, and are singles.
        let mut longer = q.clone();
        longer.context.push(song("auto", "Else", 100.0, None));
        assert_eq!(record(&longer, 0.0, 200.0).id, record(&q, 0.0, 200.0).id);
        longer.pos = 5;
        assert!(!record(&longer, 0.0, 100.0).is_album());

        // A song put in with Play Next.
        let mut queued = q.clone();
        let extra = song("x", "", 90.0, None);
        queued.user_playing = Some(extra.clone());
        assert!(!Record::of(&queued, &extra, 0.0, 90.0).is_album());

        // A live stream has no length: the needle waits at the edge.
        let live = song("live", "", 0.0, None);
        assert_eq!(Record::of(&PlayQueue::default(), &live, 500.0, 0.0).needle(), OUTER);
    }

    #[test]
    fn a_side_keeps_its_picture_through_another_size_and_colour() {
        let press = Press::new(None);
        let disc = Disc { ends: vec![0.5, 1.0], vinyl: Vinyl::Black, art: None, label: [200, 40, 40], px: 160 };
        press.disc(&disc);
        press.disc(&Disc { px: 320, ..disc.clone() });
        press.disc(&Disc { vinyl: Vinyl::Colour([90, 60, 160]), ..disc.clone() });
        assert_eq!(press.inner.borrow().discs.len(), 1);
        press.disc(&Disc { ends: vec![1.0], ..disc.clone() });
        assert_eq!(press.inner.borrow().discs.len(), 2);
        // Work for a side that was let go of is dropped.
        let asked = press.inner.borrow().discs[0].asked.clone();
        let before = asked.load(Ordering::Acquire);
        press.hide();
        assert_ne!(asked.load(Ordering::Acquire), before);
        assert!(press.inner.borrow().discs.is_empty());
    }

    #[test]
    fn a_drawn_record_is_round_with_its_label_in_the_middle() {
        let disc = Disc { ends: vec![0.3, 1.0], vinyl: Vinyl::Black, art: None, label: [200, 40, 40], px: 200 };
        let out = label_on(draw_disc(&disc), &disc, None);
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&out[(y * 200 + x) * 4..][..4]).unwrap();
        assert_eq!(at(0, 0)[3], 0, "clear outside");
        assert_eq!(at(100, 20)[3], 255);
        assert_eq!(at(100, 80), [200, 40, 40, 255], "the label");
        assert!(at(100, 30)[0] < 60, "black vinyl");
        for parts in [1.0, 2.3] {
            assert!(draw_parts(parts).is_some(), "the drawings parse");
        }
    }

    #[test]
    fn coloured_vinyl_is_never_pale_or_black() {
        for rgb in [[255, 255, 255], [0, 0, 0], [167, 155, 230], [20, 20, 60], [250, 240, 90]] {
            let Vinyl::Colour(c) = coloured(rgb) else { panic!() };
            let max = *c.iter().max().unwrap();
            assert!((70..=175).contains(&max), "{rgb:?} -> {c:?}");
        }
        assert_eq!(side_name(0), 'A');
        assert_eq!(side_name(3), 'D');
    }
}
