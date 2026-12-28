//! macOS: the library in Spotlight (Settings → General → "Find your library in Spotlight"). Albums,
//! artists and playlists are listed there, and opening one shows its page.
//!
//! Each `List` is its own group in the system's index, replaced whole when what it holds changed
//! since it was last handed over, and emptied when its source goes (signing out, local only mode,
//! the setting). A list that isn't loaded yet is left as the last run indexed it.
//!
//! An item's identifier is its `Route` as JSON: opening one needs nothing loaded, and a page from
//! an older index that this version can't read only opens the window.
//!
//! `State::spotlight_soon` looks a few seconds after something changed, on the UI thread; the
//! covers' files are looked up and the system is called on a thread (`start`). Without that thread
//! (other systems, headless runs, tests, a test copy, `cargo run`) nothing here does anything.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::mpsc;

use super::*;
use crate::models::Artwork;

/// How long after a change the lists are looked at: what follows it (pages, covers) comes along.
const SETTLE: Duration = Duration::from_secs(5);
/// Covers on disk, best first: a card's, a page's, the small one, a row's.
const COVERS: [u32; 4] = [320, crate::art::HEADER_PX, crate::art::SMALL_PX, crate::art::ROW_PX];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum List {
    Albums,
    Artists,
    Playlists,
    /// Uzumaki playlists, kept on this computer.
    Uzumaki,
    LocalAlbums,
    LocalArtists,
    SubsonicAlbums,
    SubsonicArtists,
    SubsonicPlaylists,
}

impl List {
    const ALL: [List; 9] = [
        List::Albums,
        List::Artists,
        List::Playlists,
        List::Uzumaki,
        List::LocalAlbums,
        List::LocalArtists,
        List::SubsonicAlbums,
        List::SubsonicArtists,
        List::SubsonicPlaylists,
    ];
    /// The Apple account's own.
    const ACCOUNT: [List; 3] = [List::Albums, List::Artists, List::Playlists];

    /// Its group in the system's index. Don't rename: the old group would stay behind.
    fn domain(self) -> &'static str {
        match self {
            List::Albums => "apple-albums",
            List::Artists => "apple-artists",
            List::Playlists => "apple-playlists",
            List::Uzumaki => "uzumaki-playlists",
            List::LocalAlbums => "local-albums",
            List::LocalArtists => "local-artists",
            List::SubsonicAlbums => "subsonic-albums",
            List::SubsonicArtists => "subsonic-artists",
            List::SubsonicPlaylists => "subsonic-playlists",
        }
    }
}

/// One thing to find.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub route: Route,
    pub title: String,
    /// The line under the title: "Album · Mara Quell · 2019".
    pub about: String,
    /// Found by this too: an album by its artist.
    pub by: String,
    pub cover: Option<Artwork>,
}

/// Where a list goes: the thread of `start`, or a test.
pub type Sink = Box<dyn FnMut(List, Vec<Entry>)>;

#[derive(Default)]
pub struct Index {
    out: Option<Sink>,
    /// What each list held when it was last handed over.
    sent: HashMap<List, u64>,
    /// A look is coming (`State::spotlight_soon`).
    waiting: bool,
}

/// An album, playlist or artist as the lists hold it.
enum Item<'a> {
    Collection(&'a Collection, Option<&'a Artwork>),
    Artist(&'a Artist),
}

impl Item<'_> {
    fn title(&self) -> &str {
        match self {
            Item::Collection(c, _) => &c.title,
            Item::Artist(a) => &a.name,
        }
    }

    fn route(&self) -> Route {
        match self {
            Item::Collection(c, _) => Route::Collection { kind: c.kind, id: c.id.clone() },
            Item::Artist(a) => Route::Artist { id: a.id.clone(), name: a.name.clone() },
        }
    }

    /// What of it is indexed. A signed cover link is new with every fetch: only the picture counts.
    fn hash(&self, h: &mut DefaultHasher) {
        match self {
            Item::Collection(c, cover) => {
                (&c.id, &c.title, &c.subtitle, &c.year).hash(h);
                cover.map(|a| crate::art::stable_url(&a.template)).hash(h);
            }
            Item::Artist(a) => (&a.id, &a.name).hash(h),
        }
    }

    fn entry(&self) -> Entry {
        let (about, by, cover) = match self {
            Item::Collection(c, cover) => {
                let kind = match c.kind {
                    CollectionKind::Album => "Album",
                    CollectionKind::Playlist => "Playlist",
                };
                let parts = [Some(kind), Some(c.subtitle.as_str()), c.year.as_deref()];
                let about: Vec<&str> = parts.into_iter().flatten().filter(|p| !p.trim().is_empty()).collect();
                (about.join(" \u{b7} "), c.subtitle.clone(), cover.cloned())
            }
            Item::Artist(_) => ("Artist".to_string(), String::new(), None),
        };
        Entry { route: self.route(), title: self.title().to_string(), about, by, cover }
    }
}

impl State {
    /// Where the lists go from now on (`main`, once: `start`).
    pub fn spotlight_to(&mut self, out: Option<Sink>) {
        self.spotlight.out = out;
        self.spotlight_soon();
    }

    /// Settings → General → "Find your library in Spotlight". Off empties the index at once.
    pub fn set_spotlight(&mut self, on: bool) {
        if self.settings.spotlight != on {
            self.settings.spotlight = on;
            self.save_settings();
            self.spotlight_sync();
        }
    }

    /// Something may have changed: looks in a few seconds, once for all that happens until then.
    pub(super) fn spotlight_soon(&mut self) {
        if self.spotlight.out.is_none() || self.spotlight.waiting {
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        self.spotlight.waiting = true;
        super::retry::after_thread(
            SETTLE,
            Box::new(move || {
                handle.update_if(|s: &mut State, _tx| {
                    s.spotlight.waiting = false;
                    s.spotlight_sync();
                    false // nothing the view reads
                });
            }),
        );
    }

    /// Hands over the lists that changed.
    fn spotlight_sync(&mut self) {
        for list in List::ALL {
            let Some(items) = self.spotlight_items(list) else { continue };
            let mut h = DefaultHasher::new();
            items.iter().for_each(|i| i.hash(&mut h));
            let hash = h.finish();
            if self.spotlight.sent.get(&list) != Some(&hash) {
                let entries = items.iter().map(Item::entry).collect();
                self.spotlight_send(list, hash, entries);
            }
        }
    }

    /// Signed out: the account's lists go now, whatever else is known.
    pub(super) fn spotlight_drop_account(&mut self) {
        for list in List::ACCOUNT {
            self.spotlight_send(list, DefaultHasher::new().finish(), Vec::new());
        }
    }

    fn spotlight_send(&mut self, list: List, hash: u64, entries: Vec<Entry>) {
        if let Some(out) = &mut self.spotlight.out {
            self.spotlight.sent.insert(list, hash);
            out(list, entries);
        }
    }

    /// What `list` holds now; None while that isn't known (not loaded yet).
    fn spotlight_items(&self, list: List) -> Option<Vec<Item<'_>>> {
        fn collections<'a>(s: &'a State, l: &'a [Collection]) -> Vec<Item<'a>> {
            l.iter().map(|c| Item::Collection(c, s.cover_of(c))).collect()
        }
        fn artists<'a>(l: impl IntoIterator<Item = &'a Artist>) -> Vec<Item<'a>> {
            l.into_iter().map(Item::Artist).collect()
        }
        // The pages of the music folders' albums are local only mode's and vinyl mode's.
        let local = self.local_only() || self.vinyl_mode();
        let mut items = match list {
            _ if !self.settings.spotlight => Vec::new(),
            List::Albums | List::Artists | List::Playlists if self.local_only() => Vec::new(),
            List::Albums | List::Artists | List::Playlists if !self.session.authorized => {
                if !self.session.bridge_up {
                    return None; // the saved library isn't read yet, or the player is starting
                }
                Vec::new()
            }
            List::Albums | List::Artists => {
                self.library_albums.load.ready()?;
                let albums = &self.library_albums.items;
                if list == List::Albums {
                    collections(self, albums)
                } else {
                    // Every library artist has an album there; the Artists list itself loads only
                    // when its page is opened.
                    let mut seen = std::collections::HashSet::new();
                    artists(albums.iter().flat_map(|a| &a.artists).filter(|a| Artist::is_library_id(&a.id) && seen.insert(&a.id)))
                }
            }
            List::Playlists => {
                self.library_playlists.load.ready()?;
                collections(self, &self.library_playlists.items)
            }
            List::Uzumaki => collections(self, &self.mixed.cards),
            List::LocalAlbums | List::LocalArtists if !local => Vec::new(),
            List::LocalAlbums | List::LocalArtists if !self.local_lib.loaded => return None,
            List::LocalAlbums => collections(self, &self.local_lib.view.albums),
            List::LocalArtists => artists(&self.local_lib.view.artists),
            _ if !self.subsonic_on() => Vec::new(),
            _ if self.subsonic.lib.is_empty() => return None,
            List::SubsonicAlbums => collections(self, &self.subsonic.lib.albums),
            List::SubsonicPlaylists => collections(self, &self.subsonic.lib.playlists),
            List::SubsonicArtists => artists(&self.subsonic.artists),
        };
        // One without a name would make the system refuse the whole list.
        items.retain(|i| !i.title().trim().is_empty() && self.opens(&i.route()));
        Some(items)
    }

    /// `App::on_spotlight_open`: the window comes to the front on the page of the item opened.
    pub fn spotlight_open(&mut self, id: &str) {
        if let Some(h) = &self.handle {
            crate::tray::show_window(h);
        }
        let Ok(route) = serde_json::from_str::<Route>(id) else {
            eprintln!("uzumaki: Spotlight opened something this version doesn't know");
            return;
        };
        if self.opens(&route) {
            crate::ui::close_now_playing(self);
            crate::ui::settings::close(self);
            self.navigate(route);
        }
    }
}

/// The thread that hands lists to the system. None but in the installed macOS app: Spotlight files
/// what it is given under the app's bundle, which `cargo run` lacks and a test copy shares.
pub fn start() -> Option<Sink> {
    if !bundled() {
        return None;
    }
    let (tx, rx) = mpsc::channel::<(List, Vec<Entry>)>();
    std::thread::Builder::new()
        .name("spotlight".into())
        .spawn(move || {
            while let Ok((list, entries)) = rx.recv() {
                let items: Vec<_> = entries.iter().filter_map(item).collect();
                let done = move |r: Result<(), rune::SpotlightError>| {
                    if let Err(e) = r {
                        eprintln!("uzumaki: Spotlight, {}: {e}", list.domain());
                    }
                };
                if let Err(e) = rune::spotlight_replace_domain_then(list.domain(), &items, done) {
                    eprintln!("uzumaki: Spotlight, {}: {e}", list.domain());
                }
            }
        })
        .ok()?;
    Some(Box::new(move |list, entries| {
        let _ = tx.send((list, entries));
    }))
}

#[cfg(target_os = "macos")]
fn bundled() -> bool {
    objc2_foundation::NSBundle::mainBundle().bundleIdentifier().is_some_and(|id| id.to_string() == crate::APP_ID)
}

#[cfg(not(target_os = "macos"))]
fn bundled() -> bool {
    false
}

fn item(e: &Entry) -> Option<rune::SpotlightItem> {
    let id = serde_json::to_string(&e.route).ok()?;
    let mut item = rune::SpotlightItem::new(id, &e.title).description(&e.about).keyword(&e.by);
    if let Some(file) = e.cover.as_ref().and_then(|a| crate::art::on_disk(a, &COVERS)) {
        item = item.thumbnail_url(file.to_string_lossy());
    }
    item.validate().is_ok().then_some(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Sent = Rc<RefCell<Vec<(List, Vec<Entry>)>>>;

    fn album(id: &str, title: &str, artist: &str) -> Collection {
        let v = serde_json::json!({
            "id": id, "type": "library-albums",
            "attributes": { "name": title, "artistName": artist, "releaseDate": "2019-04-05" },
            "relationships": { "artists": { "data": [{ "id": format!("r.{artist}"), "type": "library-artists", "attributes": { "name": artist } }] } },
        });
        Collection::parse(&v).unwrap()
    }

    fn playlist(id: &str, title: &str) -> Collection {
        Collection::parse(&serde_json::json!({ "id": id, "type": "library-playlists", "attributes": { "name": title } })).unwrap()
    }

    /// Signed in, two albums and a playlist loaded, and what goes to Spotlight.
    fn signed_in() -> (State, Sent) {
        let mut s = State::offline();
        s.session.bridge_up = true;
        s.session.authorized = true;
        s.library_albums = Paged::ready(vec![album("l.1", "Harbour Lights", "Mara Quell"), album("l.2", "Second Tide", "Mara Quell")]);
        s.library_playlists = Paged::ready(vec![playlist("p.1", "Rainy Sunday")]);
        let sent = Sent::default();
        let to = sent.clone();
        s.spotlight.out = Some(Box::new(move |l, e| to.borrow_mut().push((l, e))));
        (s, sent)
    }

    /// The titles last sent for `list`; None if it wasn't sent.
    fn last(sent: &Sent, list: List) -> Option<Vec<String>> {
        sent.borrow().iter().rev().find(|(l, _)| *l == list).map(|(_, e)| e.iter().map(|e| e.title.clone()).collect())
    }

    #[test]
    fn the_library_goes_once_and_again_only_when_it_changes() {
        let (mut s, sent) = signed_in();
        s.spotlight_sync();
        assert_eq!(last(&sent, List::Albums).unwrap(), ["Harbour Lights", "Second Tide"]);
        assert_eq!(last(&sent, List::Artists).unwrap(), ["Mara Quell"], "once, though two albums name them");
        assert_eq!(last(&sent, List::Playlists).unwrap(), ["Rainy Sunday"]);
        let first = sent.borrow().iter().find(|(l, _)| *l == List::Albums).unwrap().1[0].clone();
        assert_eq!((first.about.as_str(), first.by.as_str()), ("Album \u{b7} Mara Quell \u{b7} 2019", "Mara Quell"));

        sent.borrow_mut().clear();
        s.spotlight_sync();
        assert!(sent.borrow().is_empty(), "nothing changed");
        s.library_playlists.items[0].title = "Rainy Monday".into();
        s.spotlight_sync();
        assert_eq!(sent.borrow().len(), 1, "only the list that changed");
        assert_eq!(last(&sent, List::Playlists).unwrap(), ["Rainy Monday"]);
    }

    #[test]
    fn a_new_signature_on_a_cover_is_no_change() {
        let (mut s, sent) = signed_in();
        let signed = |q: &str| Some(Artwork { template: format!("https://x.blobstore.apple.com/a/b?sig={q}"), bg: None });
        s.library_playlists.items[0].artwork = signed("1");
        s.spotlight_sync();
        sent.borrow_mut().clear();
        s.library_playlists.items[0].artwork = signed("2");
        s.spotlight_sync();
        assert!(sent.borrow().is_empty());
    }

    #[test]
    fn a_list_not_loaded_yet_is_left_as_it_was() {
        let (mut s, sent) = signed_in();
        s.library_albums = Paged::default();
        s.spotlight_sync();
        assert_eq!(last(&sent, List::Albums), None);
        assert!(last(&sent, List::Playlists).is_some());
        // Starting: the saved library isn't read and Apple hasn't answered.
        s.session.bridge_up = false;
        s.session.authorized = false;
        sent.borrow_mut().clear();
        s.spotlight.sent.clear();
        s.spotlight_sync();
        assert!(List::ACCOUNT.iter().all(|l| last(&sent, *l).is_none()));
    }

    #[test]
    fn signing_out_the_switch_and_local_only_mode_empty_it() {
        let (mut s, sent) = signed_in();
        s.spotlight_sync();
        s.sign_out();
        assert!(List::ACCOUNT.iter().all(|l| last(&sent, *l).unwrap().is_empty()), "at once, not in a few seconds");

        let (mut s, sent) = signed_in();
        s.spotlight_sync();
        s.set_spotlight(false);
        assert!(List::ALL.iter().all(|l| last(&sent, *l).is_none_or(|t| t.is_empty())));
        assert!(last(&sent, List::Albums).unwrap().is_empty());
        s.set_spotlight(true);
        assert_eq!(last(&sent, List::Albums).unwrap().len(), 2);

        s.settings.music_source = crate::settings::MusicSource::LocalOnly;
        s.spotlight_sync();
        assert!(last(&sent, List::Albums).unwrap().is_empty());
    }

    #[test]
    fn vinyl_mode_lists_what_it_can_open() {
        let (mut s, sent) = signed_in();
        s.settings.vinyl_mode = true;
        s.spotlight_sync();
        assert_eq!(last(&sent, List::Albums).unwrap().len(), 2);
        assert!(last(&sent, List::Playlists).unwrap().is_empty());
    }

    #[test]
    fn opening_a_result_shows_its_page() {
        let (mut s, sent) = signed_in();
        s.spotlight_sync();
        let all: Vec<Entry> = sent.borrow().iter().flat_map(|(_, e)| e.clone()).collect();
        assert_eq!(all.len(), 4);
        for e in &all {
            let it = item(e).unwrap();
            assert_eq!(it.title(), e.title);
            s.navigate(Route::Home);
            s.ui.now_playing = true;
            crate::ui::settings::open(&mut s);
            s.spotlight_open(it.id());
            assert_eq!(s.route, e.route);
            assert!(!s.ui.now_playing && s.ui.settings.open.is_none(), "nothing covers it");
        }
        s.navigate(Route::Home);
        s.spotlight_open("from another version");
        assert_eq!(s.route, Route::Home);
    }

    #[test]
    fn one_without_a_name_is_left_out() {
        let (mut s, sent) = signed_in();
        s.library_albums.items[0].title = " ".into();
        s.spotlight_sync();
        assert_eq!(last(&sent, List::Albums).unwrap(), ["Second Tide"]);
    }
}
