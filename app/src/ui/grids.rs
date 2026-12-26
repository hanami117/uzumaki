//! Virtualised card grids (each virtual row is a row of cards) over a state list, plus the pages
//! that are just a grid: Recently Added and Artist.

use std::rc::Rc;

use rune::{El, GrowthSpec, col, row};

use super::browse::{not_ready, scroll_page};
use super::ctx_menu;
use super::widgets::{Grid, card, heading, muted, status};
use super::PAGE_PX;
use crate::models::{Artist, Collection};
use crate::state::{Load, State};

/// Which state list a grid shows.
#[derive(Clone)]
pub enum GridSrc {
    Albums,
    /// Library playlists, Favourite Songs first, then the Uzumaki ones (kept on this computer).
    Playlists,
    Recent,
    Artist(String),
    /// A shelf of a catalog artist page (See All).
    ArtistShelf(String, crate::artist::Shelf),
    /// The music folders' albums (local only mode).
    LocalAlbums,
    /// The Subsonic server's albums and playlists.
    SubsonicAlbums,
    SubsonicPlaylists,
}

impl GridSrc {
    pub fn items<'a>(&self, s: &'a State) -> &'a [Collection] {
        match self {
            GridSrc::Albums => &s.library_albums.items,
            GridSrc::Playlists => &s.library_playlists.items,
            GridSrc::Recent => &s.recently_added.items,
            GridSrc::Artist(id) => s.artist_albums.get(id).and_then(Load::ready).map_or(&[], |v| v.as_slice()),
            GridSrc::ArtistShelf(id, shelf) => match s.artist_pages.get(id) {
                Some(Load::Ready(Some(p))) => &p.section(*shelf).items,
                _ => &[],
            },
            GridSrc::LocalAlbums => &s.local_lib.view.albums,
            GridSrc::SubsonicAlbums => &s.subsonic.lib.albums,
            GridSrc::SubsonicPlaylists => &s.subsonic.lib.playlists,
        }
    }

    /// How many cards the grid has (`items` plus, for playlists, the Uzumaki ones).
    fn len(&self, s: &State) -> usize {
        self.items(s).len() + if let GridSrc::Playlists = self { s.mixed.cards.len() } else { 0 }
    }

    /// Item `k` in display order.
    fn nth<'a>(&self, s: &'a State, k: usize) -> Option<&'a Collection> {
        let items = self.items(s);
        if let GridSrc::Playlists = self {
            if k >= items.len() {
                return s.mixed.cards.get(k - items.len());
            }
            if let Some(f) = items.iter().position(|c| c.favorites) {
                return match k {
                    0 => items.get(f),
                    k if k <= f => items.get(k - 1),
                    k => items.get(k),
                };
            }
        }
        items.get(k)
    }
}

/// `shown` lists indices into the source list (a filtered view). `tag` goes into the key version: change
/// it when the shown items change without changing their number. Vinyl mode's grids leave out
/// singles and playlists, whatever they show.
pub fn grid(s: &State, key: String, src: GridSrc, g: Grid, loading: bool, shown: Option<Rc<Vec<usize>>>, tag: String) -> El {
    let loading = loading && shown.is_none();
    let shown = if s.vinyl_mode() { Some(records(s, &src, shown)) } else { shown };
    let n_items = shown.as_ref().map_or_else(|| src.len(s), |v| v.len());
    let count = n_items.div_ceil(g.n) + usize::from(loading);
    let first = shown.as_ref().map_or(0, |v| v.first().copied().unwrap_or(0));
    scroll_page(
        &key,
        col().key("rows").growth(GrowthSpec::default())
            .virtual_rows(
                count,
                g.row_height(),
                move |_: &State, i| format!("r{i}").into(),
                move |s: &State, i| {
                    let mut r = row().w_full().gap(12.0).py(6.0).items_start();
                    let mut any = false;
                    for k in i * g.n..(i + 1) * g.n {
                        let c = match &shown {
                            Some(v) => v.get(k).and_then(|&j| src.items(s).get(j)),
                            None => src.nth(s, k),
                        };
                        let Some(c) = c else { break };
                        any = true;
                        r = r.child(card(s, c, g.w));
                    }
                    if !any {
                        return row().w_full().px(PAGE_PX).child(status("Loading more\u{2026}", false));
                    }
                    row().w_full().px(PAGE_PX - 8.0).child(r)
                },
            )
            .virtual_rows_version((n_items, g.n, g.w as u32, loading, tag, first)),
    )
}

/// The records among `shown` (or all) of `src`'s items.
fn records(s: &State, src: &GridSrc, shown: Option<Rc<Vec<usize>>>) -> Rc<Vec<usize>> {
    let items = src.items(s);
    let keep = |i: &usize| items.get(*i).is_some_and(|c| s.is_record(c));
    Rc::new(match shown {
        Some(v) => v.iter().copied().filter(keep).collect(),
        None => (0..items.len()).filter(keep).collect(),
    })
}

/// How many cards a grid of all of `src` shows.
pub fn count(s: &State, src: &GridSrc) -> usize {
    if s.vinyl_mode() { src.items(s).iter().filter(|c| s.is_record(c)).count() } else { src.len(s) }
}

pub fn recently_added_page(s: &State, g: Grid) -> El {
    let head = col().w_full().px(PAGE_PX).pt(28.0).pb(16.0).gap(4.0)
        .child(heading("Recently Added"))
        .child(muted(if s.vinyl_mode() { "Albums newest in your library" } else { "Albums and playlists newest in your library" }));
    let ra = &s.recently_added;
    let body = if ra.items.is_empty() {
        col().w_full().px(PAGE_PX).child(match &ra.load {
            Load::Ready(_) => status("Nothing added recently.", false),
            other => not_ready(s, other, "recently added items"),
        })
    } else {
        grid(s, "recent".into(), GridSrc::Recent, g, matches!(ra.load, Load::Loading), None, String::new())
    };
    col().key("recently-added").grow(1.0).min_h(0.0).w_full().child(head).child(body)
}

pub fn artist_page(s: &State, id: &str, name: &str, g: Grid) -> El {
    let a = Artist { id: id.to_string(), name: name.to_string() };
    let pin = ctx_menu::more_button("artist-more", 34.0, move |s| ctx_menu::artist_items(s, &a));
    let head = row().w_full().px(PAGE_PX).pt(28.0).pb(16.0).gap(14.0).center_y()
        .child(heading(name.to_string()).min_w(0.0).truncate())
        .child(pin);
    let load = s.artist_albums.get(id);
    let body = match load {
        Some(Load::Ready(v)) if !v.is_empty() => {
            grid(s, format!("artist-{id}"), GridSrc::Artist(id.to_string()), g, false, None, String::new())
        }
        Some(Load::Ready(_)) => col().w_full().px(PAGE_PX).child(status("No albums found for this artist.", false)),
        Some(other) => col().w_full().px(PAGE_PX).child(not_ready(s, other, "this artist")),
        None => col().w_full().px(PAGE_PX).child(status("Loading\u{2026}", false)),
    };
    col().key(format!("artist-page-{id}")).grow(1.0).min_h(0.0).w_full().child(head).child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{LibraryTab, Route};

    fn scene(name: &str) -> State {
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == name).unwrap().1)(&mut s);
        s
    }

    fn titles(s: &State) -> Vec<String> {
        (0..GridSrc::Playlists.len(s)).filter_map(|k| GridSrc::Playlists.nth(s, k)).map(|c| c.title.clone()).collect()
    }

    #[test]
    fn all_playlists_lists_favourites_then_apple_then_uzumaki() {
        let s = scene("all-playlists");
        assert_eq!(s.route, Route::Library(LibraryTab::Playlists));
        assert_eq!(
            titles(&s),
            ["Favourite Songs", "Morning commute", "Focus", "Late night", "Summer 2026", "Ripped CDs", "Road trip", "Late night mix"]
        );
        assert!(GridSrc::Playlists.nth(&s, 8).is_none());
        let uzu: Vec<_> = (0..8).filter_map(|k| GridSrc::Playlists.nth(&s, k)).filter(|c| crate::mixed::is_uzu_id(&c.id)).collect();
        assert_eq!(uzu.len(), 3);
    }

    #[test]
    fn all_playlists_shows_uzumaki_playlists_without_apple_and_follows_a_rename() {
        let mut s = scene("all-playlists-local-only");
        assert!(s.library_playlists.items.is_empty());
        assert_eq!(titles(&s), ["Ripped CDs", "Road trip", "Late night mix"]);
        let (id, rev) = (s.mixed.cards[1].id.clone(), s.mixed.rev);
        s.rename_uzu_playlist(&id, "Long drive", "");
        assert!(s.mixed.rev > rev, "the grid's version moves, so the card redraws");
        assert_eq!(titles(&s)[1], "Long drive");
        s.delete_uzu_playlist(&id);
        assert_eq!(titles(&s), ["Ripped CDs", "Late night mix"]);
    }
}
