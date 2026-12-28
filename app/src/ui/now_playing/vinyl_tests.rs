//! The turntable, frame by frame on a fake clock: the record must turn evenly whatever else
//! happens (every bridge message makes a frame's commit instant, see `ui::lyrics_snap_tests`),
//! start and stop without a jump, and be turned over at the end of a side.

use super::*;
use rune::{Env, Runtime};

use crate::bridge::{Event, PlayState};
use crate::clock;
use crate::state::Msg;

const DT: f32 = 1.0 / 60.0;
/// The steady turn of one frame.
const STEP: f32 = FULL * DT;

struct Deckhand {
    rt: Runtime<State>,
    frames: usize,
}

impl Deckhand {
    fn new(scene: &str, size: (f32, f32), change: impl FnOnce(&mut State)) -> Deckhand {
        clock::freeze();
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == scene).unwrap().1)(&mut s);
        s.playback.position_at = Some(clock::now());
        change(&mut s);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, size, Env { system_dark: true, scale: 1.0 });
        rt.poll = Some(crate::ui::poll);
        let mut d = Deckhand { rt, frames: 0 };
        d.frame(false);
        d
    }

    /// One frame; every few of them, and always with `news`, a time report lands in it.
    fn frame(&mut self, news: bool) {
        self.frames += 1;
        if news || self.frames % 13 == 5 {
            self.rt.update(|s, tx| {
                let current = s.playback.heard_now();
                let duration = s.playback.song.as_ref().map_or(0.0, |x| x.duration);
                s.apply(Msg::Bridge(Event::Time { current, duration }), tx);
            });
        }
        self.rt.frame(DT as f64);
        drawn(&self.rt);
        clock::advance(Duration::from_secs_f32(DT));
    }

    fn angle(&self) -> f32 {
        self.rt.presented_pose("np-turn").expect("the record is drawn").rotation()
    }

    /// The record's turn in each of `n` frames, forwards (0..TAU).
    fn turns(&mut self, n: usize) -> Vec<f32> {
        let mut last = self.angle();
        (0..n).map(|_| {
            self.frame(false);
            let now = self.angle();
            let by = (now - last).rem_euclid(TAU);
            last = now;
            // A hair backwards is rounding, not almost a whole turn.
            if by > TAU - 1e-3 { 0.0 } else { by }
        }).collect()
    }

    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(false);
        }
    }

    fn set(&mut self, f: impl FnOnce(&mut State)) {
        self.rt.update(|s, _| f(s));
    }

    fn tap(&mut self, key: &str) {
        let ([x, y, w, h], _) = self.rt.presented(key).unwrap_or_else(|| panic!("{key} isn't shown"));
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame(false);
    }

    /// The window is covered for `away`, then shows again, as Rune's window does it.
    fn cover(&mut self, away: Duration) {
        clock::advance(away);
        self.rt.settle_all();
        self.frame(false);
    }

    fn see<T>(&mut self, f: impl FnOnce(&State) -> T) -> T {
        let mut out = None;
        self.rt.update(|s, _| out = Some(f(s)));
        out.unwrap()
    }

    fn state(&mut self, state: PlayState) {
        self.rt.update(|s, tx| { s.apply(Msg::Bridge(Event::PlayState(state)), tx); });
    }
}

fn steady_at(turns: &[f32], step: f32) -> bool {
    turns.iter().all(|t| (t - step).abs() < 1e-3)
}

fn steady(turns: &[f32]) -> bool {
    turns.iter().all(|t| (t - STEP).abs() < STEP * 0.05)
}

#[test]
fn a_playing_record_turns_evenly_at_33() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(10);
    let turns = d.turns(600);
    assert!(steady(&turns), "{:?}", turns.iter().enumerate().filter(|(_, t)| (**t - STEP).abs() >= STEP * 0.05).take(8).collect::<Vec<_>>());
    let rpm = turns.iter().sum::<f32>() / 10.0 / TAU * 60.0;
    assert!((rpm - 100.0 / 3.0).abs() < 0.2, "{rpm}");
}

#[test]
fn it_slows_down_when_paused_and_picks_up_again() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(30);
    for _ in 0..3 {
        d.state(PlayState::Paused);
        let turns = d.turns(180);
        assert!(turns.iter().all(|t| *t < STEP * 1.1), "never faster, never a jump: {:?}", turns.iter().cloned().fold(0.0, f32::max));
        assert!(turns[20] > STEP * 0.2, "it doesn't stop dead");
        assert!(turns[170..].iter().all(|t| *t < 1e-4), "it stands still");
        d.state(PlayState::Playing);
        let turns = d.turns(240);
        assert!(turns.iter().all(|t| *t < STEP * 1.1), "{:?}", turns.iter().cloned().fold(0.0, f32::max));
        assert!(turns[10] < STEP * 0.6, "it doesn't start at full speed");
        assert!(steady(&turns[180..]));
    }
}

#[test]
fn paused_and_played_again_before_it_stands_still() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(30);
    d.state(PlayState::Paused);
    d.turns(12);
    d.state(PlayState::Playing);
    let turns = d.turns(240);
    assert!(turns.iter().all(|t| *t < STEP * 1.1), "{:?}", turns.iter().cloned().fold(0.0, f32::max));
    assert!(steady(&turns[180..]));
}

/// Back from another desktop, or from under another window, Rune lands every tween at its end
/// (`Runtime::settle_all`): the record would stand still for the rest of its nine minutes.
#[test]
fn it_turns_on_when_the_window_is_back_from_another_desktop() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(30);
    for away in [Duration::from_millis(100), Duration::from_secs(5), Duration::from_secs(400)] {
        d.cover(away);
        d.run(4);
        let turns = d.turns(120);
        assert!(steady(&turns), "after {away:?}: {:?}", &turns[..8]);
    }
    // Covered again and again while it comes up to speed, and with the music stopped meanwhile.
    d.state(PlayState::Paused);
    d.run(120);
    d.state(PlayState::Playing);
    d.run(6);
    d.cover(Duration::from_millis(50));
    d.cover(Duration::from_millis(50));
    d.run(4);
    assert!(steady(&d.turns(120)));
    d.state(PlayState::Paused);
    d.run(2); // `poll` runs while covered too
    d.cover(Duration::from_secs(5));
    d.run(4);
    assert!(steady_at(&d.turns(60), 0.0), "paused, it stays still");
}

#[test]
fn at_the_end_of_a_side_the_record_is_turned_over() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| {
        s.queue.pos = 5; // the last song of side A
        s.playback.song = s.queue.current().cloned();
        s.playback.position = 200.0;
    });
    d.turns(60);
    assert_eq!(d.see(|s| s.ui.vinyl.on.unwrap().side), 0);
    // Side B begins.
    d.set(|s| {
        s.queue.pos = 6;
        s.playback.song = s.queue.current().cloned();
        s.playback.position = 0.0;
        s.playback.position_at = Some(clock::now());
    });
    let (mut shown_at, mut over, mut widths) = (None, 0, Vec::new());
    for i in 0..360 {
        d.frame(false);
        let (side, flip) = d.see(|s| (s.ui.vinyl.on.unwrap().side, s.ui.vinyl.flip));
        if let Some(Flip::Over { .. }) = flip {
            over += 1;
            widths.push(d.see(|s| s.ui.vinyl.rect.get()[2]));
        }
        if side == 1 && shown_at.is_none() {
            shown_at = Some(i);
        }
    }
    assert!(over > 20, "it is seen turning over");
    assert!(shown_at.is_some());
    let narrowest = widths.iter().cloned().fold(f32::MAX, f32::min);
    assert!(narrowest < 60.0 && *widths.last().unwrap() > narrowest * 3.0, "edge on, then wide again: {narrowest}");
    assert_eq!(d.see(|s| s.ui.vinyl.flip), None);
    assert!(steady(&d.turns(60)), "and turning again");
}

#[test]
fn turned_over_by_hand_the_standing_record_shows_its_other_side() {
    let mut d = Deckhand::new("vinyl-mode-side-over", (1360.0, 860.0), |_| {});
    d.run(60 * 17); // the needle's turns in the run-out groove, and the record running down
    assert!(steady_at(&d.turns(30), 0.0), "it stands still while the side is over");
    assert!(d.rt.presented("np-side-over").is_some(), "said where the lyrics were");
    d.tap("np-turn-over");
    assert!(!d.see(|s| s.side_over()));
    assert_eq!(d.see(|s| s.queue.pos), d.see(|s| record(s, s.playback.song.as_ref().unwrap()).sides[0].len()), "the first song of side B");
    d.set(|s| s.playback.set_state(PlayState::Playing));
    let mut flipped = 0;
    for _ in 0..240 {
        d.frame(false);
        // One of the two at a time, and whole: fading, they would show the sleeve through them.
        let over = d.rt.presented("np-flip").map(|p| p.1);
        let lying = d.rt.presented("np-lying").map_or(0.0, |p| p.1);
        match over {
            Some(o) if o > 0.0 => {
                flipped += 1;
                assert_eq!((o, lying), (1.0, 0.0), "frame {flipped} of the turn-over");
            }
            _ => assert_eq!(lying, 1.0),
        }
    }
    assert!(flipped > 20, "it is seen turning over");
    assert!(d.rt.presented("np-side-over").is_none(), "the lyrics are back");
    assert_eq!(d.see(|s| s.ui.vinyl.on.unwrap().side), 1);
    assert!(steady(&d.turns(30)), "and plays");
    assert!(d.rt.presented("np-turn-over").is_none());
}

#[test]
fn another_song_of_the_side_leaves_the_record_alone() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(30);
    d.set(|s| {
        s.queue.pos = 3;
        s.playback.song = s.queue.current().cloned();
        s.playback.position = 0.0;
        s.playback.position_at = Some(clock::now());
    });
    assert!(steady(&d.turns(120)));
}

#[test]
fn reduce_motion_stands_still() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.motion.reduced_motion = true);
    d.turns(10);
    assert!(d.turns(120).iter().all(|t| *t < 1e-5));
    d.set(|s| {
        s.queue.pos = 6;
        s.playback.song = s.queue.current().cloned();
    });
    d.frame(false);
    assert_eq!(d.see(|s| (s.ui.vinyl.on.unwrap().side, s.ui.vinyl.flip)), (1, None), "the other side, at once");
}

/// The needle is where the arm's angle puts it: `r` from the record's middle, on the record.
#[test]
fn the_needle_reaches_every_groove() {
    for i in 0..=20 {
        let r = radius_at(i as f32 / 20.0);
        let a = arm_angle(r);
        let needle = [PIVOT[0] - ARM_LEN * a.sin(), PIVOT[1] + ARM_LEN * a.cos()];
        let from_mid = (needle[0] - MID[0]).hypot(needle[1] - MID[1]);
        assert!((from_mid - r * R).abs() < 0.5, "{from_mid} for {}", r * R);
        assert!(a > REST, "further in than beside the record");
    }
    let beside = [PIVOT[0] - ARM_LEN * REST.sin(), PIVOT[1] + ARM_LEN * REST.cos()];
    assert!((beside[0] - MID[0]).hypot(beside[1] - MID[1]) > R + 10.0, "at rest it is off the record");
}

/// The page fills a wide window: the turntable grows with it, and everything stays inside.
#[test]
fn it_fills_the_window() {
    let mut last = 0.0;
    for (w, h) in [(900.0, 560.0), (1000.0, 700.0), (1360.0, 860.0), (1920.0, 1080.0), (2560.0, 1440.0), (3840.0, 2160.0)] {
        for scene in ["now-playing-vinyl", "now-playing-vinyl-queue", "now-playing-vinyl-tracks"] {
            let mut d = Deckhand::new(scene, (w, h), |_| {});
            d.turns(4);
            for key in ["np-table", "np-left", "np-tracks", "np-lyrics", "np-buttons"] {
                if let Some(([x, y, kw, kh], _)) = d.rt.presented(key) {
                    assert!(x >= 0.0 && y >= 0.0 && x + kw <= w + 0.5 && y + kh <= h + 0.5, "{key} in {scene} at {w}x{h}: {x} {y} {kw} {kh}");
                }
            }
            if scene == "now-playing-vinyl" {
                let width = d.rt.presented("np-table").unwrap().0[2];
                assert!(width > last, "{width} at {w}x{h}");
                assert!(width > w * 0.38, "{width} of {w}");
                last = width;
                let (table, lyrics) = (d.rt.presented("np-table").unwrap().0, d.rt.presented("np-lyrics").unwrap().0);
                assert!(table[0] + table[2] <= lyrics[0], "the lyrics are beside it at {w}x{h}");
            }
        }
    }
}

const CONTROLS: [&str; 7] = ["np-seek", "np-shuffle", "np-prev", "np-play-pause", "np-next", "np-repeat", "np-autoplay"];

/// Vinyl's look alone locks nothing: every control of the Cover style is on the page, inside the
/// window at every size, above the lyrics or beside them.
#[test]
fn without_vinyl_mode_the_page_has_every_control() {
    for size in [(1360.0, 860.0), (900.0, 560.0), (2560.0, 1440.0), (420.0, 860.0), (640.0, 500.0)] {
        for scene in ["now-playing-vinyl", "now-playing-vinyl-tracks", "now-playing-vinyl-single"] {
            let mut d = Deckhand::new(scene, size, |_| {});
            d.run(4);
            for key in CONTROLS.into_iter().chain(["np-song", "np-volume-row", "np-buttons"]) {
                let ([x, y, w, h], _) = d.rt.presented(key).unwrap_or_else(|| panic!("{key} in {scene} at {size:?}"));
                assert!(x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5, "{key} in {scene} at {size:?}: {x} {y} {w} {h}");
            }
            if let Some((table, _)) = d.rt.presented("np-table") {
                let song = d.rt.presented("np-song").unwrap().0;
                assert!(table[1] + table[3] <= song[1] + 0.5, "{scene} at {size:?}: under the turntable");
            }
        }
    }
}

/// In a short narrow window the lyrics and the songs keep their room: the turntable makes way,
/// and turns again once the window has room for it.
#[test]
fn a_short_window_shows_the_lyrics_or_the_songs_and_not_the_turntable() {
    for mode in [false, true] {
        for (scene, panel) in [("now-playing-vinyl", "np-lyrics"), ("now-playing-vinyl-queue", "np-tracks")] {
            for h in [500.0, 560.0, 620.0, 700.0, 860.0] {
                let mut d = Deckhand::new(scene, (640.0, h), |s| s.set_vinyl_mode(mode));
                d.run(4);
                let ([_, y, _, ph], _) = d.rt.presented(panel).unwrap_or_else(|| panic!("{panel} at {h}"));
                assert!(ph >= PANEL_MIN - 1.0 && y + ph <= h + 0.5, "{panel} at {h}, mode {mode}: {y} {ph}");
                assert_eq!(d.rt.presented("np-table").is_some(), h >= 700.0, "at {h}, mode {mode}");
                assert_eq!(d.rt.presented("np-cover").is_some(), h < 700.0);
            }
        }
    }
    let mut d = Deckhand::new("now-playing-vinyl", (640.0, 500.0), |_| {});
    d.run(60);
    assert!(d.see(|s| s.ui.vinyl.on.is_none()), "nothing turns unseen");
    d.set(|s| (s.settings.now_playing_lyrics, s.settings.now_playing_queue) = (false, false));
    d.run(40);
    assert!(steady(&d.turns(60)));
    // The end of a side is about the record: it stays, with the button.
    let mut d = Deckhand::new("vinyl-mode-side-over", (640.0, 500.0), |_| {});
    d.run(4);
    assert!(d.rt.presented("np-side-over").is_none());
    let ([_, y, _, h], _) = d.rt.presented("np-turn-over").expect("the button");
    assert!(y + h <= 500.0);
}

#[test]
fn without_vinyl_mode_the_controls_move_the_needle_and_the_record() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(4);
    let at = |d: &mut Deckhand| d.see(|s| (s.queue.pos, s.playback.heard_now()));
    let start = at(&mut d);
    d.tap("np-seek"); // its middle
    let sought = at(&mut d);
    assert_eq!(sought.0, start.0);
    assert!(sought.1 > start.1 + 30.0, "{} to {}", start.1, sought.1);
    d.set(|s| s.playback.local = true); // (MusicKit isn't there to go on)
    d.tap("np-next");
    assert_eq!(at(&mut d).0, start.0 + 1);
    d.tap("np-shuffle");
    assert!(d.see(|s| s.playback.shuffle));
    d.tap("np-repeat");
    assert!(d.see(|s| s.playback.repeat != crate::state::Repeat::Off));
}

/// In vinyl mode nothing on the page skips a song, and pressing the record does nothing.
#[test]
fn a_record_is_not_skipped_through() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.set_vinyl_mode(true));
    d.turns(4);
    for key in CONTROLS {
        assert_eq!(d.rt.presented(key).is_some(), key == "np-play-pause", "{key}");
    }
    let before = d.see(|s| (s.queue.pos, s.playback.heard_now()));
    let ([x, y, w, h], _) = d.rt.presented("np-grooves").unwrap();
    d.rt.pointer_down(x + w * 0.5, y + h * 0.1);
    d.rt.pointer_up(x + w * 0.5, y + h * 0.1);
    let after = d.see(|s| (s.queue.pos, s.playback.heard_now()));
    assert_eq!(before, after);
    assert!(d.see(|s| s.ui.now_playing), "it doesn't close the page either");
}

/// The volume is on the page at every size, beside the lyrics too; the end of a side is said
/// with and without them.
#[test]
fn a_narrow_page_keeps_its_volume_and_the_button() {
    for size in [(1360.0, 860.0), (700.0, 900.0), (420.0, 860.0)] {
        for tracks in [false, true] {
            let mut d = Deckhand::new("vinyl-mode-side-over", size, |s| s.settings.now_playing_queue = tracks);
            d.turns(40);
            assert!(d.rt.presented("np-volume-row").is_some(), "{size:?}");
            let ([x, y, w, h], _) = d.rt.presented("np-turn-over").unwrap_or_else(|| panic!("{size:?} {tracks}"));
            assert!(x >= 0.0 && x + w <= size.0 && y + h <= size.1, "{size:?} {tracks}: inside the window");
            assert_eq!(d.rt.presented("np-side-over").is_some(), !tracks);
        }
    }
}

/// Closed, the deck is empty: the next opening starts with a turning record, not a spin-up.
#[test]
fn closing_takes_the_record_off() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |_| {});
    d.turns(4);
    d.set(|s| s.ui.now_playing = false);
    d.frame(false);
    assert!(d.see(|s| s.ui.vinyl.on.is_none()));
}

/// One turn is asked for nine minutes at a time: it goes on past that. (The deck alone: twenty
/// minutes of drawn frames would take as long as the rest of the tests.)
#[test]
fn it_keeps_turning_for_as_long_as_it_plays() {
    let mut deck = Deck::default();
    let (want, start) = (On { id: 1, side: 0 }, Instant::now());
    deck.step(start, want, true, false, false);
    let (mut last, mut renewed, mut slow) = (0.0, 0, 0);
    for i in 1..(1200.0 / DT) as u32 {
        let now = start + Duration::from_secs_f32(DT) * i;
        let at = deck.turn.unwrap().at;
        let (_, due) = deck.step(now, want, true, false, i % 7 == 0);
        let turn = deck.turn.unwrap();
        renewed += (turn.at != at && !turn.pinned) as u32;
        assert!(due.is_some(), "it wakes up for the next stretch");
        let angle = turn.angle(now).rem_euclid(TAU);
        let by = (angle - last).rem_euclid(TAU);
        last = angle;
        assert!(by < STEP * 1.2 || by > TAU - 1e-3, "a jump of {by} at {i}");
        slow += (by < STEP * 0.8) as u32;
    }
    assert!(renewed >= 3, "started, and renewed twice: {renewed}");
    assert!(slow <= renewed * 3, "{slow} frames standing still");
}

/// Paused, once it stands still nothing asks for another frame.
#[test]
fn a_paused_record_costs_nothing() {
    let mut d = Deckhand::new("now-playing-vinyl-tracks", (1360.0, 860.0), |_| {});
    d.turns(30);
    assert!(d.rt.frame(DT as f64), "turning");
    d.state(PlayState::Paused);
    d.turns(240);
    d.rt.frame(DT as f64);
    assert!(!d.rt.frame(DT as f64), "at rest");
}

/// The cover's loop plays on the sleeve, and goes on through the album's next song.
#[test]
fn animated_artwork_plays_on_the_sleeve() {
    let mut d = Deckhand::new("now-playing-motion", (1360.0, 860.0), |s| s.settings.now_playing_style = NowPlayingStyle::Vinyl);
    d.set(|s| {
        s.motion.playback.as_mut().expect("it started").first_frame();
    });
    d.turns(40);
    let (clip, sleeve) = (d.rt.presented("np-motion").expect("shown").0, d.rt.presented("np-sleeve").unwrap().0);
    assert_eq!(clip, sleeve, "it fills the sleeve");
    assert!(d.rt.presented("np-label-motion").is_some(), "and the label");
    assert!(steady(&d.turns(60)), "the record turns as before");
    d.set(|s| s.set_animated_artwork(crate::settings::AnimatedArtwork::Off));
    d.turns(40); // it fades out over the still
    assert!(d.rt.presented("np-motion").is_none() && d.rt.presented("np-label-motion").is_none());
}

/// The needle's place in the window with the arm turned to `r` of the record.
fn needle_in_window(d: &mut Deckhand, r: f32) -> [f32; 2] {
    let ([x, y, w, _], _) = d.rt.presented("np-table").expect("the turntable");
    let (k, p) = (w / TABLE[0], needle_point(arm_angle(r)));
    [x + p[0] * k, y + p[1] * k]
}

fn arm_at(d: &Deckhand) -> f32 {
    let a = d.rt.presented_pose("np-arm").expect("the arm").rotation();
    if a > PI { a - TAU } else { a }
}

/// The arm is taken at its needle and moved to `to`, still held.
fn lift(d: &mut Deckhand, to: [f32; 2]) {
    let r = d.see(|s| record(s, s.playback.song.as_ref().unwrap()).needle());
    let [x, y] = needle_in_window(d, r);
    d.rt.pointer_move(x, y);
    d.rt.pointer_down(x, y);
    for i in 1..=10 {
        let u = i as f32 / 10.0;
        d.rt.pointer_move(x + (to[0] - x) * u, y + (to[1] - y) * u);
        d.frame(false);
    }
}

fn playing_now(d: &mut Deckhand) -> (usize, f64) {
    d.see(|s| (s.queue.pos, s.playback.position_now()))
}

/// Lifted, the music stops and the record turns on; put down, it plays from there. In vinyl mode
/// and without it.
#[test]
fn the_arm_is_moved_by_hand() {
    for mode in [false, true] {
        let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.set_vinyl_mode(mode));
        d.run(60);
        let rec = d.see(|s| record(s, s.playback.song.as_ref().unwrap()));
        let start = playing_now(&mut d);
        // The middle of the side's fourth song.
        let ends = rec.ends(0);
        let r = radius_at((ends[2] + ends[3]) / 2.0);
        let to = needle_in_window(&mut d, r);
        lift(&mut d, to);
        d.state(PlayState::Paused); // what MusicKit says to the pause
        assert_eq!(playing_now(&mut d).0, start.0, "nothing plays until it is down");
        assert!(steady(&d.turns(60)), "the record turns on");
        assert!((arm_at(&d) - arm_angle(r)).abs() < 0.01, "the arm follows the hand");
        assert!(d.rt.presented("np-tip-needle").is_some(), "and says what is under the needle");
        d.rt.pointer_up(to[0], to[1]);
        d.frame(false);
        let now = playing_now(&mut d);
        assert_eq!(now.0, 3);
        let half = rec.sides[0][3].secs / 2.0;
        assert!((now.1 - half).abs() < 6.0, "{} for {half}", now.1);
        d.state(PlayState::Playing);
        d.run(90);
        assert!(steady(&d.turns(30)));
        assert!(d.rt.presented("np-tip-needle").is_none_or(|t| t.1 < 0.01));
        // On the edge the side starts over.
        let edge = needle_in_window(&mut d, 1.0);
        lift(&mut d, edge);
        d.rt.pointer_up(edge[0], edge[1]);
        d.frame(false);
        let now = playing_now(&mut d);
        assert!(now.0 == 0 && now.1 < 0.1, "{now:?}");
        assert_eq!(d.see(|s| s.toast.clone()), None);
    }
}

#[test]
fn a_press_on_the_arm_or_a_drag_that_is_called_off_changes_nothing() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.set_vinyl_mode(true));
    d.run(60);
    let start = playing_now(&mut d);
    let here = d.see(|s| record(s, s.playback.song.as_ref().unwrap()).needle());
    let [x, y] = needle_in_window(&mut d, here);
    d.rt.pointer_down(x, y);
    d.rt.pointer_move(x + 1.0, y);
    d.rt.pointer_up(x + 1.0, y);
    d.frame(false);
    assert!(d.see(|s| s.playback.state.is_active() && s.ui.vinyl.grab.is_none()));
    assert_eq!(playing_now(&mut d).0, start.0);
    // Now Playing closes under the hand: the music goes on where it was.
    let to = needle_in_window(&mut d, 0.6);
    lift(&mut d, to);
    d.state(PlayState::Paused);
    d.set(|s| s.playback.local = true);
    d.set(|s| s.ui.now_playing = false);
    d.frame(false);
    assert!(d.see(|s| s.ui.vinyl.grab.is_none()));
    assert_eq!(d.see(|s| s.local_sent.borrow().iter().filter(|x| *x == "resume").count()), 1);
    d.rt.pointer_up(to[0], to[1]);
    let now = playing_now(&mut d);
    assert_eq!(now.0, start.0);
    assert!((now.1 - start.1).abs() < 5.0, "{} after {}", now.1, start.1);
}

/// On its rest the arm stops the record, which can then be turned over, back to side A too.
#[test]
fn the_arm_on_its_rest_lets_the_record_be_turned_over() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.set_vinyl_mode(true));
    d.run(60);
    assert!(d.rt.presented("np-turn-over").is_none());
    let rest = |d: &mut Deckhand| {
        let ([x, y, w, _], _) = d.rt.presented("np-table").unwrap();
        let to = [x + w - 4.0, y + w * 0.62];
        lift(d, to);
        d.state(PlayState::Paused);
        d.rt.pointer_up(to[0], to[1]);
        d.run(150);
        assert!((arm_at(d) - REST).abs() < 0.01);
        assert!(steady_at(&d.turns(30), 0.0), "it stands still");
    };
    rest(&mut d);
    d.tap("np-turn-over");
    d.state(PlayState::Playing);
    d.run(240);
    let first = d.see(|s| record(s, s.playback.song.as_ref().unwrap()).sides[0].len());
    assert_eq!((playing_now(&mut d).0, d.see(|s| s.ui.vinyl.on.unwrap().side)), (first, 1));
    rest(&mut d);
    d.tap("np-grooves"); // a press on the record does it as well
    d.state(PlayState::Playing);
    d.run(240);
    assert_eq!((playing_now(&mut d).0, d.see(|s| s.ui.vinyl.on.unwrap().side)), (0, 0));
}

/// At the end of a side the needle goes round beside the label for a few turns, then the arm is
/// lifted and the record stops. Without the sounds that happens at once.
#[test]
fn the_needle_stays_in_the_run_out_groove_for_a_few_turns() {
    for sounds in [true, false] {
        let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| {
            s.settings.needle_sounds = sounds;
            s.set_vinyl_mode(true);
        });
        d.run(60);
        d.set(|s| s.scene_side_over());
        d.run(120);
        let down = (arm_at(&d) - arm_angle(vinyl::RUN_OUT)).abs() < 0.01;
        assert_eq!(down, sounds);
        if sounds {
            assert!(steady(&d.turns(60)), "the record turns on");
            assert!(d.rt.presented("np-turn-over").is_some(), "and can be turned over already");
        }
        d.run(60 * 15);
        assert!((arm_at(&d) - REST).abs() < 0.01, "then the arm is off");
        assert!(steady_at(&d.turns(30), 0.0), "and the record stands still");
        d.tap("np-turn-over");
        d.state(PlayState::Playing);
        d.run(240);
        assert_eq!(d.see(|s| s.ui.vinyl.on.unwrap().side), 1);
        assert!(steady(&d.turns(30)));
    }
}

#[test]
fn the_arm_lifted_from_the_run_out_groove_stays_off() {
    let mut d = Deckhand::new("now-playing-vinyl", (1360.0, 860.0), |s| s.set_vinyl_mode(true));
    d.run(60);
    d.set(|s| s.scene_side_over());
    d.run(60);
    let [x, y] = needle_in_window(&mut d, vinyl::RUN_OUT);
    d.rt.pointer_move(x, y);
    d.rt.pointer_down(x, y);
    let ([tx, ty, w, _], _) = d.rt.presented("np-table").unwrap();
    let to = [tx + w - 4.0, ty + w * 0.62];
    for i in 1..=10 {
        let u = i as f32 / 10.0;
        d.rt.pointer_move(x + (to[0] - x) * u, y + (to[1] - y) * u);
        d.frame(false);
    }
    assert!(d.see(|s| s.run_out().is_none()));
    d.rt.pointer_up(to[0], to[1]);
    d.run(150);
    assert!((arm_at(&d) - REST).abs() < 0.01);
    assert!(d.see(|s| s.side_over() && s.run_out().is_none()));
    assert!(steady_at(&d.turns(30), 0.0));
}
