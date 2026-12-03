//! Sample-rate conversion for the local player, done here instead of in rodio's mixer.
//!
//! rodio 0.21's mixer converts every source to the device's rate with a linear interpolation
//! (`conversions::SampleRateConverter`: a straight line between two neighbouring samples, no
//! filter), and starts that converter afresh at every span boundary of the source (ours are
//! ≤ 1024 frames), losing its place by up to a sample each time. A 44.1 kHz file on a 48 kHz
//! device gets mirror images of its treble (a 15 kHz tone → 18.9 kHz) and, much louder, a jump
//! every 23 ms that smears every tone into sidebands ±21 Hz around it: −7.6 dB for a 15 kHz tone,
//! and for an 18 kHz tone the sidebands together are as loud as the tone
//! (`chain::tests::a_44k1_file_on_a_48k_device_has_no_audible_spurs`). That is the "dirty
//! treble, like a reverb" next to `afplay`.
//!
//! [`Resample`] gives the mixer a source already at the device's rate and channel count, so the
//! mixer's own converter passes it through untouched (`from == to`). It is a windowed-sinc
//! (Kaiser) polyphase filter:
//!
//! - The ratio is kept exact as integers (`in/out` reduced): the position never drifts, and the
//!   phases needed are multiples of `1/L`. When `L` is small (44.1 → 48 kHz: 160) the table has
//!   exactly those phases; otherwise 512 phases with a linear blend of the two nearest.
//! - 96 taps when raising the rate (Kaiser β 12: stopband below −115 dB from 0.54 × the lower
//!   rate on, flat to 20 kHz at 44.1 kHz; spurs −125 dB and lower in the tests); when
//!   lowering it (a 96 kHz file, or speed > 1) the cutoff follows the output's Nyquist and the
//!   filter grows with the ratio, up to 8×.
//! - The same rate in and out is an exact copy: no filter, bit for bit.
//! - The input's format is read with every frame: the sink's queue moves to the next song
//!   (gapless, any format) and the speed changes the rate (`chain::Fx`) without a new converter,
//!   so the filter's memory carries across. A new rate is read ~1 ms ahead and takes effect when
//!   the output reaches its first frame. A seek inside the sink leaves about one millisecond of
//!   the old place in that memory, which is inaudible.
//!
//! The filter itself is [`Converter`], fed a frame at a time; [`Resample`] pulls the player's
//! queue through it, and the AirPlay/Chromecast copy (`tap::Resampler`, to 44.1 kHz) pushes each
//! song through one of its own. Their tables come from one small cache.
//!
//! Cost: one dot product of 96 per output sample, ~0.1 % of one core for stereo 44.1 → 48 kHz
//! (`resample_cost`, release). A new ratio builds a table once (0.3–0.9 ms; the last 4 are kept).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

/// Half the filter's length (input frames) when raising the rate.
const HALF: usize = 48;
/// The longest half-filter, reached when lowering the rate 8× or more.
const HALF_MAX: usize = HALF * 8;
/// Frames of history per channel (holds the longest filter: 2 × `HALF_MAX` ≤ `RING`).
const RING: usize = 1024;
/// Phases kept in a table at most.
const PHASES_MAX: u64 = 512;
/// The Kaiser window's β (stopband ~ −117 dB).
const BETA: f64 = 12.0;
/// Tables kept for ratios seen lately (speed toggled back and forth, songs of two rates, the
/// AirPlay copy at 44.1 kHz beside the device's rate).
const TABLES_KEPT: usize = 8;

/// One ratio's filter.
struct Kernel {
    /// `in / out`, reduced.
    m: u64,
    l: u64,
    /// Half the length (input frames); the taps are `2 * half`.
    half: usize,
    /// Phases in the table (`rows - 1`); equal to `l` when the table is exact.
    phases: u64,
    /// `phases + 1` rows of `2 * half` taps.
    table: Vec<f32>,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..64 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

impl Kernel {
    fn new(m: u64, l: u64) -> Self {
        // Lowering the rate: cutoff at the output's Nyquist, the filter stretched to match.
        let ratio = m as f64 / l as f64;
        let stretch = ratio.max(1.0);
        let fc = 1.0 / stretch;
        let half = ((HALF as f64 * stretch).ceil() as usize).min(HALF_MAX);
        let taps = 2 * half;
        let phases = l.min(PHASES_MAX);
        let i0b = bessel_i0(BETA);
        let mut table = vec![0f32; (phases as usize + 1) * taps];
        let mut row = vec![0f64; taps];
        for p in 0..=phases as usize {
            let frac = p as f64 / phases as f64;
            for (t, c) in row.iter_mut().enumerate() {
                // Distance (input frames) from the output instant to tap t.
                let d = t as f64 - half as f64 + 1.0 - frac;
                let x = d / half as f64;
                let w = if x.abs() >= 1.0 { 0.0 } else { bessel_i0(BETA * (1.0 - x * x).sqrt()) / i0b };
                let a = std::f64::consts::PI * fc * d;
                let sinc = if a.abs() < 1e-12 { 1.0 } else { a.sin() / a };
                *c = fc * sinc * w;
            }
            // Each phase passes DC at exactly 1.
            let sum: f64 = row.iter().sum();
            for (dst, c) in table[p * taps..(p + 1) * taps].iter_mut().zip(&row) {
                *dst = (c / sum) as f32;
            }
        }
        Self { m, l, half, phases, table }
    }

    fn bypass(&self) -> bool {
        self.m == self.l
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The filter for `in / out` = `m / l`, from a small process-wide cache: the local player's
/// output and the AirPlay/Chromecast copy (one per song) share it, so a table is built once per
/// ratio and not on every song.
fn kernel(m: u64, l: u64) -> Arc<Kernel> {
    static CACHE: Mutex<Vec<Arc<Kernel>>> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = cache.iter().position(|k| k.m == m && k.l == l) {
        let k = cache.remove(i);
        cache.push(k.clone());
        return k;
    }
    if cache.len() >= TABLES_KEPT {
        cache.remove(0); // the least recently asked for; users keep their own Arc
    }
    let k = Arc::new(Kernel::new(m, l));
    cache.push(k.clone());
    k
}

/// What [`Converter::pop`] gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Pop {
    /// `out` holds the next output frame.
    Frame,
    /// Push another input frame first.
    NeedInput,
    /// The input has ended ([`Converter::finish`]) and every output frame was given.
    End,
}

/// The converter's state, fed one frame at a time: [`push`](Self::push) input frames,
/// [`pop`](Self::pop) output frames. [`Resample`] pulls through it for the local player; the
/// AirPlay/Chromecast tap (`tap::Tap`) pushes the song's frames through it.
pub struct Converter {
    channels: usize,
    out_rate: u32,
    /// The rate of the input frame pushed last.
    in_rate: u32,
    /// A new rate pushed, from this frame on: the ratio changes when the output gets there.
    pending: Option<(u64, u32)>,
    /// Per channel, `2 * RING` samples: each frame is written twice (`i` and `i + RING`), so any
    /// `2 * half` frames in a row are one slice.
    ring: Vec<f32>,
    /// Frames written (absolute index of the next one; starts at `RING`, so earlier ones are the
    /// ring's zeros).
    written: u64,
    /// The input ended at this frame (exclusive).
    end: Option<u64>,
    /// The next output frame is at input frame `pos + k / l`.
    pos: u64,
    k: u64,
    kernel: Arc<Kernel>,
    /// The phase blend when the table isn't exact.
    scratch: Vec<f32>,
}

impl Converter {
    pub fn new(channels: usize, in_rate: SampleRate, out_rate: SampleRate) -> Self {
        let channels = channels.max(1);
        let out_rate = out_rate.max(1);
        let in_rate = in_rate.max(1);
        let g = gcd(u64::from(in_rate), u64::from(out_rate));
        Self {
            channels,
            out_rate,
            in_rate,
            pending: None,
            ring: vec![0.0; channels * 2 * RING],
            written: RING as u64,
            end: None,
            pos: RING as u64,
            k: 0,
            kernel: kernel(u64::from(in_rate) / g, u64::from(out_rate) / g),
            scratch: Vec::new(),
        }
    }

    /// Forgets the input so far (a seek): the next frame pushed starts afresh, at the rate it
    /// comes with.
    pub fn reset(&mut self) {
        self.ring.iter_mut().for_each(|v| *v = 0.0);
        self.written = RING as u64;
        self.pos = RING as u64;
        self.k = 0;
        self.end = None;
        if let Some((_, r)) = self.pending.take() {
            self.set_ratio(r);
        }
    }

    /// Follows a new input rate: the position keeps its place (to the nearest phase).
    fn set_ratio(&mut self, in_rate: u32) {
        let g = gcd(u64::from(in_rate), u64::from(self.out_rate));
        let (m, l) = (u64::from(in_rate) / g, u64::from(self.out_rate) / g);
        let old_l = self.kernel.l;
        if self.kernel.m != m || old_l != l {
            self.kernel = kernel(m, l);
        }
        // The same instant in the new grid.
        let mut k = (self.k * l + old_l / 2) / old_l;
        if m == l {
            k = if 2 * self.k >= old_l { l } else { 0 };
        }
        if k >= l {
            self.pos += 1;
            k -= l;
        }
        self.k = k;
    }

    /// One input frame of `channels` samples (extra ones are ignored, missing ones are 0) at
    /// `rate`. Not after [`finish`](Self::finish).
    pub fn push(&mut self, frame: &[f32], rate: SampleRate) {
        debug_assert!(self.end.is_none(), "pushed after the end");
        let rate = rate.max(1);
        if rate != self.in_rate {
            if let Some((_, r)) = self.pending.take() {
                self.set_ratio(r);
            }
            self.in_rate = rate;
            self.pending = Some((self.written, rate));
        }
        let idx = (self.written % RING as u64) as usize;
        for c in 0..self.channels {
            let x = frame.get(c).copied().unwrap_or(0.0);
            let base = c * 2 * RING;
            self.ring[base + idx] = x;
            self.ring[base + idx + RING] = x;
        }
        self.written += 1;
    }

    /// The input has ended: [`pop`](Self::pop) gives what is left, then [`Pop::End`].
    pub fn finish(&mut self) {
        if self.end.is_none() {
            self.end = Some(self.written);
        }
    }

    /// The next output frame into `out` (`channels` samples).
    pub fn pop(&mut self, out: &mut [f32]) -> Pop {
        loop {
            // The filter needs frames up to `pos + half`.
            let need = self.pos + self.kernel.half as u64 + 1;
            while self.written < need {
                if self.end.is_none() {
                    return Pop::NeedInput;
                }
                // Silence after the end, for the filter's tail.
                let idx = (self.written % RING as u64) as usize;
                for c in 0..self.channels {
                    self.ring[c * 2 * RING + idx] = 0.0;
                    self.ring[c * 2 * RING + idx + RING] = 0.0;
                }
                self.written += 1;
            }
            if self.end.is_some_and(|e| self.pos >= e) {
                return Pop::End;
            }
            match self.pending {
                // A longer filter may need frames further ahead: look again.
                Some((at, rate)) if self.pos >= at => {
                    self.pending = None;
                    self.set_ratio(rate);
                }
                _ => break,
            }
        }
        let kern = &*self.kernel;
        if kern.bypass() {
            let idx = (self.pos % RING as u64) as usize;
            for (c, f) in out.iter_mut().enumerate().take(self.channels) {
                *f = self.ring[c * 2 * RING + idx];
            }
        } else {
            let taps = 2 * kern.half;
            let first = self.pos + 1 - kern.half as u64;
            let start = (first % RING as u64) as usize;
            let x = self.k * kern.phases;
            let row = (x / kern.l) as usize;
            let rest = x % kern.l;
            let a = &kern.table[row * taps..(row + 1) * taps];
            let coefs: &[f32] = if rest == 0 {
                a
            } else {
                let w = rest as f32 / kern.l as f32;
                let b = &kern.table[(row + 1) * taps..(row + 2) * taps];
                self.scratch.clear();
                self.scratch.extend(a.iter().zip(b).map(|(a, b)| a + w * (b - a)));
                &self.scratch
            };
            for (c, f) in out.iter_mut().enumerate().take(self.channels) {
                let base = c * 2 * RING + start;
                *f = dot(&self.ring[base..base + taps], coefs);
            }
        }
        self.k += kern.m;
        self.pos += self.k / kern.l;
        self.k %= kern.l;
        Pop::Frame
    }
}

/// `inner` at `rate`/`channels` of the output. See the module comment.
pub struct Resample<S: Source> {
    inner: S,
    conv: Converter,
    out_ch: u16,
    out_rate: u32,
    /// One input frame, laid out for the output's channels.
    input: Vec<f32>,
    frame: Vec<f32>,
    /// Samples of `frame` already given.
    given: usize,
}

impl<S: Source> Resample<S> {
    pub fn new(inner: S, channels: ChannelCount, rate: SampleRate) -> Self {
        let out_ch = channels.max(1);
        let out_rate = rate.max(1);
        let conv = Converter::new(usize::from(out_ch), inner.sample_rate(), out_rate);
        Self {
            inner,
            conv,
            out_ch,
            out_rate,
            input: vec![0.0; usize::from(out_ch)],
            frame: vec![0.0; usize::from(out_ch)],
            given: usize::from(out_ch),
        }
    }

    /// Reads one input frame into the converter. False when the input has ended.
    fn read_frame(&mut self) -> bool {
        let Some(first) = self.inner.next() else {
            return false;
        };
        // The format, asked after the frame's first sample: a queue reports the next song's
        // format only once it gave a sample of it (and before its first one, a stale one), and
        // `chain::Fx` changes the speed's rate at a block start. Spans aren't trusted for this.
        let in_ch = usize::from(self.inner.channels().max(1));
        let rate = self.inner.sample_rate();
        let out_ch = usize::from(self.out_ch);
        for c in 0..in_ch {
            let x = if c == 0 {
                first
            } else {
                match self.inner.next() {
                    Some(x) => x,
                    None => return false,
                }
            };
            if c < out_ch {
                self.input[c] = x;
            }
        }
        // Mono on more channels: the second copies the first; the rest are silent (as rodio).
        for c in in_ch..out_ch {
            self.input[c] = if c == 1 { self.input[0] } else { 0.0 };
        }
        self.conv.push(&self.input, rate);
        true
    }

    /// Makes the next output frame. False at the end.
    fn make_frame(&mut self) -> bool {
        loop {
            match self.conv.pop(&mut self.frame) {
                Pop::Frame => return true,
                Pop::End => return false,
                Pop::NeedInput => {
                    if !self.read_frame() {
                        self.conv.finish();
                    }
                }
            }
        }
    }
}

/// Eight running sums, so the compiler can use vector registers.
#[inline]
fn dot(x: &[f32], c: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (xs, xr) = x.as_chunks::<8>();
    let (cs, cr) = c.as_chunks::<8>();
    for (a, b) in xs.iter().zip(cs) {
        for i in 0..8 {
            acc[i] += a[i] * b[i];
        }
    }
    let mut s: f32 = acc.iter().sum();
    for (a, b) in xr.iter().zip(cr) {
        s += a * b;
    }
    s
}

impl<S: Source> Iterator for Resample<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.given >= self.frame.len() {
            if !self.make_frame() {
                return None;
            }
            self.given = 0;
        }
        let v = self.frame[self.given];
        self.given += 1;
        Some(v)
    }
}

impl<S: Source> Source for Resample<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.out_ch
    }
    fn sample_rate(&self) -> SampleRate {
        self.out_rate
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        // The old place's samples don't belong to the new one.
        self.conv.reset();
        self.given = self.frame.len();
        Ok(())
    }
}

#[cfg(test)]
pub mod spectrum {
    //! A small FFT and a spur meter for the tests.

    fn fft(re: &mut [f64], im: &mut [f64]) {
        let n = re.len();
        let mut j = 0;
        for i in 1..n {
            let mut bit = n >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j |= bit;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let ang = -2.0 * std::f64::consts::PI / len as f64;
            for start in (0..n).step_by(len) {
                for k in 0..len / 2 {
                    let (s, c) = (ang * k as f64).sin_cos();
                    let (a, b) = (start + k, start + k + len / 2);
                    let tr = re[b] * c - im[b] * s;
                    let ti = re[b] * s + im[b] * c;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len <<= 1;
        }
    }

    /// What a pure tone came out as.
    #[derive(Debug)]
    pub struct Spurs {
        /// The strongest bin away from the tone, dB relative to the tone.
        pub worst_db: f64,
        pub worst_hz: f64,
        /// Everything away from the tone together, dB relative to the tone.
        pub total_db: f64,
        /// Where the tone came out.
        pub tone_hz: f64,
    }

    /// `x`: one channel, at least 65536 samples (the first 65536 are used). Kaiser window
    /// (β = 20, side lobes far below −150 dB); the tone's main lobe (±24 bins) and DC are left
    /// out of the spurs.
    pub fn spurs(x: &[f32], rate: u32) -> Spurs {
        const N: usize = 65536;
        assert!(x.len() >= N, "{} samples", x.len());
        let i0b = super::bessel_i0(20.0);
        let mut re: Vec<f64> = (0..N)
            .map(|i| {
                let t = 2.0 * i as f64 / (N - 1) as f64 - 1.0;
                f64::from(x[i]) * super::bessel_i0(20.0 * (1.0 - t * t).max(0.0).sqrt()) / i0b
            })
            .collect();
        let mut im = vec![0f64; N];
        fft(&mut re, &mut im);
        let p: Vec<f64> = (0..N / 2).map(|i| re[i] * re[i] + im[i] * im[i]).collect();
        let peak = (1..N / 2).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap();
        let lobe: f64 = p[peak.saturating_sub(24)..(peak + 25).min(N / 2)].iter().sum();
        let mut worst = (0f64, 0usize);
        let mut total = 0f64;
        for (i, v) in p.iter().enumerate() {
            if i < 30 || i.abs_diff(peak) <= 24 {
                continue;
            }
            total += v;
            if *v > worst.0 {
                worst = (*v, i);
            }
        }
        let hz = |i: usize| i as f64 * f64::from(rate) / N as f64;
        let db = |v: f64| 10.0 * (v.max(1e-300) / p[peak]).log10();
        Spurs { worst_db: db(worst.0), worst_hz: hz(worst.1), total_db: 10.0 * (total.max(1e-300) / lobe).log10(), tone_hz: hz(peak) }
    }

    /// One channel of interleaved samples.
    pub fn channel(x: &[f32], channels: usize, ch: usize) -> Vec<f32> {
        x.iter().skip(ch).step_by(channels).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::spectrum::{channel, spurs};
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn sine(channels: u16, rate: u32, hz: f64, secs: f64, amp: f64) -> SamplesBuffer {
        let n = (f64::from(rate) * secs) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin()) as f32;
                std::iter::repeat_n(v, usize::from(channels))
            })
            .collect();
        SamplesBuffer::new(channels, rate, data)
    }

    /// Output of `n` frames after a 0.1 s settle, channel 0.
    fn run<S: Source>(src: S, ch: u16, rate: u32) -> Vec<f32> {
        let skip = (rate / 10) as usize * usize::from(ch);
        let out: Vec<f32> = Resample::new(src, ch, rate).skip(skip).take(65536 * usize::from(ch)).collect();
        channel(&out, usize::from(ch), 0)
    }

    #[test]
    fn same_rate_is_an_exact_copy() {
        let src = sine(2, 48000, 1000.0, 0.5, 0.5);
        let want: Vec<f32> = src.clone().collect();
        let got: Vec<f32> = Resample::new(src, 2, 48000).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn length_and_level_follow_the_ratio() {
        for (from, to) in [(44100, 48000), (48000, 44100), (96000, 48000), (22050, 48000), (44100, 96000), (8000, 44100)] {
            let n = Resample::new(sine(2, from, 440.0, 1.0, 0.5), 2, to).count();
            let frames = n as i64 / 2;
            assert!((frames - i64::from(to)).abs() <= 2, "{from}→{to}: {frames} frames for one second");
            let mid: Vec<f32> = Resample::new(sine(1, from, 440.0, 1.0, 0.5), 1, to).skip(to as usize / 4).take(to as usize / 2).collect();
            let peak = mid.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((peak - 0.5).abs() < 0.002, "{from}→{to}: peak {peak}");
        }
    }

    #[test]
    fn mono_is_copied_to_both_channels_and_extra_channels_are_silent() {
        let got: Vec<f32> = Resample::new(sine(1, 44100, 440.0, 0.2, 0.5), 4, 48000).collect();
        for f in got.as_chunks::<4>().0 {
            assert_eq!(f[0], f[1]);
            assert_eq!((f[2], f[3]), (0.0, 0.0));
        }
    }

    #[test]
    fn spurs_stay_below_minus_90_db() {
        // Rates up and down, and the ratios speed makes (rates as chain::Fx reports them).
        let cases: &[(u32, u32, &[f64])] = &[
            (44100, 48000, &[1000.0, 10000.0, 15000.0, 18000.0, 19500.0]),
            (48000, 44100, &[1000.0, 15000.0, 18000.0, 19500.0]),
            (96000, 48000, &[1000.0, 18000.0]),
            (88200, 48000, &[15000.0, 19000.0]),
            (22050, 48000, &[5000.0, 9000.0]),
            (44100, 96000, &[15000.0, 19500.0]),
            (22050, 44100, &[8000.0]),     // a 44.1 kHz file at speed 0.5
            (66150, 48000, &[12000.0]),    // ×1.5
            (55125, 48000, &[14000.0]),    // ×1.25
            (36603, 48000, &[8000.0]),     // ×0.83: no small ratio, the blended table
            (88200, 44100, &[9000.0]),     // ×2
        ];
        for (from, to, tones) in cases {
            for hz in *tones {
                let s = spurs(&run(sine(2, *from, *hz, 2.0, 0.5), 2, *to), *to);
                assert!((s.tone_hz - hz).abs() < 2.0, "{from}→{to} {hz}: tone at {}", s.tone_hz);
                assert!(s.worst_db < -90.0, "{from}→{to} {hz} Hz: spur {:.1} dB at {:.0} Hz", s.worst_db, s.worst_hz);
            }
        }
    }

    #[test]
    fn a_rate_change_in_the_stream_keeps_time() {
        // Two spans of 0.5 s, 44.1 kHz then 48 kHz (gapless into another format): 1 s out.
        let a = sine(2, 44100, 440.0, 0.5, 0.5);
        let b = sine(2, 48000, 440.0, 0.5, 0.5);
        let (q_in, q_out) = rodio::queue::queue(false);
        q_in.append(a);
        q_in.append(b);
        let n = Resample::new(q_out, 2, 48000).count() / 2;
        assert!((n as i64 - 48000).abs() <= 1, "{n}");
    }

    #[test]
    fn a_seek_starts_clean() {
        let mut r = Resample::new(sine(2, 44100, 440.0, 2.0, 0.5), 2, 48000);
        let _: Vec<f32> = r.by_ref().take(48000).collect();
        r.try_seek(Duration::from_secs(1)).unwrap();
        let n = r.count() / 2;
        assert!((n as i64 - 48000).abs() <= 2, "{n}");
    }

    /// CPU cost: `cargo test -p uzumaki --release resample_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, release build"]
    fn resample_cost() {
        for (from, to) in [(44100, 48000), (48000, 44100), (96000, 48000), (66150, 48000), (36603, 48000), (48000, 48000)] {
            let src = sine(2, from, 1000.0, 30.0, 0.5);
            let t = std::time::Instant::now();
            let mut acc = 0f32;
            let mut n = 0usize;
            for v in Resample::new(src, 2, to) {
                acc += v;
                n += 1;
            }
            std::hint::black_box(acc);
            let ns = t.elapsed().as_nanos() as f64 / n as f64;
            println!("{from} → {to}: {ns:.2} ns/sample, {:.3} % of one core (stereo)", ns * 2.0 * f64::from(to) / 1e9 * 100.0);
        }
        let t = std::time::Instant::now();
        std::hint::black_box(Kernel::new(147, 160));
        println!("table 44.1 → 48: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        std::hint::black_box(Kernel::new(12201, 16000));
        println!("table ×0.83 (512 phases): {:?}", t.elapsed());
    }
}
