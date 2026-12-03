//! The listening history's writing side: counts the time songs actually play and appends it to
//! the log (`uzumaki_ctl::listening` has the format, the files and the sums).
//!
//! **What counts.** `State::apply` shows the tracker the playback after every message (the
//! bridge, the local player, AirPlay and Chromecast all report time through it). Counted is the
//! reported position moving forward while playing, and only as fast as the wall clock allows
//! (plus `SLACK` for MusicKit's whole-second reports): a pause, a seek either way, buffering and a
//! resumed song waiting for Play add nothing. A muted song still counts (volume isn't playback,
//! and speakers have volumes of their own). A jump back to the start of the same song after it
//! was heard (repeat one, or Previous) is a new play.
//!
//! **Segments.** Heard time goes into the open segment, which closes on a song change, a pause,
//! at quit and at each quarter-hour (see the format's notes). Closed segments go to a writer
//! thread; at exit (`flush`, from `main` and an `atexit` handler) the queue and the open segment
//! are written on the spot.

use std::path::PathBuf;
use std::sync::{Condvar, Mutex};

use uzumaki_ctl::listening::{self as log, Record};

use crate::models::Song;

/// Seconds a report may run ahead of the wall clock and still count (whole-second reports).
const SLACK: f64 = 1.5;
/// Segments shorter than this are dropped (a song skipped at once).
const MIN_SEGMENT: f64 = 0.5;
/// Segments close at these boundaries of Unix time, so each one sits in one local hour.
const QUARTER: i64 = 900;

/// What the tracker is shown after each message.
pub struct Seen<'a> {
    pub song: Option<&'a Song>,
    pub playing: bool,
    /// Seconds into the song, as reported.
    pub position: f64,
    /// A monotonic clock, seconds.
    pub mono: f64,
    /// Unix seconds.
    pub unix: i64,
}

struct Play {
    /// The song as the log stores it (`t`, `s`, `p` are the open segment's).
    rec: Record,
    threshold: f64,
    /// Seconds heard in this play so far, and whether it already counted as a play.
    total: f64,
    counted: bool,
    /// The open segment: `rec.t`/`rec.s`/`rec.p` are valid while true.
    open: bool,
    last_pos: f64,
    last_mono: f64,
    was_playing: bool,
}

#[derive(Default)]
pub struct Tracker {
    play: Option<Play>,
}

fn record_of(song: &Song) -> Record {
    Record {
        v: log::VERSION,
        t: 0,
        s: 0.0,
        p: 0,
        src: if song.is_local() { "local" } else { "apple" }.into(),
        id: song.id.clone(),
        cid: song.catalog_id.clone().filter(|c| *c != song.id),
        ti: song.title.clone(),
        ar: song.artist.clone(),
        al: if song.album_is_fallback { String::new() } else { song.album.clone() },
        dur: (song.duration * 10.0).round() / 10.0,
        art: song.artwork.as_ref().map(|a| a.template.clone()),
        bg: song.artwork.as_ref().and_then(|a| a.bg.clone()),
    }
}

impl Tracker {
    /// Takes in the playback now; returns the segments that closed.
    pub fn observe(&mut self, now: Seen) -> Vec<Record> {
        let mut done = Vec::new();
        let same = match (&self.play, now.song) {
            (Some(p), Some(s)) => p.rec.id == s.id,
            (None, None) => return done,
            _ => false,
        };
        if !same {
            done.extend(self.end());
            if let Some(song) = now.song {
                self.play = Some(Play {
                    threshold: log::play_threshold(song.duration),
                    rec: record_of(song),
                    total: 0.0,
                    counted: false,
                    open: false,
                    last_pos: now.position,
                    last_mono: now.mono,
                    was_playing: now.playing,
                });
            }
            return done;
        }
        let Some(p) = self.play.as_mut() else { return done };
        // Back at the start after hearing it (repeat one, Previous): a new play of the same song.
        if p.counted && now.position < 3.0 && p.last_pos - now.position > 10.0 {
            done.extend(close(p));
            p.total = 0.0;
            p.counted = false;
        }
        if now.playing && p.was_playing {
            let moved = now.position - p.last_pos;
            let wall = now.mono - p.last_mono;
            if moved > 0.0 && moved <= wall + SLACK {
                if p.open && p.rec.t.div_euclid(QUARTER) != now.unix.div_euclid(QUARTER) {
                    done.extend(close(p));
                }
                if !p.open {
                    p.open = true;
                    // Never before the quarter it is counted in (a segment split at the boundary).
                    p.rec.t = (now.unix - moved.round() as i64).max(now.unix.div_euclid(QUARTER) * QUARTER);
                    p.rec.s = 0.0;
                    p.rec.p = 0;
                }
                p.rec.s += moved;
                p.total += moved;
                if !p.counted && p.total >= p.threshold {
                    p.counted = true;
                    p.rec.p = 1;
                }
                publish_open(Some(&p.rec));
            }
        } else if !now.playing && p.open {
            done.extend(close(p));
        }
        p.last_pos = now.position;
        p.last_mono = now.mono;
        p.was_playing = now.playing;
        done
    }

    /// Ends the play (song gone, logging paused, history cleared); returns its open segment.
    pub fn end(&mut self) -> Option<Record> {
        let r = self.play.as_mut().and_then(close);
        self.play = None;
        r
    }
}

/// Closes `p`'s open segment; returns it if it is long enough to keep.
fn close(p: &mut Play) -> Option<Record> {
    if !p.open {
        return None;
    }
    p.open = false;
    publish_open(None);
    (p.rec.s >= MIN_SEGMENT).then(|| p.rec.clone())
}

// ---------------------------------------------------------------- writing

struct Out {
    dir: Option<PathBuf>,
    queue: Vec<Record>,
    /// The open segment, written only by `flush` at exit.
    open: Option<Record>,
}

static OUT: Mutex<Out> = Mutex::new(Out { dir: None, queue: Vec::new(), open: None });
static KICK: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// One writer at a time (the thread, or `flush` at exit).
static WRITE: Mutex<()> = Mutex::new(());

fn out() -> std::sync::MutexGuard<'static, Out> {
    OUT.lock().unwrap_or_else(|e| e.into_inner())
}

fn publish_open(r: Option<&Record>) {
    let mut o = out();
    if o.dir.is_some() {
        o.open = r.cloned();
    }
}

/// Turns writing on, into `dir` (the real app only: tests and headless runs never write).
pub fn start(dir: PathBuf) {
    out().dir = Some(dir);
    let _ = std::thread::Builder::new().name("listening".into()).spawn(writer);
    // SAFETY: registers a plain function that only takes locks and writes a file.
    unsafe { libc::atexit(at_exit) };
}

extern "C" fn at_exit() {
    flush();
}

/// Queues closed segments for the writer thread.
pub fn write(records: Vec<Record>) {
    if records.is_empty() {
        return;
    }
    {
        let mut o = out();
        if o.dir.is_none() {
            return;
        }
        o.queue.extend(records);
    }
    let (m, c) = &KICK;
    *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
    c.notify_one();
}

fn writer() {
    let (m, c) = &KICK;
    loop {
        {
            let mut due = m.lock().unwrap_or_else(|e| e.into_inner());
            while !*due {
                due = c.wait(due).unwrap_or_else(|e| e.into_inner());
            }
            *due = false;
        }
        write_now(false);
    }
}

fn write_now(with_open: bool) {
    let _w = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, mut batch) = {
        let mut o = out();
        let Some(dir) = o.dir.clone() else { return };
        let mut batch = std::mem::take(&mut o.queue);
        if with_open {
            batch.extend(o.open.take().filter(|r| r.s >= MIN_SEGMENT));
        }
        (dir, batch)
    };
    if batch.is_empty() {
        return;
    }
    batch.sort_by_key(|r| r.t);
    if let Err(e) = log::append(&dir, &batch, &log::local) {
        eprintln!("uzumaki: couldn't write the listening history: {e}");
    }
}

/// Writes everything now, the open segment too (at exit).
pub fn flush() {
    write_now(true);
}

/// Stops writing and deletes the history on a thread; `done` runs after.
pub fn clear(done: impl FnOnce(std::io::Result<()>) + Send + 'static) {
    let dir = {
        let mut o = out();
        o.queue.clear();
        o.open = None;
        o.dir.clone()
    };
    let Some(dir) = dir else {
        done(Ok(()));
        return;
    };
    let _ = std::thread::Builder::new().name("listening-clear".into()).spawn(move || {
        let _w = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        done(log::clear(&dir));
    });
}

/// Reads the whole history on a thread; `done` gets the records.
pub fn load(done: impl FnOnce(Vec<Record>) + Send + 'static) {
    let Some(dir) = out().dir.clone() else { return };
    let _ = std::thread::Builder::new().name("listening-read".into()).spawn(move || {
        let (records, bad) = log::read(&dir);
        if bad > 0 {
            eprintln!("uzumaki: skipped {bad} unreadable line(s) of the listening history");
        }
        done(records);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, dur: f64) -> Song {
        Song {
            album_artist: None,
            id: id.into(),
            catalog_id: None,
            title: format!("Song {id}"),
            artist: "Artist".into(),
            album: "Album".into(),
            album_is_fallback: false,
            guessed: Default::default(),
            duration: dur,
            track_number: None,
            disc_number: None,
            explicit: false,
            artwork: None,
            playable: true,
            genre: None,
            year: None,
            album_id: None,
            artists: Vec::new(),
        }
    }

    /// Feeds (mono seconds, playing, position) steps for `s`; returns every closed segment.
    struct Run {
        t: Tracker,
        out: Vec<Record>,
        unix0: i64,
    }

    impl Run {
        fn new() -> Self {
            // 12:00:00 UTC, on a quarter-hour.
            Self { t: Tracker::default(), out: Vec::new(), unix0: 1_796_040_000 }
        }
        fn at(&mut self, s: Option<&Song>, mono: f64, playing: bool, position: f64) {
            let unix = self.unix0 + mono as i64;
            self.out.extend(self.t.observe(Seen { song: s, playing, position, mono, unix }));
        }
        /// Plays `s` from `from` for `secs` seconds, a report each second, starting at `mono`.
        fn play(&mut self, s: &Song, mono: f64, from: f64, secs: u32) -> f64 {
            for i in 0..=secs {
                self.at(Some(s), mono + i as f64, true, from + i as f64);
            }
            mono + secs as f64
        }
        fn total(&self) -> f64 {
            self.out.iter().map(|r| r.s).sum()
        }
        fn plays(&self) -> u32 {
            self.out.iter().map(|r| u32::from(r.p)).sum()
        }
    }

    #[test]
    fn played_time_counts_and_a_song_change_closes_it() {
        let (a, b) = (song("a", 200.0), song("b", 200.0));
        let mut r = Run::new();
        let m = r.play(&a, 0.0, 0.0, 40);
        r.at(Some(&b), m + 0.1, true, 0.0);
        assert_eq!(r.out.len(), 1);
        assert_eq!((r.out[0].s, r.out[0].p, r.out[0].id.as_str()), (40.0, 1, "a"));
        assert_eq!(r.out[0].t, r.unix0);
    }

    #[test]
    fn a_pause_counts_nothing_and_closes_the_segment() {
        let a = song("a", 200.0);
        let mut r = Run::new();
        let m = r.play(&a, 0.0, 0.0, 20);
        // Paused for ten minutes: reports (if any) don't move.
        r.at(Some(&a), m + 1.0, false, 20.0);
        r.at(Some(&a), m + 600.0, false, 20.0);
        assert_eq!(r.total(), 20.0);
        assert_eq!(r.plays(), 0, "20 s is not a play yet");
        // Played on: the same play reaches 30 s in the second segment.
        let m = r.play(&a, m + 601.0, 20.0, 15);
        r.at(None, m + 0.5, false, 35.0);
        assert_eq!(r.out.len(), 2);
        assert_eq!(r.total(), 35.0);
        assert_eq!((r.out[0].p, r.out[1].p), (0, 1));
    }

    #[test]
    fn seeks_count_nothing() {
        let a = song("a", 300.0);
        let mut r = Run::new();
        let m = r.play(&a, 0.0, 0.0, 10);
        // Forward to 2:00, then back to 0:30: neither jump counts, what plays after does.
        let m = r.play(&a, m + 0.2, 120.0, 10);
        let m = r.play(&a, m + 0.2, 30.0, 10);
        r.at(None, m + 1.0, false, 0.0);
        assert_eq!(r.total(), 30.0);
        assert_eq!(r.plays(), 1);
    }

    #[test]
    fn reports_faster_than_the_clock_are_seeks() {
        let a = song("a", 300.0);
        let mut r = Run::new();
        r.at(Some(&a), 0.0, true, 0.0);
        r.at(Some(&a), 1.0, true, 1.0);
        r.at(Some(&a), 1.5, true, 6.0); // +5 s in half a second: a skip ahead
        r.at(Some(&a), 2.5, true, 7.0);
        r.at(None, 3.0, false, 0.0);
        assert_eq!(r.total(), 2.0);
    }

    #[test]
    fn a_short_song_plays_at_half_its_length() {
        let a = song("a", 40.0);
        let mut r = Run::new();
        let m = r.play(&a, 0.0, 0.0, 21);
        r.at(None, m + 1.0, false, 0.0);
        assert_eq!(r.plays(), 1);
    }

    #[test]
    fn segments_split_at_each_quarter_hour() {
        let a = song("a", 3600.0);
        let mut r = Run::new();
        r.unix0 -= 100; // start 100 s before 12:00
        let m = r.play(&a, 0.0, 0.0, 300);
        r.at(None, m + 1.0, false, 0.0);
        assert_eq!(r.out.len(), 2);
        // The second reaching 12:00:00 counts in the new quarter.
        assert_eq!((r.out[0].s, r.out[1].s), (99.0, 201.0));
        assert_eq!(r.out[1].t, 1_796_040_000);
        assert_eq!(r.total(), 300.0);
        assert_eq!(r.plays(), 1);
        assert_eq!((r.out[0].p, r.out[1].p), (1, 0));
    }

    #[test]
    fn repeat_one_is_a_new_play() {
        let a = song("a", 60.0);
        let mut r = Run::new();
        let m = r.play(&a, 0.0, 0.0, 60);
        let m = r.play(&a, m + 0.5, 0.0, 40);
        r.at(None, m + 1.0, false, 0.0);
        assert_eq!(r.plays(), 2);
        assert_eq!(r.total(), 100.0);
    }

    #[test]
    fn a_skip_right_away_leaves_nothing() {
        let (a, b) = (song("a", 200.0), song("b", 200.0));
        let mut r = Run::new();
        r.at(Some(&a), 0.0, true, 0.0);
        r.at(Some(&a), 0.3, true, 0.3);
        r.at(Some(&b), 0.4, true, 0.0);
        assert!(r.out.is_empty());
    }

    #[test]
    fn the_record_carries_the_song() {
        let mut a = song("i.lib", 200.0);
        a.catalog_id = Some("1440".into());
        a.artwork = Some(crate::models::Artwork { template: "https://x/{w}x{h}.jpg".into(), bg: Some("102030".into()) });
        let r = record_of(&a);
        assert_eq!((r.src.as_str(), r.cid.as_deref(), r.song_key()), ("apple", Some("1440"), "1440"));
        assert_eq!(r.bg.as_deref(), Some("102030"));
    }
}
