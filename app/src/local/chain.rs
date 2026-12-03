//! The local player's sound chain, one per sink entry:
//!
//! `decoder → Track → Deck → Fx → (AirPlay tap) → sink`
//!
//! - [`Track`]: one file. Applies its ReplayGain (a shared atomic, so a settings change is heard
//!   at once), counts the frames it gave (the song's clock, in song time whatever the speed),
//!   and says when it has ended.
//! - [`Deck`]: a fixed format (the first track's channels and rate). Holds the current track and,
//!   for a crossfade, the next one offered by the player thread through [`DeckCtl`]. The fade
//!   starts on the sample where the current track has the fade's length left, so it is exact
//!   whatever the tick of the player thread. Equal power: `cos²+sin² = 1`.
//! - [`Fx`]: the equalizer and the speed (`dsp::Shared`), read at block starts. Speed is simple
//!   resampling: the rate the chain reports is the file's × speed, and `resample::Resample`
//!   (between the sink and the device's mixer) converts to the device's rate, so the pitch moves
//!   with the speed. Block boundaries are span boundaries,
//!   so a new rate never lands inside a span.
//!
//! Gapless without a crossfade isn't in here: the next file's own chain is appended to the same
//! sink, whose queue switches to it on the next sample (any format). Everything sits before the
//! tap, so AirPlay and Chromecast get the same sound as this computer.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

use super::dsp::{Eq, Shared};
use super::resample::Resample;

pub type BoxSource = Box<dyn Source + Send>;

/// Frames between two looks at `dsp::Shared` (≈21 ms at 48 kHz).
const BLOCK: usize = 1024;

/// What the player thread knows of a track while it plays.
pub struct TrackCtl {
    /// Linear gain (ReplayGain), f32 bits.
    gain: AtomicU32,
    /// Frames from the song's start (seeks included).
    frames: AtomicU64,
    /// The file gave its last sample.
    done: AtomicBool,
    pub rate: u32,
    /// Frames in the whole file, when the decoder knows.
    pub total: Option<u64>,
}

impl TrackCtl {
    pub fn set_gain(&self, g: f32) {
        self.gain.store(g.to_bits(), Ordering::Relaxed);
    }
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }
    /// Seconds from the song's start.
    pub fn position(&self) -> f64 {
        self.frames.load(Ordering::Relaxed) as f64 / f64::from(self.rate.max(1))
    }
    pub fn done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
    /// Seconds in the file (the decoder's), if known.
    pub fn duration(&self) -> Option<f64> {
        self.total.map(|t| t as f64 / f64::from(self.rate.max(1)))
    }
    fn remaining(&self) -> Option<u64> {
        self.total.map(|t| t.saturating_sub(self.frames.load(Ordering::Relaxed)))
    }
}

/// One file. See the module comment.
pub struct Track {
    inner: BoxSource,
    ctl: Arc<TrackCtl>,
    channels: u16,
    /// Position inside the current frame.
    pos: u16,
    /// Frames given since `base` (in the output's rate: the deck's, once converted).
    out: u64,
    /// The file's frame at which `out` started counting.
    base: u64,
    /// File frames per output frame: `num / den` (1/1 unless converted).
    num: u64,
    den: u64,
    gain: f32,
    /// A stream's silent frames (played while it waited for the network, `feed::Feed`), and
    /// their count when `base` was set: they aren't song time.
    gaps: Option<Arc<AtomicU64>>,
    gap_base: u64,
}

impl Track {
    /// `inner` already seeked to `start` seconds (0 when it couldn't).
    pub fn new(inner: BoxSource, start: f64, gain: f32) -> (Self, Arc<TrackCtl>) {
        let channels = inner.channels().max(1);
        let rate = inner.sample_rate().max(1);
        let total = inner.total_duration().map(|d| (d.as_secs_f64() * f64::from(rate)).round() as u64);
        let frames = (start.max(0.0) * f64::from(rate)).round() as u64;
        let ctl = Arc::new(TrackCtl { gain: AtomicU32::new(gain.to_bits()), frames: AtomicU64::new(frames), done: AtomicBool::new(false), rate, total });
        (Self { inner, ctl: ctl.clone(), channels, pos: 0, out: 0, base: frames, num: 1, den: 1, gain, gaps: None, gap_base: 0 }, ctl)
    }

    /// The clock leaves out the frames `gaps` counts (see the field).
    pub fn with_gaps(mut self, gaps: Arc<AtomicU64>) -> Self {
        self.gap_base = gaps.load(Ordering::Relaxed);
        self.gaps = Some(gaps);
        self
    }

    fn gap_frames(&self) -> u64 {
        self.gaps.as_ref().map_or(0, |g| g.load(Ordering::Relaxed).saturating_sub(self.gap_base))
    }

    /// The same track in another format (crossfading into a deck of another format).
    fn converted(self, channels: u16, rate: u32) -> Self {
        if self.channels == channels && self.inner.sample_rate() == rate {
            return self;
        }
        let file = self.file_frames();
        let gap_base = self.gaps.as_ref().map_or(0, |g| g.load(Ordering::Relaxed));
        let Track { inner, ctl, gain, gaps, .. } = self;
        let inner: BoxSource = Box::new(Resample::new(inner, channels, rate));
        let num = u64::from(ctl.rate);
        Self { inner, ctl, channels: channels.max(1), pos: 0, out: 0, base: file, num, den: u64::from(rate.max(1)), gain, gaps, gap_base }
    }

    fn file_frames(&self) -> u64 {
        (self.base + self.out * self.num / self.den).saturating_sub(self.gap_frames()).max(self.base)
    }

    /// Frames left, in the output's rate.
    fn remaining(&self) -> Option<u64> {
        self.ctl.remaining().map(|r| r * self.den / self.num)
    }
}

impl Iterator for Track {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.pos == 0 {
            self.gain = self.ctl.gain();
        }
        let Some(s) = self.inner.next() else {
            self.ctl.done.store(true, Ordering::Release);
            return None;
        };
        self.pos += 1;
        if self.pos >= self.channels {
            self.pos = 0;
            self.out += 1;
            self.ctl.frames.store(self.file_frames(), Ordering::Relaxed);
        }
        Some(s * self.gain)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl Source for Track {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.pos = 0;
        self.out = 0;
        self.gap_base = self.gaps.as_ref().map_or(0, |g| g.load(Ordering::Relaxed));
        self.base = (pos.as_secs_f64() * f64::from(self.ctl.rate)).round() as u64;
        self.ctl.frames.store(self.base, Ordering::Relaxed);
        self.ctl.done.store(false, Ordering::Release);
        Ok(())
    }
}

/// What the player thread holds of a deck.
#[derive(Default)]
pub struct DeckCtl {
    /// A track to crossfade into, and the fade's length in seconds.
    offer: Mutex<Option<(Track, f32)>>,
    /// Set while `offer` holds a track (read without the lock on the audio thread).
    offered: AtomicBool,
    /// The fade's length (frames of the deck) of the track on offer.
    fade_frames: AtomicU64,
    /// Bumps when the deck moves to the offered track (the fade starts, or the current track
    /// ended first).
    switched: AtomicU64,
    /// A deck queued in the sink for gapless that isn't wanted any more: it plays nothing.
    cancelled: AtomicBool,
}

impl DeckCtl {
    /// Offers `track` for a crossfade of `secs` (at most half of either song).
    pub fn offer(&self, track: Track, secs: f32, deck_rate: u32) {
        let frames = (f64::from(secs.max(0.0)) * f64::from(deck_rate)) as u64;
        let mut slot = self.offer.lock().unwrap_or_else(|e| e.into_inner());
        self.fade_frames.store(frames, Ordering::Relaxed);
        *slot = Some((track, secs));
        self.offered.store(true, Ordering::Release);
    }

    /// Takes back a track on offer. False when the deck had already taken it (the fade began).
    pub fn withdraw(&self) -> bool {
        let mut slot = self.offer.lock().unwrap_or_else(|e| e.into_inner());
        self.offered.store(false, Ordering::Release);
        slot.take().is_some()
    }

    pub fn switched(&self) -> u64 {
        self.switched.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn take(&self) -> Option<(Track, f32)> {
        let mut slot = self.offer.lock().unwrap_or_else(|e| e.into_inner());
        self.offered.store(false, Ordering::Release);
        slot.take()
    }
}

/// See the module comment.
pub struct Deck {
    cur: Option<Track>,
    inc: Option<Track>,
    ctl: Arc<DeckCtl>,
    channels: u16,
    rate: u32,
    pos: u16,
    /// The fade: its length and how far it is (frames).
    fade_len: u64,
    fade_at: u64,
    /// This frame's gains while fading (out, in).
    g: (f32, f32),
}

impl Deck {
    pub fn new(track: Track) -> (Self, Arc<DeckCtl>) {
        let ctl = Arc::new(DeckCtl::default());
        let channels = track.channels;
        let rate = track.ctl.rate;
        (Self { cur: Some(track), inc: None, ctl: ctl.clone(), channels, rate, pos: 0, fade_len: 0, fade_at: 0, g: (1.0, 0.0) }, ctl)
    }

    /// The incoming track becomes the current one.
    fn promote(&mut self, t: Track) {
        self.cur = Some(t);
        self.inc = None;
        self.fade_len = 0;
        self.fade_at = 0;
        self.g = (1.0, 0.0);
    }

    fn frame_start(&mut self) {
        if self.inc.is_none() && self.ctl.offered.load(Ordering::Acquire) {
            let fade = self.ctl.fade_frames.load(Ordering::Relaxed);
            let due = match self.cur.as_ref().and_then(Track::remaining) {
                Some(left) => left <= fade,
                None => self.cur.is_none(),
            };
            if due {
                if let Some((t, _)) = self.ctl.take() {
                    let t = t.converted(self.channels, self.rate);
                    self.ctl.switched.fetch_add(1, Ordering::AcqRel);
                    if self.cur.is_none() || fade == 0 {
                        self.promote(t);
                    } else {
                        self.inc = Some(t);
                        self.fade_len = fade.max(1);
                        self.fade_at = 0;
                    }
                }
            }
        }
        if self.inc.is_some() {
            if self.fade_at >= self.fade_len {
                // Faded out: the old song stops here (a duration that was too long ends here too).
                let t = self.inc.take().expect("checked");
                self.promote(t);
            } else {
                let x = self.fade_at as f32 / self.fade_len as f32 * std::f32::consts::FRAC_PI_2;
                self.g = (x.cos(), x.sin());
                self.fade_at += 1;
            }
        }
    }
}

impl Iterator for Deck {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.ctl.cancelled.load(Ordering::Relaxed) {
            return None;
        }
        loop {
            if self.pos == 0 {
                self.frame_start();
            }
            let Some(cur) = self.cur.as_mut() else { return None };
            match self.inc.as_mut() {
                None => match cur.next() {
                    Some(s) => {
                        self.pos = (self.pos + 1) % self.channels;
                        return Some(s);
                    }
                    None => {
                        // The file ended. Gapless inside the deck: a track on offer takes over
                        // (a duration that was too short for the fade to start).
                        if self.pos == 0 && self.ctl.offered.load(Ordering::Acquire) {
                            self.cur = None;
                            self.frame_start();
                            if self.cur.is_some() {
                                continue;
                            }
                        }
                        return None;
                    }
                },
                Some(inc) => {
                    let a = cur.next().unwrap_or(0.0);
                    let Some(b) = inc.next() else {
                        // The new song ended within the fade (a very short file).
                        self.inc = None;
                        self.fade_len = 0;
                        self.pos = (self.pos + 1) % self.channels;
                        return Some(a * self.g.0);
                    };
                    self.pos = (self.pos + 1) % self.channels;
                    return Some(a * self.g.0 + b * self.g.1);
                }
            }
        }
    }
}

impl Source for Deck {
    fn current_span_len(&self) -> Option<usize> {
        // The format never changes inside a deck. Its end is a span end, so the sink's queue
        // moves to the next deck (maybe another format) on a boundary: the samples left in the
        // current track, when it knows its length and nothing is on offer.
        if self.inc.is_some() || self.ctl.offered.load(Ordering::Relaxed) {
            return None;
        }
        let left = self.cur.as_ref()?.remaining()? as usize * usize::from(self.channels);
        left.checked_sub(usize::from(self.pos)).filter(|n| *n > 0)
    }
    fn channels(&self) -> ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        // A seek during a fade belongs to the song that was playing: the fade is dropped (the
        // player thread offers the next song again).
        if let Some(inc) = self.inc.take() {
            drop(inc);
            self.fade_len = 0;
            self.g = (1.0, 0.0);
        }
        let _ = self.ctl.take();
        self.pos = 0;
        match self.cur.as_mut() {
            Some(t) => t.try_seek(pos),
            None => Ok(()),
        }
    }
}

/// The EQ and the speed. See the module comment.
pub struct Fx<S: Source> {
    inner: S,
    shared: Arc<Shared>,
    eq: Eq,
    channels: u16,
    rate: u32,
    /// Speed of the current block.
    speed: f32,
    /// Samples left in the current block; the channel of the next sample.
    left: usize,
    ch: usize,
}

impl<S: Source> Fx<S> {
    pub fn new(inner: S, shared: Arc<Shared>) -> Self {
        let channels = inner.channels().max(1);
        let rate = inner.sample_rate().max(1);
        let mut fx = Self { inner, shared, eq: Eq::new(channels, rate), channels, rate, speed: 1.0, left: 0, ch: 0 };
        fx.block();
        fx
    }

    fn block(&mut self) {
        self.channels = self.inner.channels().max(1);
        self.rate = self.inner.sample_rate().max(1);
        self.speed = self.shared.speed();
        self.eq.refresh(&self.shared, self.channels, self.rate);
        let block = BLOCK * usize::from(self.channels);
        self.left = match self.inner.current_span_len() {
            Some(0) => 0,
            Some(n) => n.min(block),
            None => block,
        };
        self.ch = 0;
    }
}

impl<S: Source> Iterator for Fx<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.left == 0 {
            self.block();
            if self.left == 0 {
                // The inner span said 0: ended, or a format change right here. Ask the sample.
                self.left = usize::from(self.channels);
            }
        }
        let x = self.inner.next()?;
        let y = self.eq.process(self.ch, x);
        self.ch += 1;
        if self.ch >= usize::from(self.channels) {
            self.ch = 0;
        }
        self.left -= 1;
        Some(y)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Fx<S> {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.left.max(1))
    }
    fn channels(&self) -> ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> SampleRate {
        ((self.rate as f32 * self.speed).round() as u32).max(1)
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.eq.reset();
        self.left = 0;
        self.ch = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::dsp::{Preset, Sound};
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn tone(channels: u16, rate: u32, secs: f32, amp: f32) -> SamplesBuffer {
        let n = (rate as f32 * secs) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin();
                std::iter::repeat_n(v, channels as usize)
            })
            .collect();
        SamplesBuffer::new(channels, rate, data)
    }

    fn dc(channels: u16, rate: u32, secs: f32, v: f32) -> SamplesBuffer {
        SamplesBuffer::new(channels, rate, vec![v; (rate as f32 * secs) as usize * channels as usize])
    }

    fn chain(src: SamplesBuffer, gain: f32, s: &Sound) -> (Fx<Deck>, Arc<TrackCtl>, Arc<DeckCtl>) {
        let (t, tc) = Track::new(Box::new(src), 0.0, gain);
        let (d, dc) = Deck::new(t);
        (Fx::new(d, Arc::new(Shared::new(s))), tc, dc)
    }

    #[test]
    fn flat_chain_is_bit_exact_and_the_clock_counts_frames() {
        let src = tone(2, 44100, 1.0, 0.8);
        let want: Vec<f32> = src.clone().collect();
        let (fx, tc, _) = chain(src, 1.0, &Sound { eq: true, eq_preset: Preset::Flat, ..Sound::default() });
        let got: Vec<f32> = fx.collect();
        assert_eq!(got, want);
        assert!(tc.done());
        assert!((tc.position() - 1.0).abs() < 1e-6, "{}", tc.position());
    }

    #[test]
    fn replaygain_gain_is_applied_and_follows_changes() {
        let (mut fx, tc, _) = chain(dc(1, 48000, 1.0, 0.5), 0.5, &Sound::default());
        let a: Vec<f32> = fx.by_ref().take(4800).collect();
        assert!(a.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        tc.set_gain(2.0);
        let b: Vec<f32> = fx.by_ref().take(4800).collect();
        assert!(b.iter().all(|v| (*v - 1.0).abs() < 1e-6), "the next frame has the new gain");
    }

    #[test]
    fn clip_guard_keeps_a_loud_track_under_full_scale() {
        // A file peaking at 0.9 with +12 dB asked: the guard allows ×(1/0.9) only.
        let tags = super::super::dsp::RgTags { track_gain: Some(0.0), track_peak: Some(0.9), ..Default::default() };
        let s = Sound { replaygain: super::super::dsp::RgMode::Track, rg_preamp: 12.0, ..Sound::default() };
        let g = super::super::dsp::rg_gain(&tags, &s, false);
        let (fx, _, _) = chain(tone(2, 44100, 0.5, 0.9), g, &s);
        let peak = fx.fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= 1.0 + 1e-4 && peak > 0.99, "peak {peak}");
    }

    #[test]
    fn crossfade_is_equal_power_and_exactly_as_long_as_asked() {
        let rate = 1000;
        // A: 3 s of 1.0, B: 3 s of 1.0 (both DC: the sum's square shows the power law).
        let (fx, tc_a, deck) = chain(dc(1, rate, 3.0, 1.0), 1.0, &Sound::default());
        let (b, tc_b) = Track::new(Box::new(dc(1, rate, 3.0, 1.0)), 0.0, 1.0);
        deck.offer(b, 1.0, rate);
        let out: Vec<f32> = fx.collect();
        // 3 s + 3 s overlapping 1 s = 5 s.
        assert_eq!(out.len(), 5 * rate as usize);
        assert_eq!(deck.switched(), 1);
        // Before the fade: A alone. Inside: cos + sin (for equal DC levels it bulges to √2 at
        // the middle: equal power, not equal amplitude). After: B alone.
        assert!(out[..1999].iter().all(|v| (*v - 1.0).abs() < 1e-6));
        let mid = out[2500];
        assert!((mid - 2f32.sqrt()).abs() < 0.01, "{mid}");
        assert!(out[3000..].iter().all(|v| (*v - 1.0).abs() < 1e-6));
        assert!(tc_a.done() || tc_a.position() >= 3.0 - 1e-3);
        assert!((tc_b.position() - 3.0).abs() < 1e-3);
    }

    #[test]
    fn crossfade_gains_sum_to_unit_power() {
        let rate = 1000;
        // A = 1, B = 0: the output is A's gain; then A = 0, B = 1 gives B's.
        let (fx, _, deck) = chain(dc(1, rate, 2.0, 1.0), 1.0, &Sound::default());
        let (b, _) = Track::new(Box::new(dc(1, rate, 2.0, 0.0)), 0.0, 1.0);
        deck.offer(b, 1.0, rate);
        let ga: Vec<f32> = fx.collect();
        let (fx, _, deck) = chain(dc(1, rate, 2.0, 0.0), 1.0, &Sound::default());
        let (b, _) = Track::new(Box::new(dc(1, rate, 2.0, 1.0)), 0.0, 1.0);
        deck.offer(b, 1.0, rate);
        let gb: Vec<f32> = fx.collect();
        for i in 1000..2000 {
            let p = ga[i] * ga[i] + gb[i] * gb[i];
            assert!((p - 1.0).abs() < 1e-3, "frame {i}: {p}");
        }
    }

    #[test]
    fn a_crossfade_into_another_format_is_converted() {
        let (fx, _, deck) = chain(dc(2, 44100, 1.0, 0.5), 1.0, &Sound::default());
        let (b, _) = Track::new(Box::new(dc(1, 48000, 1.0, 0.5)), 0.0, 1.0);
        deck.offer(b, 0.25, 44100);
        let out: Vec<f32> = fx.collect();
        // 0.75 s + ~1 s of B at 44.1 kHz stereo.
        let secs = out.len() as f64 / 2.0 / 44100.0;
        assert!((secs - 1.75).abs() < 0.01, "{secs}");
        // (The last ~2 ms ring a little: a file that stops at full level is a step.)
        assert!(out[out.len() - 1000..out.len() - 200].iter().all(|v| (*v - 0.5).abs() < 1e-3));
    }

    #[test]
    fn withdrawn_offer_plays_nothing_and_cancelled_deck_is_silent() {
        let (fx, _, deck) = chain(dc(1, 1000, 1.0, 1.0), 1.0, &Sound::default());
        let (b, _) = Track::new(Box::new(dc(1, 1000, 1.0, 1.0)), 0.0, 1.0);
        deck.offer(b, 0.5, 1000);
        assert!(deck.withdraw());
        assert_eq!(fx.count(), 1000);
        let (fx, _, deck) = chain(dc(1, 1000, 1.0, 1.0), 1.0, &Sound::default());
        deck.cancel();
        assert_eq!(fx.count(), 0);
    }

    #[test]
    fn a_seek_drops_the_fade() {
        let (mut fx, tc, deck) = chain(dc(1, 1000, 2.0, 1.0), 1.0, &Sound::default());
        let (b, _) = Track::new(Box::new(dc(1, 1000, 2.0, 1.0)), 0.0, 1.0);
        deck.offer(b, 0.5, 1000);
        let _: Vec<f32> = fx.by_ref().take(1700).collect(); // inside the fade
        assert_eq!(deck.switched(), 1);
        fx.try_seek(Duration::from_millis(500)).unwrap();
        assert!((tc.position() - 0.5).abs() < 1e-3);
        assert_eq!(fx.count(), 1500, "A from 0.5 s to its end, no B");
    }

    #[test]
    fn speed_changes_the_length_heard_not_the_song_clock() {
        for speed in [0.5f32, 1.5, 2.0] {
            let s = Sound { speed, ..Sound::default() };
            let (fx, tc, _) = chain(tone(2, 48000, 1.0, 0.5), 1.0, &s);
            assert_eq!(fx.sample_rate(), (48000.0 * speed) as u32);
            // What the device plays: 1 s of song at rate × speed lasts 1/speed s.
            let n = fx.count();
            let heard = n as f32 / 2.0 / (48000.0 * speed);
            assert!((heard - 1.0 / speed).abs() < 1e-3, "{speed}: {heard}");
            assert!((tc.position() - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn speed_change_lands_on_a_span_boundary() {
        let sh = Arc::new(Shared::new(&Sound::default()));
        let (t, _) = Track::new(Box::new(tone(2, 48000, 1.0, 0.5)), 0.0, 1.0);
        let (d, _) = Deck::new(t);
        let mut fx = Fx::new(d, sh.clone());
        let span = fx.current_span_len().unwrap();
        let _: Vec<f32> = fx.by_ref().take(10).collect();
        sh.set(&Sound { speed: 2.0, ..Sound::default() });
        assert_eq!(fx.sample_rate(), 48000, "not inside the span");
        let _: Vec<f32> = fx.by_ref().take(span - 10).collect();
        let _ = fx.next();
        assert_eq!(fx.sample_rate(), 96000, "from the next span");
    }

    #[test]
    fn gapless_in_the_sink_queue_has_no_gap() {
        // Two chains in one queue, as the player appends them: every sample, none extra.
        let (q_in, q_out) = rodio::queue::queue(false);
        let (a, _, _) = chain(dc(2, 44100, 0.5, 0.25), 1.0, &Sound::default());
        let (b, _, _) = chain(dc(1, 48000, 0.5, 0.5), 1.0, &Sound::default());
        q_in.append(a);
        q_in.append(b);
        let out: Vec<f32> = q_out.collect();
        assert_eq!(out.len(), 44100 + 24000);
        assert!(out[..44100].iter().all(|v| *v == 0.25) && out[44100..].iter().all(|v| *v == 0.5));
    }

    /// The whole path, as the device gets it: chain → sink → mixer at 48 kHz, for a 44.1 kHz
    /// file. rodio's own `Sink::connect_new` (a linear converter, restarted every span) against
    /// `player::connect` (`resample`).
    #[test]
    fn a_44k1_file_on_a_48k_device_has_no_audible_spurs() {
        use super::super::resample::spectrum::{channel, spurs};
        let measure = |ours: bool, hz: f64| {
            let n = (44100.0 * 2.5) as usize;
            let data: Vec<f32> =
                (0..n).flat_map(|i| std::iter::repeat_n((0.5 * (2.0 * std::f64::consts::PI * hz * i as f64 / 44100.0).sin()) as f32, 2)).collect();
            let (fx, _, _) = chain(SamplesBuffer::new(2, 44100, data), 1.0, &Sound::default());
            let (mixer, out) = rodio::mixer::mixer(2, 48000);
            let sink = if ours { super::super::player::connect(&mixer, 2, 48000) } else { rodio::Sink::connect_new(&mixer) };
            sink.append(fx);
            let got: Vec<f32> = out.skip(4800 * 2).take(65536 * 2).collect();
            spurs(&channel(&got, 2, 0), 48000)
        };
        for hz in [1000.0, 15000.0, 18000.0] {
            let old = measure(false, hz);
            let new = measure(true, hz);
            println!(
                "{hz} Hz: rodio's mixer: worst spur {:.1} dB at {:.0} Hz, all spurs {:.1} dB; ours: worst {:.1} dB at {:.0} Hz, all {:.1} dB",
                old.worst_db, old.worst_hz, old.total_db, new.worst_db, new.worst_hz, new.total_db
            );
            assert!(old.worst_db > -60.0, "the meter must see rodio's linear converter ({hz} Hz: {old:?})");
            assert!(new.worst_db < -90.0, "{hz} Hz: {new:?}");
        }
    }

    #[test]
    fn the_device_path_keeps_gapless_and_speed_in_time() {
        // Gapless into another format: 0.5 s of 44.1 kHz stereo, then 0.5 s of 48 kHz mono.
        let (mixer, out) = rodio::mixer::mixer(2, 48000);
        let sink = super::super::player::connect(&mixer, 2, 48000);
        let (a, _, _) = chain(dc(2, 44100, 0.5, 0.25), 1.0, &Sound::default());
        let (b, _, _) = chain(dc(1, 48000, 0.5, 0.5), 1.0, &Sound::default());
        sink.append(a);
        sink.append(b);
        let got: Vec<f32> = out.take(60000 * 2).collect();
        let left = channel(&got, 0);
        let right = channel(&got, 1);
        assert_eq!(left, right, "mono is copied to both sides");
        let sound = left.iter().filter(|v| v.abs() > 0.1).count();
        assert!((sound as i64 - 48000).abs() <= 3, "{sound} frames of sound for 1 s");
        // No gap: from the first frame of sound to the last, nothing drops near silence.
        let first = left.iter().position(|v| v.abs() > 0.1).unwrap();
        assert!(left[first..first + sound].iter().all(|v| *v > 0.2), "a dip between the songs");
        assert!(left[first + 100..first + 23900].iter().all(|v| (*v - 0.25).abs() < 1e-3));
        assert!(left[first + 24100..first + 47900].iter().all(|v| (*v - 0.5).abs() < 1e-3));

        // Speed 1.5 set while playing: the rest of the song lasts 1/1.5 as long.
        let sh = Arc::new(Shared::new(&Sound::default()));
        let (t, _) = Track::new(Box::new(dc(2, 44100, 2.0, 0.5)), 0.0, 1.0);
        let (d, _) = Deck::new(t);
        let (mixer, out) = rodio::mixer::mixer(2, 48000);
        let sink = super::super::player::connect(&mixer, 2, 48000);
        sink.append(Fx::new(d, sh.clone()));
        let mut out = out;
        let _: Vec<f32> = out.by_ref().take(48000 * 2).collect(); // 1 s at speed 1
        sh.set(&Sound { speed: 1.5, ..Sound::default() });
        let rest = out.take(60000 * 2).collect::<Vec<f32>>();
        let sound = channel(&rest, 0).iter().filter(|v| v.abs() > 0.1).count();
        // ~1 s of song left at 1.5× = 32000 frames, plus up to one `BLOCK` still at 1× (the
        // speed moves at the next block start): at most 1024 × 48/44.1 × (1 − 1/1.5) ≈ 372.
        assert!((31950..32450).contains(&sound), "{sound}");
    }

    fn channel(x: &[f32], ch: usize) -> Vec<f32> {
        super::super::resample::spectrum::channel(x, 2, ch)
    }

    /// CPU cost of the EQ: `cargo test -p uzumaki --release eq_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, release build: cargo test -p uzumaki --release eq_cost -- --ignored --nocapture"]
    fn eq_cost_per_sample() {
        let secs = 30.0;
        let make = || tone(2, 48000, secs, 0.5);
        let time = |s: &Sound| {
            let (fx, _, _) = chain(make(), 1.0, s);
            let t = std::time::Instant::now();
            let mut acc = 0f32;
            let mut n = 0usize;
            for v in fx {
                acc += v;
                n += 1;
            }
            std::hint::black_box(acc);
            t.elapsed().as_nanos() as f64 / n as f64
        };
        let base = time(&Sound::default());
        let eq = time(&Sound { eq: true, eq_preset: Preset::Custom, eq_custom: [3.0, -2.0, 1.0, 2.0, -1.0, 1.5, -2.5, 2.0, 1.0, 3.0], ..Sound::default() });
        let x = time(&Sound { eq: true, eq_preset: Preset::BassBoost, ..Sound::default() });
        println!("chain, EQ off: {base:.2} ns/sample; 10 bands: {eq:.2} ns/sample; Bass boost (5 bands): {x:.2} ns/sample");
        println!("10 bands at 48 kHz stereo: {:.3} % of one core", eq * 96000.0 / 1e9 * 100.0);
    }
}
