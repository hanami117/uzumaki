//! The Subsonic server's library: one page with Albums, Artists, Songs and Playlists tabs, an
//! artist's page, and Settings → Subsonic. Everything comes from the saved snapshot
//! (`State::subsonic.lib`), so it browses offline; albums and playlists open on the album page.

use rune::{Cursor, El, GrowthSpec, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};

use super::grids::{self, GridSrc};
use super::songs_table::{self as table, Which};
use super::widgets::{Grid, card, chip, heading, pill, small_button, status};
use super::{PAGE_PX, ctx_menu, filter, icons, lists};
use crate::state::subsonic::Status;
use crate::state::{Load, Route, State, SubsonicTab};
use crate::subsonic::Quality;
use crate::theme::*;

const TABS: [(SubsonicTab, &str, &str); 4] = [
    (SubsonicTab::Albums, "subsonic/tab/albums", "Albums"),
    (SubsonicTab::Artists, "subsonic/tab/artists", "Artists"),
    (SubsonicTab::Songs, "subsonic/tab/songs", "Songs"),
    (SubsonicTab::Playlists, "subsonic/tab/playlists", "Playlists"),
];

fn thousands(n: usize) -> String {
    super::local_files::thousands(n)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { many })
}

/// The server's name for headings: "Navidrome", else "Subsonic".
pub fn server_name(s: &State) -> String {
    match s.subsonic.info.as_ref().map(|i| i.kind.as_str()).filter(|k| !k.is_empty()) {
        Some(k) => {
            let mut c = k.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
        None => "Subsonic".into(),
    }
}

/// A small "Subsonic" tag beside headings (where the music comes from).
pub fn badge() -> El {
    row().label("From your Subsonic server").h(22.0).px(8.0).gap(5.0).center_y().radius(11.0).fill(PAL.nav_active)
        .child(icon(&icons::SUBSONIC_MARK, 12.0).color(PAL.dim))
        .child(text("Subsonic").font(SMALL12).color(PAL.dim))
}

fn status_color(s: &State) -> rune::Color {
    match s.subsonic.status {
        Status::Refused(_) => PAL.danger_text,
        Status::Offline(_) => PAL.accent,
        _ => PAL.muted,
    }
}

fn head(s: &State, tab: SubsonicTab) -> El {
    let lib = &s.subsonic.lib;
    let albums = plural(grids::count(s, &GridSrc::SubsonicAlbums), "album", "albums");
    let counts = if s.vinyl_mode() { albums } else { [albums, plural(lib.songs.len(), "song", "songs")].join(" \u{b7} ") };
    // A sync in the background (every few minutes) keeps the counts: only the button says so.
    let syncing = s.subsonic.status == Status::Connecting;
    let line = if s.subsonic.has_library() && (s.subsonic.status == Status::Online || syncing) { counts } else { s.subsonic.status_line() };
    let mut tabs = row().gap(8.0).mt(12.0);
    for (t, key, label) in TABS.into_iter().filter(|(t, ..)| !s.vinyl_mode() || Route::Subsonic(*t).has_records()) {
        tabs = tabs.child(chip(key.to_string(), label, t == tab).on_press_tx(move |s: &mut State, tx: &mut Tx| {
            s.navigate(Route::Subsonic(t));
            tx.instant();
        }));
    }
    col().w_full().px(PAGE_PX).pt(28.0).pb(12.0).gap(6.0)
        .child({
            let mut top = row().gap(10.0).center_y().child(heading(server_name(s)).min_w(0.0).truncate()).child(badge());
            if s.subsonic.has_secret {
                // Sync Library: the server and Apple Music's library together, as in the menu.
                let busy = syncing || s.lib_sync.running();
                let b = small_button("subsonic/sync", if busy { "Syncing\u{2026}" } else { "Sync" })
                    .help(super::keys::hint(s, "Fetch your library again now", super::keys::Action::SyncLibrary));
                top = top.child(el().grow(1.0)).child(if busy { b.opacity(0.5) } else { b.on_press(|s: &mut State| {
                    s.sync_now();
                }) });
            }
            top
        })
        .child(text(line).font(SMALL13).color(status_color(s)).wrap())
        .child(tabs)
}

fn empty(key: &'static str, title: &str, body: String, settings_button: bool) -> El {
    let mut c = col().key(key).w_full().px(PAGE_PX).pt(36.0).gap(10.0).items_start()
        .child(text(title.to_string()).font(H2).color(PAL.text))
        .child(text(body).font(BODY14).color(PAL.dim).wrap().max_w(560.0));
    if settings_button {
        c = c.child(row().mt(8.0).child(
            small_button("subsonic/open-settings", "Settings").on_press(|s: &mut State| super::settings::open_tab(s, super::settings::Tab::Subsonic)),
        ));
    }
    c
}

/// What shows while there is no library yet, or `None`.
fn placeholder(s: &State) -> Option<El> {
    if s.subsonic.has_library() {
        return None;
    }
    Some(match &s.subsonic.status {
        Status::Off => empty("subsonic-off", "Connect your Subsonic server", "Navidrome, gonic, Airsonic and other Subsonic or OpenSubsonic servers: add yours in Settings \u{2192} Subsonic.".into(), true),
        Status::Starting | Status::Connecting => {
            let p = s.subsonic.progress.clone().unwrap_or_else(|| "Connecting\u{2026}".into());
            empty("subsonic-loading", "Loading your library\u{2026}", p, false)
        }
        Status::NoSecret => empty("subsonic-secret", "Sign in to your server", "Enter the password or an API key in Settings \u{2192} Subsonic.".into(), true),
        Status::Refused(e) => empty("subsonic-refused", "The server didn\u{2019}t let Uzumaki in", e.clone(), true),
        Status::Offline(e) => empty("subsonic-offline", "Can\u{2019}t reach the server", format!("{e}. Uzumaki tries again by itself."), true),
        Status::Online => empty("subsonic-empty", "Your server has no music yet", "Once it has scanned some, it shows here.".into(), false),
    })
}

/// Route::Subsonic: the header with the tabs, then the tab.
pub fn page(s: &State, tab: SubsonicTab, g: Grid, avail: f32, win_h: f32) -> El {
    let page = col().key("subsonic").grow(1.0).min_h(0.0).w_full().child(head(s, tab));
    if let Some(p) = placeholder(s) {
        return page.child(p);
    }
    let lib = &s.subsonic.lib;
    match tab {
        SubsonicTab::Albums => {
            let all = grids::count(s, &GridSrc::SubsonicAlbums);
            let shown = lists::album_matches(s);
            let n = shown.as_ref().map_or(all, |m| m.len());
            let tag = format!("{}{}", lib.synced_at, lists::query(s));
            page.child(filter::bar(s, n, all).unwrap_or_else(col))
                .child(grids::grid(s, "subsonic-albums-grid".into(), GridSrc::SubsonicAlbums, g, false, shown, tag))
        }
        SubsonicTab::Artists => page.child(super::artists::body(s, win_h)),
        SubsonicTab::Songs => {
            let buttons = row().gap(10.0).px(PAGE_PX).pb(12.0)
                .child(pill("subsonic-play", "Play", &icons::PLAY, PAL.accent, PAL.ink).on_press(|s: &mut State| play_visible(s, false)))
                .child(pill("subsonic-shuffle", "Shuffle", &icons::SHUFFLE, PAL.nav_active, PAL.text).on_press(|s: &mut State| play_visible(s, true)));
            page.child(buttons).child(filter::bar(s, lists::order(s).len(), lib.songs.len()).unwrap_or_else(col)).child(songs(s, avail))
        }
        SubsonicTab::Playlists if lib.playlists.is_empty() => {
            page.child(col().w_full().px(PAGE_PX).child(status("No playlists on the server.", false)))
        }
        SubsonicTab::Playlists => {
            page.child(grids::grid(s, "subsonic-playlists-grid".into(), GridSrc::SubsonicPlaylists, g, false, None, lib.synced_at.to_string()))
        }
    }
}

fn play_visible(s: &mut State, shuffle: bool) {
    let songs = lists::visible(s);
    let name = lists::name(s);
    if songs.is_empty() {
        return;
    }
    if shuffle {
        s.shuffle_play(&songs, &name);
    } else {
        s.play_list(&songs, 0, &name);
    }
}

/// Every song on the server, as the sortable songs table.
fn songs(s: &State, avail: f32) -> El {
    let order = lists::order(s);
    let count = order.len();
    let sort = s.ui.table.local_sort;
    let cols = s.ui.table.cols(avail);
    let first = s.subsonic.lib.songs.first().map(|x| x.id.clone()).unwrap_or_default();
    let query = lists::query(s);
    let cur_id = s.playback.song.as_ref().map(|x| x.id.clone());
    let stars = s.favourites_rev();
    let rows = col().key("subsonic-songs").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec { stick_bottom: false }).child(
        col().key("rows").growth(GrowthSpec::default())
            .virtual_rows(
                count.max(1),
                50.0,
                |_: &State, i| format!("r{i}").into(),
                move |s: &State, i| {
                    let order = lists::order(s);
                    match order.get(i).and_then(|&k| s.subsonic.lib.songs.get(k).map(|x| (k, x))) {
                        Some((k, song)) => row().w_full().px(PAGE_PX - 12.0).py(1.0).child(table::song_row(
                            s,
                            song,
                            i + 1,
                            cols,
                            format!("song-{i}-{}", song.id),
                            "subsonic-songs",
                            &lists::row_key(s, k),
                        )),
                        None => row().w_full().px(PAGE_PX).child(status("No songs match your filter.", false)),
                    }
                },
            )
            .virtual_rows_version((count, sort, cols, first, query, s.ui.sel.rev, cur_id, s.subsonic.lib.songs.len(), stars)),
    );
    col().w_full().grow(1.0).min_h(0.0).child(table::head(Which::Local, sort, cols)).child(super::widgets::scroll_bar(rows))
}

fn label(t: &str) -> El {
    row().w_full().px(PAGE_PX).pt(18.0).pb(8.0).child(text(t.to_string()).font(H2).color(PAL.text))
}

/// An artist on the server: their albums as cards, then their songs as the songs table.
pub fn artist_page(s: &State, id: &str, name: &str, g: Grid, avail: f32) -> El {
    let key = format!("local-artist-{id}");
    let page_of = |s: &State| s.subsonic.page.as_ref().filter(|(r, ..)| matches!(r, Route::Artist { id: i, .. } if i == id)).map(|(_, songs, albums)| (songs.len(), albums.len()));
    let Some((n_songs, n_albums)) = page_of(s) else {
        return col().key(key).grow(1.0).min_h(0.0).w_full()
            .child(col().w_full().px(PAGE_PX).pt(28.0).child(heading(name.to_string())))
            .child(col().w_full().px(PAGE_PX).child(status("Loading\u{2026}", false)));
    };
    if s.vinyl_mode() {
        let ids: std::collections::HashSet<&str> = s.subsonic.page.iter().flat_map(|(_, _, albums)| albums).map(|c| c.id.as_str()).collect();
        let lib = &s.subsonic.lib;
        let albums = std::rc::Rc::new((0..lib.albums.len()).filter(|&i| ids.contains(lib.albums[i].id.as_str())).collect::<Vec<_>>());
        return super::local_lib::records_page(s, key, name, GridSrc::SubsonicAlbums, albums, g, lib.synced_at.to_string());
    }
    let album_rows = n_albums.div_ceil(g.n);
    let order = lists::order(s);
    let m = order.len();
    let cols = s.ui.table.cols(avail);
    let sort = s.ui.table.sort(Which::Group);
    let query = lists::query(s);
    let list = lists::list_id(s).unwrap_or_default();
    let cur_id = s.playback.song.as_ref().map(|x| x.id.clone());
    let albums_at = 1;
    let songs_label = if n_albums > 0 { albums_at + 1 + album_rows } else { 1 };
    let count = songs_label + 2 + m.max(1);
    let (aid, aname) = (id.to_string(), name.to_string());
    let rows = col().key("rows").growth(GrowthSpec::default())
        .virtual_rows(
            count,
            50.0,
            |_: &State, i| format!("r{i}").into(),
            move |s: &State, i| {
                let Some((_, _, albums)) = s.subsonic.page.as_ref() else { return col() };
                if i == 0 {
                    let mut sub = Vec::new();
                    if n_albums > 0 {
                        sub.push(plural(n_albums, "album", "albums"));
                    }
                    sub.push(plural(n_songs, "song", "songs"));
                    let artist = crate::models::Artist { id: aid.clone(), name: aname.clone() };
                    let more = ctx_menu::more_button("artist-more", 44.0, move |s| ctx_menu::artist_items(s, &artist));
                    return col().w_full().px(PAGE_PX).pt(28.0).pb(8.0).gap(4.0)
                        .child(row().gap(10.0).center_y().child(heading(aname.clone()).min_w(0.0).truncate()).child(badge()))
                        .child(text(sub.join(" \u{b7} ")).font(BODY14).color(PAL.muted))
                        .child(
                            row().gap(10.0).mt(14.0).center_y()
                                .child(pill("group-play", "Play", &icons::PLAY, PAL.accent, PAL.ink).on_press(|s: &mut State| play_visible(s, false)))
                                .child(pill("group-shuffle", "Shuffle", &icons::SHUFFLE, PAL.nav_active, PAL.text).on_press(|s: &mut State| play_visible(s, true)))
                                .child(more),
                        );
                }
                if n_albums > 0 && i == albums_at {
                    return label("Albums");
                }
                if n_albums > 0 && i > albums_at && i < songs_label {
                    let r0 = i - albums_at - 1;
                    let mut r = row().w_full().gap(12.0).py(6.0).items_start();
                    for c in albums.iter().skip(r0 * g.n).take(g.n) {
                        r = r.child(card(s, c, g.w));
                    }
                    return row().w_full().px(PAGE_PX - 8.0).child(r);
                }
                if i == songs_label {
                    return label("Songs");
                }
                if i == songs_label + 1 {
                    return table::head(Which::Group, s.ui.table.sort(Which::Group), cols);
                }
                let order = lists::order(s);
                let songs = lists::songs(s);
                let j = i - songs_label - 2;
                match order.get(j).and_then(|&k| songs.get(k).map(|x| (k, x))) {
                    Some((k, song)) => row().w_full().px(PAGE_PX - 12.0).py(1.0)
                        .child(table::song_row(s, song, j + 1, cols, format!("song-{k}-{}", song.id), &list, &lists::row_key(s, k))),
                    None if j == 0 && !songs.is_empty() => row().w_full().px(PAGE_PX).child(status("No songs match your filter.", false)),
                    None => col().h(40.0),
                }
            },
        )
        .virtual_rows_version((id.to_string(), m, n_albums, g.n, g.w as u32, cols, sort, query, s.ui.sel.rev, cur_id, s.subsonic.lib.synced_at, s.favourites_rev()));
    let mut page = col().key(key.clone()).grow(1.0).min_h(0.0).w_full();
    if let Some(bar) = filter::bar(s, m, n_songs) {
        page = page.child(el().h(12.0)).child(bar);
    }
    page.child(super::widgets::scroll_bar(col().key(format!("{key}-scroll")).grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec { stick_bottom: false }).child(rows)))
}

// ---------------------------------------------------------------- Settings → Subsonic

fn field(s: &State, key: &'static str, label: &'static str, edit: &TextEdit, placeholder: &'static str, get: fn(&mut State) -> &mut TextEdit, secure: bool) -> El {
    let mut input = text_input(edit, TextStyle::new(14.0, 400.0))
        .key(key).grow(1.0).single_line().color(PAL.text).placeholder(placeholder, PAL.dim)
        .on_edit(get)
        .on_submit(|s: &mut State, tx: &mut Tx| {
            s.subsonic_save();
            tx.blur();
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| super::keys::track_focus(s, ev, tx));
    if secure {
        input = input.secure();
    }
    let input = super::caret::ink(input, s);
    col().w_full().gap(6.0)
        .child(text(label).font(SMALL12).color(PAL.dim))
        .child(
            row().key(format!("{key}-box")).role("textbox").w_full().h(36.0).px(12.0).center_y().radius(8.0)
                .fill(PAL.field).border(1.0, PAL.field_border).cursor(Cursor::Text).child(input),
        )
}

fn seg(key: &'static str, label: &'static str, on: bool) -> El {
    let (bg, fg) = if on { (PAL.text, PAL.ink) } else { (PAL.nav_active, PAL.text2) };
    el().key(key).role("button").label(label).focusable(true).h(30.0).px(14.0).radius(15.0).center().fill(bg)
        .cursor(Cursor::Pointer).child(text(label).font(SMALL13).color(fg))
}

/// Under the server switch: address, user, password or API key, Test connection, Save, Sync now
/// and Sign out, and what happened.
pub fn settings_block(s: &State, narrow: bool) -> El {
    let c = &s.settings.subsonic;
    let sub = &s.subsonic;
    let on = c.enabled;
    let mut v = col().key("settings/subsonic").w_full().gap(14.0).pb(12.0);
    if !on && !sub.has_secret {
        return v;
    }
    let api = c.api_key;
    let auth = row().gap(8.0)
        .child(seg("settings/subsonic/auth-password", "Password", !api).on_press(|s: &mut State| s.subsonic_set_api_key(false)))
        .child(seg("settings/subsonic/auth-key", "API key", api).on_press(|s: &mut State| s.subsonic_set_api_key(true)));
    let secret_ph = if sub.has_secret { "Saved (type to replace)" } else if api { "API key" } else { "Password" };
    let url = field(s, "settings/subsonic/url", "Server address", &sub.url, "https://music.example.org", |s| &mut s.subsonic.url, false);
    let user = field(s, "settings/subsonic/user", "Username", &sub.user, "username", |s| &mut s.subsonic.user, false);
    let secret = field(s, "settings/subsonic/secret", if api { "API key" } else { "Password" }, &sub.secret, secret_ph, |s| &mut s.subsonic.secret, true);
    let fields = if narrow || api {
        let mut f = col().w_full().gap(10.0).child(url);
        if !api {
            f = f.child(user);
        }
        f.child(secret)
    } else {
        col().w_full().gap(10.0).child(url).child(row().w_full().gap(12.0).child(col().grow(1.0).min_w(0.0).child(user)).child(col().grow(1.0).min_w(0.0).child(secret)))
    };
    v = v.child(row().gap(10.0).center_y().child(text("Sign in with").font(SMALL13).color(PAL.dim)).child(auth)).child(fields);
    let testing = s.subsonic.test == Load::Loading;
    let test = small_button("settings/subsonic/test", if testing { "Testing\u{2026}" } else { "Test connection" });
    let test = if testing { test.opacity(0.5) } else { test.on_press(|s: &mut State| s.subsonic_test()) };
    let mut buttons = row().gap(8.0).child(test).child(small_button("settings/subsonic/save", "Save").on_press(|s: &mut State| s.subsonic_save()));
    if sub.has_secret && on {
        let syncing = sub.status == Status::Connecting;
        let sync = small_button("settings/subsonic/sync", if syncing { "Syncing\u{2026}" } else { "Sync now" });
        buttons = buttons.child(if syncing { sync.opacity(0.5) } else { sync.on_press(|s: &mut State| s.subsonic_sync_now()) });
        buttons = buttons.child(small_button("settings/subsonic/sign-out", "Sign out").on_press(|s: &mut State| s.subsonic_sign_out()));
    }
    v = v.child(buttons);
    let result = match &s.subsonic.test {
        Load::Ready(m) => Some((m.clone(), PAL.text2)),
        Load::Failed(m) => Some((m.clone(), PAL.danger_text)),
        _ => None,
    };
    if let Some((m, color)) = result {
        v = v.child(text(m).key("settings/subsonic/test-result").font(SMALL13).color(color).wrap());
    }
    if on {
        let lib = &sub.lib;
        let mut line = sub.status_line();
        if sub.has_library() {
            line.push_str(&format!(" \u{b7} {}, {}, {}", plural(lib.albums.len(), "album", "albums"), plural(lib.songs.len(), "song", "songs"), plural(lib.playlists.len(), "playlist", "playlists")));
        }
        v = v.child(text(line).key("settings/subsonic/status").font(SMALL13).color(status_color(s)).wrap());
    }
    v
}

/// Settings → Subsonic → Streaming quality.
pub fn quality_control(s: &State) -> El {
    let q = s.settings.subsonic.quality;
    let mut r = row().gap(8.0);
    for (k, key) in Quality::ALL.into_iter().zip(["settings/subsonic/q-original", "settings/subsonic/q-high", "settings/subsonic/q-saver"]) {
        r = r.child(seg(key, k.label(), q == k).on_press(move |s: &mut State| s.subsonic_set_quality(k)));
    }
    r
}
