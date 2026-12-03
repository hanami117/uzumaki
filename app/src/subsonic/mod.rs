//! Subsonic / OpenSubsonic servers (Navidrome, gonic, Airsonic, …) as a third music source,
//! beside Apple Music and the music folders. Optional, and on in either music source mode.
//!
//! - `client.rs`: the REST client (token or API key auth, errors in the user's words).
//! - `secret.rs`: the password or API key in the OS credential store, never in settings.json.
//! - `library.rs`: the library as one snapshot (artists, albums, songs, playlists, stars),
//!   synced on a thread and kept on disk so it opens offline.
//! - `stream.rs`: a song's HTTP stream as `Read + Seek` for the local player (ranges, read-ahead).
//!
//! Songs from the server are `Song`s with the id `subsonic:<id>`. They count as "local" for the
//! player (`Song::is_local`: Uzumaki plays them itself, through rodio, never through the Apple
//! bridge), but they aren't files (`Song::is_file`). Albums, artists and playlists use the
//! prefixes below; their pages reuse the album page, the card grids and the songs table.

pub mod client;
#[cfg(test)]
pub mod fake;
pub mod library;
pub mod lyrics;
pub mod play;
pub mod secret;
pub mod stream;

use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use client::{Auth, Client, Error, ServerInfo};

use crate::models::{Artist, Artwork, Collection, CollectionKind, Song};

pub const SONG_PREFIX: &str = "subsonic:";
pub const ALBUM_PREFIX: &str = "subsonic-album:";
pub const ARTIST_PREFIX: &str = "subsonic-artist:";
pub const PLAYLIST_PREFIX: &str = "subsonic-playlist:";
/// Artwork templates: `subsonic-art:<coverArt id>@{w}`; the art cache signs the URL when it
/// downloads (`cover_url`), so the cache key never carries a token.
pub const ART_SCHEME: &str = "subsonic-art:";

pub fn is_song_id(id: &str) -> bool {
    id.starts_with(SONG_PREFIX)
}
pub fn is_album_id(id: &str) -> bool {
    id.starts_with(ALBUM_PREFIX)
}
pub fn is_artist_id(id: &str) -> bool {
    id.starts_with(ARTIST_PREFIX)
}
pub fn is_playlist_id(id: &str) -> bool {
    id.starts_with(PLAYLIST_PREFIX)
}
/// Any id of ours: a song, album, artist or playlist on the server.
pub fn is_id(id: &str) -> bool {
    is_song_id(id) || is_album_id(id) || is_artist_id(id) || is_playlist_id(id)
}

/// The server's own id inside one of ours.
pub fn raw_id(id: &str) -> &str {
    [SONG_PREFIX, ALBUM_PREFIX, ARTIST_PREFIX, PLAYLIST_PREFIX].iter().find_map(|p| id.strip_prefix(p)).unwrap_or(id)
}

/// Settings → Subsonic. The secret is in the credential store (`secret.rs`), never here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// Off: nothing is shown or synced (the settings stay).
    pub enabled: bool,
    /// As typed; `client::normalize_url` makes it a base URL.
    pub url: String,
    pub user: String,
    /// Sign in with an OpenSubsonic API key instead of the password.
    pub api_key: bool,
    pub quality: Quality,
    /// Tell the server what was played (`scrobble`: now playing, then the play).
    pub scrobble: bool,
}

impl Config {
    pub fn configured(&self) -> bool {
        self.enabled && !self.url.trim().is_empty() && (self.api_key || !self.user.trim().is_empty())
    }

    /// The credential store entry's account (`secret::account`).
    pub fn account(&self) -> String {
        secret::account(&self.url, (!self.api_key).then_some(self.user.trim()))
    }

    /// Who the library cache belongs to (another server or user starts afresh).
    pub fn owner(&self) -> String {
        format!("{}|{}", client::normalize_url(&self.url), if self.api_key { "apikey" } else { self.user.trim() })
    }

    pub fn client(&self, secret: String) -> Client {
        let auth = if self.api_key { Auth::ApiKey(secret) } else { Auth::Password { user: self.user.trim().to_string(), password: secret } };
        Client::new(&self.url, auth)
    }
}

/// Streaming quality (Settings → Subsonic).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quality {
    /// The file as it is on the server (transcoded only when this computer can't decode it).
    #[default]
    Original,
    /// MP3 at 320 kbps.
    High,
    /// MP3 at 128 kbps.
    DataSaver,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Original, Quality::High, Quality::DataSaver];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Original => "Original",
            Quality::High => "High",
            Quality::DataSaver => "Data saver",
        }
    }

    /// The transcode asked for: (format, max kbps); `None`: the original file.
    pub fn transcode(self) -> Option<(&'static str, u32)> {
        match self {
            Quality::Original => None,
            Quality::High => Some(("mp3", 320)),
            Quality::DataSaver => Some(("mp3", 128)),
        }
    }
}

/// File types this build decodes (rodio's symphonia features in Cargo.toml, and Opus through
/// `local::opus`). Anything else (WMA, APE, WavPack, DSD, …) is asked for as a transcode even in
/// Original quality.
pub fn decodes(suffix: &str) -> bool {
    matches!(suffix.to_ascii_lowercase().as_str(), "mp3" | "flac" | "m4a" | "mp4" | "m4b" | "aac" | "alac" | "ogg" | "oga" | "opus" | "wav" | "wave" | "aif" | "aiff")
}

// ---------------------------------------------------------------- the active client

static ACTIVE: RwLock<Option<Arc<play::Active>>> = RwLock::new(None);

/// The connected server, for the player (`stream`) and the art cache (`getCoverArt`). Set by
/// the app once the secret is read; `None` when off.
pub fn set_active(a: Option<play::Active>) {
    *ACTIVE.write().unwrap_or_else(PoisonError::into_inner) = a.map(Arc::new);
}

pub fn active() -> Option<Arc<play::Active>> {
    ACTIVE.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// How the player opens the Subsonic song `id` (ours), or why it can't.
pub fn remote(id: &str) -> Result<play::Remote, String> {
    play::remote(active(), id)
}

/// The signed `getCoverArt` URL of an artwork template's URL (`subsonic-art:<id>@<px>`).
pub fn cover_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix(ART_SCHEME)?;
    let (id, px) = rest.rsplit_once('@').unwrap_or((rest, ""));
    let client = active()?.client.clone();
    let mut params = vec![("id", id.to_string())];
    if let Ok(px) = px.parse::<u32>() {
        params.push(("size", px.to_string()));
    }
    Some(client.url("getCoverArt", &params))
}

fn artwork(cover: &Value) -> Option<Artwork> {
    cover.as_str().filter(|s| !s.is_empty()).map(|id| Artwork { template: format!("{ART_SCHEME}{id}@{{w}}"), bg: None })
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn num(v: &Value) -> Option<u32> {
    v.as_u64().map(|n| n as u32).filter(|&n| n > 0)
}

fn artists_of(v: &Value, name: &str, id: &Value) -> Vec<Artist> {
    let list: Vec<Artist> = v
        .as_array()
        .map(|a| a.iter().filter_map(|x| Some(Artist { id: format!("{ARTIST_PREFIX}{}", x["id"].as_str()?), name: text(&x["name"]) })).collect())
        .unwrap_or_default();
    if !list.is_empty() {
        return list;
    }
    id.as_str().filter(|s| !s.is_empty()).map(|i| vec![Artist { id: format!("{ARTIST_PREFIX}{i}"), name: name.to_string() }]).unwrap_or_default()
}

/// A Subsonic song (`Child`) as a `Song`. Videos and folders aren't songs.
pub fn song(v: &Value) -> Option<Song> {
    let id = v["id"].as_str()?;
    if v["isDir"].as_bool() == Some(true) || v["isVideo"].as_bool() == Some(true) {
        return None;
    }
    let artist = Some(text(&v["artist"])).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&v["displayArtist"]));
    // OpenSubsonic: the album artist, kept only when it differs from the song's artist.
    let album_artist = Some(text(&v["displayAlbumArtist"]))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let names: Vec<String> = list(&v["albumArtists"]).iter().map(|a| text(&a["name"])).filter(|n| !n.is_empty()).collect();
            (!names.is_empty()).then(|| names.join(" & "))
        })
        .filter(|a| *a != artist);
    Some(Song {
        album_artist,
        id: format!("{SONG_PREFIX}{id}"),
        catalog_id: None,
        title: Some(text(&v["title"])).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&v["path"])),
        artists: artists_of(&v["artists"], &artist, &v["artistId"]),
        artist,
        album: text(&v["album"]),
        album_is_fallback: false,
        guessed: Default::default(),
        duration: v["duration"].as_f64().unwrap_or(0.0),
        track_number: num(&v["track"]),
        disc_number: num(&v["discNumber"]),
        explicit: v["explicitStatus"].as_str() == Some("explicit"),
        artwork: artwork(&v["coverArt"]),
        playable: true,
        genre: v["genre"].as_str().filter(|g| !g.is_empty()).map(String::from),
        year: num(&v["year"]).map(|y| y.to_string()),
        album_id: v["albumId"].as_str().map(|a| format!("{ALBUM_PREFIX}{a}")),
    })
}

/// What the player needs to know about a song that a `Song` doesn't carry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Extra {
    /// "flac", "mp3", … (decides Original vs. a transcode).
    pub suffix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rg: Option<[Option<f32>; 4]>,
    /// The file's size in bytes (0: the server didn't say). Tells the file itself from a
    /// conversion when the server answers a transcode with a whole file (`play::Remote::open`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub size: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Extra {
    pub fn of(v: &Value) -> Self {
        let r = &v["replayGain"];
        let f = |k: &str| r[k].as_f64().map(|x| x as f32);
        let rg = [f("trackGain"), f("trackPeak"), f("albumGain"), f("albumPeak")];
        Self { suffix: text(&v["suffix"]), rg: rg.iter().any(Option::is_some).then_some(rg), size: v["size"].as_u64().unwrap_or(0) }
    }

    pub fn replaygain(&self) -> crate::local::dsp::RgTags {
        let [track_gain, track_peak, album_gain, album_peak] = self.rg.unwrap_or_default();
        crate::local::dsp::RgTags { track_gain, track_peak, album_gain, album_peak }
    }
}

/// An `AlbumID3` as an album card (no tracks).
pub fn album(v: &Value) -> Option<Collection> {
    let id = v["id"].as_str()?;
    let subtitle = Some(text(&v["artist"])).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&v["displayArtist"]));
    Some(Collection {
        kind: CollectionKind::Album,
        id: format!("{ALBUM_PREFIX}{id}"),
        title: Some(text(&v["name"])).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&v["title"])),
        artists: artists_of(&v["artists"], &subtitle, &v["artistId"]),
        subtitle,
        artwork: artwork(&v["coverArt"]),
        year: num(&v["year"]).map(|y| y.to_string()),
        genre: v["genre"].as_str().filter(|g| !g.is_empty()).map(String::from),
        description: None,
        track_count: num(&v["songCount"]),
        modified: v["created"].as_str().map(String::from),
        editable: false,
        favorites: false,
        public: None,
        tracks: Vec::new(),
    })
}

/// A playlist as a card (no tracks).
pub fn playlist(v: &Value) -> Option<Collection> {
    let id = v["id"].as_str()?;
    Some(Collection {
        kind: CollectionKind::Playlist,
        id: format!("{PLAYLIST_PREFIX}{id}"),
        title: text(&v["name"]),
        subtitle: text(&v["owner"]),
        artwork: artwork(&v["coverArt"]),
        year: None,
        genre: None,
        description: v["comment"].as_str().filter(|c| !c.is_empty()).map(String::from),
        track_count: v["songCount"].as_u64().map(|n| n as u32),
        modified: v["changed"].as_str().map(String::from),
        editable: false,
        favorites: false,
        public: v["public"].as_bool(),
        artists: Vec::new(),
        tracks: Vec::new(),
    })
}

/// An artist of the server's Artists list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtistEntry {
    pub artist: Artist,
    pub albums: u32,
    pub artwork: Option<Artwork>,
}

pub fn artist(v: &Value) -> Option<ArtistEntry> {
    let id = v["id"].as_str()?;
    Some(ArtistEntry {
        artist: Artist { id: format!("{ARTIST_PREFIX}{id}"), name: text(&v["name"]) },
        albums: v["albumCount"].as_u64().unwrap_or(0) as u32,
        artwork: artwork(&v["coverArt"]),
    })
}

/// Arrays come as an array, a single object (some servers, for one item) or nothing.
pub fn list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![v],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_child_becomes_a_song() {
        let v = json!({"id":"s1","title":"Dawn","album":"First Light","artist":"Coral Sines","artistId":"a1","albumId":"al1",
            "track":1,"discNumber":1,"year":2024,"genre":"Test Tones","coverArt":"al-al1_x","duration":32,"suffix":"flac",
            "replayGain":{"trackGain":-6.5,"trackPeak":0.9}});
        let s = song(&v).unwrap();
        assert_eq!(s.id, "subsonic:s1");
        assert!(s.is_local() && s.is_subsonic() && !s.is_file());
        assert_eq!(s.local_path(), None);
        assert_eq!(s.album_id.as_deref(), Some("subsonic-album:al1"));
        assert_eq!(s.artists, vec![Artist { id: "subsonic-artist:a1".into(), name: "Coral Sines".into() }]);
        assert_eq!(s.artwork.unwrap().url(300), "subsonic-art:al-al1_x@300");
        assert_eq!(s.duration, 32.0);
        assert_eq!(s.year.as_deref(), Some("2024"));
        assert_eq!(s.album_artist, None, "the same as the artist");
        let comp = song(&json!({"id":"c","title":"T","artist":"Bo","displayAlbumArtist":"Various Artists"})).unwrap();
        assert_eq!(comp.album_artist.as_deref(), Some("Various Artists"));
        let e = Extra::of(&v);
        assert_eq!(e.suffix, "flac");
        assert_eq!(e.replaygain().track_gain, Some(-6.5));
        assert!(song(&json!({"id":"d","isDir":true})).is_none());
    }

    #[test]
    fn albums_and_playlists_become_cards() {
        let a = album(&json!({"id":"al1","name":"First Light","artist":"Coral Sines","artistId":"a1","songCount":3,"year":2024})).unwrap();
        assert_eq!((a.id.as_str(), a.kind, a.track_count), ("subsonic-album:al1", CollectionKind::Album, Some(3)));
        let p = playlist(&json!({"id":"p1","name":"Mix","owner":"ann","songCount":2})).unwrap();
        assert_eq!((p.id.as_str(), p.kind, p.subtitle.as_str()), ("subsonic-playlist:p1", CollectionKind::Playlist, "ann"));
        assert!(!p.editable);
    }

    #[test]
    fn ids() {
        assert_eq!(raw_id("subsonic-album:x"), "x");
        assert_eq!(raw_id("subsonic:y"), "y");
        assert!(is_id("subsonic-playlist:z") && !is_id("file:///a"));
    }

    #[test]
    fn decodable_types_and_qualities() {
        assert!(decodes("FLAC") && decodes("m4a") && decodes("opus") && decodes("Opus") && !decodes("wma"));
        assert_eq!(Quality::High.transcode(), Some(("mp3", 320)));
        assert_eq!(Quality::Original.transcode(), None);
    }

    #[test]
    fn config_needs_url_and_user_or_key() {
        let mut c = Config { enabled: true, url: "http://h".into(), ..Default::default() };
        assert!(!c.configured());
        c.user = "ann".into();
        assert!(c.configured());
        assert_eq!(c.account(), "ann@http://h");
        c.api_key = true;
        c.user.clear();
        assert!(c.configured());
        assert_eq!(c.account(), "apikey@http://h");
    }
}
