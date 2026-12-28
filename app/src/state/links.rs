//! Links that open Uzumaki, for launchers and scripts: `uzumaki://search?q=night%20drive` shows the
//! Search page with those words in it.
//!
//! Any web page can hold such a link, so one only ever shows a page. Never let a link play, change
//! or delete something.
//!
//! macOS: the bundle declares the scheme (`packaging/macos/build.sh`). A link that starts the app
//! arrives before the first frame, so before Apple Music can be asked (`State::link_again`).

use super::*;
use crate::ui::{SearchTab, search};

/// The most characters taken from a link: a search, not a page of text.
const LONGEST: usize = 200;

#[derive(Debug, PartialEq, Eq)]
enum Link {
    Search(String),
}

/// What `url` asks for; None for anything this version doesn't know.
fn parse(url: &str) -> Option<Link> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("uzumaki") {
        return None;
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let (page, query) = rest.split_once('?').unwrap_or((rest, ""));
    if page.trim_end_matches('/').eq_ignore_ascii_case("search") {
        let q = query.split('&').find_map(|p| p.strip_prefix("q=")).unwrap_or_default();
        return Some(Link::Search(words(q)));
    }
    None
}

/// A link's value as typed text: decoded, on one line, not too long.
fn words(value: &str) -> String {
    let text = crate::local::m3u::percent_decode(&value.replace('+', " "));
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(LONGEST).collect();
    line.trim().to_string()
}

impl State {
    /// The system opened `url` with the app.
    pub fn open_link(&mut self, url: &str) {
        let link = parse(url);
        if link.is_none() {
            eprintln!("uzumaki: opened with a link this version doesn't know");
        }
        if let Some(h) = &self.handle {
            crate::tray::show_window(h);
        }
        match link {
            Some(Link::Search(words)) => self.search_for(words),
            None => {}
        }
    }

    /// The Search page with `words` in its field: what the library has, else Apple Music.
    fn search_for(&mut self, words: String) {
        self.show_page(Route::Search);
        self.ui.search = rune::TextEdit::new(words.clone());
        self.ui.sel.clear();
        self.link_words = None;
        if words.is_empty() {
            search::focus(self);
        } else if self.local_only() {
            // No Apple tabs; the Subsonic one stays if it was showing.
            if self.ui.search_tab != SearchTab::Subsonic {
                self.ui.search_tab = SearchTab::Local;
            }
        } else if !search::in_library(self) && self.can_ask() {
            self.ui.search_tab = SearchTab::Apple;
            self.search(&words);
        } else {
            self.ui.search_tab = SearchTab::Library;
            self.link_words = (!self.can_ask()).then_some(words);
        }
    }

    /// Apple Music can be asked now: a link's words that came before and that the library doesn't
    /// have are searched there, unless the page or the words changed meanwhile.
    pub(super) fn link_again(&mut self) {
        let Some(words) = self.link_words.take() else { return };
        let same = self.route == Route::Search && self.ui.search_tab == SearchTab::Library && self.ui.search.text == words;
        if same && !search::in_library(self) {
            self.ui.search_tab = SearchTab::Apple;
            self.search(&words);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MusicSource;

    fn album(id: &str, title: &str, artist: &str) -> Collection {
        let v = serde_json::json!({ "id": id, "type": "library-albums", "attributes": { "name": title, "artistName": artist, "trackCount": 10 } });
        Collection::parse(&v).unwrap()
    }

    /// Signed in, one album in the library.
    fn signed_in() -> State {
        let mut s = State::offline();
        s.session.bridge_up = true;
        s.session.authorized = true;
        s.library_albums = Paged::ready(vec![album("l.1", "Harbour Lights", "Mara Quell")]);
        s
    }

    fn asked_apple(s: &State, words: &str) -> bool {
        s.sent.borrow().iter().any(|r| r.contains("/search") && r.contains(words))
    }

    #[test]
    fn a_search_link_is_read() {
        let q = |url: &str| parse(url).map(|Link::Search(q)| q);
        assert_eq!(q("uzumaki://search?q=night%20drive").as_deref(), Some("night drive"));
        assert_eq!(q("uzumaki://search?q=night+drive").as_deref(), Some("night drive"));
        assert_eq!(q("UZUMAKI://Search/?from=x&q=a%2Bb%26c%23d").as_deref(), Some("a+b&c#d"));
        assert_eq!(q("uzumaki://search?q=%E5%A4%9C%E3%81%AB#top").as_deref(), Some("夜に"));
        assert_eq!(q("uzumaki://search?q=caf\u{e9}").as_deref(), Some("café"));
        assert_eq!(q("uzumaki://search").as_deref(), Some(""));
        assert_eq!(q("uzumaki://search?q=%20%20").as_deref(), Some(""));
    }

    #[test]
    fn other_links_are_not() {
        for url in ["", "uzumaki", "uzumaki:", "uzumaki://", "uzumaki://play?q=x", "uzumaki://search/x?q=y", "https://search?q=x", "file:///search?q=x"] {
            assert_eq!(parse(url), None, "{url}");
        }
    }

    #[test]
    fn a_links_words_are_one_short_line() {
        assert_eq!(words("a%0Ab%00c%09d"), "a b c d");
        assert_eq!(words("%FF%"), "\u{fffd}%");
        assert_eq!(words(&"é".repeat(5000)).chars().count(), LONGEST);
    }

    #[test]
    fn a_link_shows_what_the_library_has() {
        let mut s = signed_in();
        s.ui.now_playing = true;
        s.open_link("uzumaki://search?q=harbour%20quell");
        assert_eq!(s.route, Route::Search);
        assert_eq!(s.ui.search.text, "harbour quell");
        assert_eq!(s.ui.search_tab, SearchTab::Library);
        assert!(!s.ui.now_playing, "the page isn't covered");
        assert!(!asked_apple(&s, "harbour"));
    }

    #[test]
    fn a_link_asks_apple_music_for_the_rest() {
        let mut s = signed_in();
        s.open_link("uzumaki://search?q=second%20tide");
        assert_eq!(s.ui.search_tab, SearchTab::Apple);
        assert_eq!(s.search_query, "second tide");
        assert!(asked_apple(&s, "second tide"));
        // Another one, from its own results.
        s.open_link("uzumaki://search?q=harbour");
        assert_eq!(s.ui.search_tab, SearchTab::Library);
        assert_eq!(s.back_stack.iter().filter(|r| **r == Route::Search).count(), 0, "one Search page");
    }

    #[test]
    fn a_link_that_starts_the_app_waits_for_apple_music() {
        let start = |url: &str| {
            let mut s = signed_in();
            s.session.bridge_up = false;
            s.open_link(url);
            assert_eq!((s.ui.search_tab, s.sent.borrow().len()), (SearchTab::Library, 0));
            s
        };
        let up = |s: &mut State| {
            s.session.bridge_up = true;
            s.load_route_data();
        };
        let mut s = start("uzumaki://search?q=second");
        up(&mut s);
        assert_eq!(s.ui.search_tab, SearchTab::Apple);
        assert!(asked_apple(&s, "second"));

        let mut s = start("uzumaki://search?q=harbour");
        up(&mut s);
        assert_eq!(s.ui.search_tab, SearchTab::Library, "the library has it");
        assert!(!asked_apple(&s, "harbour"));

        let mut s = start("uzumaki://search?q=second");
        s.ui.search = rune::TextEdit::new("typed since");
        up(&mut s);
        assert_eq!(s.ui.search_tab, SearchTab::Library, "the words changed");
        assert!(!asked_apple(&s, "second"));

        let mut s = start("uzumaki://search?q=second");
        s.navigate(Route::Home);
        up(&mut s);
        assert_eq!(s.route, Route::Home, "the page changed");
        assert!(!asked_apple(&s, "second"));
    }

    #[test]
    fn a_link_keeps_to_local_only_mode() {
        let mut s = State::offline();
        s.settings.music_source = MusicSource::LocalOnly;
        s.session.bridge_up = true;
        s.open_link("uzumaki://search?q=second");
        assert_eq!((s.route.clone(), s.ui.search_tab), (Route::Search, SearchTab::Local));
        assert!(!asked_apple(&s, "second"));
    }

    #[test]
    fn a_link_finds_albums_in_vinyl_mode() {
        let mut s = signed_in();
        s.settings.vinyl_mode = true;
        s.open_link("uzumaki://search?q=harbour");
        assert_eq!((s.route.clone(), s.ui.search_tab), (Route::Search, SearchTab::Library));
        s.open_link("uzumaki://search?q=second");
        assert_eq!(s.ui.search_tab, SearchTab::Apple);
        assert!(asked_apple(&s, "second"));
    }

    /// What this version doesn't know only opens the window.
    #[test]
    fn an_unknown_link_does_nothing() {
        for url in ["uzumaki://play?q=harbour", "uzumaki://quit", "uzumaki://next", "nonsense"] {
            let mut s = signed_in();
            let page = s.route.clone();
            s.open_link(url);
            assert_eq!(s.route, page, "{url}");
            assert!(s.playback.song.is_none() && s.queue.current().is_none() && s.sent.borrow().is_empty(), "{url}");
        }
    }
}
