//! Vinyl mode (Settings → Playback): the app plays whole albums only, as a record player does.
//! An album starts at its first song and goes on to its last. Nothing skips, seeks, shuffles,
//! repeats or queues; `fixed` says no to all of it here in the state, so the window's buttons,
//! the keys, media keys, the tray and `uzu` are all covered. The pages without albums are gone
//! (`Route::has_records`), and singles aren't listed (`State::is_record`).
//!
//! A library album may hold only the songs the user added. In vinyl mode its catalog album is
//! asked for, and when that one has more songs its page and Play use it instead. That only reads:
//! nothing is added to the library, and the page says how much of it is there. The answers are
//! kept between sessions (`cache::WHOLE_ALBUMS`) and asked for again once in each. A page opened
//! before the answer, or before the whole album, has its header only (`page_held`), so the part
//! in the library doesn't flash by. For the pins both copies are one album (`same_record`).
//!
//! The one way to start elsewhere is the one a turntable has: the arm in full-screen Now Playing
//! is lifted and put down by hand (`needle_down`). On its rest, the record can be turned over.
//!
//! "Turn the record over yourself": the players are given the songs up to the end of the side
//! only (`PlayQueue::hold_at`), and the music stops there until Play.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::*;
use crate::models::Artwork;

/// Why a skip, a seek, or a change of the play order is refused.
pub const NO_SKIPPING: &str = "Vinyl mode plays an album from its first song to its last.";
/// Why a song, a playlist, a station or a queue is refused.
pub const WHOLE_ALBUMS: &str = "Vinyl mode plays whole albums only.";
/// Where it is switched off, after either in `uzu`'s answers.
const SWITCH: &str = "Switch it off with: uzu vinyl off";

/// An album of files or of a Subsonic server with this many songs or fewer, and shorter than
/// `SINGLE_SECS`, counts as a single (Apple's are named so).
const SINGLE_SONGS: u32 = 3;
const SINGLE_SECS: f64 = 20.0 * 60.0;

/// A library album this large isn't compared with Apple's album: its later pages may still be coming.
const PAGE: usize = 100;

/// The longest a page that was just opened waits for the whole album once the library's songs are
/// in. They show then, and the whole album takes their place when it comes.
const HOLD: Duration = Duration::from_secs(3);

/// The catalog album of a library album: its id and how many songs it has. None: Apple has none.
pub type Whole = Option<(String, u32)>;

/// The album page showing.
struct RecordPage {
    id: String,
    /// Its songs don't show yet: the library's may be only a part of the album.
    held: bool,
    /// When the library's songs were in.
    landed: Option<Instant>,
    /// A catalog album's page: the library's copy was looked up (`read_parts`).
    parts: bool,
}

/// The library album whose page the one showing took the place of.
struct Replaced {
    whole: String,
    part: String,
    artwork: Option<Artwork>,
}

#[derive(Default)]
pub struct VinylMode {
    /// Library album id → its catalog album, from this session or an earlier one.
    whole: HashMap<String, Whole>,
    /// The library albums asked about in this session; true: the answer is still to come.
    asked: HashMap<String, bool>,
    page: Option<RecordPage>,
    replaced: Option<Replaced>,
    /// The side is over and the record waits to be turned over.
    pub side_over: bool,
    /// The arm was put on its rest (`needle_off`).
    pub(super) needle_off: bool,
    singles: RefCell<Option<(SinglesKey, Rc<HashSet<String>>)>>,
    /// The queue as it was when the mode went on (`bring_back_queue`).
    before: Option<PlayQueue>,
}

/// The music folders' songs and generation, the Subsonic library's songs and sync time.
type SinglesKey = (usize, u64, usize, u64);

impl Route {
    /// Pages vinyl mode keeps: albums, their artists, and search.
    pub fn has_records(&self) -> bool {
        match self {
            Route::Search | Route::RecentlyAdded | Route::Artists | Route::Artist { .. } => true,
            Route::Library(tab) => *tab == LibraryTab::Albums,
            Route::LocalAlbums | Route::LocalArtists => true,
            Route::Subsonic(tab) => matches!(tab, SubsonicTab::Albums | SubsonicTab::Artists),
            Route::ArtistShelf { shelf, .. } => *shelf != crate::artist::Shelf::Playlists,
            Route::Collection { kind, .. } => *kind == CollectionKind::Album,
            _ => false,
        }
    }
}

/// Where vinyl mode opens when the page showing (or saved) isn't one of its own.
pub fn records_home(settings: &Settings) -> Route {
    if settings.music_source == crate::settings::MusicSource::LocalOnly { Route::LocalAlbums } else { Route::Library(LibraryTab::Albums) }
}

impl State {
    pub fn vinyl_mode(&self) -> bool {
        self.settings.vinyl_mode
    }

    /// The page to show when the one showing is gone.
    pub(super) fn home_route(&self) -> Route {
        if self.vinyl_mode() { records_home(&self.settings) } else { Route::Home }
    }

    /// Says no when vinyl mode is on: shows `why` and returns true.
    pub(super) fn fixed(&mut self, why: &str) -> bool {
        if self.vinyl_mode() {
            self.toast = Some(why.into());
        }
        self.vinyl_mode()
    }

    /// A press on something that only shows how far the music is.
    pub fn say_fixed(&mut self) {
        self.fixed(NO_SKIPPING);
    }

    /// What `uzu` answers to a command vinyl mode refuses.
    pub fn vinyl_answer(why: &str) -> String {
        format!("{why} {SWITCH}")
    }

    /// Settings → Playback → Vinyl mode, and the switch in the sidebar. Shuffle and Repeat go off
    /// for as long as it is on (the saved ones come back after it), and what plays goes on as a
    /// record: an album to its end, anything else to the end of the song.
    pub fn set_vinyl_mode(&mut self, on: bool) {
        if self.settings.vinyl_mode == on {
            return;
        }
        self.settings.vinyl_mode = on;
        self.save_settings();
        self.pending_play = None; // a Play still waiting for its songs was the other mode's
        self.ui.close_menus();
        self.ui.sel.clear();
        self.playback.seek_preview = None;
        // The songs of the page showing stay until the whole album takes their place.
        self.vinyl_state.page = match &self.route {
            Route::Collection { id, .. } if on && matches!(self.collections.get(id), Some(Load::Ready(_))) => {
                Some(RecordPage { id: id.clone(), held: false, landed: None, parts: false })
            }
            _ => None,
        };
        self.vinyl_state.before = match &self.playback.song {
            Some(_) if on && self.queue.station.is_none() => Some(self.queue.clone()),
            _ if on => None,
            _ => self.vinyl_state.before.take(),
        };
        let (shuffle, repeat) = if on { (false, Repeat::Off) } else { (self.settings.shuffle, self.settings.repeat) };
        if self.playback.shuffle != shuffle {
            self.playback.shuffle = shuffle;
            self.queue.set_shuffle(shuffle);
        }
        if self.playback.repeat != repeat {
            self.playback.repeat = repeat;
            if let Some(b) = &self.bridge {
                b.set_repeat(repeat.bridge_name());
            }
        }
        if on {
            self.keep_the_record();
        } else {
            self.bring_back_queue();
        }
        self.cue_next_side();
        self.leave_hidden_page();
        self.sync_upcoming();
        self.sync_local_next();
        self.media_fixed();
        self.needle_sync();
        self.load_route_data();
    }

    /// Settings → Playback → Turn the record over yourself.
    pub fn set_vinyl_flip(&mut self, on: bool) {
        if self.settings.vinyl_flip == on {
            return;
        }
        self.settings.vinyl_flip = on;
        self.save_settings();
        self.cue_next_side();
        self.sync_upcoming(); // the players get the other side too, or only what is left of this one
        self.sync_local_next();
    }

    /// Tells the desktop's media controls whether Next, Previous and seeking work.
    pub fn media_fixed(&mut self) {
        if self.media_out.is_none() {
            return;
        }
        crate::media::set_fixed(self.vinyl_mode());
        self.media_feed = Default::default(); // everything is sent again
        self.media_sync(false);
    }

    /// The page showing and those Back leads to: only the current mode's.
    fn leave_hidden_page(&mut self) {
        let (vinyl, local_only) = (self.vinyl_mode(), self.local_only());
        // The music folders' own album and artist pages exist in local only mode and in vinyl mode.
        let keep = move |r: &Route| if vinyl { r.has_records() } else { local_only || !r.local_library() };
        self.back_stack.retain(keep);
        if !keep(&self.route) {
            self.route = if vinyl { records_home(&self.settings) } else { Route::LocalFiles };
            self.ui.route_changed();
            self.remember_route();
        }
    }

    // ---------------------------------------------------------------- what plays

    /// Vinyl mode was just switched on: an album played in its order stays on, without what was
    /// queued around it. Any other song is the last one.
    fn keep_the_record(&mut self) {
        self.growing = None;
        let Some(song) = self.playback.song.clone() else {
            self.queue = PlayQueue::default();
            return;
        };
        let station = self.queue.station.is_some();
        if station && song.duration <= 0.0 {
            // Live radio: there is no song to go on with.
            self.pause();
            return self.drop_apple_playback();
        }
        let q = &mut self.queue;
        q.user.clear();
        q.autoplay.clear();
        if let Some(n) = crate::vinyl::album_len(q, &song) {
            q.context.truncate(n);
            q.original = q.context.clone();
            return;
        }
        let (run, source, blocked) = (q.run, std::mem::take(&mut q.source), q.block_explicit);
        *q = PlayQueue::start(std::slice::from_ref(&song), 0, false, &source, Default::default());
        (q.run, q.block_explicit) = (run, blocked);
        if station {
            // MusicKit picks a station's next song itself: it is stopped, and Play goes on with
            // this one from where it was, as with a resumed song.
            self.pause();
            self.playback.position = self.playback.position_now();
            self.playback.position_at = Some(crate::clock::now());
            self.playback.set_state(PlayState::Paused);
            self.resume = Some(super::resume::Pending::default());
        }
    }

    /// The mode was switched off again during the song it was switched on in: Up Next and the rest
    /// of the list are back, so a stray press of the switch loses nothing.
    fn bring_back_queue(&mut self) {
        let Some(mut q) = self.vinyl_state.before.take() else { return };
        let song = q.user_playing.as_ref().or(q.current());
        if q.run != self.queue.run || !song.zip(self.playback.song.as_ref()).is_some_and(|(a, b)| a.same_track(b)) {
            return;
        }
        q.block_explicit = self.queue.block_explicit;
        q.lap_gen = q.lap_gen.max(self.queue.lap_gen) + 1;
        self.queue = q;
    }

    /// A Play button in vinyl mode: puts `c` on from its first song. Already on, it plays on
    /// from where the needle is.
    pub(super) fn play_record(&mut self, c: &Collection) {
        if c.kind != CollectionKind::Album {
            self.toast = Some(WHOLE_ALBUMS.into());
            return;
        }
        if !self.is_record(c) {
            self.toast = Some(format!("“{}” is a single. {WHOLE_ALBUMS}", c.title));
            return;
        }
        match self.whole_of(&c.id, c.tracks.len()) {
            Asked::Waiting => {
                self.pending_play = Some(PendingPlay { id: c.id.clone(), title: c.title.clone(), start: Start::At(0) });
                return;
            }
            Asked::Other(id) => {
                let tracks = self.collections.get(&id).and_then(Load::ready).map(|x| x.tracks.clone()).unwrap_or_default();
                // Not loaded, and Apple can't be asked yet: the library's copy serves.
                if !tracks.is_empty() || self.can_ask() {
                    return self.play_collection(&Collection { id, tracks, ..c.clone() }, 0);
                }
            }
            Asked::Same => {}
        }
        if self.on_table(c) {
            if !self.playback.state.is_active() {
                self.play();
            }
            return;
        }
        self.queue.user.clear();
        self.start_list(&c.tracks, first_playable(&c.tracks), &c.title);
    }

    /// The record `c` is the one on the turntable (also when paused or over): all of it, not one
    /// song that was playing when the mode was switched on, or the part of it in the library.
    pub fn on_table(&self, c: &Collection) -> bool {
        // Greyed songs don't count: a playback resumed from the last run left them out.
        let songs = |v: &[Song]| v.iter().filter(|s| s.playable).count();
        let (on, growing) = (&self.queue.original, self.growing.is_some());
        let mut pairs = on.iter().filter(|s| s.playable).zip(c.tracks.iter().filter(|s| s.playable));
        self.playback.song.is_some()
            && self.queue.station.is_none()
            && songs(on) > 0
            && (songs(on) == songs(&c.tracks) || growing && songs(on) < songs(&c.tracks))
            && pairs.all(|(a, b)| a.same_track(b))
    }

    /// The needle back to the first song.
    pub fn restart_record(&mut self) {
        let songs = self.queue.original.clone();
        let source = self.queue.source.clone();
        self.last_play = None; // also when it was only just put on
        if self.playback.song.as_ref().zip(songs.first()).is_some_and(|(cur, first)| cur.same_track(first)) {
            // `start_list` leaves a song that is still loading alone; this one starts again.
            self.starting = None;
            self.playback.state = PlayState::Stopped;
        }
        self.start_list(&songs, first_playable(&songs), &source);
    }

    /// The last song of the record is over (not paused in its last seconds): Play starts it again.
    pub(super) fn record_over(&self) -> bool {
        let p = &self.playback;
        self.vinyl_mode()
            && p.song.is_some()
            && !self.queue.more_to_play()
            && self.queue.original.len() > 1
            && matches!(p.state, PlayState::Ended | PlayState::Completed | PlayState::Stopped)
            && p.position_now() >= p.duration - 3.0
    }

    // ---------------------------------------------------------------- the end of a side

    /// The record is turned over by the user, not by itself.
    pub(super) fn by_hand(&self) -> bool {
        self.settings.vinyl_mode && self.settings.vinyl_flip
    }

    /// Where the players stop (`PlayQueue::hold_at`), from what plays now: the last song of the
    /// side that can play, when one on another side still can.
    pub(super) fn plan_side(&mut self) {
        let q = &self.queue;
        let end = self.playback.song.as_ref().filter(|_| self.by_hand()).and_then(|song| crate::vinyl::side_end(q, song));
        self.queue.hold_at = end.filter(|&end| q.last_playable(end, q.context.len().saturating_sub(1)) > end).map(|end| q.last_playable(q.pos, end));
    }

    /// The song playing is the last of its side, and the record is turned over by hand.
    pub(super) fn at_side_end(&self) -> bool {
        self.queue.hold_at == Some(self.queue.pos)
    }

    /// The song playing can't be played after all. When it was the last of its side, the record
    /// waits to be turned over, as if it had been heard. Returns whether it does.
    pub(super) fn side_ends_unheard(&mut self) -> bool {
        if !self.at_side_end() {
            return false;
        }
        if let Some(b) = self.bridge.as_ref().filter(|_| !self.playback.local) {
            b.pause(); // MusicKit may still be playing the song from before
        }
        self.hold_side();
        true
    }

    /// The record no longer waits to be turned over by hand (the setting, or the mode, went
    /// off): the song that follows waits for Play instead, at its start.
    fn cue_next_side(&mut self) {
        if self.by_hand() || !std::mem::take(&mut self.vinyl_state.side_over) {
            return;
        }
        let Some(next) = self.next_allowed() else { return };
        self.stop_local();
        self.cue(next, 0.0);
        self.discord_sync();
        self.media_sync(false);
        self.resume_changed(true);
    }

    /// The side's last song ended: the music stops until `play`.
    pub(super) fn hold_side(&mut self) {
        if std::mem::replace(&mut self.vinyl_state.side_over, true) {
            return;
        }
        self.starting = None;
        self.playback.position = self.playback.duration;
        self.playback.position_at = None;
        self.playback.slew = 0.0;
        self.playback.seek_target = None;
        self.playback.set_state(PlayState::Paused);
        if !self.ui.now_playing
            && let Some(song) = &self.playback.song
        {
            // Now Playing has a button for it.
            let rec = crate::vinyl::Record::of(&self.queue, song, 0.0, 0.0);
            self.toast = Some(format!("Side {} is over. Press Play to turn the record over.", crate::vinyl::side_name(rec.side)));
        }
        self.discord_sync();
        self.media_sync(false);
        self.resume_changed(true);
    }

    /// Scenes: the side playing is over.
    pub fn scene_side_over(&mut self) {
        self.settings.vinyl_flip = true;
        self.plan_side();
        let Some(end) = self.queue.hold_at else { return };
        self.queue.pos = end;
        self.playback.song = self.queue.current().cloned();
        self.playback.duration = self.playback.song.as_ref().map_or(0.0, |s| s.duration);
        self.hold_side();
    }

    /// The side is over and Play turns the record over.
    pub fn side_over(&self) -> bool {
        self.vinyl_state.side_over && self.playback.song.is_some()
    }

    /// The record is turned over: the next side starts.
    pub(super) fn turn_over(&mut self) {
        self.vinyl_state.side_over = false;
        if let Some(next) = self.next_allowed() {
            self.begin_current(next);
        }
    }

    // ---------------------------------------------------------------- the arm, by hand

    /// The arm was lifted off the record: the music stops.
    pub fn lift_needle(&mut self) {
        if self.playback.state.is_active() {
            self.pause();
        }
        self.needle_sync();
    }

    /// The arm was put on its rest: the music stays paused where it was.
    pub fn rest_needle(&mut self) {
        self.lift_needle();
        self.vinyl_state.needle_off = true;
    }

    /// The arm is on its rest, until something plays.
    pub fn needle_off(&self) -> bool {
        self.vinyl_state.needle_off && self.playback.song.is_some() && !self.playback.state.is_active()
    }

    /// The needle was put down by hand, `into` seconds into the song `cut` of the side that is
    /// up, and the music goes on from there. A song that can't be played is passed over; false
    /// when none after it on the side can.
    pub fn needle_down(&mut self, cut: usize, into: f64) -> bool {
        let Some(song) = self.playback.song.clone() else { return false };
        let rec = crate::vinyl::Record::of(&self.queue, &song, 0.0, 0.0);
        if rec.is_album() {
            let last = rec.index(rec.side, rec.sides[rec.side].len() - 1);
            let here = rec.index(rec.side, cut).min(last);
            let Some(i) = self.first_that_plays(here..=last) else {
                self.toast = Some(self.unavailable_toast(&self.queue.context[here]));
                return false;
            };
            if i != self.queue.pos {
                let Some(song) = self.queue.go_to(i) else { return false };
                self.begin_current_at(song, if i == here { into } else { 0.0 });
                return true;
            }
        }
        self.go_on_at(song, into);
        true
    }

    /// The needle is put back where it was lifted, and the music goes on.
    pub fn needle_back(&mut self) {
        let Some(song) = self.playback.song.clone() else { return };
        if self.side_over() || self.needle_off() {
            return;
        }
        self.land_needle();
        if self.resume.is_some() || self.playback.state == PlayState::Paused {
            return self.play();
        }
        self.begin_current_at(song, self.playback.position_now()); // its pause isn't confirmed yet
    }

    /// It is on the record now, whenever the music follows.
    fn land_needle(&mut self) {
        self.needle_sound.landing = true;
        self.needle_sync();
    }

    /// The song that is on goes on, `at` seconds in.
    fn go_on_at(&mut self, song: Song, at: f64) {
        self.land_needle();
        // Over (the song, or its side), or its pause isn't confirmed yet: it is started again
        // there. (Not a station's song: that would end the station.)
        let again = self.side_over() || self.playback.state != PlayState::Paused && self.queue.station.is_none();
        if again && self.resume.is_none() {
            return self.begin_current_at(song, at);
        }
        self.seek_anyway(at);
        self.play();
    }

    /// The record `rec` that is on can be turned over: its side is over, or the arm is on its rest.
    pub fn can_turn(&self, rec: &crate::vinyl::Record) -> bool {
        self.side_over() || self.needle_off() && rec.sides.len() > 1
    }

    /// The record is turned over: at the end of its side, or with the arm on its rest at any time.
    /// The other side plays from its start; after the last side comes the first.
    pub fn turn_record(&mut self) {
        if self.side_over() {
            return self.turn_over();
        }
        let Some(song) = self.playback.song.clone() else { return };
        let rec = crate::vinyl::Record::of(&self.queue, &song, 0.0, 0.0);
        let n = rec.sides.len();
        let first = (1..n).map(|k| (rec.side + k) % n).find_map(|side| {
            self.first_that_plays(rec.index(side, 0)..=rec.index(side, rec.sides[side].len() - 1))
        });
        if let Some(song) = first.and_then(|i| self.queue.go_to(i)) {
            self.begin_current(song);
        }
    }

    fn first_that_plays(&self, mut songs: std::ops::RangeInclusive<usize>) -> Option<usize> {
        songs.find(|&i| self.queue.context.get(i).is_some_and(|s| s.playable && !self.is_blocked(s)))
    }

    // ---------------------------------------------------------------- which albums

    /// An album or an EP, not a single. Apple names its singles so; an album of files or of a
    /// Subsonic server with one to three songs and under twenty minutes is one.
    pub fn is_record(&self, c: &Collection) -> bool {
        c.kind == CollectionKind::Album && !c.title.trim_end().ends_with(" - Single") && !self.singles().contains(&c.id)
    }

    /// The music folders' and the Subsonic server's singles, by album id.
    fn singles(&self) -> Rc<HashSet<String>> {
        let (local, sub) = (&self.local_lib, &self.subsonic.lib);
        let key = (local.songs.len(), local.generation, sub.songs.len(), sub.synced_at);
        if let Some((k, set)) = self.vinyl_state.singles.borrow().as_ref()
            && *k == key
        {
            return set.clone();
        }
        let mut albums: HashMap<&str, (u32, f64)> = HashMap::new();
        for song in local.songs.iter().chain(&sub.songs) {
            if let Some(id) = &song.album_id {
                let (n, secs) = albums.entry(id).or_default();
                *n += 1;
                *secs += song.duration;
            }
        }
        let set: HashSet<String> =
            albums.into_iter().filter(|(_, (n, secs))| *n <= SINGLE_SONGS && *secs < SINGLE_SECS).map(|(id, _)| id.to_string()).collect();
        let set = Rc::new(set);
        *self.vinyl_state.singles.borrow_mut() = Some((key, set.clone()));
        set
    }

    /// Whether Apple's album has songs that the library album `id`, with `songs` of them, lacks.
    /// Asks when that wasn't asked in this session; an earlier answer serves meanwhile.
    fn whole_of(&mut self, id: &str, songs: usize) -> Asked {
        if !id.starts_with("l.") || songs >= PAGE {
            return Asked::Same;
        }
        if self.can_ask() && self.session.authorized && !self.vinyl_state.asked.contains_key(id) {
            self.vinyl_state.asked.insert(id.to_string(), true);
            let (path, id) = (format!("/v1/me/library/albums/{id}/catalog"), id.to_string());
            self.request((path, serde_json::json!({})), whole_reply, move |r| Msg::WholeAlbum { id, result: r.and_then(|x| x) });
        }
        match self.vinyl_state.whole.get(id) {
            Some(Some((whole, n))) if *n as usize > songs => match self.collections.get(whole) {
                Some(Load::Failed(_)) => Asked::Same, // the library's copy serves
                _ => Asked::Other(whole.clone()),
            },
            None if self.vinyl_state.asked.get(id) == Some(&true) => Asked::Waiting,
            _ => Asked::Same,
        }
    }

    /// Apple's answer about the library album `id`: a Play waiting for it goes on, and its page
    /// shows the whole album. After a failure what was known before serves, or the library's copy,
    /// and it is asked again next time. True when the view changes.
    pub(super) fn whole_album_known(&mut self, id: String, result: Result<Whole, String>) -> bool {
        let failed = result.is_err();
        self.vinyl_state.asked.insert(id.clone(), false);
        match result {
            Ok(whole) => {
                if self.vinyl_state.whole.get(&id) != Some(&whole) {
                    self.vinyl_state.whole.insert(id.clone(), whole);
                    self.save_whole();
                }
            }
            Err(e) => eprintln!("uzumaki: vinyl mode: the whole album of {id}: {e}"),
        }
        if self.vinyl_mode() {
            // Without its songs yet, the album's own landing plays it.
            let songs = self.collections.get(&id).and_then(Load::ready).filter(|c| !c.tracks.is_empty()).cloned();
            if let Some(c) = songs
                && self.pending_play.take_if(|p| p.id == id).is_some()
            {
                self.play_record(&c);
            }
            if self.show_whole() {
                self.load_route_data();
            }
        }
        if failed {
            self.vinyl_state.asked.remove(&id);
        }
        true
    }

    /// The answers of earlier sessions, read at startup.
    pub(super) fn seed_whole(&mut self, saved: HashMap<String, Whole>) {
        for (id, whole) in saved {
            self.vinyl_state.whole.entry(id).or_insert(whole);
        }
    }

    fn save_whole(&self) {
        self.save(cache::WHOLE_ALBUMS, self.vinyl_state.whole.clone());
    }

    /// The library albums known to be (a part of) the catalog album `whole`.
    fn parts_of<'a>(&'a self, whole: &'a str) -> impl Iterator<Item = &'a String> {
        self.vinyl_state.whole.iter().filter(move |(_, w)| w.as_ref().is_some_and(|(w, _)| w == whole)).map(|(id, _)| id)
    }

    /// How many songs of the album whose page shows are in the library, and how many it has: when
    /// Apple's whole album took the place of the library's (or is about to, `page_held`).
    pub fn songs_owned(&self, c: &Collection) -> Option<(usize, usize)> {
        if !self.vinyl_mode() {
            return None;
        }
        let (own, all) = if self.page_held(&c.id) {
            let own = if c.tracks.is_empty() { c.track_count? as usize } else { c.tracks.len() };
            (own, self.vinyl_state.whole.get(&c.id)?.as_ref()?.1 as usize)
        } else {
            let own = self.parts_of(&c.id).filter_map(|id| Some(self.collections.get(id)?.ready()?.tracks.len())).max()?;
            (own, c.tracks.len())
        };
        (1..all).contains(&own).then_some((own, all))
    }

    /// Something was added to the library: the albums it had only a part of may have more now, so
    /// they are read again when they are next opened, and their count is gone until then.
    pub(super) fn forget_parts(&mut self) {
        let shown = |id: &str| matches!(&self.route, Route::Collection { id: page, .. } if page == id);
        let part = |id: &str, n: u32| self.collections.get(id).and_then(Load::ready).is_some_and(|c| c.tracks.len() < n as usize);
        let ids: Vec<String> = self.vinyl_state.whole.iter()
            .filter(|(id, whole)| matches!(whole, Some((_, n)) if part(id, *n)) && !shown(id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.collections.remove(&id);
            self.coll_cache.remove(&id);
            if let Some(c) = &self.cache {
                c.forget_collection(&id);
            }
        }
    }

    /// The library album `id` was removed from the library: a pin of it leads to Apple's from now on.
    pub(super) fn forget_record(&mut self, id: &str) {
        let Some(whole) = self.vinyl_state.whole.remove(id) else { return };
        self.save_whole();
        let Some((whole, _)) = whole else { return };
        let Some(i) = self.settings.pins.iter().position(|p| p.id == id) else { return };
        if self.settings.is_pinned(&whole) {
            self.settings.pins.remove(i);
        } else {
            self.settings.pins[i].id = whole;
        }
        self.save_settings();
    }

    /// The bridge was stopped: a question it had won't be answered. `account`: signed in or out,
    /// so the answers were another library's too.
    pub(super) fn forget_whole(&mut self, account: bool) {
        self.vinyl_state.asked.retain(|_, waiting| !account && !*waiting);
        if account {
            self.vinyl_state.whole.clear();
        }
    }

    // ---------------------------------------------------------------- the page of an album

    /// A library album's page, when Apple's album has more songs: that one takes its place once
    /// both have loaded (Back skips the page it replaced). True when it just did.
    pub(super) fn show_whole(&mut self) -> bool {
        let album = match &self.route {
            Route::Collection { kind: CollectionKind::Album, id } => Some(id.clone()),
            _ => None,
        };
        if self.vinyl_state.replaced.as_ref().is_some_and(|r| Some(&r.whole) != album.as_ref()) {
            self.vinyl_state.replaced = None;
        }
        let Some(id) = album.filter(|_| self.vinyl_mode()) else {
            self.vinyl_state.page = None;
            return false;
        };
        let library = id.starts_with("l.");
        if self.vinyl_state.page.as_ref().is_none_or(|p| p.id != id) {
            self.vinyl_state.page = Some(RecordPage { id: id.clone(), held: library, landed: None, parts: false });
        }
        if !library {
            self.read_parts(&id);
            return false;
        }
        let landed = match self.collections.get(&id) {
            Some(Load::Ready(c)) if !c.tracks.is_empty() => Some((c.tracks.len(), c.artwork.clone())),
            Some(Load::Ready(_) | Load::Failed(_)) => {
                self.show_part();
                return false;
            }
            _ => None,
        };
        // Until its songs are in, the library's list knows how many there are.
        let listed = || self.library_albums.items.iter().find(|c| c.id == id)?.track_count;
        let songs = landed.as_ref().map_or_else(|| listed().unwrap_or(0) as usize, |(n, _)| *n);
        let waits = match self.whole_of(&id, songs) {
            Asked::Same => false,
            Asked::Waiting => true,
            Asked::Other(whole) => {
                self.check_page(CollectionKind::Album, &whole);
                match (self.collections.get(&whole), &landed) {
                    (Some(Load::Ready(_)), Some((_, artwork))) => {
                        self.vinyl_state.replaced = Some(Replaced { whole: whole.clone(), part: id, artwork: artwork.clone() });
                        self.route = Route::Collection { kind: CollectionKind::Album, id: whole };
                        self.ui.route_changed();
                        self.remember_route();
                        return true;
                    }
                    (Some(Load::Ready(_)), None) => true,
                    // Its landing comes back here; a failure leaves this page.
                    (Some(Load::Loading), _) => self.can_ask() || self.coll_cache.get(&whole) == Some(&CollCache::Reading),
                    _ => false,
                }
            }
        };
        if landed.is_some() {
            if let Some(p) = &mut self.vinyl_state.page {
                p.landed.get_or_insert_with(crate::clock::now);
            }
            if !waits || self.hold_left() == Some(Duration::ZERO) {
                self.show_part();
            }
        }
        false
    }

    /// The library's songs show on the page: they are the whole album, or that one isn't coming (yet).
    pub fn show_part(&mut self) {
        if let Some(p) = &mut self.vinyl_state.page {
            p.held = false;
        }
    }

    /// The album page `id` was just opened, and whether its songs are all of the album isn't known
    /// yet, or the whole album is still loading: the header shows, without the songs.
    pub fn page_held(&self, id: &str) -> bool {
        self.vinyl_state.page.as_ref().is_some_and(|p| p.held && p.id == id)
    }

    /// How much longer the library's songs are kept off the page showing. None: they aren't.
    pub fn hold_left(&self) -> Option<Duration> {
        let p = self.vinyl_state.page.as_ref().filter(|p| p.held)?;
        Some(HOLD.saturating_sub(crate::clock::since(p.landed?)))
    }

    /// The album or playlist the page `id` shows. While an album's page is held and nothing of it
    /// has loaded, that is the library list's entry, which has no songs.
    pub fn page_collection(&self, id: &str) -> Option<&Collection> {
        let listed = || self.library_albums.items.iter().chain(&self.recently_added.items).find(|c| c.id == id);
        self.collections.get(id).and_then(Load::ready).or_else(|| listed().filter(|_| self.page_held(id)))
    }

    /// What the page `id` is called in the view: it stays the same page when the whole album takes
    /// the place of the library's.
    pub fn page_key<'a>(&'a self, id: &'a str) -> &'a str {
        self.vinyl_state.replaced.as_ref().filter(|r| r.whole == id).map_or(id, |r| &r.part)
    }

    /// The cover of the library's copy, on the page of the whole album that took its place: Apple
    /// gives the same picture another address there, and it would load again.
    pub(super) fn replaced_cover(&self, id: &str) -> Option<&Artwork> {
        self.vinyl_state.replaced.as_ref().filter(|r| r.whole == id)?.artwork.as_ref()
    }

    /// The page of the catalog album `whole` was opened: the library's part of it, for its count
    /// (`songs_owned`), if it is on disk, checked against Apple as its own page would.
    fn read_parts(&mut self, whole: &str) {
        if self.vinyl_state.page.as_ref().is_none_or(|p| p.parts) {
            return;
        }
        let ids: Vec<String> = self.parts_of(whole).cloned().collect();
        let ask = self.can_ask() && self.session.authorized;
        for id in &ids {
            self.lookup_cache(id);
            if ask && matches!(self.coll_cache.get(id), Some(CollCache::Cached(_))) {
                self.load_collection(CollectionKind::Album, id);
            }
        }
        let reading = ids.iter().any(|id| self.coll_cache.get(id) == Some(&CollCache::Reading));
        if let Some(p) = &mut self.vinyl_state.page {
            p.parts = ask && !reading;
        }
    }

    // ---------------------------------------------------------------- pins

    /// Two ids of one album: vinyl mode shows a library album as its catalog album.
    pub fn same_record(&self, a: &str, b: &str) -> bool {
        a == b || self.vinyl_mode() && self.record_id(a) == self.record_id(b)
    }

    fn record_id<'a>(&'a self, id: &'a str) -> &'a str {
        match self.vinyl_state.whole.get(id) {
            Some(Some((whole, _))) => whole,
            _ => id,
        }
    }

    /// What pinning the album `c` pins: the library's copy when there is one, which opens the
    /// user's own songs in the normal mode and the whole album in vinyl mode.
    pub(super) fn record_to_pin<'a>(&'a self, c: &'a Collection) -> &'a Collection {
        if !self.vinyl_mode() || c.kind != CollectionKind::Album {
            return c;
        }
        self.library_albums.items.iter().find(|a| a.id != c.id && self.record_id(&a.id) == c.id).unwrap_or(c)
    }

    /// Scenes: the library album `id` was just opened, and the whole one is loading.
    pub fn scene_page_held(&mut self, id: &str) {
        self.route = Route::Collection { kind: CollectionKind::Album, id: id.into() };
        self.vinyl_state.page = Some(RecordPage { id: id.into(), held: true, landed: None, parts: false });
    }
}

/// What `whole_of` knows.
enum Asked {
    /// The album has all its songs (or Apple doesn't have it, or can't be asked).
    Same,
    /// This catalog album has more.
    Other(String),
    Waiting,
}

fn first_playable(songs: &[Song]) -> usize {
    songs.iter().position(|s| s.playable).unwrap_or(0)
}

/// The catalog album in the answer to `/v1/me/library/albums/{id}/catalog`. An uploaded album has
/// none: Apple says 404.
fn whole_reply(v: &serde_json::Value) -> Result<Whole, String> {
    let albums = Page::reply(v, Collection::parse)?.items;
    Ok(albums.into_iter().find(|c| c.kind == CollectionKind::Album && !c.id.starts_with("l.")).map(|c| (c.id, c.track_count.unwrap_or(0))))
}

#[cfg(test)]
#[path = "vinyl_mode_tests.rs"]
mod tests;
