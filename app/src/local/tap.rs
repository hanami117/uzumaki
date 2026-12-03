//! AirPlay: a tap on the local player's output.
//!
//! [`Tap`] wraps the decoder inside the rodio sink. The samples it passes on to the sink are the
//! decoder's, unchanged, or silence while a speaker takes the audio (so this computer stays quiet
//! without touching the user's volume). A copy, resampled to stereo 44.1 kHz s16 (what the AirPlay
//! helper takes, as the bridge's capture; with the local player's sinc filter, so a 48 kHz file
//! has no aliasing) and scaled by the app's volume (as MusicKit's volume scales the bridge's
//! capture), goes to a [`CastSink`] in 4096-frame chunks. While no speaker is
//! connected the tap only looks at a flag every few milliseconds; in tests and headless runs the
//! player doesn't build a `Tap` at all.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

use super::resample::{Converter, Pop};

/// The helper's input rate.
pub const OUT_RATE: u32 = 44100;
/// Frames per chunk handed to the sink (~93 ms, as the bridge's worklet).
const CHUNK_FRAMES: usize = 4096;
/// Frames between two looks at the sink's switches (~5 ms at 48 kHz): picking a speaker takes
/// effect well within a chunk, and playing with none costs a counter.
const CHECK_EVERY: u16 = 256;
/// This computer's output comes back over this long (seconds) when a speaker stops taking it.
pub const FADE_IN_S: f32 = 0.12;

/// Where the tapped audio goes (the AirPlay session; a recorder in tests).
pub trait CastSink: Send + Sync {
    /// A speaker takes audio now: only then is the copy made.
    fn casting(&self) -> bool;
    /// This computer's output must be silent.
    fn mute_local(&self) -> bool;
    /// Interleaved stereo s16 at 44.1 kHz. Must not block (audio thread).
    fn push(&self, chunk: Vec<i16>);
    /// The local player has a song loaded (it, not the bridge, feeds the speaker).
    fn set_active(&self, on: bool);
}

impl CastSink for uzumaki_airplay::LocalFeed {
    fn casting(&self) -> bool {
        uzumaki_airplay::LocalFeed::casting(self)
    }
    fn mute_local(&self) -> bool {
        uzumaki_airplay::LocalFeed::mute_local(self)
    }
    fn push(&self, chunk: Vec<i16>) {
        uzumaki_airplay::LocalFeed::push(self, chunk)
    }
    fn set_active(&self, on: bool) {
        uzumaki_airplay::LocalFeed::set_active(self, on)
    }
}

impl CastSink for uzumaki_cast::LocalFeed {
    fn casting(&self) -> bool {
        uzumaki_cast::LocalFeed::casting(self)
    }
    fn mute_local(&self) -> bool {
        uzumaki_cast::LocalFeed::mute_local(self)
    }
    fn push(&self, chunk: Vec<i16>) {
        uzumaki_cast::LocalFeed::push(self, chunk)
    }
    fn set_active(&self, on: bool) {
        uzumaki_cast::LocalFeed::set_active(self, on)
    }
}

/// AirPlay and Chromecast both listening: whichever casts gets the copy.
pub struct Both<A, B>(pub A, pub B);

impl<A: CastSink, B: CastSink> CastSink for Both<A, B> {
    fn casting(&self) -> bool {
        self.0.casting() || self.1.casting()
    }
    fn mute_local(&self) -> bool {
        self.0.mute_local() || self.1.mute_local()
    }
    fn push(&self, chunk: Vec<i16>) {
        match (self.0.casting(), self.1.casting()) {
            (true, true) => {
                self.0.push(chunk.clone());
                self.1.push(chunk);
            }
            (true, false) => self.0.push(chunk),
            (false, true) => self.1.push(chunk),
            (false, false) => {}
        }
    }
    fn set_active(&self, on: bool) {
        self.0.set_active(on);
        self.1.set_active(on);
    }
}

/// A linear gain shared with the player thread (f32 bits), the app's volume; and the hold: this
/// computer stays silent while a seek is on its way (back from the speakers, the player steps back
/// to where the listener was; the old place must not be heard meanwhile).
#[derive(Clone)]
pub struct Gain(Arc<AtomicU32>, Arc<AtomicBool>);

impl Gain {
    pub fn new(v: f32) -> Self {
        Self(Arc::new(AtomicU32::new(v.to_bits())), Arc::new(AtomicBool::new(false)))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn hold(&self, on: bool) {
        self.1.store(on, Ordering::SeqCst);
    }
    pub fn held(&self) -> bool {
        self.1.load(Ordering::SeqCst)
    }
}

/// The copy's conversion to stereo 44.1 kHz s16: the local player's windowed-sinc filter
/// ([`Converter`]), so a 48 kHz file or a speed other than 1 reaches the speaker without
/// aliasing. 44.1 kHz in is copied bit for bit (`Converter`'s bypass), ~1 ms late (the filter's
/// look-ahead), and the end of the song is drained, so the copy has as many frames as the song.
pub struct Resampler {
    /// Made at the first frame copied (the song's rate is known then), kept after a reset.
    conv: Option<Converter>,
    pushed: bool,
    frame: [f32; 2],
}

impl Default for Resampler {
    fn default() -> Self {
        Self { conv: None, pushed: false, frame: [0.0; 2] }
    }
}

impl Resampler {
    /// Forgets what was pushed (a seek, the speaker switched): the next frame starts afresh.
    pub fn reset(&mut self) {
        if self.pushed
            && let Some(c) = &mut self.conv
        {
            c.reset();
        }
        self.pushed = false;
    }

    /// Feeds one input frame at `rate`; appends the output frames it completes to `out`.
    pub fn push(&mut self, frame: [f32; 2], rate: u32, gain: f32, out: &mut Vec<i16>) {
        let conv = self.conv.get_or_insert_with(|| Converter::new(2, rate, OUT_RATE));
        conv.push(&frame, rate);
        self.pushed = true;
        self.drain(gain, out);
    }

    /// The input has ended: appends what the filter still holds.
    pub fn finish(&mut self, gain: f32, out: &mut Vec<i16>) {
        if !self.pushed {
            return;
        }
        if let Some(c) = &mut self.conv {
            c.finish();
        }
        self.drain(gain, out);
        self.reset();
    }

    fn drain(&mut self, gain: f32, out: &mut Vec<i16>) {
        let Some(conv) = &mut self.conv else { return };
        while conv.pop(&mut self.frame) == Pop::Frame {
            for v in self.frame {
                out.push(((v * gain).clamp(-1.0, 1.0) * 32767.0).round() as i16);
            }
        }
    }
}

/// The decoder, tapped. See the module comment.
pub struct Tap<S: Source> {
    inner: S,
    sink: Arc<dyn CastSink>,
    gain: Gain,
    resampler: Resampler,
    chunk: Vec<i16>,
    /// Position inside the current frame, and the frame's layout and rate (read at its start).
    pos: u16,
    channels: ChannelCount,
    rate: SampleRate,
    frame: [f32; 2],
    /// Read every `CHECK_EVERY` frames: copy for the speaker / silence for this computer.
    copying: bool,
    muted: bool,
    /// This computer's level, 0..1: 0 at once when muted, back to 1 over `FADE_IN_S`.
    level: f32,
    /// How much `level` rises per frame (from the frame's rate).
    rise: f32,
    /// Frames until the next look at the sink's switches.
    check_in: u16,
}

impl<S: Source> Tap<S> {
    pub fn new(inner: S, sink: Arc<dyn CastSink>, gain: Gain) -> Self {
        let channels = inner.channels().max(1);
        let rate = inner.sample_rate();
        Self {
            inner,
            sink,
            gain,
            resampler: Resampler::default(),
            chunk: Vec::with_capacity(CHUNK_FRAMES * 2),
            pos: 0,
            channels,
            rate,
            frame: [0.0; 2],
            copying: false,
            muted: false,
            level: 1.0,
            rise: 1.0,
            check_in: 0,
        }
    }

    fn flush(&mut self) {
        if !self.chunk.is_empty() {
            let full = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK_FRAMES * 2));
            self.sink.push(full);
        }
    }

    fn frame_start(&mut self) {
        self.channels = self.inner.channels().max(1);
        self.rate = self.inner.sample_rate();
        if self.muted {
            self.level = 0.0;
        } else if self.level < 1.0 {
            self.level = (self.level + self.rise).min(1.0);
        }
        if self.check_in > 0 {
            self.check_in -= 1;
            return;
        }
        self.check_in = CHECK_EVERY - 1;
        let copying = self.sink.casting();
        if copying != self.copying {
            self.copying = copying;
            self.resampler.reset();
            self.chunk.clear();
        }
        self.muted = self.sink.mute_local() || self.gain.held();
        self.rise = 1.0 / (FADE_IN_S * self.rate.max(1) as f32);
    }
}

impl<S: Source> Iterator for Tap<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos == 0 {
            self.frame_start();
        }
        let s = self.inner.next()?;
        if self.copying {
            // Stereo out: first two channels; mono goes to both.
            match self.pos {
                0 => self.frame = [s, s],
                1 => self.frame[1] = s,
                _ => {}
            }
        }
        self.pos += 1;
        if self.pos >= self.channels {
            self.pos = 0;
            if self.copying {
                let gain = self.gain.get();
                self.resampler.push(self.frame, self.rate, gain, &mut self.chunk);
                if self.chunk.len() >= CHUNK_FRAMES * 2 {
                    self.flush();
                }
            }
        }
        Some(if self.muted { 0.0 } else { s * self.level })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Tap<S> {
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
        // A seek lands on a frame boundary; don't interpolate across it, and what was collected
        // for the speaker belongs to the old position.
        self.pos = 0;
        self.resampler.reset();
        self.chunk.clear();
        Ok(())
    }
}

impl<S: Source> Drop for Tap<S> {
    fn drop(&mut self) {
        if self.copying {
            // The end of the song: what the filter still holds, then the last chunk.
            let gain = self.gain.get();
            self.resampler.finish(gain, &mut self.chunk);
            self.flush();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    /// A speaker stand-in: the chunks it got, and switches for the test.
    #[derive(Default)]
    pub struct Recorder {
        pub casting: AtomicBool,
        pub keep_local: AtomicBool,
        pub active: AtomicBool,
        pub chunks: Mutex<Vec<Vec<i16>>>,
    }

    impl Recorder {
        pub fn casting() -> Arc<Self> {
            let r = Arc::new(Self::default());
            r.casting.store(true, Ordering::SeqCst);
            r
        }
        pub fn samples(&self) -> Vec<i16> {
            self.chunks.lock().unwrap().concat()
        }
    }

    impl CastSink for Recorder {
        fn casting(&self) -> bool {
            self.casting.load(Ordering::SeqCst)
        }
        fn mute_local(&self) -> bool {
            self.casting() && !self.keep_local.load(Ordering::SeqCst)
        }
        fn push(&self, chunk: Vec<i16>) {
            self.chunks.lock().unwrap().push(chunk);
        }
        fn set_active(&self, on: bool) {
            self.active.store(on, Ordering::SeqCst);
        }
    }

    fn sine(rate: u32, channels: u16, secs: f32, hz: f32, amp: f32) -> SamplesBuffer {
        let n = (rate as f32 * secs) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = amp * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin();
                std::iter::repeat_n(v, channels as usize)
            })
            .collect();
        SamplesBuffer::new(channels, rate, data)
    }

    fn rms(s: &[i16]) -> f64 {
        (s.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
    }

    /// Zero crossings per second of one channel: a frequency check that survives resampling.
    fn freq(s: &[i16], ch: usize) -> f64 {
        let x: Vec<i16> = s.iter().skip(ch).step_by(2).copied().collect();
        let crossings = x.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
        crossings as f64 / 2.0 / (x.len() as f64 / OUT_RATE as f64)
    }

    #[test]
    fn equal_rate_stereo_is_copied_exactly_and_passes_through() {
        let rec = Recorder::casting();
        rec.keep_local.store(true, Ordering::SeqCst); // A/B switch: this computer keeps playing
        let data: Vec<f32> = (0..20000).map(|i| ((i % 200) as f32 - 100.0) / 128.0).collect();
        let tap = Tap::new(SamplesBuffer::new(2, 44100, data.clone()), rec.clone(), Gain::new(1.0));
        let played: Vec<f32> = tap.collect();
        assert_eq!(played, data, "the sink gets the decoder's samples unchanged");
        let got = rec.samples();
        // The same samples, all of them (the filter's look-ahead is drained at the end).
        assert_eq!(got.len(), data.len());
        for (g, d) in got.iter().zip(&data) {
            assert_eq!(*g, (d.clamp(-1.0, 1.0) * 32767.0).round() as i16);
        }
        // 10000 frames: two full chunks and the rest at the end.
        let sizes: Vec<usize> = rec.chunks.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![8192, 8192, 20000 - 16384]);
    }

    #[test]
    fn resamples_48k_to_44k1_keeping_pitch_and_level() {
        let rec = Recorder::casting();
        let tap = Tap::new(sine(48000, 2, 1.0, 1000.0, 0.5), rec.clone(), Gain::new(1.0));
        assert_eq!(tap.count(), 96000);
        let got = rec.samples();
        let frames = got.len() / 2;
        assert!((frames as i64 - 44100).abs() <= 2, "{frames} frames for one second");
        assert!((freq(&got, 0) - 1000.0).abs() < 5.0, "{} Hz", freq(&got, 0));
        assert!((rms(&got) - 0.5 / 2f64.sqrt()).abs() < 0.01, "rms {}", rms(&got));
    }

    #[test]
    fn upsamples_mono_22k05_to_stereo() {
        let rec = Recorder::casting();
        let tap = Tap::new(sine(22050, 1, 0.5, 440.0, 0.8), rec.clone(), Gain::new(1.0));
        assert_eq!(tap.count(), 11025);
        let got = rec.samples();
        assert!(((got.len() / 2) as i64 - 22050).abs() <= 3, "{}", got.len() / 2);
        assert!(got.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]), "mono goes to both channels");
        assert!((freq(&got, 1) - 440.0).abs() < 5.0);
    }

    #[test]
    fn surround_keeps_the_front_pair() {
        let rec = Recorder::casting();
        // 6 channels: L = 0.25, R = -0.25, the rest loud.
        let data: Vec<f32> = (0..4410 * 6).map(|i| [0.25, -0.25, 0.9, 0.9, 0.9, 0.9][i % 6]).collect();
        Tap::new(SamplesBuffer::new(6, 44100, data), rec.clone(), Gain::new(1.0)).for_each(drop);
        let got = rec.samples();
        assert!(got.as_chunks::<2>().0.iter().all(|f| *f == [8192, -8192]), "{:?}", &got[..4]);
    }

    #[test]
    fn the_apps_volume_scales_the_copy() {
        let rec = Recorder::casting();
        Tap::new(sine(44100, 2, 0.5, 1000.0, 0.8), rec.clone(), Gain::new(0.25)).for_each(drop);
        assert!((rms(&rec.samples()) - 0.2 / 2f64.sqrt()).abs() < 0.005);
    }

    #[test]
    fn casting_mutes_this_computer_and_not_casting_copies_nothing() {
        let rec = Arc::new(Recorder::default());
        let mut tap = Tap::new(sine(44100, 2, 1.0, 1000.0, 0.5), rec.clone(), Gain::new(1.0));
        // Not casting: plays here, nothing copied.
        let here: Vec<f32> = tap.by_ref().take(8820).collect();
        assert!(here.iter().any(|&s| s.abs() > 0.4));
        assert!(rec.chunks.lock().unwrap().is_empty());
        // Casting starts mid-song: silence here within a few milliseconds (the switch is read
        // every `CHECK_EVERY` frames), and the copy has the sound.
        rec.casting.store(true, Ordering::SeqCst);
        let _switching: Vec<f32> = tap.by_ref().take(usize::from(CHECK_EVERY) * 2).collect();
        let muted: Vec<f32> = tap.by_ref().take(44100).collect();
        assert!(muted.iter().all(|&s| s == 0.0), "no sound out of this computer while casting");
        assert!(rms(&rec.samples()) > 0.3);
        // Casting ends: sound here again.
        rec.casting.store(false, Ordering::SeqCst);
        let _switching: Vec<f32> = tap.by_ref().take(usize::from(CHECK_EVERY) * 2).collect();
        let back: Vec<f32> = tap.by_ref().take(8820).collect();
        assert!(back.iter().any(|&s| s.abs() > 0.4));
    }

    /// Samples until the switches have been read again (every `CHECK_EVERY` frames).
    fn settle<S: Source>(tap: &mut Tap<S>) {
        let _: Vec<f32> = tap.by_ref().take(usize::from(CHECK_EVERY) * 4).collect();
    }

    #[test]
    fn back_from_the_speaker_this_computer_fades_in_instead_of_cutting_in() {
        let rec = Recorder::casting();
        // A constant signal, so the level is the sample.
        let dc = SamplesBuffer::new(1, 48000, vec![0.5f32; 48000 * 2]);
        let mut tap = Tap::new(dc, rec.clone(), Gain::new(1.0));
        settle(&mut tap);
        assert_eq!(tap.next(), Some(0.0), "muted while casting");
        rec.casting.store(false, Ordering::SeqCst);
        let back: Vec<f32> = tap.by_ref().take(48000 / 2).collect();
        let first = back.iter().position(|&s| s > 0.0).expect("sound comes back");
        assert!(back[first] < 0.05, "it starts quiet: {}", back[first]);
        assert!(back.windows(2).all(|w| w[1] >= w[0] - 1e-6), "and only rises");
        let full = back.iter().position(|&s| (s - 0.5).abs() < 1e-4).expect("full level") - first;
        let ms = full as f32 / 48.0;
        assert!((100.0..=140.0).contains(&ms), "full after {ms} ms (FADE_IN_S {FADE_IN_S})");
    }

    #[test]
    fn a_quiet_seek_keeps_this_computer_silent_until_it_has_landed() {
        let rec = Arc::new(Recorder::default());
        let gain = Gain::new(1.0);
        let dc = SamplesBuffer::new(1, 48000, vec![0.5f32; 48000 * 3]);
        let mut tap = Tap::new(dc, rec, gain.clone());
        settle(&mut tap);
        assert_eq!(tap.next(), Some(0.5));
        gain.hold(true); // LocalPlayer::seek_quiet, before the seek reaches the audio thread
        settle(&mut tap);
        let held: Vec<f32> = tap.by_ref().take(4800).collect();
        assert!(held.iter().all(|&s| s == 0.0), "the old place is never heard");
        tap.try_seek(Duration::from_secs(1)).unwrap();
        gain.hold(false); // the player thread, once try_seek returned
        let back: Vec<f32> = tap.by_ref().take(48000 / 4).collect();
        assert!(back.iter().any(|&s| s > 0.0 && s < 0.05), "fades in");
        assert!((back.last().unwrap() - 0.5).abs() < 1e-4);
    }

    /// A sine computed in f64 (an f32 phase is itself a spur at −90 dB over seconds).
    fn pure(rate: u32, channels: u16, secs: f64, hz: f64, amp: f64) -> SamplesBuffer {
        let n = (f64::from(rate) * secs) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin()) as f32;
                std::iter::repeat_n(v, usize::from(channels))
            })
            .collect();
        SamplesBuffer::new(channels, rate, data)
    }

    /// The speaker's copy of `src`, one channel as f32, after a 0.1 s settle.
    fn copy_of(src: SamplesBuffer, ch: usize) -> Vec<f32> {
        let rec = Recorder::casting();
        Tap::new(src, rec.clone(), Gain::new(1.0)).for_each(drop);
        let got: Vec<f32> = rec.samples().iter().map(|&v| f32::from(v) / 32767.0).collect();
        spectrum::channel(&got, 2, ch).split_off(OUT_RATE as usize / 10)
    }

    use super::super::resample::spectrum;

    #[test]
    fn the_speakers_copy_has_no_audible_spurs() {
        // The linear interpolation this replaced: 48 kHz 15 kHz → −14 dB at 11.1 kHz; 18 kHz →
        // −8.8 dB at 14.1 kHz; 96 kHz → −29 dB; ×1.5 → −21 dB. Rates as `chain::Fx` reports them
        // (file × speed). The floor is the copy's 16 bits.
        let cases: &[(u32, &[f64])] = &[
            (48000, &[1000.0, 10000.0, 15000.0, 18000.0, 19500.0]),
            (96000, &[1000.0, 15000.0, 19500.0]),
            (88200, &[15000.0, 19000.0]),
            (32000, &[5000.0, 12000.0]),
            (22050, &[3000.0, 9000.0]),
            (66150, &[12000.0]), // 44.1 kHz at ×1.5
            (33075, &[8000.0]),  // 44.1 kHz at ×0.75
            (60000, &[15000.0]), // 48 kHz at ×1.25
            (36603, &[8000.0]),  // ×0.83: no small ratio, the blended table
        ];
        for (from, tones) in cases {
            for hz in *tones {
                let s = spectrum::spurs(&copy_of(pure(*from, 2, 2.0, *hz, 0.5), 0), OUT_RATE);
                assert!((s.tone_hz - hz).abs() < 2.0, "{from} {hz}: tone at {}", s.tone_hz);
                assert!(s.worst_db < -90.0, "{from} Hz, {hz} Hz tone: spur {:.1} dB at {:.0} Hz", s.worst_db, s.worst_hz);
            }
        }
        // Mono, and 44.1 kHz itself (the bypass: only the 16 bits).
        let s = spectrum::spurs(&copy_of(pure(48000, 1, 2.0, 15000.0, 0.5), 1), OUT_RATE);
        assert!(s.worst_db < -90.0, "mono: {s:?}");
        let s = spectrum::spurs(&copy_of(pure(44100, 2, 2.0, 15000.0, 0.5), 0), OUT_RATE);
        assert!(s.worst_db < -90.0, "44.1 kHz: {s:?}");
    }

    #[test]
    fn a_speed_change_mid_song_keeps_the_copys_length() {
        // 0.5 s at 48 kHz, then the same song at ×1.5 (Fx reports 72 kHz): 0.5 + 0.5 s of copy.
        let (q_in, q_out) = rodio::queue::queue(false);
        q_in.append(pure(48000, 2, 0.5, 440.0, 0.5));
        q_in.append(pure(72000, 2, 0.5, 440.0, 0.5));
        let rec = Recorder::casting();
        Tap::new(q_out, rec.clone(), Gain::new(1.0)).for_each(drop);
        let frames = rec.samples().len() as i64 / 2;
        assert!((frames - 44100).abs() <= 2, "{frames} frames");
    }

    #[test]
    fn a_seek_starts_the_copy_afresh() {
        let rec = Recorder::casting();
        let mut tap = Tap::new(pure(48000, 2, 2.0, 440.0, 0.5), rec.clone(), Gain::new(1.0));
        let _: Vec<f32> = tap.by_ref().take(96000).collect(); // 1 s
        let before = rec.samples().len() as i64 / 2;
        tap.try_seek(Duration::from_millis(1500)).unwrap();
        tap.for_each(drop); // plays out the last 0.5 s
        let after = rec.samples().len() as i64 / 2;
        // Whole chunks before the seek (what was collected is dropped), then 0.5 s.
        assert_eq!(before % CHUNK_FRAMES as i64, 0);
        assert!((after - before - 22050).abs() <= 2, "{} frames after the seek", after - before);
    }

    #[test]
    fn resampler_reset_and_finish() {
        let mut r = Resampler::default();
        let mut out = Vec::new();
        // 44.1 kHz: copied as is, ~1 ms late (the filter's look-ahead), drained by `finish`.
        for i in 0..100 {
            r.push([i as f32 / 200.0, -(i as f32) / 200.0], 44100, 1.0, &mut out);
        }
        assert!(out.len() < 200);
        r.finish(1.0, &mut out);
        assert_eq!(out.len(), 200);
        assert_eq!(&out[..4], &[0, 0, 164, -164]);
        // After a reset nothing of the old input comes out.
        out.clear();
        r.push([0.9, 0.9], 48000, 1.0, &mut out);
        r.reset();
        r.finish(1.0, &mut out);
        assert!(out.is_empty());
    }
}
