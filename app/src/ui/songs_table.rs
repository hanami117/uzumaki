//! The sortable "songs" table (Library > Songs, and playlists shown "as Songs"):
//! column model, sort order with a cache, header row and song rows.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use std::cell::Cell;

use rune::{Cursor, El, Spring, TextStyle, col as vstack, el, icon, row, text};

use super::icons;
use super::tracks::{STAR_W, is_current, star_slot};
use super::widgets::{Size, song_art, fmt_time};
use super::artist_link;
use crate::models::{Artist, Song};
use crate::state::State;
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum Col {
    Title,
    Artist,
    /// The album's artist (`Song::album_artist`): sorts compilations and features with their album.
    AlbumArtist,
    Album,
    Genre,
    Year,
    Time,
    /// Track number on its album (hidden by default, as in Apple Music).
    Track,
}

/// The columns the user chose to show (header right-click), Title always among them. A set of
/// `Col`s, saved in settings.json as a list of names (`["Artist", "Album", ...]`); unknown names
/// are skipped, so an older build reads a newer list.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Shown(u16);

impl Shown {
    const fn bit(c: Col) -> u16 {
        1 << c as u16
    }

    pub const fn of(cols: &[Col]) -> Shown {
        let mut m = Self::bit(Col::Title);
        let mut i = 0;
        while i < cols.len() {
            m |= Self::bit(cols[i]);
            i += 1;
        }
        Shown(m)
    }

    /// Out of the box: Apple Music's Songs list (Title, Artist, Album, Genre, Time) plus Year, which
    /// Uzumaki always showed; Album Artist and Track Number are in the header menu.
    pub const DEFAULT: Shown = Shown::of(&[Col::Artist, Col::Album, Col::Genre, Col::Year, Col::Time]);
    pub const ALL: Shown = Shown::of(&[Col::Artist, Col::AlbumArtist, Col::Album, Col::Track, Col::Genre, Col::Year, Col::Time]);

    pub fn has(self, c: Col) -> bool {
        self.0 & Self::bit(c) != 0
    }

    /// Shows or hides `c`; Title stays.
    pub fn set(&mut self, c: Col, on: bool) {
        if c == Col::Title {
            return;
        }
        if on { self.0 |= Self::bit(c) } else { self.0 &= !Self::bit(c) }
    }

    fn list(self) -> Vec<Col> {
        COLUMNS.iter().map(|&(c, _)| c).filter(|&c| self.has(c)).collect()
    }
}

impl Default for Shown {
    fn default() -> Self {
        Shown::DEFAULT
    }
}

impl serde::Serialize for Shown {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.list().serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for Shown {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let names = Vec::<serde_json::Value>::deserialize(d)?;
        let cols: Vec<Col> = names.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
        Ok(Shown::of(&cols))
    }
}

/// Active sort. `col: None` is date added: the list's own order, which is the order songs were
/// added (playlists keep appended songs at the end; the library is fetched sorted by date added).
/// Apple's API sorts by it but never sends the dates, so there is no date column.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Sort {
    pub col: Option<Col>,
    pub asc: bool,
}

/// The table choices that persist (`Settings::table`): playlists as Songs, each table's sort, and
/// the columns shown (one choice for every songs table).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TableView {
    pub songs_view: bool,
    pub library: Sort,
    pub playlist: Sort,
    pub local: Sort,
    pub columns: Shown,
}

impl Default for TableView {
    /// Playlists open as Songs, newest additions on top; the library
    /// by title; local files in folder order.
    fn default() -> Self {
        Self {
            songs_view: true,
            library: Sort { col: Some(Col::Title), asc: true },
            playlist: Sort { col: None, asc: false },
            local: Sort { col: None, asc: true },
            columns: Shown::DEFAULT,
        }
    }
}

/// Which table: each remembers its own sort.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Library,
    Playlist,
    Local,
    /// A local artist's or folder's songs (local only mode); its sort lasts the session.
    Group,
}

/// A list's sort keys, built once per list (not per sort or per frame).
struct KeysCached {
    len: usize,
    id: String,
    keys: Rc<Vec<Keys>>,
}

struct Cached {
    col: Option<Col>,
    asc: bool,
    len: usize,
    id: String,
    order: Rc<Vec<usize>>,
}

/// View settings of the tables plus the sorted-order cache. Lives in `UiState`.
pub struct TableState {
    /// Playlists open as the Songs table instead of the artwork list (one global setting).
    pub songs_view: bool,
    pub pl_sort: Sort,
    pub lib_sort: Sort,
    pub local_sort: Sort,
    pub group_sort: Sort,
    /// The columns the user chose (header right-click).
    pub shown: Shown,
    cache: [RefCell<Option<Cached>>; 4],
    keys: [RefCell<Option<KeysCached>>; 4],
    /// The columns shown at the last layout, for the hysteresis in `Cols::pick`.
    cols: Cell<Cols>,
}

impl Default for TableState {
    fn default() -> Self {
        let v = TableView::default();
        Self { songs_view: v.songs_view, pl_sort: v.playlist, lib_sort: v.library, local_sort: v.local, group_sort: Sort { col: None, asc: true }, shown: v.columns, cache: Default::default(), keys: Default::default(), cols: Cell::new(Cols::ALL) }
    }
}

impl TableState {
    /// What to save.
    pub fn view(&self) -> TableView {
        TableView { songs_view: self.songs_view, library: self.lib_sort, playlist: self.pl_sort, local: self.local_sort, columns: self.shown }
    }

    /// Restores a saved view (at startup).
    pub fn apply(&mut self, v: TableView) {
        self.songs_view = v.songs_view;
        self.lib_sort = v.library;
        self.pl_sort = v.playlist;
        self.local_sort = v.local;
        self.shown = v.columns;
        self.drop_hidden_sorts();
    }

    /// The columns to show for a table `avail` points wide (remembers the choice).
    pub fn cols(&self, avail: f32) -> Cols {
        let c = Cols::pick(avail, self.cols.get(), self.shown);
        self.cols.set(c);
        c
    }

    /// Shows or hides column `c` everywhere. Tables sorted by a column that goes away go back to
    /// their default sort; returns whether `w`'s did (the caller says so).
    pub fn show(&mut self, w: Which, c: Col, on: bool) -> bool {
        self.shown.set(c, on);
        let before = self.sort(w);
        self.drop_hidden_sorts();
        self.sort(w) != before
    }

    /// Each table sorted by a hidden column goes back to its default sort (the arrow has to stay
    /// on a column that shows).
    fn drop_hidden_sorts(&mut self) {
        let shown = self.shown;
        for (w, sort) in [
            (Which::Library, &mut self.lib_sort),
            (Which::Playlist, &mut self.pl_sort),
            (Which::Local, &mut self.local_sort),
            (Which::Group, &mut self.group_sort),
        ] {
            if sort.col.is_some_and(|c| !shown.has(c)) {
                *sort = Self::default_sort(w);
            }
        }
    }

    /// The default sort of table `w`, which a hidden sort column falls back to.
    pub fn default_sort(w: Which) -> Sort {
        let d = TableView::default();
        match w {
            Which::Library => d.library,
            Which::Playlist => d.playlist,
            Which::Local => d.local,
            Which::Group => Sort { col: None, asc: true },
        }
    }

    pub fn sort(&self, w: Which) -> Sort {
        match w {
            Which::Library => self.lib_sort,
            Which::Playlist => self.pl_sort,
            Which::Local => self.local_sort,
            Which::Group => self.group_sort,
        }
    }

    /// A header click: a new column sorts ascending, the active one reverses, `None` resets.
    pub fn click(&mut self, w: Which, col: Option<Col>) {
        let sort = match w {
            Which::Library => &mut self.lib_sort,
            Which::Playlist => &mut self.pl_sort,
            Which::Local => &mut self.local_sort,
            Which::Group => &mut self.group_sort,
        };
        *sort = if sort.col == col { Sort { col, asc: !sort.asc } } else { Sort { col, asc: true } };
    }

    /// Indices into `songs` in visible order. Re-sorts only when the sort, the list length or the
    /// list identity (`id`: collection id, or the first song id for the library) changed; every
    /// other call (one per visible row, every second while time ticks) is a cheap lookup.
    pub fn order(&self, w: Which, id: &str, songs: &[Song]) -> Rc<Vec<usize>> {
        let sort = self.sort(w);
        let mut slot = self.cache[w as usize].borrow_mut();
        if let Some(c) = slot.as_ref().filter(|c| c.col == sort.col && c.asc == sort.asc && c.len == songs.len() && c.id == id) {
            return c.order.clone();
        }
        let order = Rc::new(if sort.col.is_none() { sorted_indices(&[], songs.len(), sort) } else { sorted_indices(&self.keys(w, id, songs), songs.len(), sort) });
        *slot = Some(Cached { col: sort.col, asc: sort.asc, len: songs.len(), id: id.to_string(), order: order.clone() });
        order
    }

    /// The sort keys of list `id`, built when its identity or length changed.
    fn keys(&self, w: Which, id: &str, songs: &[Song]) -> Rc<Vec<Keys>> {
        let mut slot = self.keys[w as usize].borrow_mut();
        if let Some(c) = slot.as_ref().filter(|c| c.len == songs.len() && c.id == id) {
            return c.keys.clone();
        }
        let keys = Rc::new(songs.iter().map(Keys::of).collect::<Vec<_>>());
        *slot = Some(KeysCached { len: songs.len(), id: id.to_string(), keys: keys.clone() });
        keys
    }
}

// ---- sorting ----

/// Lower-case with the common Latin accents removed.
pub fn fold(s: &str) -> String {
    s.trim().chars().flat_map(char::to_lowercase).map(|c| match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }).collect()
}

/// A song's sort keys: names in Apple Music's order (`uzumaki_ctl::sortkey`: no leading "The",
/// symbols skipped, numbers after letters).
struct Keys {
    title: String,
    artist: String,
    album_artist: String,
    album: String,
    genre: String,
    year: Option<u32>,
    dur: f64,
    track: Option<(u32, u32)>,
}

impl Keys {
    fn of(s: &Song) -> Self {
        use uzumaki_ctl::sortkey::key;
        Keys {
            title: key(&s.title),
            artist: key(&s.artist),
            album_artist: key(s.album_artist()),
            album: key(&s.album),
            genre: s.genre.as_deref().map(key).unwrap_or_default(),
            year: s.year.as_deref().and_then(|y| y.trim().parse().ok()),
            dur: s.duration,
            track: s.track_number.map(|t| (s.disc_number.unwrap_or(1), t)),
        }
    }
}

fn dir(o: Ordering, asc: bool) -> Ordering {
    if asc { o } else { o.reverse() }
}

/// Empty values go last whatever the direction.
fn cmp_str(a: &str, b: &str, asc: bool) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => dir(a.cmp(b), asc),
    }
}

fn cmp_opt<T: Ord>(a: Option<T>, b: Option<T>, asc: bool) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => dir(a.cmp(&b), asc),
    }
}

fn compare(col: Option<Col>, asc: bool, a: &Keys, b: &Keys) -> Ordering {
    let primary = match col {
        None => Ordering::Equal,
        Some(Col::Title) => cmp_str(&a.title, &b.title, asc),
        Some(Col::Artist) => cmp_str(&a.artist, &b.artist, asc),
        // By album artist: then each album whole, in track order, as Apple Music lists them.
        Some(Col::AlbumArtist) => {
            return cmp_str(&a.album_artist, &b.album_artist, asc)
                .then_with(|| cmp_str(&a.album, &b.album, true))
                .then_with(|| cmp_opt(a.track, b.track, true))
                .then_with(|| cmp_str(&a.artist, &b.artist, true));
        }
        Some(Col::Album) => cmp_str(&a.album, &b.album, asc),
        Some(Col::Genre) => cmp_str(&a.genre, &b.genre, asc),
        Some(Col::Year) => cmp_opt(a.year, b.year, asc),
        Some(Col::Time) => dir(a.dur.total_cmp(&b.dur), asc),
        // By track number: all the first tracks, then the seconds (Apple Music's order).
        Some(Col::Track) => cmp_opt(a.track.map(|t| t.1), b.track.map(|t| t.1), asc),
    };
    primary
        .then_with(|| cmp_str(&a.artist, &b.artist, true))
        .then_with(|| cmp_str(&a.album, &b.album, true))
        .then_with(|| cmp_opt(a.track, b.track, true))
}

/// Indices of a list `len` long in `sort`'s order; `keys` are its songs' (unused for date added).
fn sorted_indices(keys: &[Keys], len: usize, sort: Sort) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..len).collect();
    if sort.col.is_none() || keys.len() != len {
        if !sort.asc {
            idx.reverse(); // newest first
        }
        return idx;
    }
    // sort_by is stable, so full ties keep the list's own order.
    idx.sort_by(|&a, &b| compare(sort.col, sort.asc, &keys[a], &keys[b]));
    idx
}

// ---- layout ----

/// The columns on screen: the user's choice (`Shown`) minus what doesn't fit the width. Title, and
/// Time when chosen, always show; the number column shows when it fits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Cols {
    pub num: bool,
    set: Shown,
}

const NUM_W: f32 = 60.0; // fits the "ADDED ▲" header
const TRACK_W: f32 = 60.0; // "TRACK ▲"
const GENRE_W: f32 = 150.0;
const YEAR_W: f32 = 56.0;
const TIME_W: f32 = 56.0;
/// The last column: the favourite star slot, then the time (when shown).
const END_W: f32 = STAR_W + GAP + TIME_W;
const GAP: f32 = 12.0;
const TITLE_MIN: f32 = 220.0;
const FLEX_MIN: f32 = 120.0; // Artist, Album Artist and Album
/// A shown column stays until the width is this far below the width that showed it.
const HYSTERESIS: f32 = 16.0;
/// Column collapse/expand: width and fade on one spring, the same for header and rows.
const COL_MOTION: Spring = Spring::new(0.2, 0.0);

/// The columns that give way to a narrow window, in order of importance (the last goes first), with
/// their widths; `None` is the number column. Hidden columns take no room, so the others stay longer.
const RANK: [(Option<Col>, f32); 7] = [
    (Some(Col::Artist), FLEX_MIN),
    (None, NUM_W),
    (Some(Col::Album), FLEX_MIN),
    (Some(Col::AlbumArtist), FLEX_MIN),
    (Some(Col::Track), TRACK_W),
    (Some(Col::Year), YEAR_W),
    (Some(Col::Genre), GENRE_W),
];

impl Cols {
    #[cfg(test)]
    const NONE: Cols = Cols { num: false, set: Shown::of(&[Col::Time]) };
    pub const ALL: Cols = Cols { num: true, set: Shown::ALL };

    fn has(self, slot: Option<Col>) -> bool {
        slot.map_or(self.num, |c| self.set.has(c))
    }

    /// The width each chosen column needs to show (`None` for those not chosen): Title at its
    /// minimum, the star and Time, and every chosen column ranking above it, each with its gap.
    fn needs(want: Shown) -> [Option<f32>; 7] {
        let end = if want.has(Col::Time) { END_W } else { STAR_W };
        let mut need = TITLE_MIN + GAP + end;
        RANK.map(|(slot, w)| {
            if slot.is_some_and(|c| !want.has(c)) {
                return None;
            }
            need += GAP + w;
            Some(need)
        })
    }

    /// The visible columns for `avail` points out of `want`, given the previous set (for
    /// hysteresis: a column already shown stays until `avail` drops `HYSTERESIS` below its
    /// threshold). A column only shows when all chosen ones ranking above it do.
    pub fn pick(avail: f32, prev: Cols, want: Shown) -> Cols {
        let mut set = Shown::of(&[]);
        set.set(Col::Time, want.has(Col::Time));
        let mut out = Cols { num: false, set };
        for ((slot, _), need) in RANK.iter().zip(Self::needs(want)) {
            let Some(need) = need else { continue };
            let need = if prev.has(*slot) { need - HYSTERESIS } else { need };
            if avail < need {
                break;
            }
            match slot {
                None => out.num = true,
                Some(c) => out.set.set(*c, true),
            }
        }
        out
    }
}

/// One column's box, shown or collapsed. The outer box animates its width (and fades) on
/// `COL_MOTION` and clips; the inner content keeps its own size, with the gap before it, so
/// nothing re-wraps while the box opens or closes.
fn cell(col: Col, shown: bool, inner: El) -> El {
    let outer = row().center_y().clip_rounded(0.0).motion(COL_MOTION).opacity_motion(COL_MOTION)
        .opacity(if shown { 1.0 } else { 0.0 });
    let fixed = |outer: El, w: f32, inner: El| outer.w(if shown { w + GAP } else { 0.0 }).min_w(0.0).child(inner.w(w).min_w(w).ml(GAP));
    match col {
        Col::Title => outer.grow(1.3).min_w(TITLE_MIN).child(inner.w_full()),
        Col::Artist | Col::AlbumArtist | Col::Album => {
            let o = outer.min_w(0.0);
            let o = if shown { o.grow(1.0) } else { o.grow(0.0).w(0.0) };
            o.child(row().w_full().pl(GAP).center_y().child(inner.w_full()))
        }
        Col::Genre => fixed(outer, GENRE_W, inner),
        Col::Year => fixed(outer, YEAR_W, inner),
        Col::Track => fixed(outer, TRACK_W, inner),
        Col::Time => unreachable!("the end cell is `end_cell`"),
    }
}

/// The last box: the favourite star, then the time when the Time column shows. Always there, so
/// rows keep their star with Time hidden.
fn end_cell(time: bool, inner: El) -> El {
    let w = if time { END_W } else { STAR_W };
    row().center_y().clip_rounded(0.0).motion(COL_MOTION).w(w + GAP).child(row().w(w).ml(GAP).justify_end().child(inner))
}

/// The number column's box (before Title, so the gap trails).
fn num_cell(shown: bool, inner: El) -> El {
    row().center_y().clip_rounded(0.0).motion(COL_MOTION).opacity_motion(COL_MOTION)
        .opacity(if shown { 1.0 } else { 0.0 }).w(if shown { NUM_W + GAP } else { 0.0 }).min_w(0.0)
        .child(inner.w(NUM_W))
}

fn is_shown(cols: Cols, col: Col) -> bool {
    cols.set.has(col)
}

/// All eight columns in display order, with their header labels (the number column is separate).
const COLUMNS: [(Col, &str); 8] = [
    (Col::Title, "Title"),
    (Col::Artist, "Artist"),
    (Col::AlbumArtist, "Album Artist"),
    (Col::Album, "Album"),
    (Col::Track, "Track"),
    (Col::Genre, "Genre"),
    (Col::Year, "Year"),
    (Col::Time, "Time"),
];

/// A column's name in the header menu and messages.
pub fn col_name(c: Col) -> &'static str {
    match c {
        Col::Track => "Track Number",
        _ => COLUMNS.iter().find(|x| x.0 == c).map_or("", |x| x.1),
    }
}

/// The header menu (right-click on the headers, as in Apple Music): a checkmark per column,
/// Title greyed out (always shown). A click shows or hides that column in every songs table.
pub fn column_items(s: &State, w: Which) -> Vec<super::ctx_menu::CtxItem> {
    use super::ctx_menu::CtxItem;
    COLUMNS.iter().map(|&(c, _)| {
        if c == Col::Title {
            return CtxItem::check(col_name(c), true, None);
        }
        let on = s.ui.table.shown.has(c);
        CtxItem::check(col_name(c), on, Some(Rc::new(move |s: &mut State| toggle_col(s, w, c, !on))))
    }).collect()
}

/// Shows or hides column `c` (from the header menu of table `w`), and saves it.
pub fn toggle_col(s: &mut State, w: Which, c: Col, on: bool) {
    if s.ui.table.show(w, c, on) {
        let now = s.ui.table.sort(w);
        let by = now.col.map_or(if matches!(w, Which::Local | Which::Group) { "folder order" } else { "date added" }, col_name);
        s.toast = Some(format!("{} is hidden, so this list is sorted by {by} now.", col_name(c)));
    }
    s.remember_table();
}

/// Right-click on a table's headers opens the column menu there.
fn with_column_menu(w: Which, e: El) -> El {
    e.on_secondary_press(move |s: &mut State, p, _tx: &mut rune::Tx| {
        let items = column_items(s, w);
        super::ctx_menu::open(s, [p.x, p.y], items);
    })
}

fn head_cell(w: Which, sort: Sort, col: Option<Col>, label: &'static str, base: El, shown: bool) -> El {
    let active = sort.col == col;
    let mut cell = base.key(format!("h-{}", label.to_lowercase().replace(' ', "-"))).role("button").label(label).focusable(shown).h(32.0)
        .gap(5.0).cursor(Cursor::Pointer).hover(crate::theme::ov(0.05)).radius(6.0)
        .on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
            s.ui.table.click(w, col);
            s.remember_table();
            tx.instant();
        })
        .child(text(label.to_uppercase()).font(TABLE_HEAD).color(if active { PAL.text2 } else { PAL.dim }));
    if active {
        cell = cell.child(icon(if sort.asc { &icons::SORT_UP } else { &icons::SORT_DOWN }, 10.0).color(PAL.accent));
    }
    cell
}

/// Column headers. "Added" sorts by date added (oldest first, again for newest first).
pub fn head(w: Which, sort: Sort, cols: Cols) -> El {
    let num = head_cell(w, sort, None, if matches!(w, Which::Local | Which::Group) { "#" } else { "Added" }, row().center_y(), cols.num);
    let mut r = row().w_full().min_h(32.0).px(12.0).center_y().mb(6.0).animate_layout().child(num_cell(cols.num, num));
    for (col, label) in COLUMNS {
        let shown = is_shown(cols, col);
        r = r.child(match col {
            // The star has no header; the time's sits over the time, faded out when hidden.
            Col::Time => end_cell(shown, if shown { head_cell(w, sort, Some(col), label, row().center_y().justify_end(), shown) } else { el() }),
            _ => cell(col, shown, head_cell(w, sort, Some(col), label, row().center_y(), shown)),
        });
    }
    with_column_menu(w, row().key("table-head").w_full().px(super::PAGE_PX - 12.0).child(r))
}

/// One table row of list `list`. `n` is the 1-based position, `rk` the row's key in the list
/// (`lists::row_key`).
pub fn song_row(s: &State, song: &Song, n: usize, cols: Cols, key: String, list: &str, rk: &str) -> El {
    if song.is_file() && s.local_only() {
        // Local only mode: a file's artist name opens that artist of the music folders.
        return song_row_with(s, song, n, cols, key, list, rk, &[crate::local::view::artist_of(song)]);
    }
    song_row_with(s, song, n, cols, key, list, rk, &song.artists)
}

/// `song_row` whose artist name links to `artists` (none: plain text).
#[allow(clippy::too_many_arguments)]
pub fn song_row_with(s: &State, song: &Song, n: usize, cols: Cols, key: String, list: &str, rk: &str, artists: &[Artist]) -> El {
    let cur = is_current(s, song);
    let dim = |t: &str| text(t.to_string()).font(BODY14).color(PAL.muted).truncate().min_w(0.0);
    let num = el().key(format!("{key}-play")).w(NUM_W).h(36.0).items_center()
        .child(text(n.to_string()).font(TIME14).color(if cur { PAL.accent } else { PAL.dim }).group_opacity(1.0, 0.0))
        .child(el().absolute(0.0, 10.0).group_opacity(0.0, 1.0).child(icon(&icons::PLAY, 16.0).color(PAL.text)));
    let num = super::select::play_button(num, list, rk);
    let mut star = Some(star_slot(s, song, &key));
    let row_key = key.clone();
    let mut r = row().key(key).role("button").label(song.title.clone()).focusable(true).w_full().min_h(48.0).px(12.0)
        .center_y().radius(8.0).animate_layout().hover(PAL.row_hover).hover_group().cursor(Cursor::Pointer).child(num_cell(cols.num, num));
    let artist_col = is_shown(cols, Col::Artist);
    for (col, _) in COLUMNS {
        let shown = is_shown(cols, col);
        let inner = match col {
            // With the Artist column gone the artist sits under the title, so it never vanishes.
            Col::Title => row().w_full().gap(GAP).center_y()
                .child(song_art(s, song, Size::Fixed(36.0), 6.0))
                .child(vstack().grow(1.0).min_w(0.0).shrink()
                    // Playlists mark their local songs (mixed playlists); the other lists are one kind.
                    .child(super::tracks::title_line(song, cur, list.strip_prefix("coll:").is_some_and(|id| !crate::local::view::is_album_id(id)), s.unavailable_note(song)))
                    .child(row().h(if artist_col { 0.0 } else { 16.0 }).clip_rounded(0.0).motion(COL_MOTION)
                        .opacity_motion(COL_MOTION).opacity(if artist_col { 0.0 } else { 1.0 })
                        .child(artist_link::link(
                            format!("{row_key}-subartist"),
                            text(song.artist.clone()).font(TextStyle::new(12.0, 400.0)).color(PAL.muted).truncate().min_w(0.0),
                            artists,
                            PAL.text,
                        )))),
            Col::Artist => artist_link::link(format!("{row_key}-artist"), dim(&song.artist), artists, PAL.text),
            Col::AlbumArtist => dim(song.album_artist()),
            Col::Album => dim(&song.album),
            Col::Genre => dim(song.genre.as_deref().unwrap_or("")),
            Col::Year => dim(song.year.as_deref().unwrap_or("")),
            Col::Track => text(song.track_number.map(|t| t.to_string()).unwrap_or_default()).font(TIME14).color(PAL.muted),
            // The time has a fixed box so the star never shifts with its width.
            Col::Time => {
                let time = row().w(if shown { TIME_W } else { 0.0 }).justify_end().clip_rounded(0.0).motion(COL_MOTION)
                    .opacity_motion(COL_MOTION).opacity(if shown { 1.0 } else { 0.0 })
                    .child(text(fmt_time(song.duration)).font(TIME14).color(PAL.muted));
                r = r.child(end_cell(shown, row().gap(if shown { GAP } else { 0.0 }).center_y().child(star.take().unwrap_or_else(el)).child(time)));
                continue;
            }
        };
        r = r.child(cell(col, shown, inner));
    }
    super::select::wire(s, super::widgets::dim_if_blocked(s, song, r), rk, list)
}

/// Small "Playlist | Songs" segmented control.
pub fn segmented(songs_view: bool) -> El {
    let seg = |key: &'static str, label: &'static str, on: bool, songs: bool| {
        el().key(key).role("button").label(label).focusable(true).h(30.0).px(14.0).radius(15.0).center().cursor(Cursor::Pointer)
            .fill(if on { crate::theme::seg_on() } else { rune::Color::TRANSPARENT })
            .hover(crate::theme::ov(if on { 0.0 } else { 0.06 }))
            .on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
                s.ui.table.songs_view = songs;
                s.remember_table();
                tx.instant();
            })
            .child(text(label).font(TextStyle::new(13.0, 600.0)).color(if on { PAL.text } else { PAL.muted }))
    };
    row().padding(3.0).radius(18.0).fill(PAL.chip).items_center()
        .child(seg("view-playlist", "Playlist", !songs_view, false))
        .child(seg("view-songs", "Songs", songs_view, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: [Option<Col>; 7] = [Some(Col::Artist), None, Some(Col::Album), Some(Col::AlbumArtist), Some(Col::Track), Some(Col::Year), Some(Col::Genre)];

    fn n(c: Cols) -> usize {
        ORDER.iter().filter(|&&x| c.has(x)).count()
    }

    fn pick(avail: f32, prev: Cols) -> Cols {
        Cols::pick(avail, prev, Shown::ALL)
    }

    /// The set at `w` after reaching it from `from` in steps of 1 pt (as a resize would).
    fn walk(from: f32, to: f32) -> Cols {
        let mut c = pick(from, Cols::NONE);
        let step = if to > from { 1.0 } else { -1.0 };
        let mut w = from;
        while (w - to).abs() > 0.5 {
            w += step;
            c = pick(w, c);
        }
        c
    }

    fn song(id: &str, title: &str, artist: &str, album_artist: Option<&str>, album: &str, track: u32) -> Song {
        Song {
            album_artist: album_artist.map(String::from),
            id: id.into(),
            catalog_id: None,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            album_is_fallback: false,
            guessed: Default::default(),
            duration: 200.0,
            track_number: Some(track),
            disc_number: Some(1),
            explicit: false,
            artwork: None,
            playable: true,
            genre: None,
            year: None,
            album_id: None,
            artists: Vec::new(),
        }
    }

    fn titles(t: &TableState, w: Which, songs: &[Song]) -> Vec<String> {
        t.order(w, "list", songs).iter().map(|&i| songs[i].title.clone()).collect()
    }

    #[test]
    fn album_artist_sort_keeps_each_album_whole_in_track_order() {
        let songs = vec![
            song("1", "Ballad", "Drake", Some("Various Artists"), "Hits", 2),
            song("2", "Mask Off", "Future", None, "Future", 1),
            song("3", "Opener", "Adele", Some("Various Artists"), "Hits", 1),
            song("4", "Runnin", "21 Savage, Metro Boomin", Some("21 Savage"), "Savage Mode II", 1),
            song("5", "Blinding Lights", "The Weeknd", None, "After Hours", 1),
        ];
        let mut t = TableState { lib_sort: Sort { col: Some(Col::AlbumArtist), asc: true }, ..Default::default() };
        // Future, Various Artists (Hits by track), The Weeknd (under W), 21 Savage ("#", last).
        assert_eq!(titles(&t, Which::Library, &songs), ["Mask Off", "Opener", "Ballad", "Blinding Lights", "Runnin"]);
        // By artist the compilation splits up: Adele, Drake, Future, Weeknd, then 21 Savage.
        t.lib_sort = Sort { col: Some(Col::Artist), asc: true };
        assert_eq!(titles(&t, Which::Library, &songs), ["Opener", "Ballad", "Mask Off", "Blinding Lights", "Runnin"]);
        // Descending flips the album artists but keeps albums in track order.
        t.lib_sort = Sort { col: Some(Col::AlbumArtist), asc: false };
        assert_eq!(titles(&t, Which::Library, &songs), ["Runnin", "Blinding Lights", "Opener", "Ballad", "Mask Off"]);
    }

    #[test]
    fn titles_sort_in_apple_music_order() {
        let names = ["21 Questions", "The Less I Know", "$ave Dat Money", "a lot", "Édith", "zebra", "Track 10", "Track 2"];
        let songs: Vec<Song> = names.iter().enumerate().map(|(i, n)| song(&i.to_string(), n, "X", None, "Y", 1)).collect();
        let t = TableState::default(); // the library sorts by title
        assert_eq!(
            titles(&t, Which::Library, &songs),
            // "$ave" under A, "a lot" under L (a leading article), numbers by value, digits last.
            ["$ave Dat Money", "Édith", "The Less I Know", "a lot", "Track 2", "Track 10", "zebra", "21 Questions"]
                .map(String::from)
        );
    }

    #[test]
    fn priority_order_when_narrowing() {
        assert_eq!(pick(1400.0, Cols::ALL), Cols::ALL);
        assert_eq!(pick(300.0, Cols::ALL), Cols::NONE);
        // Narrowing drops Genre, Year, Track, Album Artist, Album, number, Artist, in that order.
        let mut c = Cols::ALL;
        let mut order = vec![];
        let mut w = 1300.0;
        while w >= 280.0 {
            let next = pick(w, c);
            for x in ORDER {
                if c.has(x) && !next.has(x) {
                    order.push(x);
                }
            }
            c = next;
            w -= 1.0;
        }
        let mut want = ORDER.to_vec();
        want.reverse();
        assert_eq!(order, want);
    }

    #[test]
    fn thresholds_and_widening() {
        let needs = Cols::needs(Shown::ALL).map(Option::unwrap);
        for (i, need) in needs.iter().enumerate() {
            let prev = pick(*need - 1.0, Cols::NONE);
            assert_eq!(n(prev), i, "just under {need}");
            assert_eq!(n(pick(*need, prev)), i + 1, "at {need}");
        }
        assert_eq!(needs, [460.0, 532.0, 664.0, 796.0, 868.0, 936.0, 1098.0]);
        // Everything ranking above fits: a wide window shows all, never a lower rank alone.
        for w in 280..1400 {
            let c = pick(w as f32, Cols::ALL);
            let f = ORDER.map(|x| c.has(x));
            assert!(f.windows(2).all(|p| p[0] || !p[1]));
        }
    }

    #[test]
    fn hidden_columns_take_no_room() {
        // The defaults (no Album Artist, no Track): Genre shows from 664 + 12 + 56 + 12 + 150.
        let d = Cols::needs(Shown::DEFAULT);
        assert_eq!(d, [Some(460.0), Some(532.0), Some(664.0), None, None, Some(732.0), Some(894.0)]);
        let c = Cols::pick(900.0, Cols::NONE, Shown::DEFAULT);
        assert!(c.num && c.set.has(Col::Genre) && !c.set.has(Col::AlbumArtist) && !c.set.has(Col::Track));
        // Only Album chosen, Time hidden: Album shows once Title, star, number and Album fit.
        let few = Shown::of(&[Col::Album]);
        assert_eq!(Cols::needs(few)[2], Some(220.0 + 12.0 + STAR_W + 12.0 + 60.0 + 12.0 + 120.0));
        let c = Cols::pick(700.0, Cols::NONE, few);
        assert!(c.num && c.set.has(Col::Album) && !c.set.has(Col::Artist) && !c.set.has(Col::Time));
        // A narrow window still drops the chosen ones in rank order.
        let c = Cols::pick(470.0, Cols::NONE, Shown::DEFAULT);
        assert!(c.set.has(Col::Artist) && !c.num && !c.set.has(Col::Album) && c.set.has(Col::Time));
    }

    #[test]
    fn hysteresis_stops_flicker() {
        // Widening to just under the threshold keeps it hidden; narrowing from above keeps it shown.
        let need = Cols::needs(Shown::ALL)[6].unwrap(); // genre
        let genre = |c: Cols| c.set.has(Col::Genre);
        assert!(genre(walk(800.0, need + 1.0)));
        assert!(!genre(walk(800.0, need - 1.0)));
        assert!(genre(walk(1300.0, need - HYSTERESIS + 1.0)));
        assert!(!genre(walk(1300.0, need - HYSTERESIS - 1.0)));
        // Wobbling inside the band changes nothing.
        let mut c = walk(1300.0, need);
        let before = c;
        for w in [need - 5.0, need + 3.0, need - 12.0, need - 1.0] {
            c = pick(w, c);
            assert_eq!(c, before);
        }
    }

    #[test]
    fn columns_save_as_names_and_default_like_apple_music() {
        // An older settings file (no `columns`): the defaults, Album Artist and Track in the menu only.
        let v: TableView = serde_json::from_str(r#"{"songs_view": true}"#).unwrap();
        assert_eq!(v.columns, Shown::DEFAULT);
        assert!(!v.columns.has(Col::AlbumArtist) && !v.columns.has(Col::Track));
        for c in [Col::Title, Col::Artist, Col::Album, Col::Genre, Col::Year, Col::Time] {
            assert!(v.columns.has(c), "{c:?}");
        }
        let json = serde_json::to_value(TableView { columns: Shown::of(&[Col::AlbumArtist, Col::Time]), ..v }).unwrap();
        assert_eq!(json["columns"], serde_json::json!(["Title", "AlbumArtist", "Time"]));
        // Unknown names (a newer build's) are skipped; Title is always there.
        let v: TableView = serde_json::from_str(r#"{"columns": ["Plays", "Album"]}"#).unwrap();
        assert_eq!(v.columns, Shown::of(&[Col::Album]));
        assert!(v.columns.has(Col::Title));
    }

    #[test]
    fn hiding_the_sort_column_falls_back_to_the_default_sort() {
        let mut t = TableState::default();
        t.click(Which::Library, Some(Col::Genre));
        t.click(Which::Playlist, Some(Col::Genre));
        t.click(Which::Local, Some(Col::Year));
        // Hiding Genre from the library's menu: both tables sorted by it go back; Local stays.
        assert!(t.show(Which::Library, Col::Genre, false));
        assert_eq!(t.lib_sort, Sort { col: Some(Col::Title), asc: true });
        assert_eq!(t.pl_sort, Sort { col: None, asc: false });
        assert_eq!(t.local_sort.col, Some(Col::Year));
        // Hiding another column keeps the sort; showing never changes it.
        assert!(!t.show(Which::Library, Col::Artist, false));
        assert!(!t.show(Which::Library, Col::Genre, true));
        assert_eq!(t.lib_sort.col, Some(Col::Title));
        // Title can't be hidden.
        assert!(!t.show(Which::Library, Col::Title, false));
        assert!(t.shown.has(Col::Title));
        // A saved sort on a hidden column (an edited file) is dropped at startup.
        let mut u = TableState::default();
        u.apply(TableView { library: Sort { col: Some(Col::Track), asc: true }, ..TableView::default() });
        assert_eq!(u.lib_sort.col, Some(Col::Title));
    }

    #[test]
    fn track_number_sorts_first_tracks_first() {
        let songs = vec![
            song("1", "B2", "B", None, "Bee", 2),
            song("2", "A1", "A", None, "Ay", 1),
            song("3", "A2", "A", None, "Ay", 2),
            song("4", "B1", "B", None, "Bee", 1),
        ];
        let t = TableState { lib_sort: Sort { col: Some(Col::Track), asc: true }, shown: Shown::ALL, ..Default::default() };
        assert_eq!(titles(&t, Which::Library, &songs), ["A1", "B1", "A2", "B2"]);
    }

    fn window(scene: &str, size: (f32, f32)) -> rune::Runtime<State> {
        let mut s = State::offline();
        (crate::scenes::SCENES.iter().find(|(n, _)| *n == scene).unwrap().1)(&mut s);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, size, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn read<T>(rt: &mut rune::Runtime<State>, f: impl FnOnce(&State) -> T) -> T {
        let mut out = None;
        rt.update(|s, _| out = Some(f(s)));
        out.unwrap()
    }

    fn click(rt: &mut rune::Runtime<State>, key: &str, secondary: bool) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
        rt.pointer_move(x + 8.0, y + 8.0);
        if secondary {
            rt.secondary_down(x + 8.0, y + 8.0);
            rt.secondary_up(x + 8.0, y + 8.0);
        } else {
            rt.pointer_down(x + 8.0, y + 8.0);
            rt.pointer_up(x + 8.0, y + 8.0);
        }
        settle(rt);
    }

    /// The menu item labelled `label` (its key is `ctx-<index>`).
    fn item_key(rt: &mut rune::Runtime<State>, label: &str) -> String {
        let i = read(rt, |s| column_items(s, Which::Library).iter().position(|it| it.label() == label)).unwrap();
        format!("ctx-{i}")
    }

    #[test]
    fn right_click_on_the_headers_shows_and_hides_columns() {
        let mut rt = window("library-songs", (1360.0, 860.0));
        assert!(rt.find("h-album-artist").is_some(), "collapsed headers stay in the tree");
        // A right-click on a header (even a sortable one) opens the column menu, not a sort.
        click(&mut rt, "h-genre", true);
        assert!(read(&mut rt, |s| s.ui.ctx.is_some()), "menu open");
        assert_eq!(read(&mut rt, |s| s.ui.table.lib_sort.col), Some(Col::Title));
        let k = item_key(&mut rt, "Album Artist");
        click(&mut rt, &k, false);
        assert!(read(&mut rt, |s| s.ui.ctx.is_none() && s.ui.table.shown.has(Col::AlbumArtist) && s.settings.table.columns.has(Col::AlbumArtist)));
        // Title is greyed out: a click does nothing and the menu stays.
        click(&mut rt, "h-artist", true);
        let k = item_key(&mut rt, "Title");
        click(&mut rt, &k, false);
        assert!(read(&mut rt, |s| s.ui.ctx.is_some() && s.ui.table.shown.has(Col::Title)));
        // Hiding the sort column: back to the default sort, and a message says so.
        rt.update(|s, _| {
            s.ui.ctx = None;
            s.ui.table.click(Which::Library, Some(Col::Year));
        });
        settle(&mut rt);
        click(&mut rt, "h-year", true);
        let k = item_key(&mut rt, "Year");
        click(&mut rt, &k, false);
        let (sort, toast, saved) = read(&mut rt, |s| (s.ui.table.lib_sort, s.toast.clone(), s.settings.table.library));
        assert_eq!(sort, Sort { col: Some(Col::Title), asc: true });
        assert_eq!(saved, sort);
        assert!(toast.is_some_and(|t| t.contains("Year is hidden") && t.contains("sorted by Title")));
    }
}
