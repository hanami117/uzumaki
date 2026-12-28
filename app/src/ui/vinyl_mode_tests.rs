//! Vinyl mode's window (`state/vinyl_mode.rs`): nothing on any of its pages skips, seeks or
//! picks a song.

use rune::{Env, Runtime};

use crate::bridge::PlayState;
use crate::state::{LibraryTab, Route, State};

fn window(scene: &str, size: (f32, f32)) -> Runtime<State> {
    let mut s = State::offline();
    (crate::scenes::SCENES.iter().find(|(n, _)| *n == scene).unwrap_or_else(|| panic!("{scene}")).1)(&mut s);
    let mut rt = crate::ui::test_runtime(s, crate::ui::view, size, Env { system_dark: true, scale: 1.0 });
    frames(&mut rt, 40);
    rt
}

fn frames(rt: &mut Runtime<State>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

fn see<T>(rt: &mut Runtime<State>, f: impl FnOnce(&State) -> T) -> T {
    let mut out = None;
    rt.update(|s, _| out = Some(f(s)));
    out.unwrap()
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    let r = rt.presented(key).unwrap_or_else(|| panic!("{key} isn't shown")).0;
    let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    frames(rt, 30);
}

fn playing(rt: &mut Runtime<State>) -> (String, f64) {
    see(rt, |s| (s.playback.song.as_ref().map(|x| x.title.clone()).unwrap_or_default(), s.playback.position))
}

#[test]
fn no_page_has_a_way_to_skip_or_pick_a_song() {
    let gone = [
        "prev", "next", "shuffle", "repeat", "artist-play", "artist-shuffle", "artist-top", "artist-featured-playlists", "group-play",
        "group-shuffle", "nav-home", "nav-new", "nav-radio", "nav-songs", "nav-mfy", "nav-stats", "nav-playlists", "h-Playlists",
        "new-playlist-btn", "sr-0", "subsonic/tab/songs", "subsonic/tab/playlists",
    ];
    for scene in ["albums", "album", "floating", "search", "search-library", "artist", "local-artist", "subsonic", "recently-added", "tracks"] {
        for size in [(1360.0, 860.0), (700.0, 700.0)] {
            let rt = window(&format!("vinyl-mode-{scene}"), size);
            for key in gone {
                assert!(rt.presented(key).is_none(), "{key} shows in {scene} at {size:?}");
            }
            assert!(rt.presented("nav-search").is_some());
        }
    }
}

#[test]
fn the_seek_bar_only_shows_where_the_song_is() {
    for scene in ["vinyl-mode-album", "vinyl-mode-floating"] {
        let mut rt = window(scene, (1360.0, 860.0));
        let was = playing(&mut rt);
        tap(&mut rt, "seek");
        assert_eq!(playing(&mut rt), was, "{scene}");
        assert!(see(&mut rt, |s| s.playback.seek_preview.is_none() && s.toast.is_some()), "and it says why");
    }
}

#[test]
fn the_sidebars_switch_turns_it_on_and_off_in_the_same_place() {
    // The full sidebar and the rail of a narrow window.
    for size in [(1360.0, 860.0), (700.0, 700.0)] {
        let mut rt = window("album", size);
        let at = rt.presented("sb-vinyl").expect("the switch").0;
        let was = playing(&mut rt).0;
        tap(&mut rt, "sb-vinyl");
        assert!(see(&mut rt, |s| s.vinyl_mode()), "{size:?}");
        assert!(rt.presented("nav-home").is_none() && rt.presented("next").is_none());
        assert_eq!(rt.presented("sb-vinyl").unwrap().0, at, "a second press is the way back");
        tap(&mut rt, "sb-vinyl");
        assert!(!see(&mut rt, |s| s.vinyl_mode()));
        assert!(rt.presented("nav-home").is_some() && rt.presented("next").is_some());
        assert_eq!(playing(&mut rt).0, was, "the music goes on");
    }
}

#[test]
fn the_switch_can_be_hidden_but_not_while_vinyl_mode_is_on() {
    let labels = |rt: &mut Runtime<State>| see(rt, super::ctx_menu::labels);
    let right_click = |rt: &mut Runtime<State>| {
        let r = rt.presented("sb-vinyl").unwrap().0;
        rt.secondary_down(r[0] + 20.0, r[1] + 10.0);
        rt.secondary_up(r[0] + 20.0, r[1] + 10.0);
        frames(rt, 20);
    };
    for size in [(1360.0, 860.0), (700.0, 700.0)] {
        let mut rt = window("album", size);
        right_click(&mut rt);
        assert_eq!(labels(&mut rt), ["Vinyl Mode Settings\u{2026}", "", "Hide “Vinyl mode” from Sidebar", "", "Edit Sidebar\u{2026}"]);
        tap(&mut rt, "ctx-2");
        assert!(rt.presented("sb-vinyl").is_none(), "{size:?}");
        rt.update(|s, _| s.set_vinyl_mode(true));
        frames(&mut rt, 30);
        right_click(&mut rt);
        assert_eq!(labels(&mut rt), ["Vinyl Mode Settings\u{2026}"]);
        tap(&mut rt, "ctx-0");
        assert_eq!(see(&mut rt, |s| s.ui.settings.open), Some(super::settings::Tab::Playback));
    }
}

#[test]
fn an_album_the_library_has_a_part_of_says_so() {
    let mut rt = window("vinyl-mode-album-part", (1360.0, 860.0));
    assert!(rt.presented("coll-owned").is_some());
    tap(&mut rt, "sb-vinyl");
    assert!(rt.presented("coll-owned").is_none(), "only in vinyl mode");
    assert!(window("vinyl-mode-album-other", (1360.0, 860.0)).presented("coll-owned").is_none());
}

#[test]
fn a_refusal_leads_to_where_it_is_switched_off() {
    let open = |rt: &mut Runtime<State>| see(rt, |s| s.ui.settings.open);
    let mut rt = window("vinyl-mode-album", (1360.0, 860.0));
    tap(&mut rt, "seek");
    tap(&mut rt, "toast-vinyl-settings");
    assert_eq!(open(&mut rt), Some(super::settings::Tab::Playback));
    assert!(see(&mut rt, |s| s.toast.is_none()));
}

#[test]
fn the_album_that_plays_starts_over_but_its_songs_are_only_to_read() {
    let mut rt = window("vinyl-mode-album", (1360.0, 860.0));
    let was = playing(&mut rt);
    let row = see(&mut rt, |s| {
        let Route::Collection { id, .. } = &s.route else { panic!() };
        format!("t4-{}", s.collections[id].ready().unwrap().tracks[4].id)
    });
    // Its number, where a play button is otherwise; then again, as a double-click.
    let number = format!("{row}-play");
    tap(&mut rt, &number);
    assert_eq!(playing(&mut rt), was);
    assert!(see(&mut rt, |s| s.toast.is_none()), "one press only selects it");
    tap(&mut rt, &number);
    assert_eq!(playing(&mut rt), was);
    tap(&mut rt, "start-over");
    let first = see(&mut rt, |s| s.queue.original[0].title.clone());
    assert_eq!(playing(&mut rt), (first, 0.0));
}

#[test]
fn another_albums_page_puts_it_on() {
    let mut rt = window("vinyl-mode-album-other", (1360.0, 860.0));
    assert!(rt.presented("start-over").is_none(), "it isn't on");
    rt.update(|s, _| {
        s.queue = Default::default();
        s.playback.song = None;
        s.playback.set_state(PlayState::None);
    });
    frames(&mut rt, 30);
    tap(&mut rt, "play");
    assert!(see(&mut rt, |s| s.queue.pos == 0 && s.playback.song.is_some()));
    assert!(rt.presented("start-over").is_some());
}

#[test]
fn switching_it_on_and_off_in_settings_changes_the_window() {
    let mut rt = window("settings-playback", (1360.0, 860.0));
    assert!(rt.presented("settings/row/vinyl-flip").is_none(), "only with vinyl mode");
    assert!(rt.presented("settings/row/autoplay").is_some());
    tap(&mut rt, "settings/vinyl-mode");
    assert!(see(&mut rt, |s| s.settings.vinyl_mode));
    assert!(rt.presented("settings/row/vinyl-flip").is_some() && rt.presented("settings/row/autoplay").is_none());
    assert_eq!(see(&mut rt, |s| s.route.clone()), Route::Library(LibraryTab::Albums));
    assert!(rt.presented("nav-home").is_none() && rt.presented("next").is_none());
    tap(&mut rt, "settings/vinyl-mode");
    assert!(rt.presented("nav-home").is_some() && rt.presented("next").is_some());
}

#[test]
fn the_number_keys_open_its_pages() {
    let mut s = State::offline();
    s.set_vinyl_mode(true);
    let pages: Vec<String> = (1..=9).filter_map(|n| super::slot_target(&s, n)).collect();
    assert_eq!(pages, ["Albums", "Recently Added", "Artists"]);
}

#[test]
fn an_album_that_opens_keeps_its_header_in_place_when_its_songs_come() {
    let mut rt = window("vinyl-mode-album-opening", (1360.0, 860.0));
    let at = |rt: &mut Runtime<State>, key: &str| rt.presented(key).unwrap_or_else(|| panic!("{key} isn't shown")).0;
    let (cover, buttons) = (at(&mut rt, "coll-art"), at(&mut rt, "coll-buttons"));
    assert!(rt.presented("coll-owned").is_some(), "known already");
    assert_eq!(see(&mut rt, |s| crate::ui::page_songs(s).len()), 0);
    rt.update(|s, _| s.load_route_data());
    rt.frame(1.0 / 60.0);
    assert_eq!(see(&mut rt, |s| s.route.clone()), Route::Collection { kind: crate::models::CollectionKind::Album, id: "1700000077".into() });
    assert!(see(&mut rt, |s| crate::ui::page_songs(s).len()) > 3);
    assert_eq!((at(&mut rt, "coll-art"), at(&mut rt, "coll-buttons")), (cover, buttons), "from the first frame on");
    assert!(rt.presented("coll-art").unwrap().1 > 0.99, "it doesn't fade in again");
}

#[test]
fn a_page_whose_whole_album_doesnt_come_shows_the_librarys_songs_by_itself() {
    crate::clock::freeze();
    let mut rt = window("vinyl-mode-album-opening", (1360.0, 860.0));
    // The whole album is gone again: it is still loading.
    rt.update(|s, _| {
        s.session.bridge_up = true;
        s.collections.insert("1700000077".into(), crate::state::Load::Loading);
        s.load_route_data();
    });
    let poll = |rt: &mut Runtime<State>| {
        rt.update_if(|s, tx| crate::ui::poll(s, 0.0, tx));
        rt.frame(1.0 / 60.0);
        see(rt, |s| crate::ui::page_songs(s).len())
    };
    assert_eq!(poll(&mut rt), 0);
    crate::clock::advance(std::time::Duration::from_secs(10));
    assert_eq!(poll(&mut rt), 3);
}

#[test]
fn the_pin_of_an_album_the_library_has_a_part_of_is_lit_on_its_page_and_shows_once() {
    use crate::settings::{Pin, PinKind};
    let mut rt = window("vinyl-mode-album-part", (1360.0, 860.0));
    let pin = |id: &str| Pin { kind: PinKind::Album, id: id.into(), title: "Night Bus Hymns".into(), artwork: None };
    rt.update(|s, _| {
        s.settings.pins = vec![pin("l.part"), pin("1700000077")];
        s.settings.pins_open = true;
    });
    frames(&mut rt, 30);
    assert!(rt.presented("pin-l.part").is_some() && rt.presented("pin-1700000077").is_none());
    assert!(see(&mut rt, |s| super::sidebar::pin_active(s, &s.settings.pins[0])));
    // The page's menu offers to unpin it.
    tap(&mut rt, "coll-more");
    let labels = see(&mut rt, super::ctx_menu::labels);
    assert!(labels.iter().any(|l| l == "Unpin from Sidebar"), "{labels:?}");
    rt.update(|s, _| s.set_vinyl_mode(false));
    frames(&mut rt, 30);
    assert!(rt.presented("pin-l.part").is_some() && rt.presented("pin-1700000077").is_some(), "two pages in the normal mode");
}

#[test]
fn its_sounds_have_a_switch_a_volume_and_the_crackle() {
    let mut rt = window("settings-playback", (1360.0, 860.0));
    let rows = ["settings/row/needle-sounds", "settings/row/needle-volume", "settings/row/needle-crackle"];
    let shown = |rt: &Runtime<State>| rows.map(|r| rt.presented(r).is_some());
    assert_eq!(shown(&rt), [false; 3], "only with vinyl mode");
    tap(&mut rt, "settings/vinyl-mode");
    assert_eq!(shown(&rt), [true; 3]);
    assert!(see(&mut rt, |s| s.settings.needle_sounds && !s.settings.needle_crackle), "on, and no crackle under the music");
    rt.update(|_, tx| tx.scroll_center("settings/row/needle-crackle"));
    frames(&mut rt, 60);
    tap(&mut rt, "settings/needle-crackle");
    assert!(see(&mut rt, |s| s.settings.needle_crackle));
    let ([x, y, w, h], _) = rt.presented("settings/needle-volume").unwrap();
    rt.pointer_move(x + w * 0.9, y + h / 2.0);
    rt.pointer_down(x + w * 0.9, y + h / 2.0);
    rt.pointer_up(x + w * 0.9, y + h / 2.0);
    frames(&mut rt, 2);
    let v = see(&mut rt, |s| s.settings.needle_volume);
    assert!((0.8..=1.0).contains(&v), "{v}");
    rt.update(|_, tx| tx.scroll_center("settings/row/needle-sounds"));
    frames(&mut rt, 60);
    tap(&mut rt, "settings/needle-sounds");
    assert_eq!(shown(&rt), [true, false, false]);
}
