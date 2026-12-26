//! Vinyl mode (Settings → Playback): the app plays whole albums only, as a record player does.
//! An album starts at its first song and goes on to its last. Nothing skips, seeks, shuffles,
//! repeats or queues; `fixed` says no to all of it here in the state, so the window's buttons,
//! the keys, media keys, the tray and `uzu` are all covered. The pages without albums are gone
//! (`Route::has_records`), and singles aren't listed (`State::is_record`).
//!
//! A library album may hold only the songs the user added. In vinyl mode its catalog album is
//! asked for once a session, and when that one has more songs its page and Play use it instead.
//! That only reads: nothing is added to the library, and the page says how much of it is there.
//!
//! "Turn the record over yourself": the players are given the songs up to the end of the side
//! only (`PlayQueue::hold_at`), and the music stops there until Play.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::*;

/// Why a skip, a seek, or a change of the play order is refused.
pub const NO_SKIPPING: &str = "Vinyl mode plays an album from its first song to its last.";
/// Why a song, a playlist, a station or a queue is refused.
pub const WHOLE_ALBUMS: &str = "Vinyl mode plays whole albums only.";
/// Where it is switched off, after either in `uzu`'s answers.
const SWITCH: &str = "Switch it off in Settings \u{2192} Playback.";

/// An album of files or of a Subsonic server with this many songs or fewer, and shorter than
/// `SINGLE_SECS`, counts as a single (Apple's are named so).
const SINGLE_SONGS: u32 = 3;
const SINGLE_SECS: f64 = 20.0 * 60.0;

/// A library album this large isn't compared with Apple's album: its later pages may still be coming.
const PAGE: usize = 100;

/// The catalog album of a library album: its id and how many songs it has. None: Apple has none.
type Whole = Option<(String, u32)>;

#[derive(Default)]
pub struct VinylMode {
    /// Library album id → its catalog album. Asked once a session.
    whole: HashMap<String, Load<Whole>>,
    /// The side is over and the record waits to be turned over.
    pub side_over: bool,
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
        match self.whole_of(c) {
            Asked::Waiting => {
                self.pending_play = Some(PendingPlay { id: c.id.clone(), title: c.title.clone(), start: Start::At(0) });
                return;
            }
            Asked::Other(id) => {
                let tracks = self.collections.get(&id).and_then(Load::ready).map(|x| x.tracks.clone()).unwrap_or_default();
                return self.play_collection(&Collection { id, tracks, ..c.clone() }, 0);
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

    /// Whether Apple's album has songs the library album `c` (with its songs) lacks; asks when
    /// that isn't known yet.
    fn whole_of(&mut self, c: &Collection) -> Asked {
        if !c.id.starts_with("l.") || c.tracks.len() >= PAGE {
            return Asked::Same;
        }
        match self.vinyl_state.whole.get(&c.id) {
            Some(Load::Ready(Some((id, n)))) if *n as usize > c.tracks.len() => match self.collections.get(id) {
                Some(Load::Failed(_)) => Asked::Same, // the library's copy serves
                _ => Asked::Other(id.clone()),
            },
            Some(Load::Ready(_)) => Asked::Same,
            Some(Load::Loading) => Asked::Waiting,
            _ if !self.session.bridge_up || !self.session.authorized => Asked::Same,
            _ => {
                let id = c.id.clone();
                self.vinyl_state.whole.insert(id.clone(), Load::Loading);
                let path = format!("/v1/me/library/albums/{id}/catalog");
                self.request((path, serde_json::json!({})), whole_reply, move |r| Msg::WholeAlbum { id, result: r.and_then(|x| x) });
                Asked::Waiting
            }
        }
    }

    /// Apple's answer about the library album `id`: a Play waiting for it goes on, and its page
    /// shows the whole album. After a failure the library's copy serves, and it is asked again
    /// next time. True when the view changes.
    pub(super) fn whole_album_known(&mut self, id: String, result: Result<Whole, String>) -> bool {
        let failed = result.is_err();
        if let Err(e) = &result {
            eprintln!("uzumaki: vinyl mode: the whole album of {id}: {e}");
        }
        self.vinyl_state.whole.insert(id.clone(), Load::Ready(result.unwrap_or(None)));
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
            self.vinyl_state.whole.remove(&id);
        }
        true
    }

    /// How many songs of the catalog album `c` are in the library, when its page took the place of
    /// the library's album because that one has fewer.
    pub fn songs_owned(&self, c: &Collection) -> Option<usize> {
        if !self.vinyl_mode() {
            return None;
        }
        let part = |(id, known): (&String, &Load<Whole>)| match known {
            Load::Ready(Some((whole, _))) if *whole == c.id => Some(self.collections.get(id)?.ready()?.tracks.len()),
            _ => None,
        };
        self.vinyl_state.whole.iter().filter_map(part).max().filter(|n| (1..c.tracks.len()).contains(n))
    }

    /// Something was added to the library: the albums it had only a part of may have more now, so
    /// they are read again when they are next opened, and their count is gone until then.
    pub(super) fn forget_parts(&mut self) {
        let shown = |id: &str| matches!(&self.route, Route::Collection { id: page, .. } if page == id);
        let part = |id: &str, n: u32| self.collections.get(id).and_then(Load::ready).is_some_and(|c| c.tracks.len() < n as usize);
        let ids: Vec<String> = self.vinyl_state.whole.iter()
            .filter(|(id, known)| matches!(known, Load::Ready(Some((_, n))) if part(id, *n)) && !shown(id))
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

    /// The bridge was stopped: a question it had won't be answered. `account`: signed in or out,
    /// so the answers were another library's too.
    pub(super) fn forget_whole(&mut self, account: bool) {
        self.vinyl_state.whole.retain(|_, l| !account && !matches!(l, Load::Loading));
    }

    /// A library album's page, when Apple's album has more songs: that one takes its place once
    /// it has loaded (Back skips the page it replaced). True when it just did.
    pub(super) fn show_whole(&mut self) -> bool {
        if !self.vinyl_mode() {
            return false;
        }
        let Route::Collection { kind: CollectionKind::Album, id } = &self.route else { return false };
        let Some(c) = self.collections.get(id).and_then(Load::ready).filter(|c| !c.tracks.is_empty()).cloned() else { return false };
        let Asked::Other(whole) = self.whole_of(&c) else { return false };
        match self.collections.get(&whole) {
            Some(Load::Ready(_)) => {
                self.route = Route::Collection { kind: CollectionKind::Album, id: whole };
                self.ui.route_changed();
                self.remember_route();
                return true;
            }
            None | Some(Load::Idle) => self.fetch_collection(CollectionKind::Album, &whole),
            Some(Load::Loading | Load::Failed(_)) => {} // its landing comes back here; a failure keeps this page
        }
        false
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
