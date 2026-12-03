//! A decoder on its own thread, for streams: the audio callback never waits for the network.
//!
//! `Feed::start` moves a decoder (over an `HttpStream`) to a "stream-decode" thread that fills a
//! queue of PCM chunks, at most `AHEAD_S` seconds ahead. [`FeedSource`], the rodio source the sink
//! plays, only takes chunks from that queue:
//!
//! - Nothing decoded yet (the network is slow, or the stream broke): it plays silence, one whole
//!   frame at a time, and counts those frames in `silent`, so the track's clock (`chain::Track`)
//!   stands still while it waits. `starving()` tells the player (it says "loading").
//! - A seek is a request to the decode thread: `try_seek` drops the queue and returns at once
//!   (rodio's `Sink::try_seek` waits for the audio callback to take it). The decoder's own seek,
//!   which may wait for a new HTTP range, runs on the decode thread.
//! - The end of the song is the decoder's end with nothing queued. A stream that failed (its
//!   `Health` has an error) is not an end: the source keeps playing silence and `failed()` says
//!   why, so the player can open the song again where it was instead of moving on.
//!
//! Memory: `AHEAD_S` seconds of f32 PCM (3 s of 48 kHz stereo is 1.1 MB), plus the stream's own
//! read-ahead of compressed bytes (`subsonic::stream`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

use super::chain::BoxSource;

/// Decoded audio kept ready, in seconds.
const AHEAD_S: f64 = 3.0;
/// Frames per chunk.
const CHUNK_FRAMES: usize = 1024;
/// Chunks kept for reuse, so the audio callback rarely frees memory.
const SPARE: usize = 8;

#[derive(Clone, Debug, PartialEq)]
enum End {
    No,
    /// The decoder gave its last sample.
    Done,
    /// The stream (or a seek) failed: why.
    Failed(String),
}

struct State {
    chunks: VecDeque<Vec<f32>>,
    /// Samples in `chunks`.
    queued: usize,
    end: End,
    /// A seek for the decode thread.
    seek: Option<Duration>,
    /// Bumped by each seek: a chunk decoded before it is dropped.
    epoch: u64,
    closed: bool,
    spare: Vec<Vec<f32>>,
}

/// What the decode thread, the audio callback and the player share.
pub struct Feed {
    st: Mutex<State>,
    cv: Condvar,
    channels: ChannelCount,
    rate: SampleRate,
    total: Option<Duration>,
    /// Frames of silence played while waiting, ever (`chain::Track` subtracts them).
    silent: Arc<AtomicU64>,
    starving: AtomicBool,
    /// Called once when the source is dropped (cancels the stream under the decoder).
    on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Feed {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the decode thread for `decoder`. `failure` says whether the stream under it broke
    /// (asked when the decoder stops, with the decoder's time it stopped at, in seconds);
    /// `on_close` stops that stream when the source goes away.
    pub fn start(
        decoder: BoxSource,
        failure: impl Fn(f64) -> Option<String> + Send + 'static,
        on_close: impl FnOnce() + Send + 'static,
    ) -> (FeedSource, Arc<Feed>) {
        let channels = decoder.channels().max(1);
        let rate = decoder.sample_rate().max(1);
        let feed = Arc::new(Feed {
            st: Mutex::new(State { chunks: VecDeque::new(), queued: 0, end: End::No, seek: None, epoch: 0, closed: false, spare: Vec::new() }),
            cv: Condvar::new(),
            channels,
            rate,
            total: decoder.total_duration(),
            silent: Arc::new(AtomicU64::new(0)),
            starving: AtomicBool::new(false),
            on_close: Mutex::new(Some(Box::new(on_close))),
        });
        let f = feed.clone();
        let spawned = std::thread::Builder::new().name("stream-decode".into()).spawn(move || decode(&f, decoder, failure));
        if let Err(e) = spawned {
            feed.lock().end = End::Failed(format!("no decode thread ({e})"));
        }
        let source = FeedSource { feed: feed.clone(), cur: Vec::new(), at: 0, silence: 0 };
        (source, feed)
    }

    /// The samples `AHEAD_S` seconds hold.
    fn cap(&self) -> usize {
        (AHEAD_S * f64::from(self.rate)) as usize * usize::from(self.channels)
    }

    /// Waits until `secs` of audio are decoded (or the song ended), at most `timeout`. Fails with
    /// the stream's error when it broke before that.
    pub fn wait_ready(&self, secs: f64, timeout: Duration) -> Result<(), String> {
        let want = ((secs * f64::from(self.rate)) as usize * usize::from(self.channels)).min(self.cap());
        let until = Instant::now() + timeout;
        let mut st = self.lock();
        loop {
            // Enough to start on, even if the stream broke after it (`failed` tells the player).
            match &st.end {
                _ if st.queued >= want => return Ok(()),
                End::Failed(e) => return Err(e.clone()),
                End::Done => return Ok(()),
                End::No => {}
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the server is too slow (no audio in time)".into());
            }
            st = self.cv.wait_timeout(st, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// The audio callback is playing silence because nothing is decoded yet.
    pub fn starving(&self) -> bool {
        self.starving.load(Ordering::Relaxed)
    }

    /// Why the stream failed (and won't recover by itself), if it did.
    pub fn failed(&self) -> Option<String> {
        match &self.lock().end {
            End::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn channels(&self) -> ChannelCount {
        self.channels
    }

    #[cfg(test)]
    pub fn rate(&self) -> SampleRate {
        self.rate
    }

    /// The counter of silent frames, for `chain::Track`.
    pub fn silent(&self) -> Arc<AtomicU64> {
        self.silent.clone()
    }

    fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
        let on_close = self.on_close.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(f) = on_close {
            f();
        }
    }
}

/// The decode thread.
fn decode(feed: &Feed, mut decoder: BoxSource, failure: impl Fn(f64) -> Option<String>) {
    let chunk_len = CHUNK_FRAMES * usize::from(feed.channels);
    let cap = feed.cap();
    // The decoder's time: where it was last seeked to, plus the samples since.
    let mut base = 0.0f64;
    let mut samples = 0u64;
    let at = |base: f64, samples: u64| base + samples as f64 / f64::from(feed.rate) / f64::from(feed.channels);
    loop {
        let (seek, epoch, mut chunk) = {
            let mut st = feed.lock();
            while !st.closed && st.seek.is_none() && (st.queued >= cap || st.end != End::No) {
                st = feed.cv.wait(st).unwrap_or_else(PoisonError::into_inner);
            }
            if st.closed {
                return;
            }
            let chunk = st.spare.pop().unwrap_or_default();
            (st.seek.take(), st.epoch, chunk)
        };
        if let Some(to) = seek {
            base = to.as_secs_f64();
            samples = 0;
            if let Err(e) = decoder.try_seek(to) {
                let mut st = feed.lock();
                if st.epoch == epoch && st.seek.is_none() {
                    st.end = End::Failed(failure(base).unwrap_or_else(|| format!("can't seek here ({e})")));
                }
                feed.cv.notify_all();
            }
            continue;
        }
        chunk.clear();
        chunk.reserve(chunk_len);
        let mut ended = false;
        while chunk.len() < chunk_len {
            match decoder.next() {
                Some(s) => chunk.push(s),
                None => {
                    ended = true;
                    break;
                }
            }
        }
        let mut st = feed.lock();
        if st.closed {
            return;
        }
        if st.epoch != epoch {
            // A seek came while this chunk was decoded: it belongs to the old place.
            continue;
        }
        samples += chunk.len() as u64;
        if !chunk.is_empty() {
            st.queued += chunk.len();
            st.chunks.push_back(chunk);
        }
        if ended {
            st.end = match failure(at(base, samples)) {
                Some(e) => End::Failed(e),
                None => End::Done,
            };
        }
        feed.cv.notify_all();
    }
}

/// The rodio source of a [`Feed`]. See the module docs.
pub struct FeedSource {
    feed: Arc<Feed>,
    cur: Vec<f32>,
    at: usize,
    /// Samples of the silent frame being played.
    silence: u16,
}

impl Iterator for FeedSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.silence > 0 {
            self.silence -= 1;
            return Some(0.0);
        }
        if let Some(&s) = self.cur.get(self.at) {
            self.at += 1;
            return Some(s);
        }
        let feed = &self.feed;
        let mut st = feed.lock();
        if let Some(next) = st.chunks.pop_front() {
            st.queued -= next.len();
            let spent = std::mem::replace(&mut self.cur, next);
            if st.spare.len() < SPARE {
                st.spare.push(spent);
            }
            drop(st);
            feed.cv.notify_all();
            feed.starving.store(false, Ordering::Relaxed);
            self.at = 1;
            return self.cur.first().copied();
        }
        if st.end == End::Done {
            return None;
        }
        drop(st);
        // Nothing decoded yet: one frame of silence, not counted on the song's clock.
        feed.starving.store(true, Ordering::Relaxed);
        feed.silent.fetch_add(1, Ordering::Relaxed);
        self.silence = feed.channels - 1;
        Some(0.0)
    }
}

impl Source for FeedSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.feed.channels
    }
    fn sample_rate(&self) -> SampleRate {
        self.feed.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        self.feed.total
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let feed = &self.feed;
        let mut st = feed.lock();
        let State { chunks, spare, .. } = &mut *st;
        for c in chunks.drain(..) {
            if spare.len() < SPARE {
                spare.push(c);
            }
        }
        st.queued = 0;
        st.seek = Some(pos);
        st.epoch += 1;
        st.end = End::No;
        drop(st);
        feed.cv.notify_all();
        self.cur.clear();
        self.at = 0;
        // A silent frame under way is finished first, so the channels stay in step.
        Ok(())
    }
}

impl Drop for FeedSource {
    fn drop(&mut self) {
        self.feed.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A "decoder": a ramp of `n` frames (stereo), sample = frame index, that can be told to
    /// block (a slow network) and to fail at frame `fail_at`.
    struct Ramp {
        n: usize,
        i: usize,
        gate: Arc<(Mutex<bool>, Condvar)>,
        fail_at: Option<usize>,
        seeks: Arc<AtomicUsize>,
    }

    impl Iterator for Ramp {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            let (m, cv) = &*self.gate;
            let mut open = m.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            if self.i >= self.n * 2 || self.fail_at.is_some_and(|f| self.i >= f * 2) {
                return None;
            }
            let v = (self.i / 2) as f32;
            self.i += 1;
            Some(v)
        }
    }

    impl Source for Ramp {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> ChannelCount {
            2
        }
        fn sample_rate(&self) -> SampleRate {
            1000
        }
        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs_f64(self.n as f64 / 1000.0))
        }
        fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
            self.seeks.fetch_add(1, Ordering::SeqCst);
            self.i = (pos.as_secs_f64() * 1000.0) as usize * 2;
            Ok(())
        }
    }

    struct Setup {
        source: FeedSource,
        feed: Arc<Feed>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        broken: Arc<Mutex<Option<String>>>,
        closed: Arc<AtomicBool>,
        seeks: Arc<AtomicUsize>,
    }

    fn setup(n: usize, fail_at: Option<usize>, open: bool) -> Setup {
        let gate = Arc::new((Mutex::new(open), Condvar::new()));
        let seeks = Arc::new(AtomicUsize::new(0));
        let ramp = Ramp { n, i: 0, gate: gate.clone(), fail_at, seeks: seeks.clone() };
        let broken = Arc::new(Mutex::new(None::<String>));
        let closed = Arc::new(AtomicBool::new(false));
        let (b, c) = (broken.clone(), closed.clone());
        let (source, feed) = Feed::start(Box::new(ramp), move |_| b.lock().unwrap().clone(), move || c.store(true, Ordering::SeqCst));
        Setup { source, feed, gate, broken, closed, seeks }
    }

    fn open(gate: &(Mutex<bool>, Condvar), v: bool) {
        *gate.0.lock().unwrap() = v;
        gate.1.notify_all();
    }

    #[test]
    fn plays_the_decoder_through_then_ends() {
        let s = setup(5000, None, true);
        s.feed.wait_ready(0.5, Duration::from_secs(5)).unwrap();
        let silent = s.feed.silent();
        let out: Vec<f32> = s.source.collect();
        // Silent frames only where the reader got ahead of the decoder; the rest is the ramp.
        let silent = silent.load(Ordering::Relaxed) as usize;
        assert_eq!(out.len(), 10_000 + 2 * silent);
        let ramp: Vec<f32> = out.into_iter().filter(|&x| x != 0.0).collect();
        assert_eq!(ramp.len(), 9998);
        assert!(ramp.chunks(2).enumerate().all(|(i, f)| f[0] == (i + 1) as f32 && f[1] == (i + 1) as f32));
    }

    #[test]
    fn a_slow_decoder_gives_silence_not_counted_and_never_blocks() {
        let mut s = setup(5000, None, false);
        let t = Instant::now();
        // Nothing decoded: whole frames of silence, at once.
        let first: Vec<f32> = s.source.by_ref().take(20).collect();
        assert!(t.elapsed() < Duration::from_millis(500));
        assert!(first.iter().all(|&x| x == 0.0));
        assert_eq!(s.feed.silent().load(Ordering::Relaxed), 10);
        assert!(s.feed.starving());
        open(&s.gate, true);
        s.feed.wait_ready(0.5, Duration::from_secs(5)).unwrap();
        assert_eq!(s.source.next(), Some(0.0)); // frame 0 of the ramp
        assert!(!s.feed.starving());
        assert_eq!(s.source.next(), Some(0.0));
        assert_eq!(s.source.next(), Some(1.0));
    }

    #[test]
    fn a_seek_returns_at_once_and_lands_on_the_decode_thread() {
        let mut s = setup(10_000, None, true);
        s.feed.wait_ready(1.0, Duration::from_secs(5)).unwrap();
        // Block the decoder (a range request on its way): the seek still returns at once.
        open(&s.gate, false);
        let t = Instant::now();
        s.source.try_seek(Duration::from_secs(7)).unwrap();
        assert!(t.elapsed() < Duration::from_millis(100));
        assert_eq!(s.source.next(), Some(0.0));
        open(&s.gate, true);
        s.feed.wait_ready(0.5, Duration::from_secs(5)).unwrap();
        // Finish the silent frame, then frame 7000.
        let after: Vec<f32> = s.source.by_ref().skip_while(|&x| x == 0.0).take(2).collect();
        assert_eq!(after, [7000.0, 7000.0]);
        assert_eq!(s.seeks.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_broken_stream_is_not_an_end() {
        let mut s = setup(5000, Some(1000), false);
        *s.broken.lock().unwrap() = Some("Couldn't reach the server (connection reset)".into());
        open(&s.gate, true);
        s.feed.wait_ready(0.5, Duration::from_secs(5)).unwrap();
        let played: Vec<f32> = s.source.by_ref().take(4000).collect();
        // Everything before the break, then silence: never `None`.
        assert_eq!(played.len(), 4000);
        assert_eq!(played[1999], 999.0);
        assert!(played[2000..].iter().all(|&x| x == 0.0));
        assert_eq!(s.feed.failed().as_deref(), Some("Couldn't reach the server (connection reset)"));
    }

    #[test]
    fn failing_before_any_audio_fails_the_wait() {
        let s = setup(5000, Some(0), false);
        *s.broken.lock().unwrap() = Some("Not found on the server: song".into());
        open(&s.gate, true);
        let e = s.feed.wait_ready(0.5, Duration::from_secs(5)).err();
        assert_eq!(e.as_deref(), Some("Not found on the server: song"));
    }

    #[test]
    fn the_failure_check_hears_where_the_decoder_stopped() {
        let ramp = Ramp { n: 5000, i: 0, gate: Arc::new((Mutex::new(true), Condvar::new())), fail_at: None, seeks: Arc::default() };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let (mut source, feed) = Feed::start(Box::new(ramp), move |t| {
            s2.lock().unwrap().push(t);
            None
        }, || {});
        feed.wait_ready(0.1, Duration::from_secs(5)).unwrap();
        source.try_seek(Duration::from_secs(2)).unwrap();
        let n = source.by_ref().filter(|&x| x != 0.0).count();
        assert_eq!(n, 6000, "frames 2000..5000, stereo");
        let t = *seen.lock().unwrap().last().unwrap();
        assert!((t - 5.0).abs() < 1e-6, "{t}");
    }

    #[test]
    fn dropping_the_source_stops_the_stream() {
        let s = setup(100_000, None, true);
        let closed = s.closed.clone();
        drop(s.source);
        assert!(closed.load(Ordering::SeqCst));
    }

    #[test]
    fn memory_is_bounded() {
        let s = setup(1_000_000, None, true);
        std::thread::sleep(Duration::from_millis(300));
        let queued = s.feed.lock().queued;
        assert!(queued <= s.feed.cap() + CHUNK_FRAMES * 2, "{queued}");
    }
}
