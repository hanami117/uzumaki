//! The server's library as one snapshot: artists, albums, every song, playlists and stars.
//! Synced on a worker thread (`sync`), kept on disk (`load`/`save`) so it opens offline and at
//! once on the next start.
//!
//! Sync: `getScanStatus` + `getArtists` (its `lastModified`) make a stamp of the server's
//! library. Same stamp as the snapshot: only playlists and stars are asked again. Otherwise
//! artists, `getAlbumList2` (500 a page) and every song through `search3` with an empty query
//! (500 a page; OpenSubsonic servers answer it with everything). A server that answers no songs
//! that way gets them album by album (`getAlbum`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{ArtistEntry, Client, Error, Extra, list};
use crate::models::{Collection, Song};

const PAGE: usize = 500;
/// Stop paging after this many songs or albums (a runaway server).
const MAX_ITEMS: usize = 400_000;
/// Bump when the snapshot changes shape.
/// 2: `Extra::size` (a snapshot without it is read again from the server).
const VERSION: u32 = 2;

/// The server's library state: when it changes, the snapshot is read again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Stamp {
    pub last_scan: String,
    pub count: u64,
    pub artists_modified: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Library {
    /// `Config::owner` of the server and user it came from.
    pub owner: String,
    pub stamp: Stamp,
    /// By name (as the server sorts them).
    pub artists: Vec<ArtistEntry>,
    /// By name.
    pub albums: Vec<Collection>,
    /// Every song, by album artist, album, disc, track.
    pub songs: Vec<Song>,
    pub playlists: Vec<Collection>,
    /// Starred song ids (ours, `subsonic:<id>`).
    pub starred: HashSet<String>,
    /// Per song id (ours): file type and ReplayGain.
    pub extras: HashMap<String, Extra>,
    /// Unix seconds of the last full or light sync.
    pub synced_at: u64,
}

impl Library {
    pub fn is_empty(&self) -> bool {
        self.songs.is_empty() && self.albums.is_empty() && self.playlists.is_empty()
    }

    /// An album's songs, by disc and track (from the snapshot, offline).
    pub fn album_songs(&self, album_id: &str) -> Vec<Song> {
        let mut v: Vec<Song> = self.songs.iter().filter(|s| s.album_id.as_deref() == Some(album_id)).cloned().collect();
        v.sort_by_key(|s| (s.disc_number.unwrap_or(1), s.track_number.unwrap_or(u32::MAX)));
        v
    }

    /// An artist's albums (as album artist), oldest first.
    pub fn artist_albums(&self, artist_id: &str) -> Vec<Collection> {
        let mut v: Vec<Collection> = self.albums.iter().filter(|a| a.artists.iter().any(|x| x.id == artist_id)).cloned().collect();
        v.sort_by(|a, b| a.year.cmp(&b.year).then_with(|| a.title.cmp(&b.title)));
        v
    }

    /// An artist's songs: on their albums in album order, then elsewhere.
    pub fn artist_songs(&self, artist_id: &str) -> Vec<Song> {
        let albums = self.artist_albums(artist_id);
        let mut out: Vec<Song> = albums.iter().flat_map(|a| self.album_songs(&a.id)).collect();
        let seen: HashSet<String> = out.iter().map(|s| s.id.clone()).collect();
        out.extend(self.songs.iter().filter(|s| !seen.contains(&s.id) && s.artists.iter().any(|a| a.id == artist_id)).cloned());
        out
    }

    pub fn album(&self, id: &str) -> Option<&Collection> {
        self.albums.iter().find(|a| a.id == id)
    }

    pub fn playlist(&self, id: &str) -> Option<&Collection> {
        self.playlists.iter().find(|a| a.id == id)
    }

}

fn now_secs() -> u64 {
    crate::cache::now_secs()
}

/// The server's stamp (`getScanStatus` may be missing on old servers: then only the artists).
pub fn stamp(c: &Client) -> Result<Stamp, Error> {
    let artists = c.get("getArtists", &[])?;
    let mut s = Stamp { artists_modified: artists["artists"]["lastModified"].as_u64().unwrap_or(0), ..Default::default() };
    if let Ok(scan) = c.get("getScanStatus", &[]) {
        s.last_scan = scan["scanStatus"]["lastScan"].as_str().unwrap_or("").to_string();
        s.count = scan["scanStatus"]["count"].as_u64().unwrap_or(0);
    }
    Ok(s)
}

pub fn artists(c: &Client) -> Result<Vec<ArtistEntry>, Error> {
    let r = c.get("getArtists", &[])?;
    Ok(list(&r["artists"]["index"]).into_iter().flat_map(|ix| list(&ix["artist"])).filter_map(super::artist).collect())
}

pub fn albums(c: &Client) -> Result<Vec<Collection>, Error> {
    let mut out = Vec::new();
    loop {
        let r = c.get("getAlbumList2", &[("type", "alphabeticalByName".into()), ("size", PAGE.to_string()), ("offset", out.len().to_string())])?;
        let page: Vec<Collection> = list(&r["albumList2"]["album"]).into_iter().filter_map(super::album).collect();
        let n = page.len();
        out.extend(page);
        if n < PAGE || out.len() >= MAX_ITEMS {
            return Ok(out);
        }
    }
}

/// Every song through `search3` with an empty query, with each one's extras.
pub fn all_songs(c: &Client) -> Result<(Vec<Song>, HashMap<String, Extra>), Error> {
    let mut songs = Vec::new();
    let mut extras = HashMap::new();
    loop {
        let r = c.get(
            "search3",
            &[("query", String::new()), ("artistCount", "0".into()), ("albumCount", "0".into()), ("songCount", PAGE.to_string()), ("songOffset", songs.len().to_string())],
        )?;
        let page = list(&r["searchResult3"]["song"]);
        let n = page.len();
        for v in page {
            if let Some(s) = super::song(v) {
                extras.insert(s.id.clone(), Extra::of(v));
                songs.push(s);
            }
        }
        if n < PAGE || songs.len() >= MAX_ITEMS {
            return Ok((songs, extras));
        }
    }
}

/// An album with its songs (`getAlbum`), and their extras.
pub fn album_detail(c: &Client, id: &str) -> Result<(Collection, HashMap<String, Extra>), Error> {
    let r = c.get("getAlbum", &[("id", super::raw_id(id).to_string())])?;
    let a = &r["album"];
    let mut coll = super::album(a).ok_or_else(|| Error::Protocol("album without an id".into()))?;
    let mut extras = HashMap::new();
    for v in list(&a["song"]) {
        if let Some(s) = super::song(v) {
            extras.insert(s.id.clone(), Extra::of(v));
            coll.tracks.push(s);
        }
    }
    Ok((coll, extras))
}

pub fn playlists(c: &Client) -> Result<Vec<Collection>, Error> {
    let r = c.get("getPlaylists", &[])?;
    Ok(list(&r["playlists"]["playlist"]).into_iter().filter_map(super::playlist).collect())
}

/// A playlist with its songs (`getPlaylist`).
pub fn playlist_detail(c: &Client, id: &str) -> Result<(Collection, HashMap<String, Extra>), Error> {
    let r = c.get("getPlaylist", &[("id", super::raw_id(id).to_string())])?;
    let p = &r["playlist"];
    let mut coll = super::playlist(p).ok_or_else(|| Error::Protocol("playlist without an id".into()))?;
    let mut extras = HashMap::new();
    for v in list(&p["entry"]) {
        if let Some(s) = super::song(v) {
            extras.insert(s.id.clone(), Extra::of(v));
            coll.tracks.push(s);
        }
    }
    Ok((coll, extras))
}

/// Starred song ids (`getStarred2`).
pub fn starred(c: &Client) -> Result<HashSet<String>, Error> {
    let r = c.get("getStarred2", &[])?;
    Ok(list(&r["starred2"]["song"]).into_iter().filter_map(|v| v["id"].as_str().map(|i| format!("{}{i}", super::SONG_PREFIX))).collect())
}

/// What a sync did, for the log and Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Synced {
    /// The library changed (or there was none): everything was read again.
    Full,
    /// Same library: playlists and stars only.
    Light,
}

/// Brings `old` up to date (see the module docs). `progress` gets short notes ("Albums…").
pub fn sync(c: &Client, owner: &str, old: &Library, progress: &dyn Fn(&str)) -> Result<(Library, Synced), Error> {
    let stamp = stamp(c)?;
    let same = old.owner == owner && !old.is_empty() && old.stamp == stamp && stamp != Stamp::default();
    let mut lib = if same {
        Library { stamp, ..old.clone() }
    } else {
        progress("Artists\u{2026}");
        let artists = artists(c)?;
        progress("Albums\u{2026}");
        let albums = albums(c)?;
        progress("Songs\u{2026}");
        let (mut songs, mut extras) = all_songs(c)?;
        if songs.is_empty() && !albums.is_empty() {
            // A server that doesn't list everything for an empty search: album by album.
            for (i, a) in albums.iter().enumerate() {
                if i % 50 == 0 {
                    progress(&format!("Songs ({i} of {} albums)\u{2026}", albums.len()));
                }
                let (full, ex) = album_detail(c, &a.id)?;
                songs.extend(full.tracks);
                extras.extend(ex);
            }
        }
        let order: HashMap<&str, usize> = albums.iter().enumerate().map(|(i, a)| (a.id.as_str(), i)).collect();
        songs.sort_by_key(|s| (s.album_id.as_deref().and_then(|a| order.get(a).copied()).unwrap_or(usize::MAX), s.disc_number.unwrap_or(1), s.track_number.unwrap_or(u32::MAX)));
        Library { owner: owner.to_string(), stamp, artists, albums, songs, extras, ..Default::default() }
    };
    progress("Playlists\u{2026}");
    lib.playlists = playlists(c)?;
    lib.starred = starred(c)?;
    lib.synced_at = now_secs();
    Ok((lib, if same { Synced::Light } else { Synced::Full }))
}

// ---------------------------------------------------------------- on disk

/// `<cache>/uzumaki/subsonic/` beside the Apple library cache.
pub fn dir_beside(library_cache: &Path) -> PathBuf {
    library_cache.parent().unwrap_or(library_cache).join("subsonic")
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    version: u32,
    library: Library,
}

/// The snapshot on disk, if it belongs to `owner` and this version.
pub fn load(dir: &Path, owner: &str) -> Option<Library> {
    let bytes = std::fs::read(dir.join("library.json")).ok()?;
    let d: OnDisk = serde_json::from_slice(&bytes).ok()?;
    (d.version == VERSION && d.library.owner == owner).then_some(d.library)
}

/// Writes atomically (temp file + rename). Blocking: call it from a worker thread.
pub fn save(dir: &Path, lib: &Library) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec(&OnDisk { version: VERSION, library: lib.clone() })?;
    let path = dir.join("library.json");
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Deletes the snapshot (sign-out, another server).
pub fn forget(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("library.json"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_and_belongs_to_its_owner() {
        let dir = std::env::temp_dir().join(format!("uzumaki-subsonic-lib-{}", std::process::id()));
        let lib = Library { owner: "http://h|ann".into(), songs: vec![super::super::song(&serde_json::json!({"id":"1","title":"A"})).unwrap()], ..Default::default() };
        save(&dir, &lib).unwrap();
        assert_eq!(load(&dir, "http://h|ann"), Some(lib));
        assert_eq!(load(&dir, "http://other|ann"), None);
        forget(&dir);
        assert_eq!(load(&dir, "http://h|ann"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
