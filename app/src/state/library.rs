use std::collections::{HashSet, VecDeque};

use serde_json::Value;

use crate::cache::{Cached, Stored};
use crate::models::{CollectionKind, Page, api};

use super::*;

impl State {
    /// Library songs don't say who their album is by; the library albums do (a library album's
    /// `artistName` is its album artist). Each song without one takes the artist of the library
    /// album of the same name; when several share that name, the one whose artist is in the
    /// song's artist ("Drake" for "Drake & Future"), else none (the song's artist stands in).
    /// Runs once per loaded list (both lists done, or the disk cache), not per frame. True when
    /// a song changed.
    pub fn fill_album_artists(&mut self) -> bool {
        use crate::ui::fold;
        use std::collections::HashMap;
        if self.library_albums.items.is_empty() || self.library_songs.items.is_empty() {
            return false;
        }
        let mut by_title: HashMap<String, Vec<(&str, String)>> = HashMap::new();
        for c in &self.library_albums.items {
            if c.kind == CollectionKind::Album && !c.subtitle.trim().is_empty() {
                by_title.entry(fold(&c.title)).or_default().push((c.subtitle.as_str(), fold(&c.subtitle)));
            }
        }
        let mut changed = false;
        for song in self.library_songs.items.iter_mut().filter(|x| x.album_artist.is_none() && !x.album.is_empty()) {
            let Some(albums) = by_title.get(&fold(&song.album)) else { continue };
            let pick = match albums.as_slice() {
                [(one, _)] => Some(*one),
                many => {
                    let artist = fold(&song.artist);
                    many.iter().find(|(_, f)| artist.contains(f.as_str())).map(|(a, _)| *a)
                }
            };
            if let Some(a) = pick.filter(|a| *a != song.artist) {
                song.album_artist = Some(a.to_string());
                changed = true;
            }
        }
        if changed {
            self.library_songs_rev += 1;
        }
        changed
    }

    /// Forgets every list and page of the account in memory (signing in or out), and starts a
    /// new `Session::account`: replies to what was asked before are dropped when they land.
    pub(super) fn clear_personal(&mut self) {
        self.session.account += 1;
        self.shelves = Default::default();
        self.shelf_stale = [false; 2];
        self.library_albums = Paged::default();
        self.library_playlists = Paged::default();
        self.library_songs = Paged::default();
        self.library_artists = Paged::default();
        self.recently_added = Paged::default();
        self.made_for_you = Load::Idle;
        self.radio[1] = Load::Idle; // the personal station
        self.collections.retain(|id, _| !personal_id(id));
        self.coll_cache.retain(|id, _| !personal_id(id));
        self.coll_refresh.retain(|id, _| !personal_id(id));
        self.artist_pages.retain(|id, _| !Artist::is_library_id(id));
        self.artist_albums.retain(|id, _| !Artist::is_library_id(id));
        self.pl_rewrites.clear();
        self.creating_playlist = false;
        self.pl_sync = PlaylistSync::default();
        self.folders = self.folders.reset();
        self.lib_sync = Default::default();
        self.forget_whole(true);
        self.forget_favourites();
    }

    /// Signed out: the account's data goes, in memory and on disk, and so do the pages and pins
    /// that showed it. Local files stay.
    pub(super) fn drop_account(&mut self) {
        self.clear_personal();
        self.spotlight_drop_account();
        self.syncing = false;
        self.forget_storefront();
        if let Some(c) = &self.cache {
            c.forget_personal();
        }
        // Apple songs heard this session (the History panel); local ones stay.
        self.history.tracks.retain(|(_, s)| s.is_local());
        self.back_stack.retain(|r| !r.personal());
        if self.route.personal() {
            self.route = self.home_route();
            self.ui.route_changed();
            self.remember_route();
        }
        let pins = self.settings.pins.len();
        self.settings.pins.retain(|p| !personal_id(&p.id) && !Artist::is_library_id(&p.id));
        if self.settings.pins.len() != pins {
            self.save_settings();
        }
    }

    // ---------------------------------------------------------------- first sync

    /// Downloads the whole library (songs, albums, playlists) for the intro's sync screen, as
    /// soon as the bridge is up and signed in. The lists save themselves to disk when complete.
    pub fn sync_library(&mut self) {
        if !self.session.bridge_up || !self.session.authorized {
            return;
        }
        self.syncing = true;
        self.ensure_library_albums();
        self.ensure_library_songs();
        self.load_route_data(); // playlists (always fetched when signed in) and the start page
    }

    /// The download so far, per list (songs, albums, playlists): items in, and the list's
    /// length once Apple said it.
    pub fn sync_counts(&self) -> [(usize, Option<usize>); 3] {
        fn of<T>(l: &Paged<T>) -> (usize, Option<usize>) {
            let have = if l.refreshing { l.buf.len() } else { l.items.len() };
            // A finished list is whole, whatever the first page promised.
            let total = if l.load == Load::Ready(()) && !l.refreshing { Some(have) } else { l.total.map(|t| t.max(have)) };
            (have, total)
        }
        [of(&self.library_songs), of(&self.library_albums), of(&self.library_playlists)]
    }

    /// 0..1 across all three lists, once every list's length is known.
    pub fn sync_fraction(&self) -> Option<f32> {
        let counts = self.sync_counts();
        let total: usize = counts.iter().map(|(_, t)| *t).sum::<Option<usize>>()?;
        let have: usize = counts.iter().map(|(h, _)| *h).sum();
        Some(if total == 0 { 1.0 } else { (have as f32 / total as f32).min(1.0) })
    }

    /// Songs, albums and playlists are all in (or failed): the sync screen can go.
    pub fn library_synced(&self) -> bool {
        let done = |l: &Load<()>| matches!(l, Load::Ready(_) | Load::Failed(_));
        done(&self.library_songs.load) && done(&self.library_albums.load) && done(&self.library_playlists.load)
    }

    /// What the sync fetches after the lists: (playlists done, of) and (covers done, of).
    pub fn sync_rest(&self) -> [(usize, usize); 2] {
        [(self.pl_sync.done, self.pl_sync.total), self.art.warm_progress()]
    }

    /// The lists are in, and so is every playlist's songs and their covers: the sync is over.
    pub fn sync_complete(&self) -> bool {
        let [_, (covers, of)] = self.sync_rest();
        self.library_synced() && self.pl_sync.idle() && covers >= of
    }

    /// The playlists list is in: fetch each playlist's songs for the disk, and their covers.
    /// The first sync takes every playlist; later starts only those with nothing on disk
    /// (made elsewhere since), looked up off the UI thread. A changed playlist is still
    /// refreshed when opened (`load_collection`).
    pub(super) fn start_playlist_sync(&mut self) {
        let ids: Vec<String> = self.library_playlists.items.iter().map(|c| c.id.clone()).collect();
        if self.syncing {
            self.queue_playlist_sync(ids);
            return;
        }
        let (Some(cache), Some(handle)) = (self.cache.clone(), self.handle.clone()) else { return };
        std::thread::spawn(move || {
            let dir = cache.dir().to_path_buf();
            let missing: Vec<String> = ids.into_iter().filter(|id| !dir.join(Cache::collection_name(id)).is_file()).collect();
            if !missing.is_empty() {
                handle.update(move |s: &mut State, _tx| s.queue_playlist_sync(missing));
            }
        });
    }

    pub(super) fn queue_playlist_sync(&mut self, ids: Vec<String>) {
        let ps = &mut self.pl_sync;
        for id in ids {
            if ps.seen.insert(id.clone()) {
                ps.todo.push_back(id);
                ps.total += 1;
            }
        }
        self.pump_playlist_sync();
    }

    fn pump_playlist_sync(&mut self) {
        while self.pl_sync.active.len() < PLAYLIST_SYNC_PARALLEL {
            let Some(id) = self.pl_sync.todo.pop_front() else { break };
            // Opened this session: its page loads and saves it.
            if self.collections.contains_key(&id) || self.coll_refresh.contains_key(&id) {
                self.pl_sync.done += 1;
                continue;
            }
            self.pl_sync.active.insert(id.clone(), None);
            self.request(api::playlist(&id), first_page, move |r| Msg::SyncPlaylist { id, result: r.and_then(|x| x) });
        }
    }

    /// A playlist's first page for the sync. Returns whether the sync's progress moved where
    /// it shows.
    pub(super) fn sync_playlist_first(&mut self, id: String, result: Result<(Collection, Option<String>), String>) -> bool {
        if !self.pl_sync.active.contains_key(&id) {
            return false; // signed out since
        }
        match result {
            Ok((c, Some(next))) => {
                self.request_sync_tracks(&id, &next);
                self.pl_sync.active.insert(id, Some(c));
                return false;
            }
            Ok((c, None)) => self.finish_playlist_sync(id, Some(c)),
            Err(_) => self.finish_playlist_sync(id, None),
        }
        self.syncing
    }

    /// More of a playlist's tracks for the sync.
    pub(super) fn sync_playlist_tracks(&mut self, id: String, result: Result<Page<Song>, String>) -> bool {
        let Some(Some(mut c)) = self.pl_sync.active.remove(&id) else { return false };
        match result {
            Ok(page) => {
                c.tracks.extend(page.items);
                match page.next {
                    Some(next) if c.tracks.len() < TRACKS_CAP => {
                        self.request_sync_tracks(&id, &next);
                        self.pl_sync.active.insert(id, Some(c));
                        return false;
                    }
                    _ => self.finish_playlist_sync(id, Some(c)),
                }
            }
            // Not saved: a partial copy would read as current. Its page fetches it when opened.
            Err(_) => self.finish_playlist_sync(id, None),
        }
        self.syncing
    }

    fn request_sync_tracks(&self, id: &str, next: &str) {
        let id = id.to_string();
        self.request_page(api::next(next, 100), Song::parse, move |result| Msg::SyncPlaylistTracks { id, result });
    }

    /// One playlist of the sync is in (or failed): save it, queue its covers (the page's and
    /// each row's), and start the next.
    fn finish_playlist_sync(&mut self, id: String, c: Option<Collection>) {
        self.pl_sync.active.remove(&id);
        self.pl_sync.done += 1;
        if let Some(c) = c {
            // Its page may have loaded it meanwhile, and saved that copy.
            if !matches!(self.collections.get(&id), Some(Load::Ready(_))) {
                self.save_collection(&c);
            }
            let page = c.artwork.as_ref().map(|a| a.url(crate::art::HEADER_PX));
            let rows = c.tracks.iter().filter_map(|t| t.artwork.as_ref()).map(|a| a.url(crate::art::ROW_PX));
            self.art.warm(page.into_iter().chain(rows));
        }
        self.pump_playlist_sync();
    }

    /// Signed in just now with nothing on disk: show the sync screen while the library loads.
    /// Only in the real app with its window up (not tests, headless runs or `--hidden`).
    pub(super) fn begin_sync(&mut self) {
        // Under the onboarding the sync runs behind it (its sign-in step shows the counts); the
        // sync pill takes over once the app shows.
        if self.handle.is_some() && !self.background && self.ui.onboarding.is_none() {
            crate::ui::intro::begin_sync(self);
        }
        self.sync_library();
    }

    // ---------------------------------------------------------------- disk cache

    /// Shows what the disk cache holds (read at startup on a background thread). Personal data
    /// appears once the bridge says we're signed in, or at once if the last session was.
    pub fn apply_cached(&mut self, c: Cached) -> bool {
        let show = if self.session.bridge_up { self.session.authorized } else { c.authorized };
        if !show {
            return false;
        }
        self.session.authorized = true;
        self.library_songs.seed(c.songs);
        self.library_albums.seed(c.albums);
        self.library_playlists.seed(c.playlists);
        self.library_songs_rev += 1;
        self.fill_album_artists();
        self.seed_whole(c.whole_albums);
        for (i, shelf) in c.shelves.into_iter().enumerate() {
            if let (Load::Idle, Some(shelf)) = (&self.shelves[i], shelf) {
                self.shelves[i] = Load::Ready(shelf);
                self.shelf_stale[i] = true;
            }
        }
        self.load_route_data();
        true
    }

    /// A detail page's cache file was read (or wasn't there).
    pub fn apply_cached_collection(&mut self, id: String, cached: Option<Stored<Collection>>) -> bool {
        match cached {
            Some(s) if !matches!(self.collections.get(&id), Some(Load::Ready(_))) => {
                self.coll_cache.insert(id.clone(), CollCache::Cached(s.saved_at));
                self.collections.insert(id.clone(), Load::Ready(s.data));
                self.pending_play_landed(&id, false);
            }
            _ => {
                self.coll_cache.insert(id, CollCache::Missing);
            }
        }
        self.load_route_data();
        true
    }

    /// Starts reading the current detail page's cache file (no bridge needed).
    fn lookup_collection_cache(&mut self) {
        if let Route::Collection { id, .. } = &self.route {
            self.lookup_cache(&id.clone());
        }
    }

    /// Starts reading the cache file of the album or playlist `id`, once.
    pub(super) fn lookup_cache(&mut self, id: &str) {
        let (Some(cache), Some(handle)) = (&self.cache, &self.handle) else { return };
        if personal_id(id) && !self.session.authorized {
            return; // signed out: the account's pages are gone from disk too
        }
        if self.coll_cache.contains_key(id) || matches!(self.collections.get(id), Some(Load::Ready(_))) {
            return;
        }
        let (cache, handle, id) = (cache.clone(), handle.clone(), id.to_string());
        self.coll_cache.insert(id.clone(), CollCache::Reading);
        self.collections.entry(id.clone()).or_insert(Load::Loading);
        std::thread::spawn(move || {
            let cached = cache.read_collection(&id);
            handle.update(move |s: &mut State, tx| {
                s.landing(tx);
                s.apply_cached_collection(id, cached);
            });
        });
    }

    /// Apple can be asked. Headless runs have no bridge; tests have none either but still record requests.
    pub(super) fn can_ask(&self) -> bool {
        (self.bridge.is_some() || cfg!(test)) && self.session.bridge_up
    }

    /// Loads an album or playlist that isn't the page showing, as its page would: from the disk
    /// cache, then from Apple.
    pub(super) fn check_page(&mut self, kind: CollectionKind, id: &str) {
        if matches!(self.collections.get(id), Some(Load::Loading)) && !self.coll_cache.contains_key(id) {
            return; // on its way: a Play asked for it
        }
        self.lookup_cache(id);
        if self.can_ask() && (self.session.authorized || !personal_id(id)) {
            self.load_collection(kind, id);
        }
    }

    /// Decides what a detail page (the current one, mostly) needs from Apple, given the cache.
    pub(super) fn load_collection(&mut self, kind: CollectionKind, id: &str) {
        match self.coll_cache.get(id).copied() {
            Some(CollCache::Reading) => {}
            Some(CollCache::Cached(saved_at)) => {
                let Some(Load::Ready(c)) = self.collections.get(id) else { return };
                let current = if id.starts_with("p.") {
                    // Library playlists change often: compare against the list we just re-fetched,
                    // so wait for it.
                    if !self.library_playlists.is_fresh() {
                        return;
                    }
                    let listed = self.library_playlists.items.iter().find(|p| p.id == id);
                    let current = cache::playlist_current(c.modified.as_deref(), listed.and_then(|p| p.modified.as_deref()));
                    // A picture someone uploaded is a signed link that dies after a day: the page's
                    // saved one is dead by now, the list's was just issued.
                    let fresh = listed.and_then(|p| p.artwork.clone());
                    if let (Some(fresh), Some(Load::Ready(c))) = (fresh, self.collections.get_mut(id)) {
                        c.artwork = Some(fresh);
                    }
                    current
                } else {
                    // An album saved before artist ids were kept (or without their names) is
                    // asked for again, once a session, so its artist name can link.
                    cache::now_secs().saturating_sub(saved_at) < COLLECTION_TTL_SECS && !c.lacks_artists()
                };
                self.coll_cache.insert(id.to_string(), CollCache::Verified);
                if !current {
                    self.coll_refresh.insert(id.to_string(), None);
                    self.fetch_collection(kind, id);
                }
            }
            Some(CollCache::Verified) => {
                if matches!(self.collections.get(id), Some(Load::Failed(_))) {
                    self.fetch_collection(kind, id);
                }
            }
            None | Some(CollCache::Missing) => {
                let seeded = matches!(self.collections.get(id), Some(Load::Ready(_)));
                self.coll_cache.insert(id.to_string(), CollCache::Verified);
                if !seeded {
                    self.fetch_collection(kind, id);
                }
            }
        }
    }

    pub(super) fn fetch_collection(&mut self, kind: CollectionKind, id: &str) {
        if !self.coll_refresh.contains_key(id) {
            self.collections.insert(id.to_string(), Load::Loading);
        }
        let reply_id = id.to_string();
        if kind == CollectionKind::Album && !id.starts_with("l.") {
            // Catalog albums come with their motion art (`extend=editorialVideo`), unless
            // Animated artwork is Off: then the request is the plain one, and nothing about
            // the album's loop is recorded (switching it on later asks for it).
            if !self.settings.animated_artwork.in_now_playing() {
                return self.request_retrying(api::album_with(id, false), first_page, move |r| Msg::Collection { id: reply_id, result: r.and_then(|x| x) });
            }
            let parse = |v: &Value| (first_page(v), crate::motion::MotionArt::from_reply(v));
            return self.request_retrying(api::album(id), parse, move |r| match r {
                Ok((result, motion)) => Msg::AlbumPage { id: reply_id, motion, result },
                Err(e) => Msg::Collection { id: reply_id, result: Err(e) },
            });
        }
        let req = match kind {
            CollectionKind::Album => api::album(id),
            CollectionKind::Playlist => api::playlist(id),
        };
        self.request_retrying(req, first_page, move |r| Msg::Collection { id: reply_id, result: r.and_then(|x| x) });
    }

    /// The fresh copy of a detail page is complete: swap it in and save it.
    pub(super) fn finish_refresh(&mut self, id: String, c: Collection) {
        self.coll_refresh.remove(&id);
        self.save_collection(&c);
        self.collections.insert(id, Load::Ready(c));
    }

    pub(super) fn save<T: serde::Serialize + Send + 'static>(&self, name: &str, data: T) {
        if let Some(c) = &self.cache {
            c.save(name, data);
        }
    }

    pub(super) fn save_collection(&self, c: &Collection) {
        self.save(&Cache::collection_name(&c.id), c.clone());
    }

    pub(super) fn save_shelves(&self) {
        let shelves: [Option<Shelf>; 2] = std::array::from_fn(|i| self.shelves[i].ready().cloned());
        self.save(cache::SHELVES, shelves);
    }

    // ---------------------------------------------------------------- requests

    /// API request whose reply is parsed on the reader thread into a `Msg`.
    pub(super) fn request<T: Send + 'static>(
        &self,
        (path, params): (String, Value),
        parse: impl FnOnce(&Value) -> T + Send + 'static,
        wrap: impl FnOnce(Result<T, String>) -> Msg + Send + 'static,
    ) {
        #[cfg(test)]
        self.sent.borrow_mut().push(format!("{path} {params}"));
        let account = api::is_personal(&path, &params).then_some(self.session.account);
        if let Some(b) = &self.bridge {
            b.api(&path, params, move |r| Some(stamp(account, wrap(r.map(|v| parse(&v))))));
        }
    }

    /// Like `request`, but a reply that failed for a passing reason (Apple 5xx/429, the
    /// network) is asked again a few times first (`retry`): for the pages of the library's
    /// lists, where one failed page stops the whole list.
    pub(super) fn request_retrying<T: Send + 'static>(
        &self,
        (path, params): (String, Value),
        parse: impl FnOnce(&Value) -> T + Send + 'static,
        wrap: impl FnOnce(Result<T, String>) -> Msg + Send + 'static,
    ) {
        #[cfg(test)]
        self.sent.borrow_mut().push(format!("{path} {params}"));
        let account = api::is_personal(&path, &params).then_some(self.session.account);
        if let Some(b) = &self.bridge {
            let b = b.clone();
            let send = move |path: &str, params: Value, on: retry::OnReply<Msg>| b.api(path, params, on);
            let done: retry::OnReply<Msg> = Box::new(move |r| Some(stamp(account, wrap(r.map(|v| parse(&v))))));
            retry::ask(send, retry::after_thread, path, params, done);
        }
    }

    /// A request for one page of a list that pages on: Apple's error bodies are errors here
    /// (`Page::reply`), so a hiccup mid-list can't end the list early, and a page that failed
    /// for a passing reason is asked again first (`request_retrying`).
    pub(super) fn request_page<T: Send + 'static>(
        &self,
        req: (String, Value),
        item: fn(&Value) -> Option<T>,
        wrap: impl FnOnce(Result<Page<T>, String>) -> Msg + Send + 'static,
    ) {
        self.request_retrying(req, move |v| Page::reply(v, item), move |r| wrap(r.and_then(|x| x)));
    }

    pub(super) fn request_tracks(&self, id: &str, next: &str) {
        let id = id.to_string();
        self.request_page(api::next(next, 100), Song::parse, move |result| Msg::CollectionTracks {
            id,
            result,
        });
    }

    /// Starts whatever the current route (and the sidebar) need and haven't loaded yet. Cached
    /// lists are checked against Apple once per session (see `cache.rs` for the rules).
    /// Loads library albums once; a list shown from the disk cache is checked for changes once.
    fn ensure_library_albums(&mut self) {
        let l = &mut self.library_albums;
        if l.load == Load::Idle {
            l.load = Load::Loading;
            self.request_page(api::library_albums(), Collection::parse, Msg::LibraryAlbums);
        } else if std::mem::take(&mut l.stale) {
            self.request(api::newest("albums"), newest, |result| Msg::LibraryNewest { songs: false, result: result.and_then(|x| x) });
        }
    }

    fn ensure_library_songs(&mut self) {
        let l = &mut self.library_songs;
        if l.load == Load::Idle {
            l.load = Load::Loading;
            self.request_page(api::library_songs(), Song::parse, Msg::LibrarySongs);
        } else if std::mem::take(&mut l.stale) {
            self.request(api::newest("songs"), newest, |result| Msg::LibraryNewest { songs: true, result: result.and_then(|x| x) });
        }
    }

    /// Lists that failed (offline at launch, after wake, an Apple 5xx) go back to Idle so this
    /// pass asks for them again: each at most once per `RETRY_GAP`, so a page opened again and
    /// again (or every reply that re-runs `load_route_data`) doesn't hammer Apple.
    fn retry_failed(&mut self) {
        fn reopen<T>(load: &mut Load<T>, key: &'static str, retried: &mut HashMap<&'static str, Instant>) {
            if matches!(load, Load::Failed(_)) && retried.get(key).is_none_or(|t| crate::clock::since(*t) >= RETRY_GAP) {
                retried.insert(key, crate::clock::now());
                *load = Load::Idle;
            }
        }
        let r = &mut self.retried;
        reopen(&mut self.library_albums.load, "albums", r);
        reopen(&mut self.library_songs.load, "songs", r);
        reopen(&mut self.library_artists.load, "artists", r);
        reopen(&mut self.library_playlists.load, "playlists", r);
        reopen(&mut self.recently_added.load, "recently added", r);
        let [a, b] = &mut self.shelves;
        reopen(a, "shelf 0", r);
        reopen(b, "shelf 1", r);
        reopen(&mut self.browse_new, "new", r);
        reopen(&mut self.made_for_you, "made for you", r);
        let [a, b] = &mut self.radio;
        reopen(a, "radio 0", r);
        reopen(b, "radio 1", r);
    }

    /// Playlists can be edited on another device while the app runs for days: once
    /// `PLAYLIST_RECHECK` has passed since the list was asked for, it is asked again, and the
    /// playlist pages already checked this session are compared with it again (the
    /// `lastModifiedDate` compare, so an unchanged page costs nothing more). A page that
    /// changed reloads, and a mixed playlist's overlay merges with the new list.
    ///
    /// Songs and albums added elsewhere meanwhile: their lists are marked to be probed again
    /// (the cheap newest-ten check, `Msg::LibraryNewest`) when their page next shows, so an
    /// app left open for days doesn't need a restart to see them.
    pub(super) fn recheck_playlists(&mut self) {
        let due = self.playlists_checked.is_some_and(|t| crate::clock::since(t) >= PLAYLIST_RECHECK);
        if !due || !self.session.authorized || self.library_playlists.load != Load::Ready(()) || self.library_playlists.refreshing {
            return;
        }
        self.library_playlists.stale = true;
        if self.library_songs.load == Load::Ready(()) && !self.library_songs.refreshing {
            self.library_songs.stale = true;
        }
        if self.library_albums.load == Load::Ready(()) && !self.library_albums.refreshing {
            self.library_albums.stale = true;
        }
        for (id, c) in self.coll_cache.iter_mut() {
            if id.starts_with("p.") && matches!(c, CollCache::Verified) && matches!(self.collections.get(id), Some(Load::Ready(_))) {
                *c = CollCache::Cached(0);
            }
        }
    }

    fn ensure_library_artists(&mut self) {
        if self.library_artists.load == Load::Idle {
            self.library_artists.load = Load::Loading;
            self.request_page(api::library_artists(), Artist::parse, Msg::LibraryArtists);
        }
    }

    pub fn load_route_data(&mut self) {
        // Local albums, artists and folders come from the music folders, never from Apple.
        self.fill_local_page();
        // Subsonic pages come from the saved library and the server, never from Apple.
        self.fill_subsonic_page();
        if self.route.local_library() || self.route.uzumaki() || self.route.subsonic() {
            return;
        }
        self.lookup_collection_cache();
        if self.show_whole() {
            return self.load_route_data(); // vinyl mode: another page now, the whole album's
        }
        self.favourite_lookups();
        if !self.can_ask() {
            return;
        }
        self.link_again();
        let me = self.session.authorized;
        self.retry_failed();
        self.recheck_playlists();
        // The sidebar lists library playlists on every page.
        if me {
            if self.library_playlists.load == Load::Idle || self.library_playlists.stale {
                self.playlists_checked = Some(crate::clock::now());
            }
            let l = &mut self.library_playlists;
            // Always re-fetched (one page); a cached list stays shown until the new one lands.
            let fetch = l.load == Load::Idle || l.stale;
            if l.load == Load::Idle {
                l.load = Load::Loading;
            } else if l.stale {
                l.refreshing = true;
            }
            l.stale = false;
            if fetch {
                self.request_page(api::library_playlists(), Collection::parse, Msg::LibraryPlaylists);
            }
        }
        match self.route.clone() {
            Route::Home if me => {
                let requests = [api::recently_played(), api::recently_added()];
                for (index, req) in requests.into_iter().enumerate() {
                    let idle = self.shelves[index] == Load::Idle;
                    if idle || self.shelf_stale[index] {
                        if idle {
                            self.shelves[index] = Load::Loading;
                        }
                        self.shelf_stale[index] = false;
                        self.request(req, |v| Page::parse(v, Collection::parse).items, move |result| Msg::Shelf {
                            index,
                            result,
                        });
                    }
                }
            }
            Route::Library(LibraryTab::Albums) if me => self.ensure_library_albums(),
            Route::Library(LibraryTab::Songs) if me => self.ensure_library_songs(),
            // Library search runs in-app over the loaded lists, so make sure they all load.
            Route::Search if me => {
                self.ensure_library_albums();
                self.ensure_library_songs();
                self.ensure_library_artists();
            }
            Route::Collection { kind, id } if me || !personal_id(&id) => self.load_collection(kind, &id),
            Route::New if self.browse_new == Load::Idle => {
                self.browse_new = Load::Loading;
                self.request(api::editorial(), crate::models::parse_editorial, |result| Msg::Browse {
                    page: BrowsePage::New,
                    result,
                });
            }
            Route::MadeForYou if me && self.made_for_you == Load::Idle => {
                self.made_for_you = Load::Loading;
                self.request(api::recommendations(), crate::models::parse_recommendations, |result| Msg::Browse {
                    page: BrowsePage::MadeForYou,
                    result,
                });
            }
            Route::Radio => {
                let reqs = [
                    (api::live_radio(), BrowsePage::LiveRadio, "Live radio"),
                    (api::personal_station(), BrowsePage::PersonalStation, "Your station"),
                ];
                for (i, (req, page, title)) in reqs.into_iter().enumerate() {
                    if self.radio[i] == Load::Idle && (me || page == BrowsePage::LiveRadio) {
                        self.radio[i] = Load::Loading;
                        self.request(
                            req,
                            move |v| Shelf::from_resources(title, v["data"].as_array().map(Vec::as_slice).unwrap_or(&[])).into_iter().collect(),
                            move |result| Msg::Browse { page, result },
                        );
                    }
                }
            }
            Route::RecentlyAdded if me && self.recently_added.load == Load::Idle => {
                self.recently_added.load = Load::Loading;
                self.request_page(api::recently_added(), Collection::parse, Msg::RecentlyAdded);
            }
            Route::Artists if me => self.ensure_library_artists(),
            Route::Artist { id, .. } => self.ensure_artist(&id, me),
            Route::ArtistShelf { id, shelf, .. } => {
                self.ensure_artist(&id, me);
                self.artist_see_all(&id, shelf);
            }
            _ => {}
        }
    }
}

/// A library album ("l.…") or playlist ("p.…") id: the account's own.
pub(super) fn personal_id(id: &str) -> bool {
    id.starts_with("l.") || id.starts_with("p.")
}

/// A reply about the account, stamped with the `Session::account` it was asked under (None:
/// not about the account, passed as it is).
pub(super) fn stamp(account: Option<u64>, msg: Msg) -> Msg {
    match account {
        Some(generation) => Msg::Account { generation, msg: Box::new(msg) },
        None => msg,
    }
}

/// Reads the probe reply: `meta.total` and the ids of the (up to 10) newest items. Apple's
/// error body is a failed probe (the list stays as it is), not an empty library.
fn newest(v: &Value) -> Result<(Option<u64>, Vec<String>), String> {
    let page = Page::reply(v, |x| x["id"].as_str().map(String::from))?;
    Ok((page.total, page.items))
}

/// Appends a page; returns the next page's path when more should be fetched.
pub(super) fn append_page<T>(list: &mut Paged<T>, result: Result<Page<T>, String>) -> Option<String> {
    match result {
        Ok(page) => {
            list.failed = None;
            if let Some(total) = page.total {
                list.total = Some((total as usize).min(LIBRARY_CAP));
            }
            // A refresh collects its pages aside and swaps them in at the end.
            let refreshing = list.refreshing;
            let dest = if refreshing { &mut list.buf } else { &mut list.items };
            dest.extend(page.items);
            match page.next {
                Some(next) if dest.len() < LIBRARY_CAP => {
                    if !refreshing {
                        list.load = Load::Loading;
                    }
                    Some(next)
                }
                _ => {
                    if refreshing {
                        list.items = std::mem::take(&mut list.buf);
                        list.refreshing = false;
                    }
                    list.load = Load::Ready(());
                    None
                }
            }
        }
        Err(e) if list.refreshing => {
            // Keep the cached items, and look again at the next opportunity.
            list.failed = Some(e);
            list.buf.clear();
            list.refreshing = false;
            list.stale = true;
            None
        }
        Err(e) => {
            list.failed = Some(e.clone());
            list.load = Load::Failed(e);
            None
        }
    }
}

/// A detail page's first reply: the collection, and the path of its next page of tracks.
fn first_page(v: &Value) -> Result<(Collection, Option<String>), String> {
    let d = &v["data"][0];
    let next = d["relationships"]["tracks"]["next"].as_str().map(String::from);
    Collection::parse(d).map(|c| (c, next)).ok_or_else(|| "not found".to_string())
}

/// Playlists the sync fetches at once.
const PLAYLIST_SYNC_PARALLEL: usize = 2;
/// A list that failed is asked again at most this often (`retry_failed`).
const RETRY_GAP: Duration = Duration::from_secs(10);
/// How long the library playlists stay trusted while the app runs (`recheck_playlists`).
const PLAYLIST_RECHECK: Duration = Duration::from_secs(15 * 60);

/// The library sync's second half (`State::start_playlist_sync`): each library playlist's
/// songs, saved to disk so it opens at once, then its covers (`Art::warm`). Nothing is kept
/// in memory once saved.
#[derive(Default)]
pub(super) struct PlaylistSync {
    /// Still to fetch.
    todo: VecDeque<String>,
    /// Being fetched, with its pages so far (None until the first arrives).
    active: HashMap<String, Option<Collection>>,
    /// Every playlist queued this session, so each is fetched once.
    seen: HashSet<String>,
    /// Finished (saved, skipped or failed), of all queued: the sync's progress.
    done: usize,
    total: usize,
}

impl PlaylistSync {
    fn idle(&self) -> bool {
        self.todo.is_empty() && self.active.is_empty()
    }
}
