//! Sync Library: fetch everything that comes from the account again, now, whatever the cache
//! and its rules say (the menu, ⇧⌘R / Ctrl+Shift+R, the Sync button on the library pages,
//! Settings → Account, the tray, `uzu sync`). One action for every source: Apple Music's
//! library (songs, albums, artists, playlists, the playlist and album pages already open, the
//! stars) and the Subsonic server, if one is set up.
//!
//! Nothing empties while it runs: each list is fetched behind the one shown (`Paged::refreshing`)
//! and swapped in whole when its last page lands; a list that fails keeps what it had, and the
//! toast at the end says what failed.
//!
//! Also here: the playlists that live in folders. Apple's plain list
//! (`/v1/me/library/playlists`) is what the app has always read, but music.apple.com builds its
//! own sidebar by walking the folders from `p.playlistsroot` instead (read from its bundle on
//! 2026-12-09). After each plain list, the folders are walked too, and any playlist found there
//! that the plain list lacks is added after it (`FolderWalk`). With no folders that is one
//! request, and a playlist both have is kept once.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;

use super::subsonic::Status;
use super::*;
use crate::models::{Collection, Page, api};

/// After this long a sync that hasn't finished (a reply that never came: the playback engine
/// restarted under it) no longer blocks a new one.
const SYNC_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The most folders one walk lists (a guard against a loop; nobody has this many).
const FOLDER_CAP: usize = 200;
/// The id of the folder that holds the whole playlist tree.
const ROOT: &str = "p.playlistsroot";

/// Where Sync Library stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ManualSync {
    #[default]
    Idle,
    /// Started at `since`, for these sources.
    Running { apple: bool, subsonic: bool, since: Instant },
    /// Finished: what the toast said, and whether everything came.
    Done { message: String, ok: bool },
}

impl ManualSync {
    pub fn running(&self) -> bool {
        matches!(self, ManualSync::Running { since, .. } if crate::clock::since(*since) < SYNC_TIMEOUT)
    }
}

/// What asking for a sync did.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncStart {
    Started,
    /// One is running already: this one joins it.
    Running,
    /// Nothing to sync (signed out, local only mode): why, for the user.
    Nothing(String),
}

/// One page of a playlist folder's children.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderPage {
    pub playlists: Vec<Collection>,
    /// Ids of the folders in it.
    pub folders: Vec<String>,
    pub next: Option<String>,
}

impl FolderPage {
    pub fn parse(v: &Value) -> Result<Self, String> {
        let page = Page::reply(v, |x| Some(x.clone()))?;
        let of = |t: &'static str| page.items.iter().filter(move |x| x["type"].as_str() == Some(t));
        Ok(Self {
            playlists: of("library-playlists").filter_map(Collection::parse).collect(),
            folders: of("library-playlist-folders").filter_map(|x| x["id"].as_str().map(String::from)).collect(),
            next: page.next,
        })
    }
}

/// The walk through the playlist folders, and what the last one found.
#[derive(Default)]
pub(super) struct FolderWalk {
    /// Bumped per walk: a page of an older walk is dropped.
    walk: u64,
    /// Requests out for the walk running now (0: none runs).
    out: usize,
    /// Folders asked for in this walk.
    asked: HashSet<String>,
    /// Playlists found so far in this walk.
    found: Vec<Collection>,
    /// A page of this walk failed: what it found is incomplete, so the last result stays.
    failed: bool,
    /// The ids of Apple's plain list as last fetched.
    flat: HashSet<String>,
    /// Playlists in folders that the plain list lacked, as the last whole walk found them.
    extra: Vec<Collection>,
}

impl FolderWalk {
    /// A fresh state for a new account, whose walk numbers go on from this one's.
    pub(super) fn reset(&self) -> Self {
        Self { walk: self.walk + 1, ..Self::default() }
    }
}

/// Starts a fetch of `l` from its first page: behind the items shown when it has some (they
/// stay until the new copy is whole), else as a plain load. False when one is already out
/// (its answer is as fresh): nothing to send.
fn force<T>(l: &mut Paged<T>) -> bool {
    if l.refreshing || l.load == Load::Loading {
        return false;
    }
    l.failed = None;
    l.stale = false;
    if l.load == Load::Ready(()) {
        l.refreshing = true;
        l.buf.clear();
    } else {
        l.load = Load::Loading;
    }
    true
}

fn busy<T>(l: &Paged<T>) -> bool {
    l.refreshing || l.load == Load::Loading
}

impl State {
    /// Sync Library: fetch every source again now (see the module docs).
    pub fn sync_now(&mut self) -> SyncStart {
        if self.lib_sync.running() {
            return SyncStart::Running;
        }
        let apple = self.session.authorized && self.session.bridge_up && !self.local_only();
        let subsonic = self.subsonic_on() && self.subsonic.has_secret;
        if !apple && !subsonic {
            let why = if self.session.authorized && !self.local_only() {
                "Apple Music is still starting. Try again in a moment."
            } else {
                "Nothing to sync: sign in to Apple Music, or set up a Subsonic server."
            };
            self.toast = Some(why.into());
            return SyncStart::Nothing(why.into());
        }
        self.lib_sync = ManualSync::Running { apple, subsonic, since: crate::clock::now() };
        if apple {
            self.sync_apple_now();
        }
        if subsonic {
            self.subsonic_sync_now();
        }
        // Nothing went out (all of it was in flight already, or a test without a bridge).
        self.library_sync_observe();
        SyncStart::Started
    }

    /// Everything of the account, again: each list from its first page, behind what shows.
    fn sync_apple_now(&mut self) {
        if force(&mut self.library_songs) {
            self.request_page(api::library_songs(), Song::parse, Msg::LibrarySongs);
        }
        if force(&mut self.library_albums) {
            self.request_page(api::library_albums(), Collection::parse, Msg::LibraryAlbums);
        }
        if force(&mut self.library_playlists) {
            self.playlists_checked = Some(crate::clock::now());
            self.request_page(api::library_playlists(), Collection::parse, Msg::LibraryPlaylists);
        }
        // Artists and Recently Added load when their page first shows: only a loaded one is
        // fetched again.
        if self.library_artists.load != Load::Idle && force(&mut self.library_artists) {
            self.request_page(api::library_artists(), Artist::parse, Msg::LibraryArtists);
        }
        if self.recently_added.load != Load::Idle && force(&mut self.recently_added) {
            self.request_page(api::recently_added(), Collection::parse, Msg::RecentlyAdded);
        }
        for (i, shelf) in self.shelves.iter().enumerate() {
            if matches!(shelf, Load::Ready(_)) {
                self.shelf_stale[i] = true;
            }
        }
        // The account's album and playlist pages opened this session: fetched again behind the
        // copy shown (`coll_refresh`), whatever their age or `lastModifiedDate` say.
        let open: Vec<(CollectionKind, String)> = self
            .collections
            .iter()
            .filter(|(id, _)| library::personal_id(id) && !self.coll_refresh.contains_key(*id))
            .filter_map(|(id, c)| c.ready().map(|c| (c.kind, id.clone())))
            .collect();
        for (kind, id) in open {
            self.coll_cache.insert(id.clone(), CollCache::Verified);
            self.coll_refresh.insert(id.clone(), None);
            self.fetch_collection(kind, &id);
        }
        self.refresh_favourites();
        self.load_route_data(); // the Home shelves, the stars of what shows
    }

    /// A loaded Artists list is fetched again behind the one shown (new songs, new artists).
    pub(super) fn refresh_library_artists(&mut self) {
        if self.session.authorized && self.library_artists.load == Load::Ready(()) && force(&mut self.library_artists) {
            self.request_page(api::library_artists(), Artist::parse, Msg::LibraryArtists);
        }
    }

    fn apple_sync_busy(&self) -> bool {
        busy(&self.library_songs)
            || busy(&self.library_albums)
            || busy(&self.library_playlists)
            || busy(&self.library_artists)
            || busy(&self.recently_added)
            || self.folders.out > 0
            || !self.coll_refresh.is_empty()
            || self.favourites_loading()
    }

    /// After every message: a running sync that has nothing left out is over. Says so in a
    /// toast, with what failed. True when it ended now.
    pub(super) fn library_sync_observe(&mut self) -> bool {
        let ManualSync::Running { apple, subsonic, .. } = self.lib_sync else { return false };
        if (apple && self.apple_sync_busy()) || (subsonic && self.subsonic.status == Status::Connecting) {
            return false;
        }
        let mut failed = Vec::new();
        if apple {
            let lists = [
                ("songs", &self.library_songs.failed),
                ("albums", &self.library_albums.failed),
                ("playlists", &self.library_playlists.failed),
                ("artists", &self.library_artists.failed),
            ];
            failed.extend(lists.into_iter().filter_map(|(what, e)| e.as_ref().map(|e| format!("{what}: {e}"))));
        }
        if subsonic && let Status::Offline(e) | Status::Refused(e) = &self.subsonic.status {
            failed.push(format!("Subsonic: {e}"));
        }
        let ok = failed.is_empty();
        let message = if ok {
            "Library synced".to_string()
        } else {
            format!("Couldn\u{2019}t sync all of your library ({}). What was there before is kept.", failed.join("; "))
        };
        self.toast = Some(message.clone());
        self.lib_sync = ManualSync::Done { message, ok };
        true
    }

    /// The Sync button's words.
    pub fn sync_label(&self) -> &'static str {
        if self.lib_sync.running() { "Syncing\u{2026}" } else { "Sync" }
    }

    /// Something to sync now (the Sync buttons show only then).
    pub fn can_sync(&self) -> bool {
        (self.session.authorized && !self.local_only()) || (self.subsonic_on() && self.subsonic.has_secret)
    }

    // ------------------------------------------------------------ playlist folders

    /// Apple's plain playlist list is whole (just loaded, or swapped in): note what it holds,
    /// and add the playlists the last folder walk found that it lacks, so they don't blink out
    /// until the next walk ends.
    pub(super) fn flat_playlists_done(&mut self) {
        let items = &mut self.library_playlists.items;
        self.folders.flat = items.iter().map(|c| c.id.clone()).collect();
        for c in &self.folders.extra {
            if !self.folders.flat.contains(&c.id) {
                items.push(c.clone());
            }
        }
    }

    /// Walks the playlist folders from the top (after each plain list).
    pub(super) fn start_folder_walk(&mut self) {
        if !self.session.authorized {
            return;
        }
        let f = &mut self.folders;
        f.walk += 1;
        f.out = 0;
        f.asked.clear();
        f.found.clear();
        f.failed = false;
        self.ask_folder(ROOT.to_string(), None);
    }

    fn ask_folder(&mut self, id: String, next: Option<String>) {
        let walk = self.folders.walk;
        let req = match next {
            Some(next) => api::next(&next, 100),
            None => {
                if self.folders.asked.len() >= FOLDER_CAP || !self.folders.asked.insert(id.clone()) {
                    return;
                }
                api::playlist_folder_children(&id)
            }
        };
        self.folders.out += 1;
        self.request_retrying(req, FolderPage::parse, move |r| Msg::PlaylistFolder { walk, result: r.and_then(|x| x) });
    }

    /// A page of the walk. True when the playlist list changed.
    pub(super) fn folder_page(&mut self, walk: u64, result: Result<FolderPage, String>) -> bool {
        if walk != self.folders.walk {
            return false;
        }
        self.folders.out = self.folders.out.saturating_sub(1);
        match result {
            Ok(page) => {
                for c in page.playlists {
                    if !self.folders.found.iter().any(|x| x.id == c.id) {
                        self.folders.found.push(c);
                    }
                }
                if let Some(next) = page.next {
                    self.ask_folder(String::new(), Some(next));
                }
                for id in page.folders {
                    self.ask_folder(id, None);
                }
            }
            Err(e) => {
                eprintln!("uzumaki: playlist folders: {e}");
                self.folders.failed = true;
            }
        }
        if self.folders.out > 0 {
            return false;
        }
        self.finish_folder_walk()
    }

    /// The walk is over: the playlists it found that the plain list lacks join the list (after
    /// it), and those an earlier walk added that are gone now leave. A walk with a failed page
    /// changes nothing.
    fn finish_folder_walk(&mut self) -> bool {
        let f = &mut self.folders;
        if f.failed {
            return false;
        }
        let extra: Vec<Collection> = std::mem::take(&mut f.found).into_iter().filter(|c| !f.flat.contains(&c.id)).collect();
        if extra.is_empty() && f.extra.is_empty() {
            return false;
        }
        if !extra.is_empty() {
            let names: Vec<&str> = extra.iter().map(|c| c.title.as_str()).collect();
            eprintln!("uzumaki: {} playlist(s) found only in folders: {}", extra.len(), names.join(", "));
        }
        f.extra = extra;
        let (flat, extra) = (&f.flat, &f.extra);
        let items = &mut self.library_playlists.items;
        let before = items.clone();
        items.retain(|c| flat.contains(&c.id));
        items.extend(extra.iter().cloned());
        if *items == before {
            return false;
        }
        self.save(cache::PLAYLISTS, self.library_playlists.items.clone());
        self.start_playlist_sync();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn playlist(id: &str) -> Collection {
        Collection::parse(&json!({"id": id, "type": "library-playlists", "attributes": {"name": format!("List {id}"), "canEdit": true}})).unwrap()
    }

    fn album(id: &str) -> Collection {
        Collection::parse(&json!({"id": id, "type": "library-albums", "attributes": {"name": format!("Album {id}"), "artistName": "A"}})).unwrap()
    }

    fn page<T>(items: Vec<T>, next: Option<&str>) -> Page<T> {
        Page { items, next: next.map(String::from), total: None }
    }

    fn sent(s: &State, needle: &str) -> usize {
        s.sent.borrow().iter().filter(|p| p.contains(needle)).count()
    }

    /// A reply as the app takes it: the message, then what `State::apply` checks after each.
    fn feed(s: &mut State, m: Msg) {
        s.apply_msg(m);
        s.library_sync_observe();
    }

    /// Signed in with every list loaded and a playlist page open.
    fn loaded() -> State {
        let mut s = State::offline();
        s.session.bridge_up = true;
        s.session.authorized = true;
        s.library_songs = Paged::ready(vec![super::super::tests::song("i.old")]);
        s.library_albums = Paged::ready(vec![album("l.old")]);
        s.library_playlists = Paged::ready(vec![playlist("p.a")]);
        s.library_artists = Paged::ready(vec![Artist { id: "r.old".into(), name: "Old".into() }]);
        s.collections.insert("p.a".into(), Load::Ready(playlist("p.a")));
        s.coll_cache.insert("p.a".into(), CollCache::Verified);
        s.sent.borrow_mut().clear();
        s
    }

    /// The root folder holds `playlists` and no folders.
    fn root(s: &mut State, playlists: &[&str]) {
        let walk = s.folders.walk;
        let playlists = playlists.iter().map(|id| playlist(id)).collect();
        feed(s, Msg::PlaylistFolder { walk, result: Ok(FolderPage { playlists, folders: vec![], next: None }) });
    }

    #[test]
    fn sync_fetches_everything_again_behind_what_shows() {
        let mut s = loaded();
        assert_eq!(s.sync_now(), SyncStart::Started);
        assert!(s.lib_sync.running());
        assert_eq!(s.sync_label(), "Syncing\u{2026}");
        for path in ["/v1/me/library/songs ", "/v1/me/library/albums ", "/v1/me/library/playlists ", "/v1/me/library/artists ", "/v1/me/library/playlists/p.a "] {
            assert_eq!(sent(&s, path), 1, "{path} asked for once: {:?}", s.sent.borrow());
        }
        // Nothing empties meanwhile.
        assert_eq!(s.library_songs.items.len(), 1);
        assert_eq!(s.library_songs.load, Load::Ready(()));
        assert!(matches!(s.collections.get("p.a"), Some(Load::Ready(_))));
        // A second press joins it: nothing more is asked.
        let before = s.sent.borrow().len();
        assert_eq!(s.sync_now(), SyncStart::Running);
        assert_eq!(s.sent.borrow().len(), before);

        let new_song = super::super::tests::song("i.new");
        feed(&mut s, Msg::LibrarySongs(Ok(page(vec![super::super::tests::song("i.old")], Some("/v1/me/library/songs?offset=1")))));
        assert_eq!(s.library_songs.items.len(), 1, "the old list shows until the last page");
        feed(&mut s, Msg::LibrarySongs(Ok(page(vec![new_song], None))));
        assert_eq!(s.library_songs.items.len(), 2);
        feed(&mut s, Msg::LibraryAlbums(Ok(page(vec![album("l.old"), album("l.new")], None))));
        feed(&mut s, Msg::LibraryArtists(Ok(page(vec![Artist { id: "r.new".into(), name: "New".into() }], None))));
        feed(&mut s, Msg::LibraryPlaylists(Ok(page(vec![playlist("p.a"), playlist("p.b")], None))));
        assert_eq!(s.library_playlists.items.len(), 2);
        feed(&mut s, Msg::Collection { id: "p.a".into(), result: Ok((playlist("p.a"), None)) });
        assert!(s.lib_sync.running(), "the folder walk is still out");
        assert_eq!(sent(&s, "playlist-folders/p.playlistsroot/children"), 1);
        root(&mut s, &["p.a", "p.b"]);
        assert_eq!(s.lib_sync, ManualSync::Done { message: "Library synced".into(), ok: true });
        assert_eq!(s.toast.as_deref(), Some("Library synced"));
        assert_eq!(s.sync_label(), "Sync");
        assert_eq!(s.library_artists.items[0].id, "r.new");
    }

    #[test]
    fn a_failed_list_keeps_what_showed_and_the_toast_says_so() {
        let mut s = loaded();
        s.sync_now();
        feed(&mut s, Msg::LibrarySongs(Err("HTTP 500".into())));
        assert_eq!(s.library_songs.items.len(), 1, "the old songs stay");
        assert_eq!(s.library_songs.load, Load::Ready(()));
        feed(&mut s, Msg::LibraryAlbums(Ok(page(vec![album("l.old")], None))));
        feed(&mut s, Msg::LibraryArtists(Ok(page(vec![], None))));
        feed(&mut s, Msg::LibraryPlaylists(Ok(page(vec![playlist("p.a")], None))));
        feed(&mut s, Msg::Collection { id: "p.a".into(), result: Err("offline".into()) });
        root(&mut s, &[]);
        let ManualSync::Done { message, ok } = &s.lib_sync else { panic!("{:?}", s.lib_sync) };
        assert!(!ok);
        assert!(message.contains("songs: HTTP 500"), "{message}");
        assert!(matches!(s.collections.get("p.a"), Some(Load::Ready(_))), "a page that failed keeps its copy");
        // The next sync starts again.
        assert_eq!(s.sync_now(), SyncStart::Started);
    }

    #[test]
    fn nothing_to_sync_signed_out() {
        let mut s = State::offline();
        assert!(!s.can_sync());
        assert!(matches!(s.sync_now(), SyncStart::Nothing(_)));
        assert!(s.toast.as_deref().unwrap_or("").contains("sign in"));
        assert!(s.sent.borrow().is_empty());
        assert_eq!(s.lib_sync, ManualSync::Idle);
    }

    #[test]
    fn a_sync_never_answered_stops_blocking_the_next() {
        crate::clock::freeze();
        let mut s = loaded();
        s.sync_now();
        crate::clock::advance(SYNC_TIMEOUT);
        assert!(!s.lib_sync.running());
        assert_eq!(s.sync_label(), "Sync");
        assert_eq!(s.sync_now(), SyncStart::Started);
    }

    #[test]
    fn playlists_only_in_folders_join_the_list_and_dont_blink_on_the_next_refresh() {
        let mut s = State::offline();
        s.session.bridge_up = true;
        s.session.authorized = true;
        s.library_playlists.load = Load::Loading;
        feed(&mut s, Msg::LibraryPlaylists(Ok(page(vec![playlist("p.a")], None))));
        // Root: p.a (also in the plain list) and a folder; the folder: p.b.
        let walk = s.folders.walk;
        feed(&mut s, Msg::PlaylistFolder { walk, result: Ok(FolderPage { playlists: vec![playlist("p.a")], folders: vec!["p.f".into()], next: None }) });
        assert_eq!(sent(&s, "playlist-folders/p.f/children"), 1);
        assert_eq!(s.library_playlists.items.len(), 1, "nothing changes before the walk ends");
        feed(&mut s, Msg::PlaylistFolder { walk, result: Ok(FolderPage { playlists: vec![playlist("p.b")], folders: vec![], next: Some("/v1/me/library/playlist-folders/p.f/children?offset=100".into()) }) });
        feed(&mut s, Msg::PlaylistFolder { walk, result: Ok(FolderPage { playlists: vec![playlist("p.c")], folders: vec!["p.f".into()], next: None }) });
        let ids = |s: &State| s.library_playlists.items.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&s), ["p.a", "p.b", "p.c"]);
        assert_eq!(sent(&s, "playlist-folders/p.f/children"), 2, "a folder is listed once (its next page aside)");

        // The plain list comes again (the 15-minute check, a sync): the folder ones stay at once.
        s.library_playlists.stale = true;
        s.load_route_data();
        feed(&mut s, Msg::LibraryPlaylists(Ok(page(vec![playlist("p.a")], None))));
        assert_eq!(ids(&s), ["p.a", "p.b", "p.c"]);
        // p.c was deleted meanwhile; a failed walk changes nothing, a whole one drops it.
        let walk = s.folders.walk;
        feed(&mut s, Msg::PlaylistFolder { walk, result: Err("HTTP 500".into()) });
        assert_eq!(ids(&s), ["p.a", "p.b", "p.c"]);
        s.start_folder_walk();
        let walk = s.folders.walk;
        feed(&mut s, Msg::PlaylistFolder { walk, result: Ok(FolderPage { playlists: vec![playlist("p.b")], folders: vec![], next: None }) });
        assert_eq!(ids(&s), ["p.a", "p.b"]);
        // A page of an older walk is dropped.
        feed(&mut s, Msg::PlaylistFolder { walk: walk - 1, result: Ok(FolderPage { playlists: vec![playlist("p.z")], folders: vec![], next: None }) });
        assert_eq!(ids(&s), ["p.a", "p.b"]);
    }

    #[test]
    fn without_folders_the_walk_is_one_request_and_changes_nothing() {
        let mut s = State::offline();
        s.session.bridge_up = true;
        s.session.authorized = true;
        s.library_playlists.load = Load::Loading;
        feed(&mut s, Msg::LibraryPlaylists(Ok(page(vec![playlist("p.a"), playlist("p.b")], None))));
        root(&mut s, &["p.b", "p.a"]);
        assert_eq!(sent(&s, "playlist-folders"), 1);
        let ids: Vec<_> = s.library_playlists.items.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["p.a", "p.b"], "Apple's order, each once");
    }

    #[test]
    fn a_folder_reply_reads_playlists_and_folders() {
        let v = json!({"data": [
            {"id": "p.f1", "type": "library-playlist-folders", "attributes": {"name": "Workout"}},
            {"id": "p.x", "type": "library-playlists", "attributes": {"name": "Run", "canEdit": true}},
        ], "next": "/v1/me/library/playlist-folders/p.playlistsroot/children?offset=2"});
        let p = FolderPage::parse(&v).unwrap();
        assert_eq!(p.folders, ["p.f1"]);
        assert_eq!(p.playlists.len(), 1);
        assert_eq!(p.playlists[0].title, "Run");
        assert!(p.next.is_some());
        assert!(FolderPage::parse(&json!({"errors": [{"status": "500"}]})).is_err());
        assert!(FolderPage::parse(&json!({"errors": [{"status": "404"}]})).unwrap().playlists.is_empty());
    }

    #[test]
    fn songs_page_on_past_ten_thousand() {
        let mut l: Paged<u32> = Paged { load: Load::Loading, ..Paged::default() };
        let first: Vec<u32> = (0..10_000).collect();
        let next = library::append_page(&mut l, Ok(Page { items: first, next: Some("/v1/me/library/songs?offset=10000".into()), total: Some(12_000) }));
        assert!(next.is_some(), "a library of 12,000 songs keeps loading");
        assert_eq!(l.total, Some(12_000));
    }

    #[test]
    fn songs_and_albums_are_probed_again_while_the_app_stays_open() {
        crate::clock::freeze();
        let mut s = loaded();
        s.playlists_checked = Some(crate::clock::now());
        s.route = Route::Library(LibraryTab::Songs);
        s.load_route_data();
        assert_eq!(sent(&s, "\"limit\":10"), 0, "fresh lists aren't probed");
        crate::clock::advance(Duration::from_secs(16 * 60));
        s.load_route_data();
        assert_eq!(sent(&s, "/v1/me/library/songs {\"limit\":10"), 1, "{:?}", s.sent.borrow());
        // A probe that lands while a refresh runs starts no second one.
        feed(&mut s, Msg::LibraryNewest { songs: true, result: Ok((Some(5), vec!["i.x".into()])) });
        assert!(s.library_songs.refreshing);
        feed(&mut s, Msg::LibraryNewest { songs: true, result: Ok((Some(5), vec!["i.x".into()])) });
        assert_eq!(sent(&s, "/v1/me/library/songs {\"limit\":100"), 1);
    }

    #[test]
    fn stars_stay_while_the_sync_asks_again() {
        let mut s = loaded();
        let a = super::super::tests::song("i.starred");
        s.favourite_lookup(vec![("i.starred".into(), None)], Ok(vec![("i.starred".into(), true)]));
        assert!(s.is_favourite(&a));
        s.sync_now();
        assert!(s.is_favourite(&a), "the old answer shows until the new one");
        s.favourite_lookup(vec![("i.starred".into(), None)], Ok(vec![]));
        assert!(!s.is_favourite(&a), "un-starred on another device");
    }
}
