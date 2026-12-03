//! The listening history in the app: the tracker fed after every message (`State::apply`), the
//! history read into memory for the Stats page and the recap, and Settings → Advanced →
//! Listening history (pause, clear). `crate::listening` counts and writes;
//! `uzumaki_ctl::listening` has the format and the sums.

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use uzumaki_ctl::listening::{self as log, Period, Record, Summary};

use super::State;
use crate::listening::{Seen, Tracker};

/// A value worked out once per key (`Listening::summary`, `recap_years`).
type Memo<K, V> = std::cell::RefCell<Option<(K, V)>>;

#[derive(Default)]
pub struct Listening {
    tracker: Tracker,
    /// The real app writes (headless runs and tests never do).
    pub writing: bool,
    /// The whole history, oldest first, once read; then each segment as it closes.
    pub records: Vec<Record>,
    pub loaded: bool,
    /// Bumped on every change of `records`: the Stats page's sums are cached against it.
    pub generation: u64,
    /// "Clear listening history" asked "really?".
    pub confirm_clear: bool,
    /// Fixed "now" for scenes (Unix seconds); the clock otherwise.
    pub now_override: Option<i64>,
    /// The last summary worked out, by (generation, period, local day).
    cache: Memo<(u64, Period, i64), Rc<Summary>>,
    /// The recap years, by (generation, local day).
    years: Memo<(u64, i64), Vec<i32>>,
}

fn mono() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(crate::clock::now);
    crate::clock::now().saturating_duration_since(start).as_secs_f64()
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Listening {
    /// Unix seconds now (or a scene's fixed moment).
    pub fn now(&self) -> i64 {
        self.now_override.unwrap_or_else(unix_now)
    }

    /// The sums for `period`, worked out once per change of the history, period or day.
    pub fn summary(&self, period: Period) -> Rc<Summary> {
        let now = self.now();
        let key = (self.generation, period, log::local(now).days);
        if let Some((k, s)) = self.cache.borrow().as_ref()
            && *k == key
        {
            return s.clone();
        }
        let s = Rc::new(log::summarize(&self.records, period, now, &log::local));
        *self.cache.borrow_mut() = Some((key, s.clone()));
        s
    }

    /// The years with a recap to show (past years with plays, this one from December).
    pub fn recap_years(&self) -> Vec<i32> {
        let now = self.now();
        let key = (self.generation, log::local(now).days);
        if let Some((k, y)) = self.years.borrow().as_ref()
            && *k == key
        {
            return y.clone();
        }
        let y = log::recap_years(&self.records, now, &log::local);
        *self.years.borrow_mut() = Some((key, y.clone()));
        y
    }

    fn push(&mut self, records: &[Record]) {
        if records.is_empty() {
            return;
        }
        self.records.extend_from_slice(records);
        self.generation += 1;
    }
}

impl State {
    /// The real app: writing on, the history read on a thread.
    pub(crate) fn start_listening(&mut self) {
        self.listening.writing = true;
        crate::listening::start(log::dir());
        let Some(handle) = self.handle.clone() else { return };
        crate::listening::load(move |records| {
            handle.update(move |s: &mut State, _| {
                // Segments closed while it was read come after the older ones.
                let fresh = std::mem::replace(&mut s.listening.records, records);
                s.listening.records.extend(fresh);
                s.listening.loaded = true;
                s.listening.generation += 1;
            });
        });
    }

    /// After every message: counts what played (`crate::listening`).
    pub(super) fn listening_sync(&mut self) {
        if !self.settings.listening_log {
            return;
        }
        let p = &self.playback;
        let done = self.listening.tracker.observe(Seen {
            song: p.song.as_ref(),
            playing: p.state == crate::bridge::PlayState::Playing && self.resume.is_none(),
            position: p.position,
            mono: mono(),
            unix: unix_now(),
        });
        self.listening_closed(done);
    }

    fn listening_closed(&mut self, done: Vec<Record>) {
        if done.is_empty() {
            return;
        }
        self.listening.push(&done);
        if self.listening.writing {
            crate::listening::write(done);
        }
    }

    /// Settings → Advanced → "Keep listening history".
    pub fn set_listening_log(&mut self, on: bool) {
        if self.settings.listening_log == on {
            return;
        }
        if !on {
            // What was heard until now is kept.
            let last: Vec<Record> = self.listening.tracker.end().into_iter().collect();
            self.listening_closed(last);
        }
        self.settings.listening_log = on;
        self.save_settings();
    }

    /// Settings → Advanced → "Clear listening history" (asks first).
    pub fn clear_listening(&mut self) {
        if !self.listening.confirm_clear {
            self.listening.confirm_clear = true;
            return;
        }
        self.listening.confirm_clear = false;
        let _ = self.listening.tracker.end();
        self.listening.records.clear();
        self.listening.generation += 1;
        if !self.listening.writing {
            return;
        }
        let handle = self.handle.clone();
        crate::listening::clear(move |r| {
            if let Some(h) = handle {
                h.update(move |s: &mut State, _| {
                    s.toast = Some(match r {
                        Ok(()) => "Listening history cleared.".into(),
                        Err(e) => format!("Couldn't clear the listening history: {e}"),
                    });
                });
            }
        });
    }

    /// Scenes: a fixed history and "now".
    pub fn listening_for_scene(&mut self, records: Vec<Record>, now: i64) {
        self.listening.records = records;
        self.listening.loaded = true;
        self.listening.now_override = Some(now);
        self.listening.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::PlayState;

    fn test_song() -> crate::models::Song {
        crate::models::Song {
            album_artist: None,
            id: "a".into(),
            catalog_id: None,
            title: "A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_is_fallback: false,
            guessed: Default::default(),
            duration: 200.0,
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

    #[test]
    fn played_time_reaches_the_history_and_the_sums() {
        crate::clock::freeze();
        let mut s = State::offline();
        let song = test_song();
        s.playback.song = Some(song.clone());
        s.playback.state = PlayState::Playing;
        for i in 0..=45 {
            s.playback.position = i as f64;
            s.listening_sync();
            crate::clock::advance(std::time::Duration::from_secs(1));
        }
        s.playback.state = PlayState::Paused;
        s.listening_sync();
        assert_eq!(s.listening.records.len(), 1);
        assert_eq!((s.listening.records[0].s, s.listening.records[0].p), (45.0, 1));
        let sum = s.listening.summary(Period::All);
        assert_eq!((sum.secs, sum.plays), (45.0, 1));
        // Cached until the history changes.
        assert!(Rc::ptr_eq(&sum, &s.listening.summary(Period::All)));
        // Paused logging keeps what was heard and adds nothing more.
        s.playback.state = PlayState::Playing;
        s.set_listening_log(false);
        for i in 46..=100 {
            s.playback.position = i as f64;
            s.listening_sync();
            crate::clock::advance(std::time::Duration::from_secs(1));
        }
        assert_eq!(s.listening.records.len(), 1);
        // Clear asks first, then empties it.
        s.clear_listening();
        assert_eq!(s.listening.records.len(), 1);
        s.clear_listening();
        assert!(s.listening.records.is_empty());
        assert_eq!(s.listening.summary(Period::All).secs, 0.0);
    }

    #[test]
    fn a_resumed_song_waiting_for_play_counts_nothing() {
        crate::clock::freeze();
        let mut s = State::offline();
        s.playback.song = Some(test_song());
        s.playback.state = PlayState::Playing;
        s.resume = Some(Default::default());
        for i in 0..=40 {
            s.playback.position = i as f64;
            s.listening_sync();
            crate::clock::advance(std::time::Duration::from_secs(1));
        }
        s.resume = None;
        s.playback.state = PlayState::Paused;
        s.listening_sync();
        assert!(s.listening.records.is_empty());
    }
}
