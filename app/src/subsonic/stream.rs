//! An HTTP body as a `Read + Seek` for symphonia, without downloading the whole file first.
//!
//! A download thread reads ahead into a window (`AHEAD` bytes past the reader at most) while the
//! decoder reads from it. A seek inside the window (or a little past its end) costs nothing; a
//! seek outside it drops the window and starts a new request with `Range: bytes=<pos>-`. A
//! server that ignores ranges (200 instead of 206) still works: the thread skips up to the
//! wanted byte. Bodies without a length (transcodes) are read front to back only (`seekable`
//! false); the player seeks those with a new stream at a time offset instead.
//!
//! Reads wait for the thread at most `STALL` without progress, then fail (the player then says
//! it couldn't play, instead of hanging).

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Read ahead of the decoder at most this much.
const AHEAD: u64 = 32 << 20;
/// Bytes kept behind the decoder for cheap backward seeks; trimmed down to `BEHIND_KEEP`.
const BEHIND: u64 = 24 << 20;
const BEHIND_KEEP: u64 = 8 << 20;
/// A seek up to this far past the downloaded end waits for the download instead of a new request.
const JUMP: u64 = 512 << 10;
const CHUNK: usize = 64 << 10;
/// A read waits this long without any progress, then fails.
const STALL: Duration = Duration::from_secs(25);

/// A body opened at some byte.
pub struct Opened {
    pub reader: Box<dyn Read + Send>,
    /// The byte the reader starts at (0 when the server ignored the range).
    pub start: u64,
    /// The whole body's length, when the server said.
    pub total: Option<u64>,
    /// The server takes byte ranges (206, or `Accept-Ranges: bytes`).
    pub ranges: bool,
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
}

impl HttpStream {
    /// Opens the body (the first request runs here, so a refused or missing stream fails now).
    pub fn open(src: Arc<dyn Source>) -> Result<Self, String> {
        let first = src.open(0)?;
        let total = first.total;
        let seekable = total.is_some() && first.ranges;
        let sh = Arc::new(Shared {
            buf: Mutex::new(Buf { generation: 0, start: 0, data: Vec::new(), done: false, err: None, read_at: 0, closed: false, received: 0 }),
            cv: Condvar::new(),
            src,
        });
        let s2 = sh.clone();
        spawn(move || download(&s2, 0, first, 0));
        Ok(Self { sh, pos: 0, total, seekable })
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
        let generation = b.generation;
        let sh = self.sh.clone();
        spawn(move || {
            match sh.src.open(pos) {
                Ok(o) => download(&sh, generation, o, pos),
                Err(e) => {
                    let mut b = sh.lock();
                    if b.generation == generation {
                        b.err = Some(e);
                        b.done = true;
                    }
                    sh.cv.notify_all();
                }
            }
        });
    }
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("subsonic-stream".into()).spawn(f);
}

/// The download thread of one request: reads `o` into the window while it is current.
fn download(sh: &Shared, generation: u64, mut o: Opened, want: u64) {
    let mut skip = want.saturating_sub(o.start);
    let mut chunk = vec![0u8; CHUNK];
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
        let n = match o.reader.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let mut b = sh.lock();
                if b.generation == generation {
                    b.err = Some(e.to_string());
                    b.done = true;
                }
                sh.cv.notify_all();
                return;
            }
        };
        let mut b = sh.lock();
        if b.closed || b.generation != generation {
            return;
        }
        if n == 0 {
            b.done = true;
            sh.cv.notify_all();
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
        sh.cv.notify_all();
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
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the server stopped sending"));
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

impl Source for HttpSource {
    fn open(&self, from: u64) -> Result<Opened, String> {
        let resp = self.agent.get(&self.url).header("Range", format!("bytes={from}-")).call().map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        let content_type = header("content-type").unwrap_or_default().to_ascii_lowercase();
        // Subsonic errors come back as a normal (200) JSON or XML answer.
        if content_type.contains("json") || content_type.contains("xml") || status >= 400 {
            let body = resp.into_body().with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
            return Err(match super::client::parse_response(status, &body) {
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
        Ok(Opened { reader: Box::new(resp.into_body().into_reader()), start, total, ranges })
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
        let src = mem(3_000_000, true, true);
        let mut s = HttpStream::open(src.clone()).unwrap();
        let mut b = [0u8; 16];
        s.read_exact(&mut b).unwrap();
        // Near: inside the window or just past it.
        s.seek(SeekFrom::Start(100)).unwrap();
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[100..116]);
        // From the end (m4a's moov atom, ID3v1).
        s.seek(SeekFrom::End(-128)).unwrap();
        let mut tail = Vec::new();
        s.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, src.data[src.data.len() - 128..]);
        // Back to the start: the old window is gone, a new request.
        s.seek(SeekFrom::Start(10)).unwrap();
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &src.data[10..26]);
        assert!(src.opens.load(Ordering::SeqCst) >= 2);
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
