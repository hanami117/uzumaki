//! An HTTP body as a `Read + Seek` for symphonia, without downloading the whole file first.
//!
//! A download thread reads ahead into a window (`AHEAD` bytes past the reader at most) while the
//! decoder reads from it. A seek inside the window (or a little past its end) costs nothing; a
//! seek outside it drops the window and starts a new request with `Range: bytes=<pos>-`. A
//! server that ignores ranges (200 instead of 206) still works: the thread skips up to the
//! wanted byte. Bodies without a length (transcodes) are read front to back only (`seekable`
//! false); the player seeks those with a new stream at a time offset instead.
//!
//! A connection that drops (or ends before the length the server announced) is opened again
//! from the byte where it stopped, `RETRIES` times with a growing pause, when the server takes
//! ranges. Otherwise, or once those tries are spent, the stream fails for good: `Health::error`
//! says why (the player then opens the song again at the time it had reached).
//!
//! Reads wait for the thread at most `STALL` without progress, then fail (the player then says
//! it couldn't play, instead of hanging). Memory is bounded: at most `AHEAD + BEHIND` bytes per
//! stream (12 MB), about a minute of a 16-bit FLAC ahead of the decoder and more for anything
//! smaller. The decoder runs on its own thread (`local::feed`), never on the audio callback.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Read ahead of the decoder at most this much.
const AHEAD: u64 = 8 << 20;
/// Bytes kept behind the decoder for cheap backward seeks; trimmed down to `BEHIND_KEEP`.
const BEHIND: u64 = 4 << 20;
const BEHIND_KEEP: u64 = 1 << 20;
/// A seek up to this far past the downloaded end waits for the download instead of a new request.
const JUMP: u64 = 512 << 10;
const CHUNK: usize = 64 << 10;
/// A read waits this long without any progress, then fails.
const STALL: Duration = Duration::from_secs(25);
/// A dropped connection is opened again from where it stopped this many times (ranges only).
const RETRIES: u32 = 4;
/// Pause before retry `n` (1-based): 0.5 s, 1 s, 2 s, 4 s.
fn backoff(n: u32) -> Duration {
    let unit = if cfg!(test) { 5 } else { 250 };
    Duration::from_millis(unit << n.min(6))
}

/// A body opened at some byte.
pub struct Opened {
    pub reader: Box<dyn Read + Send>,
    /// The byte the reader starts at (0 when the server ignored the range).
    pub start: u64,
    /// The whole body's length, when the server said.
    pub total: Option<u64>,
    /// The server takes byte ranges (206, or `Accept-Ranges: bytes`).
    pub ranges: bool,
    /// The body's `Content-Type`, lower case ("audio/mpeg").
    pub content_type: Option<String>,
}

/// Where bodies come from (HTTP in the app, memory in tests).
pub trait Source: Send + Sync + 'static {
    /// The body from byte `from` on (or from 0 when the server can't do ranges).
    fn open(&self, from: u64) -> Result<Opened, String>;
}

struct Buf {
    /// Bumped by each new request: an older download thread stops.
    generation: u64,
    /// The window: `data` holds bytes `start..start + data.len()`.
    start: u64,
    data: Vec<u8>,
    /// The current download ended (end of body, or `err`).
    done: bool,
    err: Option<String>,
    /// The reader's position, so the thread knows how far ahead it is.
    read_at: u64,
    closed: bool,
    /// Bytes ever received (progress, for the stall check).
    received: u64,
    /// The download gave up for good (no more retries): why. Kept across seeks.
    failed: Option<String>,
}

struct Shared {
    buf: Mutex<Buf>,
    cv: Condvar,
    src: Arc<dyn Source>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Buf> {
        self.buf.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// See the module docs.
pub struct HttpStream {
    sh: Arc<Shared>,
    pos: u64,
    total: Option<u64>,
    seekable: bool,
    content_type: Option<String>,
}

/// A look at a stream from outside (the decoder owns the stream itself).
#[derive(Clone)]
pub struct Health(Arc<Shared>);

impl Health {
    /// Why the stream failed for good, if it did.
    pub fn error(&self) -> Option<String> {
        self.0.lock().failed.clone()
    }

    /// Stops the stream: a read waiting for data returns at once, the download stops.
    pub fn cancel(&self) {
        let mut b = self.0.lock();
        b.closed = true;
        self.0.cv.notify_all();
    }
}

impl HttpStream {
    /// Opens the body (the first request runs here, so a refused or missing stream fails now).
    pub fn open(src: Arc<dyn Source>) -> Result<Self, String> {
        let first = src.open(0)?;
        let total = first.total;
        let seekable = total.is_some() && first.ranges;
        let content_type = first.content_type.clone();
        let sh = Arc::new(Shared {
            buf: Mutex::new(Buf { generation: 0, start: 0, data: Vec::new(), done: false, err: None, read_at: 0, closed: false, received: 0, failed: None }),
            cv: Condvar::new(),
            src,
        });
        let s2 = sh.clone();
        spawn(move || download(&s2, 0, first, 0));
        Ok(Self { sh, pos: 0, total, seekable, content_type })
    }

    pub fn health(&self) -> Health {
        Health(self.sh.clone())
    }

    /// The first answer's `Content-Type`, lower case.
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    pub fn len(&self) -> Option<u64> {
        self.total
    }

    pub fn seekable(&self) -> bool {
        self.seekable
    }

    /// Drops the window and asks for the body from `pos` on a new thread.
    fn restart(&self, b: &mut Buf, pos: u64) {
        b.generation += 1;
        b.start = pos;
        b.data = Vec::new();
        b.done = false;
        b.err = None;
        b.failed = None;
        let generation = b.generation;
        let sh = self.sh.clone();
        spawn(move || match sh.src.open(pos) {
            Ok(o) => download(&sh, generation, o, pos),
            Err(e) => fail(&sh, generation, e),
        });
    }
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("subsonic-stream".into()).spawn(f);
}

/// The download of one request has ended for good: the reader gets `e` at the end of the data.
fn fail(sh: &Shared, generation: u64, e: String) {
    let mut b = sh.lock();
    if b.generation == generation {
        b.err = Some(e.clone());
        b.failed = Some(e);
        b.done = true;
    }
    sh.cv.notify_all();
}

/// The download thread of one request: reads `o` into the window while it is current. A
/// connection that breaks is opened again from where it stopped (see the module docs).
fn download(sh: &Shared, generation: u64, mut o: Opened, want: u64) {
    let mut skip = want.saturating_sub(o.start);
    let mut chunk = vec![0u8; CHUNK];
    let mut tries = 0u32;
    loop {
        {
            let mut b = sh.lock();
            loop {
                if b.closed || b.generation != generation {
                    return;
                }
                let end = b.start + b.data.len() as u64;
                if end.saturating_sub(b.read_at) < AHEAD {
                    break;
                }
                b = sh.cv.wait_timeout(b, Duration::from_millis(500)).unwrap_or_else(PoisonError::into_inner).0;
            }
        }
        let broke = match o.reader.read(&mut chunk) {
            Ok(0) => {
                // The end, unless the server had announced more.
                let b = sh.lock();
                let end = b.start + b.data.len() as u64;
                match o.total {
                    Some(t) if end < t => Some(format!("the connection closed at byte {end} of {t}")),
                    _ => None,
                }
            }
            Ok(n) => {
                let mut b = sh.lock();
                if b.closed || b.generation != generation {
                    return;
                }
                let mut part = &chunk[..n];
                if skip > 0 {
                    let k = skip.min(n as u64) as usize;
                    skip -= k as u64;
                    part = &part[k..];
                }
                b.data.extend_from_slice(part);
                b.received += part.len() as u64;
                // Keep a little behind the reader for small backward seeks, not the whole song.
                let behind = b.read_at.saturating_sub(b.start);
                if behind > BEHIND {
                    let drop = (behind - BEHIND_KEEP) as usize;
                    b.data.drain(..drop);
                    b.start += drop as u64;
                }
                if !part.is_empty() {
                    tries = 0;
                }
                sh.cv.notify_all();
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => Some(super::client::short_io(&e.to_string())),
        };
        let Some(why) = broke else {
            let mut b = sh.lock();
            if b.generation == generation {
                b.done = true;
            }
            sh.cv.notify_all();
            return;
        };
        // Broken: open it again from where it stopped, when the server can.
        if !o.ranges || o.total.is_none() || tries >= RETRIES {
            return fail(sh, generation, why);
        }
        tries += 1;
        let deadline = Instant::now() + backoff(tries);
        loop {
            let b = sh.lock();
            if b.closed || b.generation != generation {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            drop(sh.cv.wait_timeout(b, left).unwrap_or_else(PoisonError::into_inner));
        }
        // The next byte the window needs is its end; whatever the new answer sends before that
        // (all of it when the server ignored the range) is skipped.
        let from = {
            let b = sh.lock();
            b.start + b.data.len() as u64
        };
        match sh.src.open(from) {
            Ok(again) if again.start <= from => {
                skip = from - again.start;
                o = again;
            }
            Ok(_) => return fail(sh, generation, "the server sent the wrong part of the song".into()),
            Err(e) if tries >= RETRIES => return fail(sh, generation, e),
            Err(_) => {}
        }
    }
}

impl Read for HttpStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.total.is_some_and(|t| self.pos >= t) {
            return Ok(0);
        }
        let sh = self.sh.clone();
        let mut b = sh.lock();
        b.read_at = self.pos;
        let mut waited_from = Instant::now();
        let mut progress = b.received;
        loop {
            if b.closed {
                // Not `Interrupted`: `read_exact` would try again for ever.
                return Err(io::Error::other("stream closed"));
            }
            let end = b.start + b.data.len() as u64;
            if self.pos >= b.start && self.pos < end {
                let at = (self.pos - b.start) as usize;
                let n = out.len().min(b.data.len() - at);
                out[..n].copy_from_slice(&b.data[at..at + n]);
                self.pos += n as u64;
                b.read_at = self.pos;
                sh.cv.notify_all();
                return Ok(n);
            }
            if self.pos == end && b.done {
                return match b.err.clone() {
                    Some(e) => Err(io::Error::other(e)),
                    None => Ok(0),
                };
            }
            if self.pos < b.start || self.pos > end + JUMP || (b.done && self.pos > end) {
                self.restart(&mut b, self.pos);
                waited_from = Instant::now();
            }
            if b.received != progress {
                progress = b.received;
                waited_from = Instant::now();
            }
            if waited_from.elapsed() >= STALL {
                let why = super::Error::Network("the server stopped sending".into()).to_string();
                b.failed = Some(why.clone());
                return Err(io::Error::new(io::ErrorKind::TimedOut, why));
            }
            b = sh.cv.wait_timeout(b, Duration::from_millis(250)).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Seek for HttpStream {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => match self.total {
                Some(t) => t.checked_add_signed(d),
                None => return Err(io::Error::new(io::ErrorKind::Unsupported, "stream length unknown")),
            },
        };
        let new = new.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        if new != self.pos && !self.seekable {
            // Forward within what is coming anyway is fine; anything else can't be done.
            let b = self.sh.lock();
            let end = b.start + b.data.len() as u64;
            if new < b.start || new > end + JUMP {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "this stream can't seek"));
            }
        }
        self.pos = new;
        Ok(new)
    }
}

impl Drop for HttpStream {
    fn drop(&mut self) {
        let mut b = self.sh.lock();
        b.closed = true;
        b.data = Vec::new();
        self.sh.cv.notify_all();
    }
}

/// A Subsonic `stream`/`download` URL over HTTP.
pub struct HttpSource {
    pub agent: ureq::Agent,
    pub url: String,
}

/// `Content-Range: bytes 100-999/1000` → (100, Some(1000)).
pub fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let start = range.split('-').next()?.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

/// A transport error (no answer) in the words of `client::Error::Network`, so the player and the
/// app know the server, not the song, is the problem.
fn network(e: &str) -> String {
    super::Error::Network(super::client::short_io(e)).to_string()
}

impl Source for HttpSource {
    fn open(&self, from: u64) -> Result<Opened, String> {
        let resp = super::client::retry_connect(|| self.agent.get(&self.url).header("Range", format!("bytes={from}-")).call())
            .map_err(|e| network(&e.to_string()))?;
        let status = resp.status().as_u16();
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let content_type = header("content-type").unwrap_or_default().to_ascii_lowercase();
        // Subsonic errors come back as a normal (200) JSON or XML answer.
        if content_type.contains("json") || content_type.contains("xml") || status >= 400 {
            let body = resp.into_body().with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
            return Err(match super::client::parse_response(status, &body) {
                // A proxy in front of a server that is down, restarting or overloaded.
                Err(super::Error::Protocol(_)) if matches!(status, 502..=504) => network(&format!("HTTP {status}")),
                Err(super::Error::Protocol(_)) if status == 404 => "Not found on the server (HTTP 404)".into(),
                Err(e) => e.to_string(),
                Ok(_) => format!("the server sent {content_type} instead of audio"),
            });
        }
        let length: Option<u64> = header("content-length").and_then(|v| v.trim().parse().ok());
        let (start, total, ranges) = if status == 206 {
            let (start, total) = header("content-range").as_deref().and_then(parse_content_range).unwrap_or((from, None));
            (start, total.or(length.map(|l| l + start)), true)
        } else {
            let accepts = header("accept-ranges").is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
            (0, length, accepts)
        };
        let content_type = (!content_type.is_empty()).then_some(content_type);
        Ok(Opened { reader: Box::new(resp.into_body().into_reader()), start, total, ranges, content_type })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A body in memory that honours ranges (or not), counting requests.
    pub struct MemSource {
        pub data: Vec<u8>,
        pub ranges: bool,
        pub sized: bool,
        pub opens: AtomicUsize,
    }

    impl Source for MemSource {
        fn open(&self, from: u64) -> Result<Opened, String> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            let start = if self.ranges { from.min(self.data.len() as u64) } else { 0 };
            let body = self.data[start as usize..].to_vec();
            Ok(Opened {
                reader: Box::new(io::Cursor::new(body)),
                start,
                total: self.sized.then_some(self.data.len() as u64),
                ranges: self.ranges,
                content_type: None,
            })
        }
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn mem(n: usize, ranges: bool, sized: bool) -> Arc<MemSource> {
        Arc::new(MemSource { data: data(n), ranges, sized, opens: AtomicUsize::new(0) })
    }

    #[test]
    fn reads_the_whole_body_in_order() {
        let src = mem(300_000, true, true);
        let mut s = HttpStream::open(src.clone()).unwrap();
        assert!(s.seekable());
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out, src.data);
        assert_eq!(src.opens.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_far_seek_asks_for_a_range_and_a_near_one_does_not() {
        // Longer than the window can ever hold (`AHEAD` ahead, at most `BEHIND` behind), so the
        // end is out of reach however fast the download runs. (A 3 MB body fitted whole: once
        // downloaded, every seek was a near one, and the test depended on the download's speed.)
        let src = mem((AHEAD + BEHIND + (1 << 20)) as usize, true, true);
        let mut s = HttpStream::open(src.clone()).unwrap();
        let mut b = [0u8; 16];
        s.read_exact(&mut b).unwrap();
        // Near: inside the window or just past it.
        s.seek(SeekFrom::Start(100)).unwrap();
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[100..116]);
        assert_eq!(src.opens.load(Ordering::SeqCst), 1, "a near seek is free");
        // From the end (m4a's moov atom, ID3v1): past what the window may hold.
        s.seek(SeekFrom::End(-128)).unwrap();
        let mut tail = Vec::new();
        s.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, src.data[src.data.len() - 128..]);
        assert_eq!(src.opens.load(Ordering::SeqCst), 2, "a far seek is one range request");
        // Back to the start: the window is at the end now, a new request.
        s.seek(SeekFrom::Start(10)).unwrap();
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[10..26]);
        assert_eq!(src.opens.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_body_the_window_holds_whole_seeks_without_new_requests() {
        // The other side of the same rule: once a short body is all downloaded, the end and the
        // start are both in the window.
        let src = mem(300_000, true, true);
        let mut s = HttpStream::open(src.clone()).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        s.seek(SeekFrom::End(-128)).unwrap();
        let mut tail = Vec::new();
        s.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, src.data[src.data.len() - 128..]);
        s.seek(SeekFrom::Start(10)).unwrap();
        let mut b = [0u8; 16];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[10..26]);
        assert_eq!(src.opens.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_server_without_ranges_still_seeks_by_skipping() {
        let src = mem(2_000_000, false, true);
        let mut s = HttpStream::open(src.clone()).unwrap();
        assert!(!s.seekable());
        // Forward seeks within what is coming are allowed.
        s.seek(SeekFrom::Start(1000)).unwrap();
        let mut b = [0u8; 8];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[1000..1008]);
    }

    #[test]
    fn an_unsized_stream_is_not_seekable_from_the_end() {
        let src = mem(10_000, false, false);
        let mut s = HttpStream::open(src).unwrap();
        assert!(s.seek(SeekFrom::End(-10)).is_err());
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        assert_eq!(out.len(), 10_000);
    }

    #[test]
    fn content_range_parses() {
        assert_eq!(parse_content_range("bytes 100-999/1000"), Some((100, Some(1000))));
        assert_eq!(parse_content_range("bytes 0-99/*"), Some((0, None)));
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }

    struct Failing;
    impl Source for Failing {
        fn open(&self, _from: u64) -> Result<Opened, String> {
            Err("Not found on the server: song".into())
        }
    }

    #[test]
    fn a_refused_stream_fails_at_open() {
        assert_eq!(HttpStream::open(Arc::new(Failing)).err().unwrap(), "Not found on the server: song");
    }
}
