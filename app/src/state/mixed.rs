//! Mixed playlists in the app state (`crate::mixed` holds the data, the merge and the file):
//! local and Subsonic songs inside the user's Apple playlists (the overlay), and Uzumaki
//! playlists holding all three kinds.
//!
//! Apple's list in `collections` is never changed by the overlay: a playlist page, a Play and
//! `uzu` read the merged list through `State::merged`, cached by its inputs (Apple's list, the
//! overlay's revision, the music folders' index), so the view never merges per frame.
//!
//! An Uzumaki playlist opens as an ordinary `Collection` (id `u.…`, built from the store by
//! `uzu_collection`) in `collections`, rebuilt whenever it or the music folders change, so the
//! page, the menus, selection and playback treat it like any playlist. Nothing here talks to
//! Apple: Apple songs in an Uzumaki playlist are kept as they were when added.
//!
//! A song that can't play here is listed as such and never queued (`playable` false), with the
//! reason in its row (`unavailable_note`): a file gone from the music folders, a Subsonic song the
//! server doesn't have any more or a server that can't be reached or is switched off, an Apple
//! song Apple pulled or Apple Music off (local only mode).

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use super::*;
use crate::mixed::{self as mx, Found, Item, LocalIndex, LocalRef, Merged, Origin, RemoteIndex, RemoteRef, Store, UzuEntry, UzuPlaylist};
use crate::subsonic::library::Library;

/// What a merged list was built from: Apple's list (a fingerprint of its songs, see
/// `fingerprint`), the store's revision, the music folders' index generation and, for Favourite
/// Songs, the local favourites' revision, then what Subsonic rows depend on (`subsonic_key`).
type MergeKey = (u64, usize, u64, u64, bool, u64, u64);

/// A fingerprint of a list's songs and the flags edited in place (`playable` when a song turns
/// out unavailable, `explicit`): a reload or an in-place edit changes it, and no address is kept
/// (a freed list's memory can come back for another). FNV-1a over a few bytes a song: tens of
/// microseconds for thousands of songs, and only on the pages that merge.
fn fingerprint(tracks: &[Song]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h ^= u64::from(x);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for t in tracks {
        eat(t.id.as_bytes());
        eat(&[0, u8::from(t.playable), u8::from(t.explicit)]);
    }
    h
}

/// The music folders' index, with the (generation, loaded) it was built for.
type IndexSlot = Option<((u64, bool), Rc<LocalIndex>)>;

/// The Subsonic library with its index (the `Arc` is held, so a new library is never mistaken for it).
type RemoteSlot = Option<(Arc<Library>, Rc<RemoteIndex>)>;

/// The store and its caches.
#[derive(Default)]
pub struct Mixed {
    pub store: Store,
    /// Counts changes to `store` (merged lists and the sidebar rebuild).
    pub rev: u64,
    /// The file; None in headless runs and tests (never written).
    path: Option<PathBuf>,
    /// The file was written by a newer Uzumaki: shown, never written over.
    read_only: bool,
    /// Why the file couldn't be read, shown once at startup.
    pub warning: Option<String>,
    /// The Uzumaki playlists as sidebar entries (no songs), newest first.
    pub cards: Vec<Collection>,
    index: RefCell<IndexSlot>,
    remote: RefCell<RemoteSlot>,
    merged: RefCell<HashMap<String, (MergeKey, Rc<Merged>)>>,
    /// Songs found unplayable this session (Apple pulled it, the server lost it): listed greyed
    /// in Uzumaki playlists and overlays too, whose rows are rebuilt from the store. Not saved.
    unavailable: HashSet<String>,
    /// What Subsonic rows were last built from (`State::subsonic_key`).
    subsonic_seen: u64,
}

impl Mixed {
    /// The app's store (`persist`), or an empty one that is never saved (headless, tests).
    pub fn new(persist: bool) -> Self {
        if !persist {
            return Self::default();
        }
        let path = mx::path();
        let mut warning = None;
        let (store, read_only) = match Store::read(&path) {
            mx::Loaded::Ok(s) => (s, false),
            mx::Loaded::Newer(s) => {
                eprintln!("uzumaki: {} is from a newer Uzumaki; playlist changes won't be saved", path.display());
                (s, true)
            }
            mx::Loaded::Broken => {
                eprintln!("uzumaki: {} was unreadable; kept as playlists.json.bad", path.display());
                (Store::default(), false)
            }
            mx::Loaded::Unreadable(e) => {
                eprintln!("uzumaki: can't read {}: {e}; playlist changes won't be saved", path.display());
                warning = Some(format!("Couldn't read your Uzumaki playlists ({e}). They're kept as they are; changes won't be saved until the app can read playlists.json."));
                (Store::default(), true)
            }
        };
        let mut m = Self { store, path: Some(path), read_only, warning, ..Self::default() };
        m.cards = cards(&m.store);
        m
    }

    /// Whether the Apple playlist `id` has local songs in it.
    pub fn has_overlay(&self, id: &str) -> bool {
        !self.store.overlay(id).is_empty()
    }
}

/// The sidebar entries of the Uzumaki playlists.
fn cards(store: &Store) -> Vec<Collection> {
    store.playlists.iter().map(|p| card(p, Vec::new())).collect()
}

fn card(p: &UzuPlaylist, tracks: Vec<Song>) -> Collection {
    Collection {
        kind: CollectionKind::Playlist,
        id: p.id.clone(),
        title: p.name.clone(),
        subtitle: "Uzumaki playlist \u{b7} on this computer".into(),
        artwork: None,
        year: None,
        genre: None,
        description: p.description.clone(),
        track_count: Some(p.entries.len() as u32),
        modified: None,
        editable: false,
        favorites: false,
        public: None,
        artists: Vec::new(),
        tracks,
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Song counts in a toast: "“Song”" or "3 songs".
fn what(songs: &[Song]) -> String {
    match songs {
        [one] => format!("“{}”", one.title),
        _ => format!("{} songs", songs.len()),
    }
}

impl State {
    // ---------------------------------------------------------------- reading

    /// The music folders' index for resolving local songs, built once per index change.
    fn local_index(&self) -> Rc<LocalIndex> {
        let key = (self.local_lib.generation, self.local_lib.loaded);
        if let Some((k, ix)) = self.mixed.index.borrow().as_ref()
            && *k == key
        {
            return ix.clone();
        }
        let ix = Rc::new(LocalIndex::new(&self.local_lib.songs));
        *self.mixed.index.borrow_mut() = Some((key, ix.clone()));
        ix
    }

    /// The song a stored local reference stands for (a greyed stand-in when it's missing).
    fn resolve_local(&self, r: &LocalRef, ix: &LocalIndex) -> Song {
        let mut song = mx::resolve(r, &self.local_lib.songs, ix, self.local_lib.loaded);
        if song.playable && self.mixed.unavailable.contains(&song.id) {
            song.playable = false;
        }
        song
    }

    /// The Subsonic library's index for finding stored Subsonic songs, built once per sync.
    fn remote_index(&self) -> Rc<RemoteIndex> {
        let lib = &self.subsonic.lib;
        if let Some((held, ix)) = self.mixed.remote.borrow().as_ref()
            && Arc::ptr_eq(held, lib)
        {
            return ix.clone();
        }
        let ix = Rc::new(RemoteIndex::new(&lib.songs));
        *self.mixed.remote.borrow_mut() = Some((lib.clone(), ix.clone()));
        ix
    }

    /// The Subsonic server can be asked for songs: set up, on, signed in and not known to be down.
    pub fn subsonic_reachable(&self) -> bool {
        use super::subsonic::Status;
        self.subsonic_on() && matches!(self.subsonic.status, Status::Starting | Status::Connecting | Status::Online)
    }

    /// What rows besides Apple's and the files depend on: the Subsonic library (`star_rev` counts
    /// its changes), whether its server is on and reachable, local only mode (Apple songs of
    /// Uzumaki playlists) and the songs found unplayable this session.
    fn subsonic_key(&self) -> u64 {
        let flags = u64::from(self.subsonic_on()) << 2 | u64::from(self.subsonic_reachable()) << 1 | u64::from(self.local_only());
        (self.subsonic.star_rev << 3 | flags) ^ (self.mixed.unavailable.len() as u64) << 48
    }

    /// The song a stored Subsonic song stands for: the server's copy when the synced library has
    /// it (else the stored one), playable only while the server can be reached.
    fn resolve_remote(&self, r: &RemoteRef, ix: &RemoteIndex) -> Song {
        let lib = &self.subsonic.lib;
        let found = ix.find(&lib.songs, r);
        let mut song = found.map_or_else(|| r.song.clone(), |i| lib.songs[i].clone());
        // Gone from a synced library: not on the server any more.
        let gone = found.is_none() && !lib.songs.is_empty();
        song.playable = self.subsonic_reachable() && !gone && !self.mixed.unavailable.contains(&song.id);
        song
    }

    /// The song an overlay item stands for.
    fn resolve_item(&self, item: &Item, ix: &LocalIndex, rx: &RemoteIndex) -> Song {
        match item {
            Item::File { file } => self.resolve_local(file, ix),
            Item::Subsonic { subsonic } => self.resolve_remote(subsonic, rx),
        }
    }

    /// An Apple song kept in an Uzumaki playlist, as it can play now.
    fn resolve_apple(&self, song: &Song) -> Song {
        let mut song = song.clone();
        if self.local_only() || self.mixed.unavailable.contains(&song.id) {
            song.playable = false;
        }
        song
    }

    /// Why `song` can't play, for its row; None when it can (or it is an Apple song greyed by
    /// Apple's own catalog, shown as before).
    pub fn unavailable_note(&self, song: &Song) -> Option<&'static str> {
        if song.playable {
            return None;
        }
        if song.is_file() {
            return Some("File not found");
        }
        if song.is_subsonic() {
            use super::subsonic::Status;
            return Some(if !self.subsonic_on() {
                "Subsonic is off"
            } else if matches!(self.subsonic.status, Status::Offline(_)) {
                "Server offline"
            } else if !self.subsonic_reachable() {
                "Not signed in to the server"
            } else {
                "Not on your server"
            });
        }
        if self.local_only() {
            return Some("Apple Music is off");
        }
        self.mixed.unavailable.contains(&song.id).then_some("Not available")
    }

    /// The toast for Play on a song that can't play.
    pub fn unavailable_toast(&self, song: &Song) -> String {
        let t = &song.title;
        match self.unavailable_note(song) {
            Some("File not found") => format!("“{t}” isn't in your music folders any more."),
            Some("Subsonic is off") => format!("“{t}” is on your Subsonic server, which is switched off in Settings."),
            Some("Server offline") => format!("Can't reach your Subsonic server to play “{t}”."),
            Some("Not signed in to the server") => format!("Sign in to your Subsonic server (Settings → Subsonic) to play “{t}”."),
            Some("Not on your server") => format!("“{t}” isn't on your Subsonic server any more."),
            Some("Apple Music is off") => format!("“{t}” is on Apple Music, which is off in local only mode."),
            _ => format!("“{t}” isn't available on Apple Music."),
        }
    }

    /// A song failed to play for good (Apple pulled it, the server doesn't have it): greyed in
    /// the Uzumaki playlists and overlays too, for the rest of the session.
    pub(super) fn mixed_unavailable(&mut self, song: &Song) {
        if self.mixed.unavailable.insert(song.id.clone()) {
            self.mixed.rev += 1; // pages redraw their rows (nothing to save)
            self.refresh_uzu_collections();
        }
    }

    /// After every applied event and Subsonic answer: open Uzumaki playlists follow the Subsonic
    /// library and status, and local only mode.
    /// Returns whether anything was rebuilt. Cheap when nothing changed (`ui::poll` calls it).
    pub fn mixed_follow_subsonic(&mut self) -> bool {
        let key = self.subsonic_key();
        if key == self.mixed.subsonic_seen {
            return false;
        }
        self.mixed.subsonic_seen = key;
        self.mixed.rev += 1; // pages redraw their rows (nothing to save)
        self.relink_subsonic();
        self.refresh_uzu_collections();
        true
    }

    /// The rows of playlist `c` as its page shows them: Apple's songs with the overlay's local
    /// songs in their places (an Uzumaki playlist's own songs as they are). Cached by its inputs.
    pub fn merged(&self, c: &Collection) -> Rc<Merged> {
        let entries = self.mixed.store.overlay(&c.id);
        let t = &c.tracks;
        let favs = if c.favorites { self.local_favs.rev } else { 0 };
        let key: MergeKey = (fingerprint(t), t.len(), self.mixed.rev, self.local_lib.generation, self.local_lib.loaded, favs, self.subsonic_key());
        if let Some((k, m)) = self.mixed.merged.borrow().get(&c.id)
            && *k == key
        {
            return m.clone();
        }
        let m = if c.favorites && !mx::is_uzu_id(&c.id) {
            // Apple's Favourite Songs, then the local favourites (`Origin::Local` = their index).
            let mut m = Merged::plain(t);
            let ix = self.local_index();
            for (k, e) in self.local_favs.entries().iter().enumerate() {
                m.tracks.push(self.resolve_local(&e.file, &ix));
                m.origin.push(Origin::Local(k));
            }
            m
        } else if entries.is_empty() || mx::is_uzu_id(&c.id) {
            Merged::plain(t)
        } else {
            let (ix, rx) = (self.local_index(), self.remote_index());
            mx::merge(t, entries, |r| self.resolve_item(r, &ix, &rx))
        };
        let m = Rc::new(m);
        let mut cache = self.mixed.merged.borrow_mut();
        if cache.len() > 16 {
            cache.clear();
        }
        cache.insert(c.id.clone(), (key, m.clone()));
        m
    }

    /// Whether playlist `c` lists local songs beside Apple's: its overlay, or the local
    /// favourites at the end of Apple's Favourite Songs.
    pub fn has_local_rows(&self, c: &Collection) -> bool {
        self.mixed.has_overlay(&c.id) || (c.favorites && !self.local_favs.is_empty() && !crate::local::favourites::is_page_id(&c.id))
    }

    /// `c`'s songs to play or list: merged with its overlay when it has one.
    pub fn playlist_songs(&self, c: &Collection) -> Vec<Song> {
        if self.has_local_rows(c) { self.merged(c).tracks.clone() } else { c.tracks.clone() }
    }

    /// The page of local favourites (`local::favourites::PAGE_ID`), oldest first.
    pub fn local_favourites_page(&self) -> Collection {
        let ix = self.local_index();
        let mut c = crate::local::favourites::card().clone();
        c.tracks = self.local_favs.entries().iter().map(|e| self.resolve_local(&e.file, &ix)).collect();
        c.track_count = Some(c.tracks.len() as u32);
        c
    }

    /// The Uzumaki playlist `id` with its songs resolved.
    pub fn uzu_collection(&self, id: &str) -> Option<Collection> {
        let p = self.mixed.store.playlist(id)?;
        let (ix, rx) = (self.local_index(), self.remote_index());
        let tracks = p
            .entries
            .iter()
            .map(|e| match e {
                UzuEntry::Apple { song } => self.resolve_apple(song),
                UzuEntry::Local { file } => self.resolve_local(file, &ix),
                UzuEntry::Subsonic(r) => self.resolve_remote(r, &rx),
            })
            .collect();
        Some(card(p, tracks))
    }

    /// Gives the open Uzumaki playlists (in `collections`) their current songs.
    pub(super) fn refresh_uzu_collections(&mut self) {
        let ids: Vec<String> = self.collections.keys().filter(|id| mx::is_uzu_id(id)).cloned().collect();
        for id in ids {
            match self.uzu_collection(&id) {
                Some(c) => {
                    self.collections.insert(id, Load::Ready(c));
                }
                None => {
                    self.collections.remove(&id);
                }
            }
        }
        if let Route::Collection { id, .. } = &self.route
            && mx::is_uzu_id(id)
            && !self.collections.contains_key(id)
        {
            let load = match self.uzu_collection(id) {
                Some(c) => Load::Ready(c),
                None => Load::Failed("This playlist was deleted.".into()),
            };
            self.collections.insert(id.clone(), load);
        }
    }

    /// The user's playlists that "Add to Playlist" offers: their own Apple playlists, then the
    /// Uzumaki playlists.
    pub fn add_targets(&self) -> Vec<&Collection> {
        self.library_playlists.items.iter().filter(|c| c.editable).chain(self.mixed.cards.iter()).collect()
    }

    /// A playlist "Add to Playlist" can take songs into, by id.
    pub fn add_target(&self, id: &str) -> Option<Collection> {
        self.add_targets().into_iter().find(|c| c.id == id).cloned()
    }

    // ---------------------------------------------------------------- writing

    /// The store changed: caches rebuild, open pages follow, the file is saved.
    fn mixed_changed(&mut self) {
        self.mixed.rev += 1;
        self.mixed.cards = cards(&self.mixed.store);
        self.refresh_uzu_collections();
        if let (Some(path), false) = (&self.mixed.path, self.mixed.read_only) {
            mx::save_in_background(&self.mixed.store, path.clone());
        }
    }

    /// Apple's list of playlist `id` as far as it's loaded, and its song count.
    fn apple_list(&self, id: &str) -> (Vec<Song>, usize) {
        let loaded = self.collections.get(id).and_then(Load::ready);
        let tracks = loaded.map(|c| c.tracks.clone()).unwrap_or_default();
        let listed = self.library_playlists.items.iter().find(|c| c.id == id).and_then(|c| c.track_count);
        let count = listed.or(loaded.and_then(|c| c.track_count)).map_or(tracks.len(), |n| n as usize);
        (tracks, count)
    }

    /// The Subsonic server songs added now are on (`subsonic::Config::owner`).
    fn subsonic_owner(&self) -> String {
        self.settings.subsonic.owner()
    }

    /// Adds local and Subsonic songs to the overlay of the user's Apple playlist `playlist` (at
    /// its end).
    pub fn add_local_to_playlist(&mut self, playlist: &Collection, songs: &[Song]) -> usize {
        let owner = self.subsonic_owner();
        let files: Vec<Item> = songs.iter().filter_map(|s| Item::of(s, &owner)).collect();
        if files.is_empty() {
            return 0;
        }
        let n = files.len();
        // The caller's copy when it has the songs (a playlist Apple just made isn't open yet).
        let (apple, count) = if playlist.tracks.is_empty() { self.apple_list(&playlist.id) } else { (playlist.tracks.clone(), playlist.tracks.len()) };
        let entries = self.mixed.store.overlays.entry(playlist.id.clone()).or_default();
        mx::append(entries, &apple, count, files);
        self.mixed_changed();
        n
    }

    /// The songs `.m3u8` export writes for playlist `c`: an Uzumaki playlist's, the local
    /// favourites', or an Apple playlist merged with its overlay (only the files are written).
    pub fn export_songs(&self, c: &Collection) -> Vec<Song> {
        if mx::is_uzu_id(&c.id) {
            return self.uzu_collection(&c.id).map(|x| x.tracks).unwrap_or_default();
        }
        if crate::local::favourites::is_page_id(&c.id) {
            return self.local_favourites_page().tracks;
        }
        let full = self.collections.get(&c.id).and_then(Load::ready).unwrap_or(c);
        self.playlist_songs(full)
    }

    /// Writes the local songs of playlist `c` to `path` as `.m3u8` (Apple songs left out).
    pub fn export_m3u8(&mut self, c: &Collection, path: &std::path::Path) {
        let songs = self.export_songs(c);
        let (text, n) = crate::local::m3u::write(&songs);
        let left = songs.iter().filter(|s| !s.is_file()).count();
        if n == 0 {
            self.toast = Some(format!("“{}” has no songs from this computer to export.", c.title));
            return;
        }
        let name = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        self.toast = Some(match std::fs::write(path, text) {
            Err(e) => format!("Couldn't save {name}: {e}"),
            Ok(()) if left > 0 => {
                let what = match (songs.iter().any(|s| !s.is_local()), songs.iter().any(Song::is_subsonic)) {
                    (true, true) => "Apple Music and Subsonic",
                    (false, true) => "Subsonic",
                    _ => "Apple Music",
                };
                format!("Exported {n} song{} to {name} ({left} {what} song{} left out)", plural(n), plural(left))
            }
            Ok(()) => format!("Exported {n} song{} to {name}", plural(n)),
        });
    }

    /// Reads a `.m3u8` (or `.m3u`) and makes an Uzumaki playlist, named after the file, of the
    /// files it lists that are in the music folders (by path; the others are counted in the
    /// toast). Opens it. Returns its id.
    pub fn import_m3u8(&mut self, path: &std::path::Path) -> Option<String> {
        let name = path.file_stem().map(|f| f.to_string_lossy().into_owned()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Imported playlist".into());
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        match std::fs::metadata(path) {
            Ok(m) if m.len() > crate::local::m3u::MAX_BYTES => {
                self.toast = Some(format!("{file} is too big to import (1 MB at most)."));
                return None;
            }
            Err(e) => {
                self.toast = Some(format!("Couldn't read {file}: {e}"));
                return None;
            }
            Ok(_) => {}
        }
        let text = match std::fs::read(path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                self.toast = Some(format!("Couldn't read {file}: {e}"));
                return None;
            }
        };
        let dir = path.parent().unwrap_or(std::path::Path::new("/"));
        let listed = crate::local::m3u::parse(&text, dir);
        let ix = self.local_index();
        let mut found: Vec<Song> = Vec::new();
        for p in &listed {
            let r = LocalRef { path: p.clone(), title: String::new(), artist: String::new(), album: String::new(), duration: 0.0 };
            if let Found::Here(i) = ix.find(&self.local_lib.songs, &r) {
                found.push(self.local_lib.songs[i].clone());
            }
        }
        if found.is_empty() {
            self.toast = Some(if listed.is_empty() {
                format!("{file} lists no songs.")
            } else {
                format!("None of the {} songs in {file} are in your music folders.", listed.len())
            });
            return None;
        }
        let id = self.create_uzu_playlist(&name, "", &found)?;
        let skipped = listed.len() - found.len();
        self.toast = Some(if skipped > 0 {
            format!("Imported “{name}”: {} song{}, {skipped} not in your music folders", found.len(), plural(found.len()))
        } else {
            format!("Imported “{name}”: {} song{}", found.len(), plural(found.len()))
        });
        Some(id)
    }

    /// Creates an Uzumaki playlist holding `songs` and opens it. Returns its id.
    pub fn create_uzu_playlist(&mut self, name: &str, description: &str, songs: &[Song]) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let id = mx::new_id(&self.mixed.store.playlists);
        let now = mx::now_secs();
        let description = Some(description.trim().to_string()).filter(|d| !d.is_empty());
        let owner = self.subsonic_owner();
        let entries = songs.iter().filter_map(|s| entry_of(s, &owner)).collect();
        self.mixed.store.playlists.insert(0, UzuPlaylist { id: id.clone(), name: name.to_string(), description, created: now, modified: now, entries });
        self.mixed_changed();
        self.toast = Some(format!("Created “{name}” on this computer"));
        if let Some(c) = self.uzu_collection(&id) {
            self.collections.insert(id.clone(), Load::Ready(c.clone()));
            self.open_collection(&c);
        }
        Some(id)
    }

    /// Renames an Uzumaki playlist.
    pub fn rename_uzu_playlist(&mut self, id: &str, name: &str, description: &str) {
        let name = name.trim();
        let Some(p) = self.mixed.store.playlist_mut(id) else { return };
        if name.is_empty() {
            return;
        }
        let description = Some(description.trim().to_string()).filter(|d| !d.is_empty());
        if p.name == name && p.description == description {
            return;
        }
        p.name = name.to_string();
        p.description = description;
        p.modified = mx::now_secs();
        self.mixed_changed();
    }

    /// Deletes an Uzumaki playlist (and its pin); its page goes back.
    pub fn delete_uzu_playlist(&mut self, id: &str) {
        let Some(at) = self.mixed.store.playlists.iter().position(|p| p.id == id) else { return };
        let p = self.mixed.store.playlists.remove(at);
        if self.settings.pins.iter().any(|x| x.id == id) {
            self.settings.pins.retain(|x| x.id != id);
            self.save_settings();
        }
        self.collections.remove(id);
        self.remove_playlist_picture(id);
        self.back_stack.retain(|r| !matches!(r, Route::Collection { id: x, .. } if x == id));
        let here = matches!(&self.route, Route::Collection { id: x, .. } if x == id);
        if here {
            let home = if self.local_only() { Route::LocalFiles } else { Route::Home };
            self.route = self.back_stack.pop().unwrap_or(home);
            self.ui.route_changed();
            self.remember_route();
            self.load_route_data();
        }
        self.mixed_changed();
        self.collections.remove(id);
        self.toast = Some(format!("Deleted “{}”", p.name));
    }

    /// Adds `songs` (Apple songs, local files and Subsonic songs alike) to the end of an Uzumaki
    /// playlist.
    pub fn add_to_uzu(&mut self, id: &str, songs: &[Song]) {
        let owner = self.subsonic_owner();
        let entries: Vec<UzuEntry> = songs.iter().filter_map(|s| entry_of(s, &owner)).collect();
        let Some(p) = self.mixed.store.playlist_mut(id) else { return };
        if entries.is_empty() {
            return;
        }
        p.entries.extend(entries);
        p.modified = mx::now_secs();
        let name = p.name.clone();
        self.mixed_changed();
        self.toast = Some(format!("Added {} to “{name}”", what(songs)));
    }

    /// "Remove from Playlist" on rows of playlist `c` (`rows`: each row's position in the merged
    /// list, as `lists::visible_rows_at` gives it, and its song). Local rows leave the overlay
    /// (Apple's list isn't touched); Apple rows go to `remove_from_playlist` as before.
    pub fn remove_playlist_rows(&mut self, c: &Collection, rows: &[(usize, Song)]) {
        if mx::is_uzu_id(&c.id) {
            return self.remove_uzu_rows(&c.id, rows);
        }
        if c.favorites {
            // Favourite Songs: un-starring is what removes a song from it.
            let songs: Vec<Song> = rows.iter().map(|(_, s)| s.clone()).collect();
            return self.set_favourite_songs(&songs, false);
        }
        if !self.mixed.has_overlay(&c.id) {
            return self.remove_from_playlist(c, rows);
        }
        let full = self.collections.get(&c.id).and_then(Load::ready).cloned().unwrap_or_else(|| c.clone());
        let merged = self.merged(&full);
        let mut locals: Vec<usize> = Vec::new();
        let mut apple: Vec<(usize, Song)> = Vec::new();
        for (m, song) in rows {
            match merged.origin.get(*m) {
                Some(Origin::Local(k)) if merged.tracks[*m].id == song.id => locals.push(*k),
                Some(Origin::Apple(i)) if merged.tracks[*m].id == song.id => apple.push((*i, song.clone())),
                _ => {
                    self.toast = Some(format!("“{}” changed. Try again.", c.title));
                    return;
                }
            }
        }
        if !locals.is_empty() {
            locals.sort_unstable();
            locals.dedup();
            if let Some(entries) = self.mixed.store.overlays.get_mut(&c.id) {
                for &k in locals.iter().rev() {
                    if k < entries.len() {
                        entries.remove(k);
                    }
                }
                if entries.is_empty() {
                    self.mixed.store.overlays.remove(&c.id);
                }
            }
            self.mixed_changed();
            self.ui.sel.clear();
            let n = locals.len();
            self.toast = Some(format!("Removed {n} song{} kept on this computer from “{}”", if n == 1 { "" } else { "s" }, c.title));
        }
        if !apple.is_empty() {
            self.remove_from_playlist(&full, &apple);
        }
    }

    fn remove_uzu_rows(&mut self, id: &str, rows: &[(usize, Song)]) {
        let Some(p) = self.mixed.store.playlist_mut(id) else { return };
        let mut drop: Vec<usize> = rows.iter().map(|(i, _)| *i).filter(|&i| i < p.entries.len()).collect();
        drop.sort_unstable();
        drop.dedup();
        for &i in drop.iter().rev() {
            p.entries.remove(i);
        }
        p.modified = mx::now_secs();
        let name = p.name.clone();
        self.mixed_changed();
        self.ui.sel.clear();
        let n = drop.len();
        self.toast = Some(format!("Removed {n} song{} from “{name}”", if n == 1 { "" } else { "s" }));
    }

    /// Whether the row at merged position `m` of playlist `c` can move by `delta` (-1 up, +1
    /// down): any row of an Uzumaki playlist, a local row of an Apple playlist's overlay.
    pub fn can_move_row(&self, c: &Collection, m: usize, delta: isize) -> bool {
        let Some(to) = m.checked_add_signed(delta) else { return false };
        if mx::is_uzu_id(&c.id) {
            return self.mixed.store.playlist(&c.id).is_some_and(|p| m < p.entries.len() && to < p.entries.len());
        }
        if c.favorites {
            return false;
        }
        let merged = self.merged(c);
        matches!(merged.origin.get(m), Some(Origin::Local(_))) && to < merged.origin.len()
    }

    /// Moves the row at merged position `m` of playlist `c` one row up or down (see `can_move_row`).
    pub fn move_playlist_row(&mut self, c: &Collection, m: usize, delta: isize) {
        if !self.can_move_row(c, m, delta) {
            return;
        }
        let to = m.wrapping_add_signed(delta);
        if mx::is_uzu_id(&c.id) {
            if let Some(p) = self.mixed.store.playlist_mut(&c.id) {
                p.entries.swap(m, to);
                p.modified = mx::now_secs();
            }
        } else {
            let apple = c.tracks.clone();
            let Some(entries) = self.mixed.store.overlays.get_mut(&c.id) else { return };
            if !mx::move_row(entries, &apple, m, delta) {
                return;
            }
        }
        self.mixed_changed();
    }

    /// After a scan: local songs that moved (found by their tags at a new path) keep that path.
    pub(super) fn relink_moved(&mut self) {
        if !self.local_lib.loaded {
            return;
        }
        let ix = self.local_index();
        let songs = &self.local_lib.songs;
        let mut changed = false;
        let mut fix = |r: &mut LocalRef| {
            if let Found::Moved(i) = ix.find(songs, r)
                && let Some(new) = LocalRef::of(&songs[i])
            {
                *r = new;
                changed = true;
            }
        };
        for entries in self.mixed.store.overlays.values_mut() {
            for e in entries.iter_mut() {
                if let Item::File { file } = &mut e.item {
                    fix(file);
                }
            }
        }
        for p in &mut self.mixed.store.playlists {
            for e in &mut p.entries {
                if let UzuEntry::Local { file } = e {
                    fix(file);
                }
            }
        }
        self.local_favs.relink(|r| match ix.find(songs, r) {
            Found::Moved(i) => LocalRef::of(&songs[i]).map(|new| *r = new).is_some(),
            _ => false,
        });
        if changed {
            self.mixed_changed();
        }
        // The page of local favourites shows the index's songs (new tags, files back or gone).
        self.local_favourites_changed();
    }

    /// After a Subsonic sync: stored Subsonic songs the server now knows under another id (a
    /// re-scan) take the new one, and their tags and cover as the server has them.
    fn relink_subsonic(&mut self) {
        let lib = self.subsonic.lib.clone();
        if lib.songs.is_empty() || !self.mixed.store.has_subsonic() {
            return;
        }
        let rx = self.remote_index();
        let mut changed = false;
        let mut fix = |r: &mut RemoteRef| {
            if let Some(i) = rx.find(&lib.songs, r)
                && lib.songs[i].id != r.song.id
            {
                r.song = lib.songs[i].clone();
                r.song.playable = true;
                changed = true;
            }
        };
        for entries in self.mixed.store.overlays.values_mut() {
            for e in entries.iter_mut() {
                if let Item::Subsonic { subsonic } = &mut e.item {
                    fix(subsonic);
                }
            }
        }
        for p in &mut self.mixed.store.playlists {
            for e in &mut p.entries {
                if let UzuEntry::Subsonic(r) = e {
                    fix(r);
                }
            }
        }
        if changed {
            self.mixed_changed();
        }
    }
}

/// How a song is kept in an Uzumaki playlist (`server`: the Subsonic server's owner string).
fn entry_of(song: &Song, server: &str) -> Option<UzuEntry> {
    if song.is_subsonic() {
        let mut song = song.clone();
        song.playable = true;
        return Some(UzuEntry::Subsonic(RemoteRef { song, server: server.to_string() }));
    }
    if song.is_local() {
        return LocalRef::of(song).map(|file| UzuEntry::Local { file });
    }
    song.playable.then(|| UzuEntry::Apple { song: song.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, title: &str) -> Song {
        let mut s = crate::state::tests::song(id);
        s.title = title.into();
        s
    }

    fn local(name: &str) -> Song {
        let mut s = song(&format!("file:///music/{name}.flac"), name);
        s.album = "Album".into();
        s
    }

    fn playlist(id: &str, tracks: Vec<Song>) -> Collection {
        let mut c = card(&UzuPlaylist { id: id.into(), name: "Mine".into(), description: None, created: 0, modified: 0, entries: Vec::new() }, tracks);
        c.subtitle = String::new();
        c.editable = true;
        c.track_count = Some(c.tracks.len() as u32);
        c
    }

    fn signed_in_with(c: Collection, files: Vec<Song>) -> State {
        let mut s = State::offline();
        s.session.authorized = true;
        s.library_playlists.items.push(Collection { tracks: Vec::new(), ..c.clone() });
        s.collections.insert(c.id.clone(), Load::Ready(c));
        s.local_lib.songs = files;
        s.local_lib.loaded = true;
        s.local_lib.generation = 1;
        s
    }

    fn titles(v: &[Song]) -> Vec<&str> {
        v.iter().map(|t| t.title.as_str()).collect()
    }

    #[test]
    fn local_files_join_an_apple_playlist_here_and_nothing_goes_to_apple() {
        let c = playlist("p.1", vec![song("i.1", "One"), song("i.2", "Two")]);
        let mut s = signed_in_with(c.clone(), vec![local("x")]);
        s.add_to_playlist(&c, &[local("x")]);
        assert!(s.sent.borrow().is_empty(), "no request: {:?}", s.sent.borrow());
        let full = s.collections["p.1"].ready().unwrap().clone();
        assert_eq!(full.tracks.len(), 2, "Apple's list is untouched");
        assert_eq!(titles(&s.merged(&full).tracks), ["One", "Two", "x"]);
        // A song edited in place (found unavailable) shows in the merged rows at once.
        let mut edited = full.clone();
        edited.tracks[0].playable = false;
        assert!(!s.merged(&edited).tracks[0].playable);
        assert_eq!(titles(&s.playlist_songs(&full)), ["One", "Two", "x"]);
        assert!(s.toast.as_deref().unwrap().contains("this computer"), "{:?}", s.toast);
    }

    #[test]
    fn a_mixed_add_sends_only_the_apple_songs() {
        let c = playlist("p.1", vec![song("i.1", "One")]);
        let mut s = signed_in_with(c.clone(), vec![local("x")]);
        s.add_to_playlist(&c, &[local("x"), song("123", "Cat")]);
        let sent = s.sent.borrow().clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].starts_with("POST /v1/me/library/playlists/p.1/tracks") && !sent[0].contains("file://"), "{sent:?}");
        assert!(s.mixed.has_overlay("p.1"));
    }

    #[test]
    fn removing_a_local_row_only_edits_the_overlay() {
        let c = playlist("p.1", vec![song("i.1", "One"), song("i.2", "Two")]);
        let mut s = signed_in_with(c.clone(), vec![local("x"), local("y")]);
        s.add_to_playlist(&c, &[local("x"), local("y")]);
        let rows = vec![(2, local("x"))];
        s.remove_playlist_rows(&c, &rows);
        assert!(s.sent.borrow().is_empty(), "{:?}", s.sent.borrow());
        assert_eq!(titles(&s.playlist_songs(&c)), ["One", "Two", "y"]);
        // An Apple row and a local row: the local one leaves here, the Apple one goes to Apple
        // at its own position in Apple's list (1), not the page's.
        s.remove_playlist_rows(&c, &[(1, song("i.2", "Two")), (2, local("y"))]);
        let sent = s.sent.borrow().clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].starts_with("/v1/me/library/playlists/p.1/tracks "), "Apple's list is read first: {sent:?}");
        let items = vec![("i.1".to_string(), "library-songs".to_string()), ("i.2".to_string(), "library-songs".to_string())];
        s.apply_msg(Msg::PlaylistEntries { id: "p.1".into(), result: Ok(crate::models::Page { items, next: None, total: None }) });
        let sent = s.sent.borrow().clone();
        assert!(sent[1].starts_with("DELETE /v1/me/library/playlists/p.1/tracks?ids[library-songs]=i.2"), "{sent:?}");
        assert!(!s.mixed.has_overlay("p.1"));
    }

    #[test]
    fn local_rows_move_and_apple_rows_stay() {
        let c = playlist("p.1", vec![song("i.1", "One"), song("i.2", "Two")]);
        let mut s = signed_in_with(c.clone(), vec![local("x")]);
        s.add_to_playlist(&c, &[local("x")]);
        assert!(!s.can_move_row(&c, 0, 1), "Apple's rows are Apple's to order");
        assert!(!s.can_move_row(&c, 2, 1), "last");
        s.move_playlist_row(&c, 2, -1);
        s.move_playlist_row(&c, 1, -1);
        assert_eq!(titles(&s.playlist_songs(&c)), ["x", "One", "Two"]);
        assert!(s.sent.borrow().is_empty());
    }

    #[test]
    fn a_missing_file_shows_greyed_and_a_moved_one_is_relinked() {
        let c = playlist("p.1", vec![song("i.1", "One")]);
        let mut s = signed_in_with(c.clone(), vec![local("x"), local("y")]);
        s.add_to_playlist(&c, &[local("x"), local("y")]);
        // y moved to another folder, x is gone.
        let mut moved = local("y");
        moved.id = "file:///new/place/y.flac".into();
        s.set_local_index(vec![moved], Default::default());
        let rows = s.playlist_songs(&c);
        assert!(crate::mixed::is_missing(&rows[1]), "x: {:?}", rows[1]);
        assert_eq!(rows[2].id, "file:///new/place/y.flac");
        assert_eq!(s.mixed.store.overlay("p.1")[1].item.file().unwrap().path, PathBuf::from("/new/place/y.flac"), "the new path is kept");
        // Playing the list skips the missing file.
        s.play_collection(&c, 0);
        assert_eq!(s.queue.original.iter().filter(|x| x.playable).count(), 2);
    }

    #[test]
    fn uzu_add_local_needs_a_file_of_the_music_folders_and_lists_it() {
        let c = playlist("p.1", vec![song("i.1", "One")]);
        let mut s = signed_in_with(c, vec![local("x")]);
        let (info, songs) = s.ctl_add_local("p.1", "/music/x.flac").unwrap();
        assert_eq!(info.id, "p.1");
        assert_eq!(songs.iter().map(|x| (x.title.as_str(), x.local)).collect::<Vec<_>>(), [("One", false), ("x", true)]);
        assert!(s.ctl_add_local("p.1", "/elsewhere/y.flac").unwrap_err().contains("music folders"));
        assert!(s.ctl_add_local("pl.catalog", "/music/x.flac").is_err(), "not the user's playlist");
        assert!(s.sent.borrow().is_empty());
    }

    #[test]
    fn uzumaki_playlists_hold_both_kinds_and_play_as_one_queue() {
        let mut s = State::offline();
        s.local_lib.songs = vec![local("x")];
        s.local_lib.loaded = true;
        let id = s.create_uzu_playlist("Road trip", "", &[song("123", "Cat"), local("x")]).unwrap();
        assert!(id.starts_with("u."));
        assert_eq!(s.route, Route::Collection { kind: CollectionKind::Playlist, id: id.clone() });
        assert_eq!(s.mixed.cards[0].title, "Road trip");
        let c = s.collections[&id].ready().unwrap().clone();
        assert_eq!(titles(&c.tracks), ["Cat", "x"]);
        s.add_to_uzu(&id, &[local("x")]);
        assert_eq!(s.collections[&id].ready().unwrap().tracks.len(), 3, "the open page follows");
        let c = s.collections[&id].ready().unwrap().clone();
        s.move_playlist_row(&c, 0, 1);
        s.remove_playlist_rows(&c, &[(2, local("x"))]);
        assert_eq!(titles(&s.collections[&id].ready().unwrap().tracks), ["x", "Cat"]);
        s.rename_uzu_playlist(&id, "Night drive", "");
        assert_eq!(s.collections[&id].ready().unwrap().title, "Night drive");
        let c = s.collections[&id].ready().unwrap().clone();
        s.play_collection(&c, 0);
        assert_eq!(titles(&s.queue.original), ["x", "Cat"]);
        assert!(s.sent.borrow().is_empty(), "nothing asked of Apple: {:?}", s.sent.borrow());
        s.delete_uzu_playlist(&id);
        assert!(s.mixed.cards.is_empty() && !s.collections.contains_key(&id));
        assert_ne!(s.route, Route::Collection { kind: CollectionKind::Playlist, id });
    }

    // ------------------------------------------------------------ Subsonic songs

    fn sub(id: &str, title: &str) -> Song {
        crate::subsonic::song(&serde_json::json!({"id": id, "title": title, "artist": "Ann", "album": "Far", "albumId": "al", "duration": 120})).unwrap()
    }

    /// Subsonic on, its library synced with `songs`, the server reachable.
    fn with_server(s: &mut State, songs: Vec<Song>) {
        use crate::subsonic as ss;
        s.settings.subsonic = ss::Config { enabled: true, url: "http://127.0.0.1:9".into(), user: "ann".into(), ..Default::default() };
        s.subsonic.lib = Arc::new(Library { owner: s.settings.subsonic.owner(), songs, ..Default::default() });
        s.subsonic.status = super::super::subsonic::Status::Online;
    }

    #[test]
    fn an_uzumaki_playlist_holds_apple_files_and_subsonic_songs_and_plays_them_as_one_queue() {
        let mut s = State::offline();
        s.local_lib.songs = vec![local("x")];
        s.local_lib.loaded = true;
        with_server(&mut s, vec![sub("s1", "Far One"), sub("s2", "Far Two")]);
        let id = s.create_uzu_playlist("All three", "", &[song("123", "Cat"), local("x"), sub("s1", "Far One")]).unwrap();
        s.add_to_playlist(&s.add_target(&id).unwrap(), &[sub("s2", "Far Two")]);
        let c = s.collections[&id].ready().unwrap().clone();
        assert_eq!(titles(&c.tracks), ["Cat", "x", "Far One", "Far Two"]);
        assert!(c.tracks.iter().all(|t| t.playable));
        assert!(s.mixed.store.has_subsonic() && s.mixed.store.written() == 2);
        // Move the server's song up, remove the file, play from the top.
        s.move_playlist_row(&c, 3, -1);
        let c = s.collections[&id].ready().unwrap().clone();
        assert_eq!(titles(&c.tracks), ["Cat", "x", "Far Two", "Far One"]);
        s.remove_playlist_rows(&c, &[(1, local("x"))]);
        let c = s.collections[&id].ready().unwrap().clone();
        assert_eq!(titles(&c.tracks), ["Cat", "Far Two", "Far One"]);
        s.play_collection(&c, 1);
        assert_eq!(s.playback.song.as_ref().unwrap().id, "subsonic:s2");
        assert_eq!(titles(&s.queue.original), ["Cat", "Far Two", "Far One"]);
        assert!(s.sent.borrow().is_empty(), "nothing asked of Apple: {:?}", s.sent.borrow());
    }

    #[test]
    fn subsonic_songs_join_an_apple_playlist_on_this_computer_only() {
        let c = playlist("p.1", vec![song("i.1", "One"), song("i.2", "Two")]);
        let mut s = signed_in_with(c.clone(), vec![local("x")]);
        with_server(&mut s, vec![sub("s1", "Far One")]);
        s.add_to_playlist(&c, &[sub("s1", "Far One"), local("x")]);
        assert!(s.sent.borrow().is_empty(), "no request: {:?}", s.sent.borrow());
        assert_eq!(titles(&s.playlist_songs(&c)), ["One", "Two", "Far One", "x"]);
        assert!(s.toast.as_deref().unwrap().contains("local files or Subsonic songs"), "{:?}", s.toast);
        // It moves among Apple's songs and leaves without a request to Apple.
        s.move_playlist_row(&c, 2, -1);
        assert_eq!(titles(&s.playlist_songs(&c)), ["One", "Far One", "Two", "x"]);
        s.remove_playlist_rows(&c, &[(1, sub("s1", "Far One"))]);
        assert_eq!(titles(&s.playlist_songs(&c)), ["One", "Two", "x"]);
        assert!(s.sent.borrow().is_empty(), "{:?}", s.sent.borrow());
    }

    #[test]
    fn a_subsonic_row_says_why_it_cant_play_and_the_queue_passes_it_over() {
        let mut s = State::offline();
        s.local_lib.songs = vec![local("x")];
        s.local_lib.loaded = true;
        with_server(&mut s, vec![sub("s1", "Far One"), sub("s2", "Far Two")]);
        let id = s.create_uzu_playlist("Mix", "", &[sub("s1", "Far One"), local("x"), sub("s2", "Far Two")]).unwrap();
        let rows = |s: &State| s.collections[&id].ready().unwrap().tracks.clone();
        // The server can't be reached: greyed, said so, skipped.
        s.subsonic.status = super::super::subsonic::Status::Offline("Couldn't reach the server".into());
        assert!(s.mixed_follow_subsonic());
        let r = rows(&s);
        assert!(!r[0].playable && r[1].playable);
        assert_eq!(s.unavailable_note(&r[0]), Some("Server offline"));
        s.play_collection(&s.collections[&id].ready().unwrap().clone(), 0);
        assert!(s.toast.as_deref().unwrap().contains("Can't reach your Subsonic server"), "{:?}", s.toast);
        assert!(s.playback.song.is_none());
        s.play_collection(&s.collections[&id].ready().unwrap().clone(), 1);
        assert_eq!(s.playback.song.as_ref().unwrap().title, "x");
        assert_eq!(s.queue.original.iter().filter(|t| t.playable).count(), 1);
        // Back online: playable again. Switched off: said so.
        s.subsonic.status = super::super::subsonic::Status::Online;
        s.mixed_follow_subsonic();
        assert!(rows(&s)[0].playable);
        s.settings.subsonic.enabled = false;
        s.mixed_follow_subsonic();
        assert_eq!(s.unavailable_note(&rows(&s)[0]), Some("Subsonic is off"));
        s.settings.subsonic.enabled = true;
        // Gone from the server: "Not on your server". Re-scanned under a new id: found by its tags
        // and the new id kept.
        let mut renamed = sub("s9", "Far Two");
        renamed.duration = 121.0;
        s.subsonic.lib = Arc::new(Library { owner: s.settings.subsonic.owner(), songs: vec![renamed], ..Default::default() });
        s.subsonic.star_rev += 1;
        s.mixed_follow_subsonic();
        let r = rows(&s);
        assert_eq!(s.unavailable_note(&r[0]), Some("Not on your server"));
        assert_eq!((r[2].id.as_str(), r[2].playable), ("subsonic:s9", true));
        let stored = s.mixed.store.playlist(&id).unwrap();
        assert!(matches!(&stored.entries[2], UzuEntry::Subsonic(r) if r.song.id == "subsonic:s9"), "relinked: {:?}", stored.entries[2]);
    }

    #[test]
    fn apple_songs_of_an_uzumaki_playlist_cant_play_in_local_only_mode_or_once_found_unavailable() {
        let mut s = State::offline();
        s.local_lib.songs = vec![local("x")];
        s.local_lib.loaded = true;
        let id = s.create_uzu_playlist("Mix", "", &[song("123", "Cat"), song("456", "Dog"), local("x")]).unwrap();
        let rows = |s: &State| s.collections[&id].ready().unwrap().tracks.clone();
        // Apple pulled "Cat": greyed here too, for the session, though the store keeps it.
        s.mark_unavailable(&song("123", "Cat"));
        let r = rows(&s);
        assert!(!r[0].playable && r[1].playable);
        assert_eq!(s.unavailable_note(&r[0]), Some("Not available"));
        assert!(matches!(&s.mixed.store.playlist(&id).unwrap().entries[0], UzuEntry::Apple { song } if song.playable));
        // Local only mode: Apple's songs can't play at all; the file still does.
        s.settings.music_source = crate::settings::MusicSource::LocalOnly;
        s.mixed_follow_subsonic();
        let r = rows(&s);
        assert!(!r[1].playable && r[2].playable);
        assert_eq!(s.unavailable_note(&r[1]), Some("Apple Music is off"));
        s.play_collection(&s.collections[&id].ready().unwrap().clone(), 0);
        assert_eq!(s.playback.song, None, "{:?}", s.toast);
        s.play_collection(&s.collections[&id].ready().unwrap().clone(), 2);
        assert_eq!(s.playback.song.as_ref().unwrap().title, "x");
    }

    #[test]
    fn export_leaves_subsonic_songs_out_and_says_so() {
        let d = std::env::temp_dir().join(format!("uzumaki-m3u-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = State::offline();
        let a = song("file:///m/a.flac", "A");
        s.local_lib.songs = vec![a.clone()];
        s.local_lib.loaded = true;
        with_server(&mut s, vec![sub("s1", "Far One")]);
        let id = s.create_uzu_playlist("Mix", "", &[a, sub("s1", "Far One")]).unwrap();
        let c = s.uzu_collection(&id).unwrap();
        let file = d.join("Mix.m3u8");
        s.export_m3u8(&c, &file);
        assert_eq!(s.toast.as_deref(), Some("Exported 1 song to Mix.m3u8 (1 Subsonic song left out)"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("subsonic") && !text.contains("127.0.0.1"), "no server address or token: {text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_playlist_exports_its_files_and_imports_back() {
        let d = std::env::temp_dir().join(format!("uzumaki-m3u-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = State::offline();
        // A full path has a drive on Windows; without one it is taken from the playlist's folder.
        let m = if cfg!(windows) { "C:/m" } else { "/m" };
        let a = song(&format!("file://{m}/a.flac"), "A");
        let b = song(&format!("file://{m}/b.flac"), "B");
        s.local_lib.songs = vec![a.clone(), b.clone()];
        s.local_lib.loaded = true;
        s.local_lib.generation += 1;
        let id = s.create_uzu_playlist("Road trip", "", &[a.clone(), song("123", "Apple song"), b.clone()]).unwrap();
        let c = s.uzu_collection(&id).unwrap();
        let file = d.join("Road trip.m3u8");
        s.export_m3u8(&c, &file);
        assert_eq!(s.toast.as_deref(), Some("Exported 2 songs to Road trip.m3u8 (1 Apple Music song left out)"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("#EXTM3U\n") && text.contains(&format!("{m}/a.flac\n")) && !text.contains("Apple song"), "{text}");
        // Back in, with a line for a file that isn't in the music folders.
        std::fs::write(&file, format!("{text}/elsewhere/x.mp3\n")).unwrap();
        let back = s.import_m3u8(&file).expect("imported");
        let got = s.uzu_collection(&back).unwrap();
        assert_eq!(got.title, "Road trip");
        assert_eq!(got.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [a.id.as_str(), b.id.as_str()]);
        assert_eq!(s.toast.as_deref(), Some("Imported “Road trip”: 2 songs, 1 not in your music folders"));
        // Nothing to take: no playlist.
        let none = d.join("none.m3u8");
        std::fs::write(&none, "/elsewhere/x.mp3\n").unwrap();
        let before = s.mixed.store.playlists.len();
        assert_eq!(s.import_m3u8(&none), None);
        assert_eq!(s.mixed.store.playlists.len(), before);
        let _ = std::fs::remove_dir_all(&d);
    }
}
