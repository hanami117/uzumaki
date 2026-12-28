//! Now Playing as a record on a turntable (Settings → Now Playing → Style): the sleeve, the
//! record turning at 33⅓, the arm on the groove the music is at, and the lyrics, the record's
//! track list or Up Next beside them. What is on the record is `crate::vinyl::Record`.
//!
//! The arm can be moved by hand (`arm_drag`), as on a turntable: lifted, the music stops; put
//! down, it goes on from there; on its rest, the record stops and can be turned over.
//!
//! Motion: `Deck` only decides when the record starts, slows, turns over or changes. The turning
//! itself is one long tween Rune runs by itself, so nothing is rebuilt per frame; the turn-over
//! is a live rect `poll` moves. Rune adds a new tween to the one still running, so every change
//! of pace first pins the record where it is (one frame), then starts the new one. Rune also ends
//! every tween at once when the window is back from another desktop or from under another window:
//! `drawn` notices, and the record turns on.

use std::cell::Cell;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::time::{Duration, Instant};

use rune::{Anim, Cursor, Curve, Cx, Drag, Easing, El, Live, Phase, Runtime, ScrollSpec, Spring, TextStyle, Transition, Tx, col, el, icon, row, text};

use super::{
    TIME_GAP, cover, cover_stack, cover_tint, lines, meta, motion_layer, motion_transition, queue_panel, secondary_buttons, seek_row, transport, volume,
    volume_row,
};
use crate::models::Song;
use crate::settings::{NowPlayingStyle, VinylColour};
use crate::state::State;
use crate::theme::*;
use crate::ui::icons;
use crate::ui::player_bar::{play_pause, wheel_volume};
use crate::ui::widgets::{fmt_time, tile_color};
use crate::vinyl::{self, ARM_BOX, ARM_LEN, ARM_PIVOT, BASE_BOX, Disc, OUTER, Record, Vinyl, radius_at, side_name};

pub fn on(s: &State) -> bool {
    s.settings.now_playing_style == NowPlayingStyle::Vinyl || s.vinyl_mode()
}

/// The record for what plays now.
pub fn record(s: &State, song: &Song) -> Record {
    Record::of(&s.queue, song, s.playback.heard_now(), s.playback.duration)
}

// ---- motion ---------------------------------------------------------------------------------

/// 33⅓ turns a minute, in radians a second.
const FULL: f32 = 100.0 / 3.0 / 60.0 * TAU;
/// Seconds to come up to speed, and to run down from it.
const UP_SECS: f32 = 0.9;
const DOWN_SECS: f32 = 1.5;
/// Turns in one tween, then the next one starts (9 minutes): few enough that the angle keeps
/// its precision.
const RUN_TURNS: f32 = 300.0;
/// The turn-over: the record narrows to its edge, and opens again on the other side.
const FLIP_SECS: f32 = 0.8;

/// Easings whose slope at the moving end is 2, so they meet the steady pace without a jerk:
/// u² and 1 − (1 − u)², exactly.
const SPEED_UP: Easing = Easing::cubic(1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0 / 3.0);
const SLOW_DOWN: Easing = Easing::cubic(1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 1.0);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Pace {
    #[default]
    Rest,
    Up,
    Run,
    Down,
}

/// One stretch of the record's turning: `by` radians from `from`, over `secs`.
#[derive(Clone, Copy, Debug)]
struct Turn {
    pace: Pace,
    from: f32,
    by: f32,
    secs: f32,
    at: Instant,
    /// Held at `from` until the next frame that can animate.
    pinned: bool,
}

impl Turn {
    fn rest(at: Instant) -> Turn {
        Turn { pace: Pace::Rest, from: 0.0, by: 0.0, secs: 0.0, at, pinned: false }
    }

    fn progress(&self, now: Instant) -> f32 {
        if self.pinned {
            return 0.0;
        }
        if self.secs <= 0.0 {
            return 1.0;
        }
        (now.saturating_duration_since(self.at).as_secs_f32() / self.secs).min(1.0)
    }

    fn angle(&self, now: Instant) -> f32 {
        let u = self.progress(now);
        self.from + self.by * match self.pace {
            Pace::Rest | Pace::Run => u,
            Pace::Up => u * u,
            Pace::Down => 1.0 - (1.0 - u) * (1.0 - u),
        }
    }

    /// Radians a second.
    fn speed(&self, now: Instant) -> f32 {
        let u = self.progress(now);
        match self.pace {
            Pace::Rest => 0.0,
            Pace::Run => FULL,
            Pace::Up => FULL * u,
            Pace::Down if self.secs > 0.0 => 2.0 * self.by / self.secs * (1.0 - u),
            Pace::Down => 0.0,
        }
    }

    fn left(&self, now: Instant) -> Duration {
        Duration::from_secs_f32(self.secs * (1.0 - self.progress(now)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flip {
    /// The arm is off and the record runs down until its label is upright.
    Settle,
    /// It turns over; `swapped` once the new side shows.
    Over { at: Instant, swapped: bool },
}

/// The record on the platter, by `Record::id`, and the side that is up.
#[derive(Clone, Copy, Debug, PartialEq)]
struct On {
    id: u64,
    side: usize,
}

/// The arm in the user's hand.
struct Grab {
    /// From the pivot to the pointer when it was pressed (window points).
    from: [f32; 2],
    /// The arm's turn then, and now.
    start: f32,
    turn: f32,
    /// It has moved, so the needle is off the record.
    lifted: bool,
    /// Music played until then: the record keeps turning, and it goes on if the arm is put back.
    playing: bool,
}

impl Grab {
    /// Taken hold of at `d` of its grip, with the arm turned to `turn`, at the scale `k`.
    fn new(d: &Drag, k: f32, turn: f32) -> Grab {
        let (x, y) = ((GRIP[0] - ARM_PIVOT[0]) * k + d.x, (GRIP[1] - ARM_PIVOT[1]) * k + d.y);
        let (sin, cos) = turn.sin_cos();
        Grab { from: [x * cos - y * sin, x * sin + y * cos], start: turn, turn, lifted: false, playing: false }
    }

    /// Turns with the pointer. False while that has hardly moved: a press alone lifts nothing.
    fn follow(&mut self, d: &Drag) -> bool {
        if !self.lifted && d.dx.hypot(d.dy) < LIFT {
            return false;
        }
        let by = (self.from[1] + d.dy).atan2(self.from[0] + d.dx) - self.from[1].atan2(self.from[0]);
        let by = (by + PI).rem_euclid(TAU) - PI;
        self.turn = (self.start + by).clamp(REST, arm_angle(vinyl::RUN_OUT));
        true
    }
}

/// The turntable: what is on it and how it moves. Stepped by `poll`, read by the view.
pub struct Deck {
    on: Option<On>,
    turn: Option<Turn>,
    flip: Option<Flip>,
    /// The turning-over record's rect in its box.
    rect: Live<[f32; 4]>,
    /// The record's size at the last view, for `rect`.
    size: Cell<f32>,
    /// The song under the pointer on the record, and where its name shows.
    hover: Option<usize>,
    tip: Live<[f32; 2]>,
    grab: Option<Grab>,
    /// The needle was in the run-out groove at the last step.
    run_out: bool,
    /// The last view had no room for the turntable.
    away: Cell<bool>,
    /// The turn (its `at`) that Rune ended before its time (`check`).
    stopped: Cell<Option<Instant>>,
}

impl Default for Deck {
    fn default() -> Self {
        Self { on: None, turn: None, flip: None, rect: Live::new([0.0; 4]), size: Cell::new(0.0), hover: None, tip: Live::new([0.0; 2]), grab: None, run_out: false, away: Cell::new(false), stopped: Cell::new(None) }
    }
}

impl Deck {
    /// Before each frame: takes the deck towards `want`. `still`: Reduce Motion. `landed`: this
    /// frame's commit is instant, so a tween started in it would jump to its end. Returns
    /// whether the view must change, and when the next step is due.
    fn step(&mut self, now: Instant, want: On, playing: bool, still: bool, landed: bool) -> (bool, Option<Duration>) {
        let mut changed = false;
        let mut turn = self.turn.unwrap_or(Turn::rest(now));
        let stopped = self.stopped.take() == Some(turn.at);
        if still {
            changed = self.on != Some(want) || turn.pace != Pace::Rest || self.flip.is_some();
            (self.on, self.turn, self.flip) = (Some(want), Some(Turn::rest(now)), None);
            return (changed, None);
        }
        let pin = |pace: Pace, from: f32, by: f32, secs: f32| Turn { pace, from: from.rem_euclid(TAU), by, secs, at: now, pinned: true };
        let run = |from: f32| pin(Pace::Run, from, RUN_TURNS * TAU, RUN_TURNS * TAU / FULL);

        let Some(on) = self.on else {
            // Now Playing opens: a playing record is already turning.
            self.on = Some(want);
            self.turn = Some(if playing { run(0.0) } else { turn });
            return (true, Some(Duration::ZERO));
        };

        match self.flip {
            // Another record while this one turns over: it is simply on.
            Some(_) if want.id != on.id => {
                (self.on, self.flip) = (Some(want), None);
                turn = pin(Pace::Rest, 0.0, 0.0, 0.0);
                changed = true;
            }
            Some(Flip::Settle) if !turn.pinned && turn.progress(now) >= 1.0 => {
                self.flip = Some(Flip::Over { at: now, swapped: false });
                self.set_rect(0.0);
                turn = Turn::rest(now);
                changed = true;
            }
            Some(Flip::Settle) => {}
            Some(Flip::Over { at, swapped }) => {
                let u = now.saturating_duration_since(at).as_secs_f32() / FLIP_SECS;
                if u >= 0.5 && !swapped {
                    self.on = Some(want);
                    self.flip = Some(Flip::Over { at, swapped: true });
                    changed = true;
                }
                if u >= 1.0 {
                    self.flip = None;
                    changed = true;
                } else {
                    self.set_rect(u);
                }
            }
            None if want != on => {
                if want.id == on.id && playing && !matches!(turn.pace, Pace::Up | Pace::Run) {
                    // Standing still (or nearly): turned upright by hand, then over.
                    self.flip = Some(Flip::Settle);
                    let from = turn.angle(now).rem_euclid(TAU);
                    let by = if from > PI { TAU - from } else { -from };
                    turn = pin(Pace::Down, from, by, 0.05 + 0.4 * by.abs() / PI);
                } else if want.id == on.id && matches!(turn.pace, Pace::Up | Pace::Run) {
                    self.flip = Some(Flip::Settle);
                    let (from, speed) = (turn.angle(now), turn.speed(now).max(FULL * 0.3));
                    // On to the next upright place it can run down to without braking hard.
                    let mut by = TAU - from.rem_euclid(TAU);
                    if by < speed * 0.45 {
                        by += TAU;
                    }
                    turn = pin(Pace::Down, from, by, 2.0 * by / speed);
                } else {
                    self.on = Some(want);
                }
                changed = true;
            }
            None => {}
        }

        if self.flip.is_none() {
            let moving = matches!(turn.pace, Pace::Up | Pace::Run);
            if playing && !moving {
                // From a standstill, also when it was still running down.
                turn = pin(Pace::Up, turn.angle(now), FULL * UP_SECS / 2.0, UP_SECS);
                changed = true;
            } else if !playing && moving {
                let speed = turn.speed(now);
                let secs = (DOWN_SECS * speed / FULL).max(0.05);
                turn = pin(Pace::Down, turn.angle(now), speed * secs / 2.0, secs);
                changed = true;
            } else if moving && stopped {
                // On from where it was put down: the end of the turn that Rune cut short.
                turn = run(turn.from + turn.by);
                changed = true;
            } else if turn.pace == Pace::Up && turn.progress(now) >= 1.0 {
                // The finished tween left nothing running: the steady one follows on directly.
                turn = Turn { pinned: false, from: turn.from + turn.by, ..run(0.0) };
                changed = true;
            } else if turn.pace == Pace::Run && turn.progress(now) > 0.95 {
                turn = run(turn.angle(now));
                changed = true;
            }
        }
        // A pin set in an earlier step has been drawn: off it goes, in a frame that animates.
        if turn.pinned && !changed && !landed {
            turn = Turn { pinned: false, at: now, ..turn };
            changed = true;
        }
        self.turn = Some(turn);

        let due = if turn.pinned || matches!(self.flip, Some(Flip::Over { .. })) {
            Some(Duration::ZERO)
        } else {
            match turn.pace {
                Pace::Up => Some(turn.left(now)),
                Pace::Down if self.flip.is_some() => Some(turn.left(now)),
                Pace::Run => Some(turn.left(now).mul_f32(0.96)),
                _ => None,
            }
        };
        (changed, due)
    }

    /// After a drawn frame, with the record's angle in it: whether its turn has just ended before
    /// its time, so that it stands still. `step` starts it again.
    fn check(&self, now: Instant, angle: impl FnOnce() -> Option<f32>) -> bool {
        let Some(t) = self.turn.filter(|t| !t.pinned && matches!(t.pace, Pace::Up | Pace::Run)) else { return false };
        let end = t.from + t.by;
        // (Near its end it may well be there, a frame early.)
        let stopped = end - t.angle(now) > 0.3 && angle().is_some_and(|a| (end - a).abs() < 0.01);
        stopped && self.stopped.replace(Some(t.at)) != Some(t.at)
    }

    /// The arm, while it is lifted by hand.
    fn held(&self) -> Option<&Grab> {
        self.grab.as_ref().filter(|g| g.lifted)
    }

    pub fn arm_held(&self) -> bool {
        self.held().is_some()
    }

    /// `u` (0..1) of the way through the turn-over: narrower to the edge, then wide again.
    fn set_rect(&self, u: f32) {
        let d = self.size.get();
        let w = (d * (u * PI).cos().abs()).max(1.0);
        self.rect.set([(d - w) / 2.0, 0.0, w, d]);
    }

    /// The record's angle for the view, and what it gets there on.
    fn spin(&self) -> (f32, Anim) {
        let Some(t) = self.turn else { return (0.0, Anim::INSTANT) };
        if t.pinned {
            return (t.from, Anim::INSTANT);
        }
        let curve = match t.pace {
            Pace::Rest => return (t.from, Anim::INSTANT),
            Pace::Up => Curve::tween(t.secs, SPEED_UP),
            Pace::Run => Curve::linear(t.secs),
            Pace::Down => Curve::tween(t.secs, SLOW_DOWN),
        };
        (t.from + t.by, curve.into())
    }
}

/// Runs before every frame (`now_playing::poll`). True when the view must change.
pub fn poll(s: &mut State, landed: bool, tx: &mut Tx) -> bool {
    if s.ui.vinyl.grab.is_some() && (!s.ui.now_playing || !on(s) || s.ui.vinyl.away.get()) {
        put_back(s); // the page went away under the hand
    }
    let song = s.playback.song.as_ref().filter(|_| s.ui.now_playing && on(s));
    let Some(song) = song else {
        if s.ui.vinyl.on.is_some() {
            s.ui.vinyl = Deck::default();
        }
        if !crate::ui::onboarding::shows_record(s) {
            s.vinyl.hide();
        }
        return false;
    };
    if s.ui.vinyl.away.get() {
        // Back on the page it starts as when Now Playing opens: its turn went with it.
        if s.ui.vinyl.on.is_some() {
            s.ui.vinyl = Deck { away: Cell::new(true), ..Deck::default() };
        }
        return false;
    }
    let rec = record(s, song);
    // The record keeps turning under the needle in its run-out groove, then the arm is lifted.
    let run_out = s.run_out();
    let playing = s.playback.state.is_active() || run_out.is_some() || s.ui.vinyl.held().is_some_and(|g| g.playing);
    let want = On { id: rec.id, side: rec.side };
    let (changed, due) = s.ui.vinyl.step(crate::clock::now(), want, playing, s.motion.reduced_motion, landed);
    for d in due.into_iter().chain(run_out) {
        tx.wake_after(d);
    }
    std::mem::replace(&mut s.ui.vinyl.run_out, run_out.is_some()) != run_out.is_some() || changed
}

/// Runs after every drawn frame (`App::on_frame_drawn`). True when `poll` must run: a record
/// stands still that should be turning, as Rune lands all motion in the frame that shows the
/// window again.
pub fn drawn(rt: &Runtime<State>) -> bool {
    let now = crate::clock::now();
    let check = |deck: &Deck, key: &str| deck.check(now, || rt.presented_pose(key).map(|p| p.rotation()));
    let demo = crate::ui::onboarding::demo(&rt.state).is_some_and(|d| check(&d.deck, "demo-turn"));
    check(&rt.state.ui.vinyl, "np-turn") || demo
}

// ---- the page -------------------------------------------------------------------------------

// The turntable is drawn at this size and scaled to the window (`k` points for each of these).
const TABLE: [f32; 2] = [580.0, 430.0];
const SLEEVE: f32 = 380.0;
const SLEEVE_TOP: f32 = 34.0;
/// The record's middle and radius, and the arm's pivot.
const MID: [f32; 2] = [300.0, 224.0];
const R: f32 = 200.0;
const PIVOT: [f32; 2] = [542.0, 73.0];
/// The arm's angle beside the record (radians; 0 hangs straight down).
const REST: f32 = 0.02;
/// The arm moving to another place, and being lifted.
const ARM: Spring = Spring::new(0.7, 0.0);
/// The arm following the hand.
const HAND: Spring = Spring::new(0.1, 0.0);
/// Where the arm can be taken hold of, in its drawing (`ARM_BOX`): from the needle's end most of
/// the way up the tube.
const GRIP: [f32; 4] = [12.0, 170.0, 48.0, 222.0];
/// Pointer travel that lifts it (points): a press alone leaves the needle where it is.
const LIFT: f32 = 3.0;

const PLAY: f32 = 60.0;
/// What is under the turntable: the song, and the row with the side, volume and buttons.
const UNDER: f32 = 22.0 + PLAY + 14.0 + 40.0;
/// How much more is under it outside vinyl mode: Play leaves the song's row for a row with the
/// other buttons, below the seek bar.
const CONTROLS: f32 = SONG - PLAY + 12.0 + 16.0 + 12.0 + 56.0;
/// The song's row without Play.
const SONG: f32 = 52.0;
/// The lyrics or the songs under a turntable get at least this much; in a window too short for
/// it the turntable makes way for the cover beside the song.
const PANEL_MIN: f32 = 120.0;
const THUMB: f32 = 64.0;

/// The arm's turn (radians, clockwise from hanging straight down) that puts its needle `r` (a
/// fraction of the record's radius) from the middle.
fn arm_angle(r: f32) -> f32 {
    let (dx, dy) = (MID[0] - PIVOT[0], MID[1] - PIVOT[1]);
    let away = dx.hypot(dy);
    let r = r * R;
    let open = ((ARM_LEN * ARM_LEN + away * away - r * r) / (2.0 * ARM_LEN * away)).clamp(-1.0, 1.0).acos();
    dy.atan2(dx) - open - FRAC_PI_2
}

/// Where the needle is in the drawing with the arm turned so.
fn needle_point(turn: f32) -> [f32; 2] {
    [PIVOT[0] - ARM_LEN * turn.sin(), PIVOT[1] + ARM_LEN * turn.cos()]
}

/// How far from the record's middle that is, as a fraction of its radius.
fn needle_radius(turn: f32) -> f32 {
    let [x, y] = needle_point(turn);
    (x - MID[0]).hypot(y - MID[1]) / R
}

/// What the needle is over while the arm is held: a song of the side that is up, and the seconds
/// into it. None: beside the record.
fn under_needle(s: &State, turn: f32) -> Option<(usize, f64)> {
    record(s, s.playback.song.as_ref()?).put_down(needle_radius(turn))
}

/// The arm is dragged; `turn` is where it was, `k` the scale it is drawn at.
fn arm_drag(s: &mut State, d: &Drag, tx: &mut Tx, k: f32, turn: f32) {
    match d.phase {
        Phase::Down => {
            s.ui.vinyl.grab = Some(Grab::new(d, k, turn));
            tx.live_only();
        }
        Phase::Move => {
            let Some(g) = &mut s.ui.vinyl.grab else { return };
            if !g.follow(d) {
                return tx.live_only();
            }
            if !std::mem::replace(&mut g.lifted, true) {
                s.ui.vinyl.hover = None;
                let playing = s.playback.state.is_active();
                if let Some(g) = &mut s.ui.vinyl.grab {
                    g.playing = playing;
                }
                s.lift_needle();
            }
        }
        Phase::Up if d.cancelled() => put_back(s),
        Phase::Up => {
            let Some(g) = s.ui.vinyl.grab.take().filter(|g| g.lifted) else { return };
            match under_needle(s, g.turn) {
                Some((cut, into)) => {
                    if !s.needle_down(cut, into) && g.playing {
                        s.needle_back();
                    }
                }
                None if !s.side_over() => s.rest_needle(),
                None => {}
            }
        }
    }
}

/// The arm is let go without being put down: it goes back where it was.
fn put_back(s: &mut State) {
    if s.ui.vinyl.grab.take().is_some_and(|g| g.lifted && g.playing) {
        s.needle_back();
    }
}

/// Scenes: the arm is held with its needle `r` from the record's middle.
pub fn scene_arm_held(s: &mut State, r: f32) {
    let turn = arm_angle(r);
    s.ui.vinyl.grab = Some(Grab { from: [0.0, 1.0], start: turn, turn, lifted: true, playing: true });
}

/// Points per point of the drawing: as large as the window allows beside (or, `narrow`, above)
/// what else shows, `under` of it below the turntable besides `UNDER`.
fn scale(win: [f32; 2], side: bool, narrow: bool, under: f32) -> f32 {
    let k = if narrow {
        let h = if side { win[1] * 0.42 } else { win[1] - 72.0 - UNDER - 80.0 } - under;
        ((win[0] - 40.0) / TABLE[0]).min(h / TABLE[1])
    } else {
        let beside = if side { 56.0 + side_width(win[0]) } else { 0.0 };
        ((win[0] - 96.0 - beside) / TABLE[0]).min((win[1] - 72.0 - UNDER - under) / TABLE[1])
    };
    k.clamp(0.4, 3.2)
}

/// The width kept for the lyrics beside the turntable.
fn side_width(win_w: f32) -> f32 {
    (win_w * 0.36).clamp(300.0, 640.0)
}

fn at(x: f32, y: f32, w: f32, h: f32) -> El {
    el().absolute(x, y).size(w, h)
}

/// A ring from `outer` to `inner` (fractions of the record's radius) in a box `d` across.
fn ring(key: &'static str, d: f32, outer: f32, inner: f32, color: rune::Color) -> El {
    let size = d * outer;
    at((d - size) / 2.0, (d - size) / 2.0, size, size).key(key).radius(size / 2.0)
        .border((d * (outer - inner) / 2.0).max(0.0), color)
}

/// The cover's loop on the label too, turning with it, with the hole and the spindle over it as
/// in the drawn record (`crate::vinyl`).
fn label_motion(s: &State, song: &Song, d: f32) -> Option<El> {
    song.artwork.as_ref()?;
    let clip = s.motion.layer_for(s.motion_album(song))?;
    Some(on_label("np-label-motion", d, clip).transition(motion_transition()))
}

/// `picture` on the label of a record `d` across, with the hole and the spindle over it.
fn on_label(key: &'static str, d: f32, picture: El) -> El {
    let middle = |size: f32| at((d - size) / 2.0, (d - size) / 2.0, size, size).radius(size / 2.0);
    let (label, hole) = (d * vinyl::LABEL, (d * vinyl::HOLE).max(4.0));
    el().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(middle(label).key("clip").clip_rounded(label / 2.0).child(picture))
        .child(middle(hole + 3.0).key("hole").fill(rune::Color::BLACK.alpha(0.55)))
        .child(middle(hole).key("spindle").fill(PAL.muted).linear_gradient(FRAC_PI_4 * 3.0, [
            (0.0, rune::Color::WHITE.alpha(0.55)), (1.0, rune::Color::BLACK.alpha(0.1)),
        ]))
}

/// The arm on its base, `up` (0: on the record, 1: just above it), and what it is taken hold of by.
fn arm(p: &vinyl::Parts, k: f32, turn: f32, up: f32, held: bool, grip: Option<El>) -> [El; 3] {
    let motion = if held { HAND } else { ARM };
    let part = |key: &'static str, px: &rune::Pixels, x: f32, y: f32| {
        at((PIVOT[0] - ARM_PIVOT[0]) * k, (PIVOT[1] - ARM_PIVOT[1]) * k, ARM_BOX[0] * k, ARM_BOX[1] * k).key(key)
            .pixels(px).origin(ARM_PIVOT[0] / ARM_BOX[0], ARM_PIVOT[1] / ARM_BOX[1])
            .rotate(turn).rotate_motion(motion).offset(x * k, y * k).offset_motion(Spring::new(0.35, 0.0))
    };
    let base = BASE_BOX / 2.0;
    [
        at((PIVOT[0] - base) * k, (PIVOT[1] - base) * k, BASE_BOX * k, BASE_BOX * k).key("np-arm-base").pixels(&p.base),
        part("np-arm-shadow", &p.arm_shadow, -4.0 - 9.0 * up, 4.0 + 9.0 * up).opacity(0.5 - 0.18 * up),
        part("np-arm", &p.arm, 0.0, -3.0 * up).children(grip),
    ]
}

fn grip(k: f32, held: bool) -> El {
    at(GRIP[0] * k, GRIP[1] * k, GRIP[2] * k, GRIP[3] * k).key("np-arm-grip").label("Tonearm")
        .cursor(if held { Cursor::Grabbing } else { Cursor::Grab })
}

fn disc_of(s: &State, song: &Song, rec: &Record, side: usize, px: u32) -> Disc {
    let tint = tint(s, song);
    Disc {
        ends: rec.ends(side),
        vinyl: match s.settings.vinyl_colour {
            VinylColour::Black => Vinyl::Black,
            VinylColour::Cover => vinyl::coloured(tint),
        },
        art: song.artwork.as_ref().map(|a| a.url(crate::art::NOW_PLAYING_PX)),
        label: tint,
        px,
    }
}

/// The sleeve, the record on it and the arm, `k` points for each point of the drawing.
fn table(s: &State, cx: &Cx<State>, song: &Song, rec: &Record, k: f32) -> El {
    let deck = &s.ui.vinyl;
    let d = (2.0 * R * k).round();
    deck.size.set(d);
    let dpr = cx.env().scale;
    // Steps of 16 px: a window being resized doesn't draw a new record for every pixel.
    let px = (((d * dpr) / 16.0).round() as u32 * 16).clamp(160, 1536);
    // The deck follows a step behind: a side just reached isn't up until the record is turned.
    let side = deck.on.filter(|on| on.id == rec.id).map_or(rec.side, |on| on.side.min(rec.sides.len() - 1));
    let pixels = s.vinyl.disc(&disc_of(s, song, rec, side, px));
    if rec.sides.len() > rec.side + 1 && s.ui.vinyl.flip.is_none() {
        s.vinyl.disc(&disc_of(s, song, rec, rec.side + 1, px)); // ready for when it is turned over
    } else if side != rec.side {
        s.vinyl.disc(&disc_of(s, song, rec, rec.side, px));
    }
    let parts = s.vinyl.parts(k * dpr);

    let sleeve_r = 5.0 * k.min(1.4);
    let sleeve = at(0.0, SLEEVE_TOP * k, SLEEVE * k, SLEEVE * k).key("np-sleeve").radius(sleeve_r).clip_rounded(sleeve_r)
        .shadow(14.0 * k, 40.0 * k, crate::theme::shadow(0.45)).fill(PAL.card_hover)
        .child(cover_stack(s, song, SLEEVE * k))
        .children(motion_layer(s, song, SLEEVE * k).filter(|_| song.artwork.is_some()))
        // The spine catches the light; the far side lies in the record's shadow.
        .child(el().key("np-sleeve-light").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).linear_gradient(FRAC_PI_2, [
            (0.0, rune::Color::WHITE.alpha(0.18)), (0.015, rune::Color::WHITE.alpha(0.0)),
            (0.4, rune::Color::BLACK.alpha(0.0)), (0.75, rune::Color::BLACK.alpha(0.35)), (1.0, rune::Color::BLACK.alpha(0.35)),
        ]));

    let turning_over = matches!(deck.flip, Some(Flip::Over { .. }));
    let held = deck.held();
    let settled = deck.flip.is_none() && side == rec.side && !s.side_over() && !s.needle_off();
    // The needle is over the grooves: how far the side is, and the song there, show on them.
    let marked = match held {
        Some(g) => under_needle(s, g.turn).is_some(),
        None => settled,
    };
    let playing = s.playback.state.is_active();
    let (angle, motion) = deck.spin();
    // On a record in the cover's colour that colour wouldn't show.
    let played = if s.settings.vinyl_colour == VinylColour::Cover { rune::Color::WHITE } else { rune_rgb(tint(s, song)) };
    let full = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let mut record = at((MID[0] - R) * k, (MID[1] - R) * k, d, d).key("np-record").role("img")
        .label(if rec.is_album() { format!("Record, side {}", side_name(rec.side)) } else { "Record".into() });
    // The record lies on its shadow, black under it while it is drawn, or fades from one to the
    // next. While it is turned over it is only hidden, and changes sides unseen: a fade would
    // show the sleeve through it, or dim it.
    let lying = |e: El| e.opacity(if turning_over { 0.0 } else { 1.0 }).opacity_motion(Anim::INSTANT);
    let disc = at(1.0, 1.0, d - 2.0, d - 2.0).radius(d / 2.0 - 1.0);
    record = record
        .child(disc.clone().key("np-shadow").shadow(16.0 * k, 44.0 * k, crate::theme::shadow(0.55)).opacity(if turning_over { 0.35 } else { 1.0 }))
        .child(lying(full().key("np-lying"))
            .child(disc.key("np-platter").fill(rune::color::hex("#0d0c10").unwrap_or(PAL.np_base)))
            .child(el().key("np-turn").size(d, d).rotate(angle).rotate_motion(motion).child(
                full().key(format!("np-disc-{}-{side}", rec.id)).pixels(&pixels).transition(Transition::opacity()),
            ).children(label_motion(s, song, d)))
            .child(ring("np-played", d, OUTER, rec.needle(), played.alpha(if marked { 0.13 } else { 0.0 })))
            .children(rec.is_album().then(|| {
                let ends = rec.ends(rec.side);
                let from = if rec.cut == 0 { 0.0 } else { ends[rec.cut - 1] };
                ring("np-band", d, radius_at(from) - 0.006, radius_at(ends[rec.cut]) + 0.006, rune::Color::WHITE.alpha(if marked { 0.12 } else { 0.0 }))
            }))
            .children(parts.as_ref().map(|p| full().key("np-light").pixels(&p.light))));
    if turning_over {
        let edge = |key: &'static str, px: &rune::Pixels| el().key(key).size(d, d).pixels(px).live_rect(&deck.rect).transition(Transition::none());
        record = record.child(edge("np-flip", &pixels)).children(parts.as_ref().map(|p| edge("np-flip-light", &p.light)));
    } else {
        record = record
            // The song under the pointer. Nothing to press, a record isn't skipped through; but
            // at the end of its side, or with the arm on its rest, a press turns it over.
            .child(turned(s, rec, full().key("np-grooves").radius(d / 2.0))
                .on_pointer_move_local(move |s: &mut State, p, tx: &mut Tx| {
                    if s.ui.vinyl.grab.is_some() {
                        return tx.live_only(); // the arm in the hand says what is under the needle
                    }
                    let r = (p.x - d / 2.0).hypot(p.y - d / 2.0) / (d / 2.0);
                    let hover = s.playback.song.as_ref().map(|song| self::record(s, song)).filter(|r| r.is_album()).and_then(|rec| rec.cut_at(r));
                    s.ui.vinyl.tip.set([p.x + 14.0, p.y - 40.0]);
                    if std::mem::replace(&mut s.ui.vinyl.hover, hover) == hover {
                        tx.live_only();
                    }
                })
                .on_hover_change(|s: &mut State, inside, _tx| {
                    if !inside {
                        s.ui.vinyl.hover = None;
                    }
                }));
    }

    let mut table = el().key("np-table").size(TABLE[0] * k, TABLE[1] * k).child(sleeve).child(record);
    if let Some(p) = &parts {
        // Off the record while it is turned over; just above it while paused or held.
        let run_out = s.run_out().is_some() && deck.flip.is_none() && side == rec.side;
        let turn = match held {
            Some(g) => g.turn,
            None if run_out => arm_angle(vinyl::RUN_OUT),
            None if settled => arm_angle(rec.needle()),
            None => REST,
        };
        let up = if (settled && playing || run_out) && held.is_none() { 0.0 } else { 1.0 };
        // (Not while the record is turned over, nor on a stream, which has no length.)
        let grip = (deck.flip.is_none() && (s.playback.duration > 0.0 || song.duration > 0.0)).then(|| {
            grip(k, held.is_some()).on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| arm_drag(s, d, tx, k, turn))
        });
        table = table.children(arm(p, k, turn, up, held.is_some(), grip));
    }
    let tip = match held {
        Some(_) => marked.then(|| {
            let from = if rec.into > 0.0 { format!("from {}", fmt_time(rec.into)) } else { "from the start".into() };
            (&rec.sides[rec.side][rec.cut], from)
        }),
        None => deck.hover.filter(|_| settled).and_then(|i| rec.sides[rec.side].get(i)).map(|c| (c, fmt_time(c.secs))),
    };
    if let Some((c, time)) = tip {
        // Beside the needle, or following the pointer.
        let place = match held {
            Some(g) => {
                let [x, y] = needle_point(g.turn);
                row().key("np-tip-needle").absolute(x * k + 16.0, y * k + 14.0)
            }
            None => row().key("np-tip").absolute((MID[0] - R) * k, (MID[1] - R) * k).live_offset(&deck.tip),
        };
        table = table.child(
            place.px(10.0).py(6.0).gap(8.0).radius(8.0).shrink()
                .fill(crate::theme::pop_fill()).border(1.0, crate::theme::pop_border()).shadow(4.0, 16.0, crate::theme::shadow(0.4))
                .transition(Transition::opacity())
                .child(text(c.title.clone()).font(SMALL13).color(PAL.text))
                .child(text(time).font(SMALL13).color(PAL.muted)),
        );
    }
    table
}

// ---- the turntable of the tours --------------------------------------------------------------

/// A turntable to look at and try (`ui::onboarding`), with a record of no album on it. Nothing plays.
#[derive(Default)]
pub struct Demo {
    deck: Deck,
    /// How far from the middle its needle is down; None: the arm is on its rest.
    needle: Option<f32>,
}

/// Its size, for the scale 1: `TABLE` without the sleeve.
pub const DEMO: [f32; 2] = [TABLE[0] - DEMO_LEFT, TABLE[1]];
const DEMO_LEFT: f32 = 92.0;
/// Where its songs end.
const DEMO_ENDS: [f32; 5] = [0.17, 0.41, 0.58, 0.83, 1.0];

impl Demo {
    /// The needle goes down `r` from the middle, or the arm on its rest.
    pub fn put(&mut self, r: Option<f32>) {
        self.needle = r;
    }

    #[cfg(test)]
    pub fn needle(&self) -> Option<f32> {
        self.needle
    }

    /// Before each frame. True when the view must change.
    pub fn step(&mut self, still: bool, tx: &mut Tx) -> bool {
        let playing = self.deck.held().map_or(self.needle.is_some(), |g| g.playing);
        let (changed, due) = self.deck.step(crate::clock::now(), On { id: 0, side: 0 }, playing, still, false);
        if let Some(d) = due {
            tx.wake_after(d);
        }
        changed
    }
}

/// `demo` at the scale `k`, with `label` on its record. `try_it`: its arm can be moved; that says
/// where in the state the demo is.
pub fn demo_table(s: &State, cx: &Cx<State>, demo: &Demo, label: &rune::Pixels, k: f32, try_it: Option<fn(&mut State) -> Option<&mut Demo>>) -> El {
    let d = (2.0 * R * k).round();
    let dpr = cx.env().scale;
    let px = (((d * dpr) / 16.0).round() as u32 * 16).clamp(160, 1536);
    let pixels = s.vinyl.disc(&Disc { ends: DEMO_ENDS.to_vec(), vinyl: Vinyl::Black, art: None, label: [30, 26, 34], px });
    let parts = s.vinyl.parts(k * dpr);
    let (angle, motion) = demo.deck.spin();
    let full = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let record = at((MID[0] - R) * k, (MID[1] - R) * k, d, d).key("demo-record")
        .child(at(1.0, 1.0, d - 2.0, d - 2.0).radius(d / 2.0 - 1.0).key("demo-platter")
            .fill(rune::color::hex("#0d0c10").unwrap_or(PAL.np_base)).shadow(16.0 * k, 44.0 * k, crate::theme::shadow(0.55)))
        .child(el().key("demo-turn").size(d, d).rotate(angle).rotate_motion(motion)
            .child(full().key("demo-disc").pixels(&pixels))
            .child(on_label("demo-label", d, full().pixels_fit(label, rune::SurfaceFit::Fill))))
        .children(parts.as_ref().map(|p| full().key("demo-light").pixels(&p.light)));
    let held = demo.deck.held();
    let turn = held.map_or_else(|| demo.needle.map_or(REST, arm_angle), |g| g.turn);
    let up = if demo.needle.is_some() && held.is_none() { 0.0 } else { 1.0 };
    let grip = try_it.map(|of| {
        grip(k, held.is_some()).on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| demo_drag(s, d, tx, k, turn, of))
    });
    let table = at(-DEMO_LEFT * k, 0.0, TABLE[0] * k, TABLE[1] * k).child(record)
        .children(parts.as_ref().into_iter().flat_map(|p| arm(p, k, turn, up, held.is_some(), grip.clone())));
    el().key("demo-table").size(DEMO[0] * k, DEMO[1] * k).role("img").label("A record on a turntable").child(table)
}

fn demo_drag(s: &mut State, d: &Drag, tx: &mut Tx, k: f32, turn: f32, of: fn(&mut State) -> Option<&mut Demo>) {
    let Some(demo) = of(s) else { return };
    match d.phase {
        Phase::Down => {
            demo.deck.grab = Some(Grab::new(d, k, turn));
            tx.live_only();
        }
        Phase::Move => {
            let playing = demo.needle.is_some();
            let Some(g) = &mut demo.deck.grab else { return };
            if !g.follow(d) {
                return tx.live_only();
            }
            if !std::mem::replace(&mut g.lifted, true) {
                g.playing = playing;
            }
        }
        Phase::Up => {
            let Some(g) = demo.deck.grab.take().filter(|g| g.lifted) else { return };
            if !d.cancelled() {
                let r = needle_radius(g.turn);
                demo.needle = (r <= vinyl::RIM).then(|| r.clamp(vinyl::INNER, OUTER));
            }
            if demo.needle.is_some() {
                s.needle_sample();
            }
        }
    }
}

/// `e` turns the record over when pressed, while that can be done.
fn turned(s: &State, rec: &Record, e: El) -> El {
    if s.can_turn(rec) { e.cursor(Cursor::Pointer).on_press(|s: &mut State| s.turn_record()) } else { e }
}

/// "Turn over to side B".
fn turn_over(rec: &Record) -> El {
    let label = format!("Turn over to side {}", side_name((rec.side + 1) % rec.sides.len()));
    row().key("np-turn-over").role("button").label(label.clone()).focusable(true).h(36.0).px(16.0).gap(8.0).center().radius(18.0)
        .fill(PAL.accent).hover(crate::theme::ov(0.08)).press(rune::Color::BLACK.alpha(0.12)).cursor(Cursor::Pointer)
        .on_press(|s: &mut State| s.turn_record())
        .child(icon(&icons::TURN_OVER, 16.0).color(PAL.ink))
        .child(text(label).font(TextStyle::new(14.0, 600.0)).color(PAL.ink).truncate())
}

/// The end of a side, where the lyrics are otherwise: what happened, what comes next, and the
/// button for it.
fn side_over(rec: &Record, narrow: bool, w: f32) -> El {
    let next = rec.sides.get(rec.side + 1).map(|side| {
        let mins = (side.iter().map(|c| c.secs).sum::<f64>() / 60.0).round().max(1.0);
        let songs = if side.len() == 1 { "1 song".into() } else { format!("{} songs", side.len()) };
        let mins = if mins == 1.0 { "1 minute".into() } else { format!("{mins} minutes") };
        format!("Press the record when you\u{2019}re ready to turn it over. Side {} has {songs}, {mins}.", side_name(rec.side + 1))
    });
    let c = col().key("np-side-over").gap(14.0).items_start().justify_center().px(14.0).min_h(0.0).transition(Transition::opacity())
        .child(text(format!("Side {} is over", side_name(rec.side))).font(H1).color(PAL.text))
        .children(next.map(|n| text(n).font(TextStyle::new(16.0, 400.0)).color(PAL.muted).wrap()))
        .child(turn_over(rec).mt(8.0));
    if narrow { c.w_full().grow(1.0) } else { c.w(w.min(460.0)).h_full() }
}

/// The record's own colour: the cover's, or that of the tile shown without one.
fn tint(s: &State, song: &Song) -> [u8; 3] {
    if song.artwork.is_some() {
        return cover_tint(s, song);
    }
    let c = tile_color(song.tile_name());
    [c.r, c.g, c.b].map(|v| {
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0).round() as u8
    })
}

fn rune_rgb([r, g, b]: [u8; 3]) -> rune::Color {
    rune::color::hex(&format!("#{r:02x}{g:02x}{b:02x}")).unwrap_or(PAL.muted)
}

/// "Side A · song 3 of 5 · 13:44 left". `short`: without the time, where there is no room for it.
fn place(rec: &Record, known: bool, short: bool) -> El {
    let left = format!("{} left", fmt_time((rec.side_secs() - rec.side_at()).max(0.0)));
    let style = TextStyle::new(14.0, 400.0);
    let mut r = row().key("np-side").w_full().gap(5.0).center_y().min_w(0.0);
    if !known {
        return r;
    }
    if !rec.is_album() {
        return r.child(text(left).font(style).color(PAL.muted));
    }
    let mut song = format!("ong {} of {}", rec.cut + 1, rec.sides[rec.side].len());
    if !short {
        song = format!("{song} \u{b7} {left}");
    }
    let rest = if rec.sides.len() > 1 {
        r = r.child(text(format!("Side {}", side_name(rec.side))).font(TextStyle::new(14.0, 600.0)).color(PAL.text2));
        format!("\u{b7} s{song}")
    } else {
        format!("S{song}")
    };
    r.child(text(rest).font(style).color(PAL.muted).truncate().min_w(0.0))
}

/// The back of the sleeve: every side's songs. Only to read. `at` starts its keys: this page's
/// ("np") or the right sidebar's ("rp").
pub fn track_list(rec: &Record, at: &str, narrow: bool, w: f32, cx: &Cx<State>) -> El {
    let line = TextStyle::new(16.0, 400.0);
    let mut body = col().w_full().px(14.0).pt(24.0).pb(40.0).gap(26.0);
    for (i, side) in rec.sides.iter().enumerate() {
        let mins = (side.iter().map(|c| c.secs).sum::<f64>() / 60.0).round().max(1.0);
        let name = if rec.sides.len() > 1 { format!("Side {}", side_name(i)) } else { "Songs".into() };
        let mut c = col().key(format!("{at}-side-{i}")).w_full().child(
            row().w_full().pb(8.0).child(text(name).font(TextStyle::new(14.0, 600.0)).color(PAL.muted).grow(1.0))
                .child(text(format!("{mins} min")).font(TextStyle::new(14.0, 400.0)).color(PAL.muted)),
        );
        for (j, cut) in side.iter().enumerate() {
            let now = i == rec.side && j == rec.cut;
            let (fg, dim) = if now { (PAL.accent, PAL.accent) } else { (PAL.text2, PAL.dim) };
            c = c.child(el().w_full().h(1.0).fill(crate::theme::ov(0.08))).child(
                row().key(format!("{at}-cut-{i}-{j}")).w_full().h(40.0).gap(14.0).center_y()
                    .child(row().w(20.0).child(text((j + 1).to_string()).font(line).color(dim)))
                    .child(text(cut.title.clone()).font(if now { TextStyle::new(16.0, 600.0) } else { line }).color(fg).truncate().grow(1.0).min_w(0.0))
                    .child(text(fmt_time(cut.secs)).font(line).color(if now { PAL.accent } else { PAL.muted })),
            );
        }
        body = body.child(c);
    }
    let scroller = format!("{at}-tracks-scroll");
    let view_h = cx.layout_size(&scroller).map_or(0.0, |v| v[1]);
    let c = col().key(format!("{at}-tracks")).min_h(0.0);
    let c = if narrow { c.w_full().grow(1.0) } else { c.w(w.min(520.0)).h_full() };
    c.child(col().key(scroller).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).scroll_edge_fade(40.0)
        // Beside the record, short lists sit in the middle.
        .child(if narrow { body } else { col().w_full().min_h(view_h).justify_center().child(body) }))
}

/// Everything on the page but the background and the close button. `side`: the lyrics or the
/// songs show too (otherwise the turntable has the page to itself). `note`: why there are no
/// lyrics.
pub fn body(s: &State, cx: &Cx<State>, song: &Song, win: [f32; 2], narrow: bool, side: bool, note: Option<El>) -> El {
    let mut rec = record(s, song);
    // While the arm is held, the page says where the needle would go down.
    if let Some((cut, into)) = s.ui.vinyl.held().and_then(|g| under_needle(s, g.turn)) {
        (rec.cut, rec.into) = (cut, into);
    }
    let queue = s.settings.now_playing_queue;
    // The mode plays a record from its start to its end; the look alone has every control.
    let controls = !s.vinyl_mode();
    let under = if controls { CONTROLS } else { 0.0 };
    let over = s.side_over();
    let below = win[1] - 142.0 - PLAY - 40.0 - under;
    let short = narrow && side && below - TABLE[1] * scale(win, side, narrow, under) < PANEL_MIN;
    // The end of a side is about the record: it stays, and the button for it is in the foot.
    let side = side && !(short && over && !queue);
    let away = short && side;
    s.ui.vinyl.away.set(away);
    let k = scale(win, side, narrow, under);
    let w = TABLE[0] * k;
    let known = s.playback.duration > 0.0 || song.duration > 0.0;

    let thumb = away.then(|| cover(s, song, THUMB));
    let head = if controls {
        col().key("np-song").w_full().gap(12.0)
            .child(row().w_full().h(if away { THUMB } else { SONG }).gap(14.0).center_y().children(thumb)
                .child(el().grow(1.0).min_w(0.0).child(meta(s, song))))
            .child(seek_row(s, !narrow).h(16.0))
            .child(transport(s))
    } else {
        row().key("np-song").w_full().gap(18.0).center_y().children(thumb)
            .child(play_pause(s, "np-play-pause", PLAY))
            .child(el().grow(1.0).min_w(0.0).child(meta(s, song)))
    };
    let buttons = row().key("np-buttons").gap(6.0).center_y().children(secondary_buttons(s, rec.is_album()));
    // The panel says that a side is over; without it (or with the songs in it) the button is here.
    let in_panel = over && side && !queue;
    let place = el().grow(1.0).min_w(0.0).child(match over {
        true if in_panel => row().key("np-side").w_full().gap(5.0).center_y()
            .child(text(format!("Side {}", side_name(rec.side))).font(TextStyle::new(14.0, 600.0)).color(PAL.text2))
            .child(text("\u{b7} finished").font(TextStyle::new(14.0, 400.0)).color(PAL.muted)),
        _ if s.can_turn(&rec) => row().w_full().center_y().child(turn_over(&rec)),
        // (The seek bar says how long a single still is.)
        _ => place(&rec, known && (rec.is_album() || !controls), !narrow && w < 500.0),
    });
    // What is left for the lyrics or the songs, beside the turntable or under it.
    let room = if away {
        [win[0] - 40.0, below + 12.0 - (THUMB - if controls { SONG } else { PLAY })]
    } else if narrow {
        [win[0] - 40.0, below - TABLE[1] * k]
    } else {
        [(win[0] - 152.0 - w).min(640.0), win[1] - 72.0]
    };
    let panel = |narrow: bool| {
        if in_panel {
            side_over(&rec, narrow, room[0])
        } else if queue && rec.is_album() {
            track_list(&rec, "np", narrow, room[0], cx)
        } else if queue {
            queue_panel(s, narrow, cx)
        } else {
            lines::panel(s, song, cx, narrow, room)
        }
    };

    if narrow {
        let foot = row().w_full().h(40.0).gap(12.0).center_y().child(place).child(buttons);
        let c = col().w_full().h_full().px(20.0).pt(56.0).pb(20.0).gap(12.0).items_center()
            .children((!away).then(|| table(s, cx, song, &rec, k))).child(head).child(foot).child(volume_row(s));
        return if side { c.child(panel(true)) } else { c.justify_center().children(note) };
    }
    let foot = row().w_full().h(40.0).gap(16.0).center_y().child(place).children(note)
        .child(wheel_volume(row().key("np-volume-row").w((w - 330.0).clamp(84.0, 150.0)).gap(TIME_GAP).center_y()
            .child(icon(icons::volume(s.playback.volume), 18.0).color(PAL.muted)).child(volume(s))))
        .child(buttons);
    let left = col().key("np-left").w(w)
        .child(table(s, cx, song, &rec, k))
        .child(el().w_full().mt(22.0).child(head))
        .child(el().w_full().mt(14.0).child(foot));
    let mut r = row().w_full().h_full().px(48.0).py(36.0).gap(56.0).center().child(left);
    if side {
        r = r.child(panel(false));
    }
    r
}

#[cfg(test)]
#[path = "vinyl_tests.rs"]
mod tests;
