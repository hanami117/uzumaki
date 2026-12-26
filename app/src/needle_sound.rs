//! What a record player itself sounds like, in vinyl mode (Settings → Playback → Record player
//! sounds): the needle landing, the groove before the music and between songs, the run-out groove
//! at the end of a side, and, if wanted, a little crackle under the music.
//!
//! Everything is made here, in code: there are no recordings. It plays on an output of its own,
//! over whatever plays the music (MusicKit or the local player), whose sound isn't touched.
//!
//! - `state/needle_sound.rs` says what the needle does (`Heard`), whenever that changes.
//! - `Director` decides what is heard of it, and when.
//! - `Surface` is the sound: the audio thread reads its `Dials`, which the "needle" thread sets.
//!
//! The output is open only while the needle is down. It is silent with `UZUMAKI_MUTE=1`, and while
//! the music is on an AirPlay speaker or a Chromecast (the sounds would come from this computer).

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use rodio::{ChannelCount, SampleRate, Sink, Source};

use crate::local::player::{DeviceOutput, Output, muted};

/// One turn at 33⅓, in seconds.
pub const TURN: f32 = 1.8;
/// How many times the run-out groove goes round before the arm is lifted; it fades over the last half.
const RUN_OUT_TURNS: u32 = 8;
/// How long that takes.
pub const RUN_OUT: Duration = Duration::from_millis(RUN_OUT_TURNS as u64 * 1800);

/// What the needle does.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Needle {
    /// It is off the record.
    #[default]
    Up,
    /// It is in a song's groove, `at` seconds into its `secs`.
    Groove {
        /// The record and its side: on another one the needle lands again.
        side: (u64, usize),
        at: f64,
        secs: f64,
        /// Song seconds in a second. 0: the music is still to come (loading).
        rate: f64,
    },
    /// It is in the groove after a side's last song.
    RunOut,
}

/// What the needle does, and how loud that is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    pub needle: Needle,
    /// Linear; 0: not at all.
    pub gain: f32,
    /// Crackle under the music too.
    pub crackle: bool,
}

impl Heard {
    /// Whether `next`, seen `later`, is only this one going on: nothing new to say.
    pub fn goes_on(&self, next: &Heard, later: Duration) -> bool {
        if (self.gain, self.crackle) != (next.gain, next.crackle) {
            return false;
        }
        match (&self.needle, &next.needle) {
            (Needle::Groove { side: a, at, secs: x, rate: r }, Needle::Groove { side: b, at: now, secs: y, rate: q }) => {
                (a, x, r) == (b, y, q) && (at + r * later.as_secs_f64() - now).abs() < 0.1
            }
            (a, b) => a == b,
        }
    }
}

/// The volume setting (0..1) as a gain: its middle is the level the sounds are made at, its end
/// four times that (12 dB).
pub fn loudness(setting: f32) -> f32 {
    (setting.clamp(0.0, 1.0) * 2.0).powi(2)
}

// ---- when -----------------------------------------------------------------------------------

/// Lifted for less than this it never left the record: players report a moment of "paused"
/// around a seek.
const LIFTED: Duration = Duration::from_millis(250);
/// The groove is heard for at most this long while the music doesn't come.
const WAITING: f32 = 12.0;

/// From 1 at `full` to 0 at `gone`, smoothly.
fn fade(x: f32, full: f32, gone: f32) -> f32 {
    let u = ((gone - x) / (gone - full)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// How much of the groove is heard `at` seconds into a song of `secs`: it is in the gap on either
/// side of it, and under the music's first and last moments.
fn gap(at: f64, secs: f64) -> f32 {
    let before = if secs > 0.0 { fade((secs - at) as f32, 0.3, 1.8) } else { 0.0 };
    fade(at as f32, 0.7, 2.0).max(before)
}

/// Turns what the needle does into what is heard now.
#[derive(Default)]
struct Director {
    heard: Heard,
    /// When `heard` was so.
    seen: Option<Instant>,
    landed: Option<Instant>,
    lifted: Option<Instant>,
    /// Since when the needle is in a groove without music.
    waiting: Option<Instant>,
    /// The side it was last on.
    side: Option<(u64, usize)>,
}

impl Director {
    /// Returns whether the needle lands.
    fn see(&mut self, now: Instant, heard: Heard) -> bool {
        let was = std::mem::replace(&mut self.heard, heard);
        self.seen = Some(now);
        if self.heard.needle == Needle::Up && was.needle != Needle::Up {
            self.lifted = Some(now);
        }
        let Needle::Groove { side, rate, .. } = self.heard.needle else {
            self.waiting = None;
            return false;
        };
        if rate > 0.0 {
            self.waiting = None;
        } else if self.waiting.is_none() {
            self.waiting = Some(now);
        }
        let same = self.side.replace(side) == Some(side);
        let stayed = match was.needle {
            Needle::Groove { .. } => true,
            Needle::Up => self.lifted.is_some_and(|t| now.saturating_duration_since(t) < LIFTED),
            Needle::RunOut => false,
        };
        let lands = !(same && stayed);
        if lands {
            self.landed = Some(now);
        }
        lands
    }

    /// Something to try the volume with, while the needle is off the record.
    fn sample(&mut self, now: Instant, gain: f32) {
        self.heard.gain = gain;
        self.landed = Some(now);
    }

    fn since(t: Option<Instant>, now: Instant) -> f32 {
        t.map_or(f32::INFINITY, |t| now.saturating_duration_since(t).as_secs_f32())
    }

    /// How much of the groove is heard, and of the crackle under the music (0..1 each).
    fn levels(&self, now: Instant) -> (f32, f32) {
        let landed = fade(Self::since(self.landed, now), 0.9, 2.2);
        match self.heard.needle {
            Needle::Up if self.sampling(now) => (landed, 0.0),
            // (The run-out groove has a level of its own: `Surface`.)
            Needle::Up | Needle::RunOut => (0.0, 0.0),
            Needle::Groove { at, secs, rate, .. } => {
                let groove = if rate > 0.0 {
                    gap(at + rate * f64::from(Self::since(self.seen, now)), secs)
                } else {
                    fade(Self::since(self.waiting, now), WAITING - 2.0, WAITING)
                };
                (groove.max(landed), if self.heard.crackle { 1.0 } else { 0.0 })
            }
        }
    }

    /// A sample plays: it landed after the needle was lifted.
    fn sampling(&self, now: Instant) -> bool {
        self.heard.needle == Needle::Up
            && self.landed.is_some_and(|t| self.lifted.is_none_or(|l| t > l))
            && Self::since(self.landed, now) < 2.5
    }

    /// Whether the output is needed.
    fn audible(&self, now: Instant) -> bool {
        self.heard.gain > 0.0 && (self.heard.needle != Needle::Up || self.sampling(now))
    }

    /// How long until `levels` may be others.
    fn next(&self, now: Instant) -> Duration {
        let steady = match self.heard.needle {
            Needle::Up => !self.sampling(now),
            Needle::RunOut => true,
            Needle::Groove { rate, .. } => rate > 0.0 && self.levels(now).0 == 0.0,
        };
        match self.heard.needle {
            _ if !steady => Duration::from_millis(50),
            Needle::Groove { at, secs, rate, .. } if secs > 0.0 => {
                let to_gap = (secs - 1.8 - at) / rate - f64::from(Self::since(self.seen, now));
                Duration::from_secs_f64(to_gap.clamp(0.05, 2.0))
            }
            _ => Duration::from_secs(2),
        }
    }
}

// ---- the thread -----------------------------------------------------------------------------

enum Cmd {
    Now(Heard),
    Sample(f32),
}

/// Handle to the "needle" thread.
pub struct NeedlePlayer(Sender<Cmd>);

impl NeedlePlayer {
    /// None with `UZUMAKI_MUTE=1`. The thread sleeps, and opens no output, until the needle lands.
    pub fn spawn() -> Option<Self> {
        if muted() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("needle".into()).spawn(move || run(rx, DeviceOutput::default())).ok()?;
        Some(Self(tx))
    }

    pub fn now(&self, heard: Heard) {
        let _ = self.0.send(Cmd::Now(heard));
    }

    /// The needle lands once, to hear how loud it is.
    pub fn sample(&self, gain: f32) {
        let _ = self.0.send(Cmd::Sample(gain));
    }
}

/// The output closes this long after the last sound.
const LINGER: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 3000 });
/// After an output couldn't be opened, the next try.
const RETRY: Duration = Duration::from_secs(5);
/// How often the system's default device is looked at.
const DEVICE: Duration = Duration::from_secs(2);

fn run(rx: mpsc::Receiver<Cmd>, mut output: impl Output) {
    let dials = Arc::new(Dials::default());
    let mut director = Director::default();
    let mut sink: Option<Sink> = None;
    let mut heard_last = Instant::now();
    let mut device_seen = Instant::now();
    let mut failed: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let cmd = if sink.is_none() && !director.audible(now) {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(director.next(now))
        };
        let now = Instant::now();
        let lands = match cmd {
            Ok(Cmd::Now(heard)) => director.see(now, heard),
            Ok(Cmd::Sample(gain)) => {
                director.sample(now, gain);
                true
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if director.audible(now) {
            heard_last = now;
            if sink.is_some() && now.duration_since(device_seen) > DEVICE {
                device_seen = now;
                if output.moved() {
                    sink = None; // headphones plugged in, say: on to the new device
                }
            }
            if sink.is_none() && failed.is_none_or(|t| now.duration_since(t) > RETRY) {
                // Set first: what it starts with is what is heard now.
                director.set(&dials, now);
                match output.sink() {
                    Ok(s) => {
                        s.append(Surface::new(dials.clone(), seed()));
                        (sink, failed, device_seen) = (Some(s), None, now);
                    }
                    Err(e) => {
                        eprintln!("uzumaki: record player sounds: {e}");
                        failed = Some(now);
                    }
                }
            }
            if lands && sink.is_some() {
                dials.lands.fetch_add(1, Ordering::Release);
            }
        } else if sink.is_some() && now.duration_since(heard_last) > LINGER {
            sink = None;
            output.close();
        }
        director.set(&dials, now);
    }
}

impl Director {
    fn set(&self, dials: &Dials, now: Instant) {
        let (groove, crackle) = self.levels(now);
        dials.gain.set(self.heard.gain);
        dials.groove.set(groove);
        dials.crackle.set(crackle);
        dials.run_out.store(u32::from(self.heard.needle == Needle::RunOut), Ordering::Release);
    }
}

/// Another crackle every time.
fn seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
}

// ---- the sound ------------------------------------------------------------------------------

/// A number the audio thread reads while another one sets it.
#[derive(Default)]
struct Dial(AtomicU32);

impl Dial {
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

#[derive(Default)]
struct Dials {
    gain: Dial,
    groove: Dial,
    crackle: Dial,
    /// Counts the times the needle landed.
    lands: AtomicU32,
    /// 1 while it is in the run-out groove.
    run_out: AtomicU32,
}

const RATE: u32 = 48_000;
/// Frames between two looks at the dials.
const BLOCK: u32 = 256;

/// Random numbers (xorshift64*).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    /// 0..1.
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }
    /// -1..1.
    fn white(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

/// A two-pole filter: what is below its frequency, and what is around it.
#[derive(Clone, Copy)]
struct Filter {
    a: [f32; 3],
    k: f32,
    s: [f32; 2],
}

impl Filter {
    fn new(hz: f32, q: f32) -> Filter {
        let (g, k) = ((std::f32::consts::PI * hz / RATE as f32).tan(), 1.0 / q);
        let a = 1.0 / (1.0 + g * (g + k));
        Filter { a: [a, g * a, g * g * a], k, s: [0.0; 2] }
    }

    /// (low, band)
    fn run(&mut self, x: f32) -> (f32, f32) {
        let v3 = x - self.s[1];
        let band = self.a[0] * self.s[0] + self.a[1] * v3;
        let low = self.s[1] + self.a[1] * self.s[0] + self.a[2] * v3;
        self.s = [2.0 * band - self.s[0], 2.0 * low - self.s[1]];
        (low, band * self.k)
    }
}

/// One channel of the groove: its hiss, and the filters the crackle rings in.
struct Channel {
    pink: [f32; 3],
    hiss: Filter,
    low: Filter,
    tick: Filter,
    pop: Filter,
}

impl Channel {
    fn new() -> Channel {
        Channel {
            pink: [0.0; 3],
            hiss: Filter::new(6500.0, 0.6),
            low: Filter::new(110.0, 0.7),
            tick: Filter::new(3400.0, 0.9),
            pop: Filter::new(1100.0, 0.7),
        }
    }

    /// Pink noise without its lowest and highest part.
    fn hiss(&mut self, white: f32) -> f32 {
        let b = &mut self.pink;
        b[0] = 0.99765 * b[0] + white * 0.099_046;
        b[1] = 0.963 * b[1] + white * 0.296_516_4;
        b[2] = 0.57 * b[2] + white * 1.052_691_3;
        let pink = b[0] + b[1] + b[2] + white * 0.1848;
        let x = self.hiss.run(pink).0;
        x - self.low.run(x).0
    }

    /// `tick` and `pop` are clicks (a single sample each, or 0) into a high and a low filter.
    fn click(&mut self, tick: f32, pop: f32) -> f32 {
        self.tick.run(tick).1 + self.pop.run(pop).1
    }
}

/// A speck of dust, heard once a turn until the needle has pushed it out of the groove.
#[derive(Clone, Copy)]
struct Speck {
    /// Where on the turn it is (frames), and how many more times it is heard.
    at: u32,
    turns: u32,
    loud: f32,
    side: f32,
}

// Levels at gain 1 (the tests measure them).
const HISS: f32 = 0.0026;
const RUMBLE: f32 = 0.07;
const CLICK: f32 = 0.11;
const THUMP: f32 = 0.11;
/// Clicks a second.
const DUST: f32 = 7.0;

/// The sound of the needle, for as long as anyone listens.
struct Surface {
    dials: Arc<Dials>,
    rng: Rng,
    channels: [Channel; 2],
    rumble: Filter,
    specks: [Speck; 4],
    /// The dials, as they are now: they turn, they don't jump.
    gain: f32,
    groove: f32,
    crackle: f32,
    /// Frames into the turn, and into the block.
    turn: u32,
    block: u32,
    lands: u32,
    /// Frames since the needle landed.
    landed: Option<u32>,
    thump_phase: f32,
    scrape: Filter,
    /// Frames into the run-out groove, and how much of it is heard (it stops within a moment).
    run_out: Option<u32>,
    run_out_on: f32,
    /// The right channel's sample, next.
    right: Option<f32>,
}

const TURN_FRAMES: u32 = (TURN * RATE as f32) as u32;

impl Surface {
    fn new(dials: Arc<Dials>, seed: u64) -> Surface {
        let mut rng = Rng::new(seed);
        let specks = std::array::from_fn(|_| Self::speck(&mut rng));
        Surface {
            rng,
            channels: [Channel::new(), Channel::new()],
            rumble: Filter::new(38.0, 0.9),
            specks,
            gain: dials.gain.get(),
            groove: 0.0,
            crackle: 0.0,
            turn: 0,
            block: 0,
            lands: dials.lands.load(Ordering::Acquire),
            landed: None,
            thump_phase: 0.0,
            scrape: Filter::new(900.0, 0.7),
            run_out: None,
            run_out_on: 0.0,
            right: None,
            dials,
        }
    }

    fn speck(rng: &mut Rng) -> Speck {
        let at = (rng.unit() * TURN_FRAMES as f32) as u32;
        Speck { at, turns: 2 + (rng.unit() * 6.0) as u32, loud: 0.15 + 0.35 * rng.unit(), side: rng.white() }
    }

    /// Every `BLOCK` frames: what the dials ask for that starts by itself.
    fn look(&mut self) {
        let lands = self.dials.lands.load(Ordering::Acquire);
        if lands != self.lands {
            self.lands = lands;
            (self.landed, self.thump_phase) = (Some(0), 0.0);
        }
        let run_out = self.dials.run_out.load(Ordering::Acquire) != 0;
        if run_out && self.run_out.is_none() {
            // It is heard first half a turn after the last song.
            self.run_out = Some(TURN_FRAMES / 2);
        } else if !run_out && self.run_out_on < 1e-3 {
            self.run_out = None;
        }
    }

    /// The needle meets the record: a soft thump, a knock and a scrape, and once more, less, as
    /// it settles.
    fn thump(&mut self, frame: u32) -> f32 {
        let t = frame as f32 / RATE as f32;
        let die = |t: f32, secs: f32| if t < 0.0 { 0.0 } else { (t / 0.002).min(1.0) * (-t / secs).exp() };
        self.thump_phase = (self.thump_phase + (52.0 + 60.0 * (-t / 0.02).exp()) / RATE as f32).fract();
        let body = (self.thump_phase * TAU).sin() * (die(t, 0.06) + 0.35 * die(t - 0.11, 0.05));
        let knock = (t * 165.0 * TAU).sin() * die(t, 0.018) * 0.55;
        let white = self.rng.white();
        let scrape = self.scrape.run(white).0 * die(t, 0.045) * 0.6;
        THUMP * (body + knock + scrape)
    }

    fn frame(&mut self) -> [f32; 2] {
        if self.block == 0 {
            self.look();
            self.block = BLOCK;
        }
        self.block -= 1;
        // The dials' values, within a moment.
        let near = |v: &mut f32, to: f32, secs: f32| *v += (to - *v) / (secs * RATE as f32);
        near(&mut self.gain, self.dials.gain.get(), 0.02);
        near(&mut self.groove, self.dials.groove.get(), 0.04);
        near(&mut self.crackle, self.dials.crackle.get(), 0.04);
        near(&mut self.run_out_on, self.dials.run_out.load(Ordering::Relaxed) as f32, 0.02);

        self.turn = (self.turn + 1) % TURN_FRAMES;
        let mut run_out = 0.0; // how loud its groove is
        let (mut tick, mut pop, mut side) = (0.0, 0.0, 0.0);
        let mut low = 0.0;
        if let Some(at) = self.run_out {
            let (turns, frame) = (at / TURN_FRAMES, at % TURN_FRAMES);
            let left = 1.0 - (at as f32 / TURN_FRAMES as f32) / RUN_OUT_TURNS as f32;
            run_out = (left * 2.0).clamp(0.0, 1.0) * self.run_out_on;
            if (1..RUN_OUT_TURNS).contains(&turns) {
                // The groove closes on itself: the needle jumps over the join, once a turn.
                if frame == 0 {
                    (tick, pop) = (0.8 * run_out, 3.2 * run_out);
                } else if frame == TURN_FRAMES / 11 {
                    (tick, side) = (0.7 * run_out, 0.4);
                }
                let t = frame as f32 / RATE as f32;
                if t < 0.4 {
                    low = (t * 68.0 * TAU).sin() * (t / 0.003).min(1.0) * (-t / 0.045).exp() * 0.05 * run_out;
                }
            }
            self.run_out = Some(at.saturating_add(1));
        }
        let groove = self.groove.max(run_out);
        let dust = groove.max(self.crackle * 1.8);
        let mut thump = 0.0;
        let mut settling = 0.0;
        if let Some(frame) = self.landed {
            thump = self.thump(frame);
            settling = 5.0 * (-(frame as f32) / (0.15 * RATE as f32)).exp();
            if frame == 0 {
                pop += 1.6;
            }
            self.landed = (frame < RATE).then_some(frame + 1);
        }
        if dust.max(thump.abs()).max(low.abs()) < 1e-5 {
            return [0.0; 2]; // nothing to hear, so nothing to work out
        }

        if self.rng.unit() < DUST * (1.0 + settling) / RATE as f32 {
            // Many small clicks and a few large ones, somewhere between the speakers.
            let loud = 0.10 + 0.9 * self.rng.unit().powi(6);
            let deep = self.rng.unit();
            tick += loud * dust * (1.0 - deep);
            pop += loud * dust * deep * 1.4;
            side = self.rng.white() * 0.8;
        }
        for speck in &mut self.specks {
            if speck.at == self.turn {
                tick += speck.loud * dust * (0.7 + 0.6 * self.rng.unit());
                side = speck.side;
                speck.turns -= 1;
                if speck.turns == 0 {
                    *speck = Self::speck(&mut self.rng);
                }
            }
        }
        if self.rng.unit() < 0.5 {
            (tick, pop) = (-tick, -pop);
        }
        // The hiss swells a little with every turn.
        let swell = 1.0 + 0.15 * (self.turn as f32 / TURN_FRAMES as f32 * TAU).sin();
        let white = self.rng.white();
        let middle = self.rng.white();
        let deep = self.rumble.run(white).0 * RUMBLE * groove + thump + low;
        let under = 0.4 * self.crackle;
        std::array::from_fn(|i| {
            let ch = &mut self.channels[i];
            let own = self.rng.white();
            let hiss = ch.hiss(0.6 * middle + 0.8 * own) * HISS * swell * groove.max(under);
            let pan = 1.0 + if i == 0 { -side } else { side };
            self.gain * (deep + hiss + CLICK * ch.click(tick * pan, pop * pan))
        })
    }
}

impl Iterator for Surface {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.right.take() {
            return Some(right);
        }
        let [left, right] = self.frame();
        self.right = Some(right);
        Some(left)
    }
}

impl Source for Surface {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        2
    }
    fn sample_rate(&self) -> SampleRate {
        RATE
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
#[path = "needle_sound_tests.rs"]
mod tests;
