//! Sound for local files (Settings → Sound): the settings, the 10-band equalizer and the
//! parameters the audio thread reads.
//!
//! - [`Sound`] is what Settings stores. Only files on this computer are affected: Apple Music
//!   songs play inside the bridge and never pass through here.
//! - [`Shared`] holds what the audio thread follows while a song plays (EQ gains, speed) as
//!   atomics plus a version counter: the player thread writes the values, then bumps the
//!   version; the audio thread looks at the version at each block start and only then reads the
//!   values and recomputes its filter coefficients. No locks, no allocation on the audio thread.
//! - [`Eq`] is ten RBJ peaking biquads (31 Hz … 16 kHz), direct form I per channel. All bands
//!   flat (or the switch off) is a bypass: the samples come out bit for bit as they went in.
//!   Boosts take headroom first (the whole signal goes down by the curve's highest point), so the EQ
//!   never pushes a full-scale song into clipping.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// The bands' centre frequencies (Hz).
pub const BANDS: [f32; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// Short labels for the sliders.
pub const BAND_LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
/// One octave apart: Q √2 makes neighbouring bands meet about 3 dB down.
const Q: f32 = std::f32::consts::SQRT_2;
/// Band gains are kept within ± this (dB).
pub const MAX_DB: f32 = 12.0;
/// ReplayGain's preamp range (dB).
pub const MAX_PREAMP: f32 = 12.0;
/// Crossfade range (seconds); 0 is off.
pub const MAX_CROSSFADE: f32 = 12.0;
/// Speed range.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 2.0;

/// Which ReplayGain value a file plays at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RgMode {
    /// Files play as they are (the default: see `Sound::default`).
    #[default]
    Off,
    /// Every song at the same loudness.
    Track,
    /// An album played in order keeps its own dynamics (album gain); anything else plays at
    /// track gain.
    Album,
}

impl RgMode {
    pub const ALL: [RgMode; 3] = [RgMode::Off, RgMode::Track, RgMode::Album];
    pub fn label(self) -> &'static str {
        match self {
            RgMode::Off => "Off",
            RgMode::Track => "Track",
            RgMode::Album => "Album",
        }
    }
}

/// Equalizer presets; `Custom` is the user's own sliders (`Sound::eq_custom`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    #[default]
    Flat,
    BassBoost,
    Treble,
    Vocal,
    Loudness,
    Rock,
    Electronic,
    Acoustic,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 9] = [
        Preset::Flat,
        Preset::BassBoost,
        Preset::Treble,
        Preset::Vocal,
        Preset::Loudness,
        Preset::Rock,
        Preset::Electronic,
        Preset::Acoustic,
        Preset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Flat => "Flat",
            Preset::BassBoost => "Bass boost",
            Preset::Treble => "Treble",
            Preset::Vocal => "Vocal",
            Preset::Loudness => "Loudness",
            Preset::Rock => "Rock",
            Preset::Electronic => "Electronic",
            Preset::Acoustic => "Acoustic",
            Preset::Custom => "Custom",
        }
    }

    /// The name `uzu eq` takes ("bass-boost").
    pub fn id(self) -> &'static str {
        match self {
            Preset::Flat => "flat",
            Preset::BassBoost => "bass-boost",
            Preset::Treble => "treble",
            Preset::Vocal => "vocal",
            Preset::Loudness => "loudness",
            Preset::Rock => "rock",
            Preset::Electronic => "electronic",
            Preset::Acoustic => "acoustic",
            Preset::Custom => "custom",
        }
    }

    /// `id` back to a preset; spaces, dashes, underscores and case don't matter.
    pub fn from_id(s: &str) -> Option<Preset> {
        let k: String = s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        Preset::ALL.into_iter().find(|p| p.id().replace('-', "") == k)
    }

    /// The band gains (dB) of a built-in preset; `Custom` has none of its own.
    pub fn gains(self) -> Option<[f32; 10]> {
        Some(match self {
            Preset::Flat => [0.0; 10],
            Preset::BassBoost => [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            Preset::Treble => [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 2.0, 4.0, 5.0, 6.0],
            Preset::Vocal => [-2.0, -2.0, -1.0, 0.5, 2.5, 3.5, 3.0, 1.5, 0.0, -1.0],
            Preset::Loudness => [6.0, 4.5, 2.0, 0.0, -1.0, -1.0, 0.0, 1.5, 4.0, 5.0],
            Preset::Rock => [4.5, 3.5, 2.0, 0.5, -1.0, -0.5, 1.0, 2.5, 3.5, 4.0],
            Preset::Electronic => [5.0, 4.0, 1.5, 0.0, -1.5, 1.0, 0.5, 1.5, 4.0, 4.5],
            Preset::Acoustic => [3.0, 2.5, 1.5, 0.5, 1.0, 1.0, 2.0, 2.5, 2.0, 1.0],
            Preset::Custom => return None,
        })
    }
}

/// Settings → Sound. Applies to files on this computer only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    /// Off by default: an upgrade sounds exactly as before, and Apple Music songs in the same
    /// queue are never normalised (MusicKit on the web has no Sound Check), so ReplayGain makes
    /// files quieter than the Apple songs around them. Files without tags always play as they are.
    pub replaygain: RgMode,
    /// dB added to the ReplayGain value (−12 … +12). Files without tags don't get it.
    pub rg_preamp: f32,
    /// Never raise a song above its peak (the tag's): no clipping from a positive gain or preamp.
    pub rg_clip_guard: bool,
    pub eq: bool,
    pub eq_preset: Preset,
    /// The Custom preset's bands (dB); moving a slider switches to Custom from the preset shown.
    pub eq_custom: [f32; 10],
    /// Seconds two consecutive files overlap (0 = off, up to 12).
    pub crossfade: f32,
    /// The next file is opened ahead and follows without a gap (any format).
    pub gapless: bool,
    /// Playback speed (0.5 … 2). Simple resampling: the pitch moves with the speed.
    pub speed: f32,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            replaygain: RgMode::Off,
            rg_preamp: 0.0,
            rg_clip_guard: true,
            eq: false,
            eq_preset: Preset::Flat,
            eq_custom: [0.0; 10],
            crossfade: 0.0,
            gapless: true,
            speed: 1.0,
        }
    }
}

impl Sound {
    /// The bands in effect, flat while the EQ is off.
    pub fn eq_gains(&self) -> [f32; 10] {
        if !self.eq {
            return [0.0; 10];
        }
        self.eq_preset.gains().unwrap_or(self.eq_custom).map(|g| g.clamp(-MAX_DB, MAX_DB))
    }

    /// The bands the sliders show (the preset's, or Custom's).
    pub fn shown_gains(&self) -> [f32; 10] {
        self.eq_preset.gains().unwrap_or(self.eq_custom)
    }

    /// Values from a hand-edited settings file, brought into range.
    pub fn clamped(mut self) -> Self {
        let fix = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        self.rg_preamp = fix(self.rg_preamp, -MAX_PREAMP, MAX_PREAMP, 0.0);
        self.crossfade = fix(self.crossfade, 0.0, MAX_CROSSFADE, 0.0);
        self.speed = fix(self.speed, MIN_SPEED, MAX_SPEED, 1.0);
        self.eq_custom = self.eq_custom.map(|g| fix(g, -MAX_DB, MAX_DB, 0.0));
        self
    }

    /// The speed as a short label ("1.25×").
    pub fn speed_label(speed: f32) -> String {
        let s = format!("{speed:.2}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("{s}×")
    }
}

/// ReplayGain values of a file (dB and linear peaks), as its tags give them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RgTags {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

/// The linear gain a file plays at. `in_album`: the queue plays its album in order.
/// Files without the value asked for fall back to the other one; with neither they play as
/// they are (no preamp either: an untagged file isn't made louder or quieter).
pub fn rg_gain(tags: &RgTags, s: &Sound, in_album: bool) -> f32 {
    let (gain, peak) = match s.replaygain {
        RgMode::Off => return 1.0,
        RgMode::Album if in_album => match tags.album_gain {
            Some(g) => (g, tags.album_peak.or(tags.track_peak)),
            None => (match tags.track_gain { Some(g) => g, None => return 1.0 }, tags.track_peak),
        },
        _ => match (tags.track_gain, tags.album_gain) {
            (Some(g), _) => (g, tags.track_peak),
            (None, Some(g)) => (g, tags.album_peak),
            (None, None) => return 1.0,
        },
    };
    let mut lin = db_to_lin(gain + s.rg_preamp);
    if s.rg_clip_guard {
        if let Some(p) = peak.filter(|p| *p > 0.0 && p.is_finite()) {
            lin = lin.min(1.0 / p);
        }
    }
    if lin.is_finite() { lin.clamp(0.0, 16.0) } else { 1.0 }
}

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// What the audio thread follows while a song plays. One per player, shared by every chain.
#[derive(Default)]
pub struct Shared {
    /// EQ band gains (dB, f32 bits).
    gains: [AtomicU32; 10],
    /// Speed (f32 bits; 0 means 1).
    speed: AtomicU32,
    /// Bumped after every change, read at block starts.
    version: AtomicU64,
    /// Tests: count the coefficient recomputes.
    #[cfg(test)]
    pub recomputes: AtomicU64,
    /// Any band not flat (so a chain can skip the EQ without reading the gains).
    eq_on: AtomicBool,
}

impl Shared {
    pub fn new(s: &Sound) -> Self {
        let sh = Self::default();
        sh.set(s);
        sh
    }

    /// Takes new settings; the audio thread picks them up at its next block (~20 ms).
    pub fn set(&self, s: &Sound) {
        let g = s.eq_gains();
        for (a, v) in self.gains.iter().zip(g) {
            a.store(v.to_bits(), Ordering::Relaxed);
        }
        self.eq_on.store(g.iter().any(|v| *v != 0.0), Ordering::Relaxed);
        self.speed.store(s.speed.clamp(MIN_SPEED, MAX_SPEED).to_bits(), Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn speed(&self) -> f32 {
        let v = f32::from_bits(self.speed.load(Ordering::Relaxed));
        if v > 0.0 { v } else { 1.0 }
    }

    fn gains(&self) -> [f32; 10] {
        std::array::from_fn(|i| f32::from_bits(self.gains[i].load(Ordering::Relaxed)))
    }

    fn eq_on(&self) -> bool {
        self.eq_on.load(Ordering::Relaxed)
    }
}

/// One biquad's coefficients, normalised (a0 = 1).
#[derive(Clone, Copy, Debug, Default)]
struct Coef {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coef {
    /// RBJ cookbook peaking EQ.
    fn peaking(f: f32, db: f32, rate: f32) -> Coef {
        let a = 10f32.powf(db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * f / rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * Q);
        let a0 = 1.0 + alpha / a;
        Coef {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }
}

/// The highest gain (linear) of the bands together, over 64 frequencies from 20 Hz to 20 kHz
/// (or 0.45 × the rate). A few µs; only when the settings change.
fn peak_gain(coef: &[Coef], rate: f32) -> f32 {
    let top = 20000f32.min(rate * 0.45);
    let mut best = 0f32;
    for i in 0..64 {
        let f = 20.0 * (top / 20.0).powf(i as f32 / 63.0);
        let w = 2.0 * std::f32::consts::PI * f / rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let mut mag = 1f32;
        for c in coef {
            // H(z) at z = e^{jw}: (b0 + b1 z^-1 + b2 z^-2) / (1 + a1 z^-1 + a2 z^-2)
            let (nr, ni) = (c.b0 + c.b1 * c1 + c.b2 * c2, -(c.b1 * s1 + c.b2 * s2));
            let (dr, di) = (1.0 + c.a1 * c1 + c.a2 * c2, -(c.a1 * s1 + c.a2 * s2));
            mag *= ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt();
        }
        best = best.max(mag);
    }
    best
}

/// The equalizer for one stream: coefficients of the bands in use and a state per band and
/// channel. Allocates once (for the channel count) when made, never while it runs.
pub struct Eq {
    coef: [Coef; 10],
    /// How many entries of `coef` are in use (bands at 0 dB, or above ~Nyquist, are left out).
    used: usize,
    /// Multiplier before the bands: the largest boost taken off first.
    headroom: f32,
    /// x1, x2, y1, y2 for each (channel, band in use).
    state: Vec<[f32; 4]>,
    channels: usize,
    rate: u32,
    /// The version of `Shared` the coefficients were made from (u64::MAX: never).
    seen: u64,
    on: bool,
}

impl Eq {
    pub fn new(channels: u16, rate: u32) -> Self {
        let channels = usize::from(channels.max(1));
        Self { coef: [Coef::default(); 10], used: 0, headroom: 1.0, state: vec![[0.0; 4]; channels * 10], channels, rate, seen: u64::MAX, on: false }
    }

    /// At a block start: follows `shared` if it changed (or the stream's format did).
    pub fn refresh(&mut self, shared: &Shared, channels: u16, rate: u32) {
        let v = shared.version();
        let channels = usize::from(channels.max(1));
        if v == self.seen && channels == self.channels && rate == self.rate {
            return;
        }
        self.seen = v;
        if channels != self.channels {
            // A new layout: start from silence (the only allocation, and only on a format change).
            self.channels = channels;
            self.state = vec![[0.0; 4]; channels * 10];
        }
        self.rate = rate;
        self.on = shared.eq_on();
        #[cfg(test)]
        shared.recomputes.fetch_add(1, Ordering::Relaxed);
        if !self.on {
            self.used = 0;
            return;
        }
        let gains = shared.gains();
        self.set_gains(&gains);
    }

    fn set_gains(&mut self, gains: &[f32; 10]) {
        let rate = self.rate.max(1) as f32;
        let old_used = self.used;
        let mut used = 0;
        for (f, g) in BANDS.iter().zip(gains) {
            if *g == 0.0 || *f >= rate * 0.45 {
                continue;
            }
            self.coef[used] = Coef::peaking(*f, *g, rate);
            used += 1;
        }
        // Different bands in use: their states don't belong to the new slots.
        if used != old_used {
            self.state.iter_mut().for_each(|s| *s = [0.0; 4]);
        }
        self.used = used;
        self.on = used > 0;
        // Neighbouring boosts add up (Bass boost peaks above its largest band): the headroom is
        // the whole curve's highest point, never below 0 dB.
        self.headroom = 1.0 / peak_gain(&self.coef[..used], rate).max(1.0);
    }

    /// Whether the samples pass untouched.
    pub fn bypassed(&self) -> bool {
        !self.on || self.used == 0
    }

    /// One sample of channel `ch`.
    #[inline]
    pub fn process(&mut self, ch: usize, x: f32) -> f32 {
        if self.bypassed() {
            return x;
        }
        let base = ch.min(self.channels - 1) * 10;
        let mut v = x * self.headroom;
        for (c, s) in self.coef[..self.used].iter().zip(&mut self.state[base..base + self.used]) {
            let y = c.b0 * v + c.b1 * s[0] + c.b2 * s[1] - c.a1 * s[2] - c.a2 * s[3];
            // Flush denormals (a long silence would otherwise decay into them, which is slow).
            let y = y + 1e-18 - 1e-18;
            s[1] = s[0];
            s[0] = v;
            s[3] = s[2];
            s[2] = y;
            v = y;
        }
        v
    }

    /// After a seek: the old place's tails don't belong to the new one.
    pub fn reset(&mut self) {
        self.state.iter_mut().for_each(|s| *s = [0.0; 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn run(eq: &mut Eq, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&v| eq.process(0, v)).collect()
    }

    fn shared_with(gains: [f32; 10]) -> Shared {
        Shared::new(&Sound { eq: true, eq_preset: Preset::Custom, eq_custom: gains, ..Sound::default() })
    }

    #[test]
    fn flat_or_off_is_bit_exact() {
        let x = sine(48000, 440.0, 0.2, 0.9);
        for s in [Sound::default(), Sound { eq: true, ..Sound::default() }, Sound { eq: false, eq_preset: Preset::BassBoost, ..Sound::default() }] {
            let mut eq = Eq::new(1, 48000);
            eq.refresh(&Shared::new(&s), 1, 48000);
            assert!(eq.bypassed());
            assert_eq!(run(&mut eq, &x), x);
        }
    }

    #[test]
    fn a_band_boosts_its_frequency_and_leaves_others_alone() {
        let mut g = [0.0; 10];
        g[5] = 6.0; // 1 kHz
        let sh = shared_with(g);
        let mut eq = Eq::new(1, 48000);
        eq.refresh(&sh, 1, 48000);
        // Headroom takes the 6 dB off everything, the band puts it back at 1 kHz.
        let at = |hz: f32, eq: &mut Eq| {
            eq.reset();
            let x = sine(48000, hz, 0.5, 0.25);
            let y = run(eq, &x);
            20.0 * (rms(&y[4800..]) / rms(&x[4800..])).log10()
        };
        let centre = at(1000.0, &mut eq);
        let far = at(60.0, &mut eq);
        assert!(centre.abs() < 0.2, "1 kHz comes out at its level: {centre} dB");
        assert!((far + 6.0).abs() < 0.3, "far away it's the headroom: {far} dB");
    }

    #[test]
    fn a_cut_lowers_its_band_without_headroom() {
        let mut g = [0.0; 10];
        g[0] = -12.0;
        let sh = shared_with(g);
        let mut eq = Eq::new(1, 44100);
        eq.refresh(&sh, 1, 44100);
        let x = sine(44100, 31.0, 1.0, 0.5);
        let y = run(&mut eq, &x);
        let db = 20.0 * (rms(&y[22050..]) / rms(&x[22050..])).log10();
        assert!((db + 12.0).abs() < 0.5, "{db}");
        let x = sine(44100, 4000.0, 0.3, 0.5);
        let y = run(&mut eq, &x);
        let db = 20.0 * (rms(&y[4410..]) / rms(&x[4410..])).log10();
        assert!(db.abs() < 0.1, "4 kHz untouched: {db}");
    }

    #[test]
    fn boosts_never_clip_a_full_scale_sine() {
        for p in Preset::ALL.into_iter().filter(|p| *p != Preset::Custom) {
            let sh = Shared::new(&Sound { eq: true, eq_preset: p, ..Sound::default() });
            let mut eq = Eq::new(1, 48000);
            eq.refresh(&sh, 1, 48000);
            for hz in [31.0, 62.0, 100.0, 1000.0, 8000.0, 16000.0] {
                eq.reset();
                let y = run(&mut eq, &sine(48000, hz, 0.3, 1.0));
                let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
                assert!(peak <= 1.01, "{p:?} at {hz} Hz: peak {peak}");
            }
        }
    }

    #[test]
    fn version_counter_gates_recomputes() {
        let sh = Shared::new(&Sound::default());
        let mut eq = Eq::new(2, 48000);
        eq.refresh(&sh, 2, 48000);
        eq.refresh(&sh, 2, 48000);
        assert_eq!(sh.recomputes.load(Ordering::Relaxed), 1);
        sh.set(&Sound { eq: true, eq_preset: Preset::Rock, ..Sound::default() });
        eq.refresh(&sh, 2, 48000);
        assert!(!eq.bypassed());
        assert_eq!(sh.recomputes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn bands_above_nyquist_are_left_out() {
        let sh = Shared::new(&Sound { eq: true, eq_preset: Preset::Treble, ..Sound::default() });
        let mut eq = Eq::new(1, 22050);
        eq.refresh(&sh, 1, 22050);
        // 8 and 16 kHz are above 0.45 × 22.05 kHz; the stable rest still runs.
        let y = run(&mut eq, &sine(22050, 3000.0, 0.5, 0.5));
        assert!(y.iter().all(|v| v.is_finite() && v.abs() < 1.0));
    }

    #[test]
    fn replaygain_modes_preamp_and_clip_guard() {
        let tags = RgTags { track_gain: Some(-6.0), track_peak: Some(0.9), album_gain: Some(-3.0), album_peak: Some(0.98) };
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let s = |replaygain, rg_preamp, rg_clip_guard| Sound { replaygain, rg_preamp, rg_clip_guard, ..Sound::default() };
        assert_eq!(rg_gain(&tags, &s(RgMode::Off, 6.0, true), true), 1.0);
        assert!(near(rg_gain(&tags, &s(RgMode::Track, 0.0, true), true), db_to_lin(-6.0)));
        assert!(near(rg_gain(&tags, &s(RgMode::Album, 0.0, true), true), db_to_lin(-3.0)));
        assert!(near(rg_gain(&tags, &s(RgMode::Album, 0.0, true), false), db_to_lin(-6.0)), "album mode out of album order: track gain");
        // +12 dB preamp: -6 + 12 = +6 dB (×2), but the peak 0.9 allows only ×1.11.
        assert!(near(rg_gain(&tags, &s(RgMode::Track, 12.0, true), false), 1.0 / 0.9));
        assert!(near(rg_gain(&tags, &s(RgMode::Track, 12.0, false), false), db_to_lin(6.0)));
        // Untagged: as it is, preamp or not.
        assert_eq!(rg_gain(&RgTags::default(), &s(RgMode::Track, 6.0, true), false), 1.0);
        // Only an album value: track mode uses it.
        let album_only = RgTags { album_gain: Some(-4.0), ..RgTags::default() };
        assert!(near(rg_gain(&album_only, &s(RgMode::Track, 0.0, true), false), db_to_lin(-4.0)));
    }

    #[test]
    fn presets_by_name_and_clamping() {
        assert_eq!(Preset::from_id("Bass boost"), Some(Preset::BassBoost));
        assert_eq!(Preset::from_id("bass-boost"), Some(Preset::BassBoost));
        assert_eq!(Preset::from_id("nope"), None);
        let s = Sound { speed: 9.0, crossfade: -1.0, rg_preamp: f32::NAN, eq_custom: [40.0; 10], ..Sound::default() }.clamped();
        assert_eq!((s.speed, s.crossfade, s.rg_preamp, s.eq_custom[0]), (MAX_SPEED, 0.0, 0.0, MAX_DB));
        assert_eq!(Sound::speed_label(1.25), "1.25×");
        assert_eq!(Sound::speed_label(1.0), "1×");
        assert_eq!(Sound::speed_label(0.5), "0.5×");
    }
}
