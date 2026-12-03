//! Music folder scanner and the on-disk index. CONTRACT (owned by the main session; the bodies
//! are the local-files agent's job):
//!
//! - `scan` walks every folder recursively (no hidden entries, symlinked dirs not followed),
//!   keeps files with an audio extension we can play (flac, mp3, m4a, aac, alac, ogg/oga, wav),
//!   and reads tags + duration with lofty. A file whose path, mtime and size match an entry of
//!   `previous` reuses it without opening the file, so a rescan of an unchanged library only
//!   stats files.
//! - Covers: a song's own: the embedded front cover (from any of the file's tags), else
//!   `cover|folder|front|album.(jpg|jpeg|png)` beside the file, else in the folder above when the
//!   file sits in a disc folder (`CD1`, `Disc 2`). Each folder is looked at once per scan. One
//!   thumbnail per real album (max 600 px, JPEG) in `art_dir`, named by a hash of album artist +
//!   album, shared by its songs. A song without a real album (no album tag, none read from the
//!   names; the folder's name stands in for one) has its own art or its folder's image and never
//!   another song's embedded art. `LocalTrack::cover` is that file's path.
//! - Missing tags fall back to what the file name and folders say (`names`, marked in
//!   `LocalTrack::guessed`): `Artist - Title`, `NN - Title`, `Artist/Album/NN Title`. Else title →
//!   file stem, artist → "Unknown Artist", album → folder name (none for a file directly in a
//!   music folder: "Music" is no album).
//!   Track and disc numbers read the leading number (`3/12`, `03 of 12`); a compilation flag
//!   (`TCMP`, `cpil`, `COMPILATION`) without an album artist makes it "Various Artists".
//! - A music folder that can't be read (an unmounted drive, a network share that's away) keeps
//!   its entries of `previous` as they were, so its songs, their stars and playlist places stay
//!   put (nothing is relinked to a copy elsewhere) and nothing is read again when it's back.
//!   `offline_roots` names those folders (Settings says "Not connected").
//! - Runs on a background thread; `progress(done)` is called every 100 files or so.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::{Accessor, ItemKey, Tag};

use serde::{Deserialize, Serialize};

use crate::models::{Guessed, Song};

use super::names;

/// One audio file in the index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalTrack {
    /// Absolute path.
    pub path: PathBuf,
    /// Seconds since the epoch.
    pub mtime: u64,
    pub size: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// `album` is the folder's name, the file having no album tag.
    #[serde(default)]
    pub album_fallback: bool,
    /// Fields read from the file name and folders, the tag being missing (`names`).
    #[serde(default, skip_serializing_if = "Guessed::is_none")]
    pub guessed: Guessed,
    /// Album artist when tagged (else the artist, or "Various Artists" for a compilation).
    pub album_artist: String,
    /// `album_artist` came from an album artist tag (or the compilation flag), not the artist.
    #[serde(default)]
    pub album_artist_tagged: bool,
    /// Flagged as a compilation (`TCMP`, `cpil`, `COMPILATION`).
    #[serde(default)]
    pub compilation: bool,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<String>,
    pub genre: Option<String>,
    /// Seconds.
    pub duration: f64,
    /// Thumbnail path in `art_dir`, when the file or its folder has a cover.
    pub cover: Option<PathBuf>,
}

impl LocalTrack {
    /// The `Song` the rest of the app uses: id `file://<path>`, artwork `file://<cover>`
    /// (template without `{w}`, so every size is the same file), `playable: true`.
    pub fn to_song(&self) -> Song {
        Song {
            // Only a tagged album artist (or a compilation's "Various Artists") says more than the artist.
            album_artist: (self.album_artist_tagged && self.album_artist != self.artist).then(|| self.album_artist.clone()),
            id: Song::local_id(&self.path),
            catalog_id: None,
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            album_is_fallback: self.album_fallback,
            guessed: self.guessed,
            duration: self.duration,
            track_number: self.track,
            disc_number: self.disc,
            explicit: false,
            artwork: self.cover.as_ref().map(|c| crate::models::Artwork { template: format!("file://{}", c.display()), bg: None }),
            playable: true,
            genre: self.genre.clone(),
            year: self.year.clone(),
            album_id: None,
            artists: Vec::new(),
        }
    }
}

/// `$XDG_CACHE_HOME/uzumaki/local_index.json`.
pub fn index_path() -> PathBuf {
    super::cache_base().join("local_index.json")
}

/// `$XDG_CACHE_HOME/uzumaki/local_art/`.
pub fn art_dir() -> PathBuf {
    super::cache_base().join("local_art")
}

/// Version of the index file; another version reads as empty (a rescan rebuilds it).
const INDEX_VERSION: u32 = 5;

/// The album artist of a compilation without an album artist tag.
pub const VARIOUS_ARTISTS: &str = "Various Artists";

/// Longest side of a cover thumbnail, pixels.
const COVER_MAX: u32 = 600;

/// Extensions we can play (lowercase). Opus (`.opus`, or inside `.ogg`/`.oga`) through `opus`.
const EXTENSIONS: &[&str] = &["flac", "mp3", "m4a", "mp4", "aac", "alac", "ogg", "oga", "opus", "wav"];

/// Cover file names (without extension) looked for beside the audio files.
const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album"];
const COVER_EXTS: &[&str] = &["jpg", "jpeg", "png"];

#[derive(Serialize)]
struct IndexOut<'a> {
    version: u32,
    tracks: &'a [LocalTrack],
}

#[derive(Deserialize)]
struct IndexIn {
    version: u32,
    tracks: Vec<LocalTrack>,
}

/// Reads the index; empty when missing, unreadable or of another version.
pub fn load_index(path: &Path) -> Vec<LocalTrack> {
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    match serde_json::from_slice::<IndexIn>(&bytes) {
        Ok(i) if i.version == INDEX_VERSION => i.tracks,
        _ => Vec::new(),
    }
}

/// Writes the index atomically (temp file + rename).
pub fn save_index(path: &Path, tracks: &[LocalTrack]) {
    let Ok(json) = serde_json::to_vec(&IndexOut { version: INDEX_VERSION, tracks }) else { return };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if fs::write(&tmp, json).is_err() || fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// Scans `folders` (see the module docs). Tracks come back sorted for display: album artist,
/// album, disc, track number, then title (case-insensitive). Files without a disc number sort
/// as disc 0 and files without a track number after the numbered ones.
pub fn scan(folders: &[PathBuf], previous: &[LocalTrack], art_dir: &Path, mut progress: impl FnMut(usize)) -> Vec<LocalTrack> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut offline: Vec<PathBuf> = Vec::new();
    for folder in folders {
        let root = std::path::absolute(folder).unwrap_or_else(|_| folder.clone());
        if fs::read_dir(&root).is_err() {
            offline.push(root);
            continue;
        }
        walk(&root, &mut files, &mut seen);
    }

    let roots: Vec<PathBuf> = folders.iter().map(|f| std::path::absolute(f).unwrap_or_else(|_| f.clone())).collect();
    let prev: HashMap<&Path, &LocalTrack> = previous.iter().map(|t| (t.path.as_path(), t)).collect();
    // Thumbnails of this scan by file stem (the album hash), shared by all tracks of the album.
    let mut covers = Covers::default();
    let mut tracks = Vec::with_capacity(files.len());
    for (n, (path, mtime, size)) in files.into_iter().enumerate() {
        let reused = prev
            .get(path.as_path())
            .filter(|p| p.mtime == mtime && p.size == size && p.cover.as_ref().is_none_or(|c| c.exists()))
            .map(|p| (*p).clone());
        let track = match reused {
            Some(t) => {
                if let Some(c) = &t.cover {
                    if let Some(stem) = c.file_stem().and_then(|s| s.to_str()) {
                        covers.thumbs.entry(stem.to_string()).or_insert_with(|| c.clone());
                    }
                }
                t
            }
            None => {
                // The music folder it was found in (the longest, when one holds another).
                let root = roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len());
                read_track(&path, mtime, size, root.map(PathBuf::as_path), art_dir, &mut covers)
            }
        };
        tracks.push(track);
        if (n + 1) % 100 == 0 {
            progress(n + 1);
        }
    }
    // An unreachable music folder's songs stay as the last scan found them.
    for t in previous {
        if offline.iter().any(|r| t.path.starts_with(r)) && seen.insert(t.path.clone()) {
            tracks.push(t.clone());
        }
    }
    progress(tracks.len());

    // A track without a cover of its own takes its album's thumbnail when another track of the
    // same real album made one (never across songs that only share a folder).
    for t in &mut tracks {
        if t.cover.is_none() && !t.album_fallback {
            let key = album_key(t);
            if let Some(c) = covers.thumbs.get(&key) {
                t.cover = Some(c.clone());
            }
        }
    }

    tracks.sort_by(|a, b| {
        let key = |t: &LocalTrack| (t.album_artist.to_lowercase(), t.album.to_lowercase(), t.disc.unwrap_or(0), t.track.unwrap_or(u32::MAX), t.title.to_lowercase());
        key(a).cmp(&key(b)).then_with(|| a.path.cmp(&b.path))
    });
    tracks
}

/// The music folders that can't be read now (see the module docs).
pub fn offline_roots(folders: &[PathBuf]) -> Vec<PathBuf> {
    folders.iter().filter(|f| fs::read_dir(f).is_err()).cloned().collect()
}

/// Collects audio files below `dir`: (path, mtime seconds, size).
fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, u64)>, seen: &mut HashSet<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        // Windows: hidden and system entries (Explorer's own, `$RECYCLE.BIN`, a hidden folder).
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
            if entry.metadata().is_ok_and(|m| m.file_attributes() & HIDDEN_OR_SYSTEM != 0) {
                continue;
            }
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if !is_music_app_library(&path) {
                walk(&path, out, seen);
            }
            continue;
        }
        // A symlink to a file counts, a symlink to a directory doesn't.
        let Ok(meta) = (if ft.is_symlink() { fs::metadata(&path) } else { entry.metadata() }) else { continue };
        if !meta.is_file() || !has_audio_extension(&path) {
            continue;
        }
        let mtime = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        if seen.insert(path.clone()) {
            out.push((path, mtime, meta.len()));
        }
    }
}

/// macOS: `~/Music/Music`, the Music app's own library, is left out when `~/Music` is scanned
/// (it holds the Music app's copies; chosen as a folder itself, it is scanned).
fn is_music_app_library(dir: &Path) -> bool {
    cfg!(target_os = "macos")
        && std::env::var_os("HOME").is_some_and(|h| dir == Path::new(&h).join("Music/Music"))
}

fn has_audio_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// What a scan learnt about covers: thumbnails by album hash, and each folder's cover file.
#[derive(Default)]
struct Covers {
    thumbs: HashMap<String, PathBuf>,
    /// A folder's cover picture (None: it has none), so each folder is listed once per scan.
    folders: HashMap<PathBuf, Option<PathBuf>>,
}

/// The leading number of a track or disc tag: "3", "03/12", "3 of 12". None for 0 or no digits.
fn leading_number(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|&n| n > 0)
}

/// A flag tag: "1", "true", "yes".
fn flag(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

fn clean(s: Option<impl AsRef<str>>) -> Option<String> {
    s.map(|s| s.as_ref().trim().to_string()).filter(|s| !s.is_empty())
}

/// 64-bit FNV-1a as 16 hex chars (stable across runs and Rust versions, unlike `DefaultHasher`).
pub(crate) fn hash16(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Thumbnail name of a real album: album artist + album.
fn album_key(t: &LocalTrack) -> String {
    hash16(&format!("{}\0{}", t.album_artist, t.album))
}

fn read_track(path: &Path, mtime: u64, size: u64, root: Option<&Path>, art_dir: &Path, covers: &mut Covers) -> LocalTrack {
    let tagged = lofty::read_from_path(path).ok();
    let tag: Option<&Tag> = tagged.as_ref().and_then(|f| f.primary_tag().or_else(|| f.first_tag()));
    // A value from the primary tag, else from any other tag of the file (an ID3 tag on a FLAC).
    let any = |key: ItemKey| -> Option<String> {
        let f = tagged.as_ref()?;
        tag.and_then(|t| clean(t.get_string(key))).or_else(|| f.tags().iter().find_map(|t| clean(t.get_string(key))))
    };
    let duration = tagged.as_ref().map_or(0.0, |f| f.properties().duration().as_secs_f64());

    // The folder's name stands in for a missing album, except for a file directly in a music
    // folder ("Music" is no album): that song has none.
    let folder_name = path.parent().filter(|p| root != Some(*p)).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
    let title_tag = tag.and_then(|t| clean(t.title()));
    let album_tag = tag.and_then(|t| clean(t.album()));
    let artist_tag = tag.and_then(|t| clean(t.artist()));
    let track_tag = tag.and_then(|t| t.track()).or_else(|| any(ItemKey::TrackNumber).as_deref().and_then(leading_number));
    // What the name and folders say, for what the tags don't.
    let guess = names::guess(path, root, title_tag.as_deref());
    let guessed = Guessed {
        title: title_tag.is_none(),
        artist: artist_tag.is_none() && guess.artist.is_some(),
        album: album_tag.is_none() && guess.album.is_some(),
        track: track_tag.is_none() && guess.track.is_some(),
    };
    let artist = artist_tag.or(guess.artist).unwrap_or_else(|| "Unknown Artist".into());
    let album_named = album_tag.is_some() || guessed.album;
    let compilation = any(ItemKey::FlagCompilation).is_some_and(|v| flag(&v));
    let album_artist_tag = any(ItemKey::AlbumArtist);
    let album_artist_tagged = album_artist_tag.is_some() || compilation;
    let album_artist = album_artist_tag.unwrap_or_else(|| if compilation { VARIOUS_ARTISTS.into() } else { artist.clone() });
    let year = tag.and_then(|t| {
        t.date()
            .map(|d| d.year.to_string())
            .or_else(|| clean(t.get_string(ItemKey::Year).or_else(|| t.get_string(ItemKey::RecordingDate))).map(|y| y.chars().take(4).collect()))
    });

    let own_art = || tagged.as_ref().and_then(|f| tag.and_then(embedded_cover).or_else(|| f.tags().iter().find_map(embedded_cover)));
    let mut track = LocalTrack {
        path: path.to_path_buf(),
        mtime,
        size,
        title: title_tag.unwrap_or(guess.title),
        artist,
        album: album_tag.or(guess.album).or(folder_name).unwrap_or_default(),
        album_fallback: !album_named,
        guessed,
        album_artist,
        album_artist_tagged,
        compilation,
        track: track_tag.or(guess.track),
        disc: tag.and_then(|t| t.disk()).or_else(|| any(ItemKey::DiscNumber).as_deref().and_then(leading_number)),
        year,
        genre: tag.and_then(|t| clean(t.genre())),
        duration,
        cover: None,
    };

    track.cover = if album_named {
        // A real album shares one thumbnail: the first song's own art, else the folder's image.
        let key = album_key(&track);
        match covers.thumbs.get(&key) {
            Some(c) => Some(c.clone()),
            None => {
                let thumb = art_dir.join(format!("{key}.jpg"));
                if thumb.exists() {
                    covers.thumbs.insert(key, thumb.clone());
                    Some(thumb)
                } else {
                    let data = own_art().or_else(|| folder_cover(path, &mut covers.folders).map(|(_, d)| d));
                    data.filter(|d| write_thumbnail(d, art_dir, &thumb)).map(|_| {
                        covers.thumbs.insert(key, thumb.clone());
                        thumb
                    })
                }
            }
        }
    } else {
        // No real album (none tagged, none in the names, only a folder's name or nothing): the
        // song's own art, else an image in its folder. Never another song's embedded art.
        let own = own_art().and_then(|d| {
            let thumb = art_dir.join(format!("{}.jpg", hash16(&format!("file\0{}", path.display()))));
            write_thumbnail(&d, art_dir, &thumb).then_some(thumb)
        });
        own.or_else(|| {
            let (img, data) = folder_cover(path, &mut covers.folders)?;
            let key = hash16(&format!("image\0{}", img.display()));
            if let Some(c) = covers.thumbs.get(&key) {
                return Some(c.clone());
            }
            let thumb = art_dir.join(format!("{key}.jpg"));
            (thumb.exists() || write_thumbnail(&data, art_dir, &thumb)).then(|| {
                covers.thumbs.insert(key, thumb.clone());
                thumb
            })
        })
    };
    track
}

/// The front cover bytes, else the first picture.
fn embedded_cover(tag: &Tag) -> Option<Vec<u8>> {
    let pic = tag.get_picture_type(PictureType::CoverFront).or_else(|| tag.pictures().first())?;
    Some(pic.data().to_vec())
}

/// A disc folder of a multi-disc album: "CD1", "CD 2", "Disc 1", "Disk 03" (any case).
pub(crate) fn is_disc_folder(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return false };
    let name = name.trim().to_ascii_lowercase();
    ["cd", "disc", "disk"].iter().any(|p| {
        name.strip_prefix(p).is_some_and(|rest| {
            let rest = rest.trim_start_matches([' ', '_', '-', '.']);
            !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
        })
    })
}

/// The cover picture in `dir`: `cover|folder|front|album.(jpg|jpeg|png)`, in that order of names
/// (case-insensitive). Each folder is listed once per scan (`seen`).
fn cover_in(dir: &Path, seen: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<PathBuf> {
    if let Some(found) = seen.get(dir) {
        return found.clone();
    }
    let mut found: Vec<(usize, PathBuf)> = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let (Some(stem), Some(ext)) = (p.file_stem().and_then(|s| s.to_str()), p.extension().and_then(|s| s.to_str())) else { continue };
        let (stem, ext) = (stem.to_ascii_lowercase(), ext.to_ascii_lowercase());
        if let Some(rank) = COVER_NAMES.iter().position(|n| *n == stem)
            && COVER_EXTS.contains(&ext.as_str())
            && p.is_file()
        {
            found.push((rank, p));
        }
    }
    found.sort();
    let best = found.into_iter().next().map(|(_, p)| p);
    seen.insert(dir.to_path_buf(), best.clone());
    best
}

/// The cover picture beside the file, else (in a disc folder) in the album's folder above.
fn folder_cover(file: &Path, seen: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<(PathBuf, Vec<u8>)> {
    let dir = file.parent()?;
    let pic = cover_in(dir, seen).or_else(|| dir.parent().filter(|_| is_disc_folder(dir)).and_then(|up| cover_in(up, seen)))?;
    let data = fs::read(&pic).ok()?;
    Some((pic, data))
}

/// Decodes `data`, shrinks it to at most `COVER_MAX` px and saves a JPEG at `thumb` (atomically).
fn write_thumbnail(data: &[u8], art_dir: &Path, thumb: &Path) -> bool {
    let Ok(img) = image::load_from_memory(data) else { return false };
    let img = if img.width() > COVER_MAX || img.height() > COVER_MAX {
        img.resize(COVER_MAX, COVER_MAX, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    if fs::create_dir_all(art_dir).is_err() {
        return false;
    }
    let tmp = thumb.with_extension("jpg.part");
    let ok = img.to_rgb8().save_with_format(&tmp, image::ImageFormat::Jpeg).is_ok() && fs::rename(&tmp, thumb).is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::picture::{MimeType, Picture};
    use lofty::config::WriteOptions;
    use lofty::tag::{TagExt, TagType};

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("uzumaki-scan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// 1 s of 8 kHz mono 16-bit silence.
    fn wav() -> Vec<u8> {
        let data = 16000u32;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(8000u32.to_le_bytes());
        v.extend(16000u32.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v.extend(std::iter::repeat_n(0u8, data as usize));
        v
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 40, 60]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// Writes a WAV at `path` (parents created), optionally tagged.
    fn make(path: &Path, tags: &[(&str, &str)], pic: Option<Vec<u8>>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, wav()).unwrap();
        if tags.is_empty() && pic.is_none() {
            return;
        }
        let mut tag = Tag::new(TagType::Id3v2);
        for (k, v) in tags {
            match *k {
                "title" => tag.set_title(v.to_string()),
                "artist" => tag.set_artist(v.to_string()),
                "album" => tag.set_album(v.to_string()),
                "genre" => tag.set_genre(v.to_string()),
                "track" => tag.set_track(v.parse().unwrap()),
                "disc" => tag.set_disk(v.parse().unwrap()),
                "albumartist" => {
                    tag.insert_text(ItemKey::AlbumArtist, v.to_string());
                }
                "year" => {
                    tag.insert_text(ItemKey::RecordingDate, v.to_string());
                }
                "compilation" => {
                    tag.insert_text(ItemKey::FlagCompilation, v.to_string());
                }
                _ => panic!("tag {k}"),
            }
        }
        if let Some(p) = pic {
            tag.push_picture(Picture::unchecked(p).pic_type(PictureType::CoverFront).mime_type(MimeType::Png).build());
        }
        tag.save_to_path(path, WriteOptions::default()).unwrap();
    }

    fn run(folders: &[PathBuf], prev: &[LocalTrack], art: &Path) -> Vec<LocalTrack> {
        scan(folders, prev, art, |_| {})
    }

    #[test]
    fn untagged_files_are_named_from_their_file_names_and_folders() {
        let d = tmp_dir("names");
        make(&d.join("Powerade (NOISETIME x Hähnchenteile Remix).wav"), &[], None);
        make(&d.join("BATPIIICORE - BATPIIICORE VOL.2 - 04 KRILYA.wav"), &[], None);
        make(&d.join("Daft Punk").join("Homework").join("CD1").join("07 Around the World.wav"), &[], None);
        // Tags win, field by field: the artist is missing, so the name gives it.
        make(&d.join("Ann - Real Title.wav"), &[("title", "Real Title"), ("track", "9")], None);
        // A tagged artist is never replaced.
        make(&d.join("Wrong - Real Title 2.wav"), &[("title", "Real Title 2"), ("artist", "Right")], None);
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        let by = |title: &str| t.iter().find(|t| t.title == title).unwrap_or_else(|| panic!("{title} in {:?}", t.iter().map(|t| &t.title).collect::<Vec<_>>()));

        let p = by("Powerade (NOISETIME x Hähnchenteile Remix)");
        assert_eq!((p.artist.as_str(), p.track), ("Unknown Artist", None));
        assert_eq!(p.guessed, Guessed { title: true, ..Guessed::default() });
        assert!(p.album_fallback);

        let k = by("KRILYA");
        assert_eq!((k.artist.as_str(), k.album.as_str(), k.track), ("BATPIIICORE", "BATPIIICORE VOL.2", Some(4)));
        assert_eq!(k.album_artist, "BATPIIICORE");
        assert!(!k.album_fallback && !k.album_artist_tagged);
        assert_eq!(k.guessed, Guessed { title: true, artist: true, album: true, track: true });
        let song = k.to_song();
        assert_eq!(song.guessed, k.guessed);
        assert!(!song.album_is_fallback);

        let a = by("Around the World");
        assert_eq!((a.artist.as_str(), a.album.as_str(), a.track), ("Daft Punk", "Homework", Some(7)));

        let r = by("Real Title");
        assert_eq!((r.artist.as_str(), r.track), ("Ann", Some(9)));
        assert_eq!(r.guessed, Guessed { artist: true, ..Guessed::default() });

        let w = by("Real Title 2");
        assert_eq!(w.artist, "Right");
        assert!(!w.guessed.artist);
        assert!(by("KRILYA").cover.is_none());

        // The index keeps the marks.
        let idx = d.join("index.json");
        save_index(&idx, &t);
        assert_eq!(load_index(&idx), t);
    }

    /// A music folder shaped like a real one: tagged songs with art, a song with a title and an
    /// artist but no album, and untagged downloads, all directly in it.
    #[test]
    fn a_song_without_an_album_never_borrows_another_songs_art() {
        let d = tmp_dir("noborrow");
        let art = d.join("art-dir");
        let music = d.join("Music");
        make(&music.join("11. Antarctica.wav"), &[("title", "Antarctica"), ("artist", "$uicideboy$"), ("album", "Dark Side of the Clouds"), ("track", "11")], Some(png(300, 300)));
        make(&music.join("12 Mafia.wav"), &[("title", "Mafia"), ("artist", "Dark Side € Tony Effe"), ("album", "CRACK MUSICA"), ("track", "12")], Some(png(310, 300)));
        make(&music.join("BATPIIICORE - BATPIIICORE VOL.2 - 04 KRILYA.wav"), &[("title", "KRILYA"), ("artist", "BATPIIICORE"), ("album", "BATPIIICORE VOL.2"), ("track", "4")], Some(png(320, 300)));
        make(&music.join("juice wrld - legends.wav"), &[("title", "legends :("), ("artist", "Juice WRLD")], Some(png(330, 300)));
        make(&music.join("Eruption - One Way Ticket 1978 (High Quality)-D4y_acTR0MY.wav"), &[], None);
        make(&music.join("KILL YOURSELF (PART IV)-286911839.wav"), &[], None);
        make(&music.join("Powerade (NOISETIME x Hähnchenteile Remix).wav"), &[], None);
        let t = run(std::slice::from_ref(&music), &[], &art);
        assert_eq!(t.len(), 7);
        let by = |title: &str| t.iter().find(|t| t.title == title).unwrap_or_else(|| panic!("{title} in {:?}", t.iter().map(|t| &t.title).collect::<Vec<_>>()));
        let show = |t: &LocalTrack| (t.title.clone(), t.artist.clone(), t.album.clone(), t.track, t.cover.is_some());

        // Tags win.
        assert_eq!(show(by("Antarctica")), ("Antarctica".into(), "$uicideboy$".into(), "Dark Side of the Clouds".into(), Some(11), true));
        assert_eq!(show(by("Mafia")), ("Mafia".into(), "Dark Side € Tony Effe".into(), "CRACK MUSICA".into(), Some(12), true));
        assert_eq!(show(by("KRILYA")), ("KRILYA".into(), "BATPIIICORE".into(), "BATPIIICORE VOL.2".into(), Some(4), true));
        // Title and artist, no album: not "Music"; its own art.
        let legends = by("legends :(");
        assert_eq!((legends.artist.as_str(), legends.album.as_str(), legends.album_fallback), ("Juice WRLD", "", true));
        assert!(legends.cover.is_some());
        // Untagged: named from the file name, junk off, no album, no cover (not legends').
        let e = by("One Way Ticket 1978");
        assert_eq!((e.artist.as_str(), e.album.as_str(), e.cover.as_ref()), ("Eruption", "", None));
        let k = by("KILL YOURSELF (PART IV)");
        assert_eq!((k.artist.as_str(), k.album.as_str(), k.cover.as_ref()), ("Unknown Artist", "", None));
        let p = by("Powerade (NOISETIME x Hähnchenteile Remix)");
        assert_eq!((p.artist.as_str(), p.album.as_str(), p.cover.as_ref()), ("Unknown Artist", "", None));
        // Four different covers, one each.
        let mut covers: Vec<_> = t.iter().filter_map(|t| t.cover.clone()).collect();
        covers.sort();
        covers.dedup();
        assert_eq!(covers.len(), 4);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn art_is_shared_by_real_albums_and_folder_images_but_not_by_folder_name_albums() {
        let d = tmp_dir("sharing");
        let art = d.join("art-dir");
        let music = d.join("Music");
        // A real album (tagged): the song without its own art takes the album's.
        make(&music.join("a.wav"), &[("title", "A"), ("album", "Real"), ("artist", "Ann")], Some(png(300, 300)));
        make(&music.join("b.wav"), &[("title", "B"), ("album", "Real"), ("artist", "Ann")], None);
        // A real album read from `Artist/Album/`: shared too.
        make(&music.join("Bob/Second/01 C.wav"), &[("title", "C")], Some(png(310, 300)));
        make(&music.join("Bob/Second/02 D.wav"), &[], None);
        // A folder that only gives its name: one song's art stays its own.
        make(&music.join("Rips/e.wav"), &[("title", "E")], Some(png(320, 300)));
        make(&music.join("Rips/f.wav"), &[("title", "F")], None);
        // A folder image serves the songs beside it, albums or not.
        make(&music.join("Tape/g.wav"), &[("title", "G")], None);
        make(&music.join("Tape/h.wav"), &[("title", "H")], None);
        fs::write(music.join("Tape/Cover.png"), png(200, 200)).unwrap();
        let t = run(std::slice::from_ref(&music), &[], &art);
        let c = |title: &str| t.iter().find(|t| t.title == title).unwrap_or_else(|| panic!("{title}")).cover.clone();
        assert!(c("A").is_some() && c("A") == c("B"));
        assert!(c("C").is_some() && c("C") == c("D"));
        assert!(c("E").is_some());
        assert_eq!(c("F"), None, "same folder name is not the same album");
        assert!(c("G").is_some() && c("G") == c("H"));
        assert!(c("G") != c("A"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fallbacks_without_tags() {
        let d = tmp_dir("fallback");
        make(&d.join("Some Album").join("01 song.WAV"), &[], None);
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].title.as_str(), t[0].track), ("song", Some(1)), "the number is read from the name");
        assert_eq!(t[0].artist, "Unknown Artist");
        assert!(t[0].album_fallback, "no album tag: the folder name is a stand-in");
        assert_eq!(t[0].album, "Some Album");
        assert_eq!(t[0].album_artist, "Unknown Artist");
        assert!((t[0].duration - 1.0).abs() < 0.05, "{}", t[0].duration);
        assert_eq!(t[0].cover, None);
        assert!(t[0].size > 0 && t[0].mtime > 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_tags() {
        let d = tmp_dir("tags");
        make(
            &d.join("x.wav"),
            &[("title", "Hello"), ("artist", "Me"), ("album", "Al"), ("albumartist", "Various"), ("track", "3"), ("disc", "2"), ("genre", "Pop"), ("year", "1999-05-01")],
            None,
        );
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        let t = &t[0];
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.album.as_str(), t.album_artist.as_str()), ("Hello", "Me", "Al", "Various"));
        assert_eq!((t.track, t.disc), (Some(3), Some(2)));
        assert_eq!(t.genre.as_deref(), Some("Pop"));
        assert_eq!(t.year.as_deref(), Some("1999"));
        let s = t.to_song();
        assert!(s.is_local());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn sorting() {
        let d = tmp_dir("sort");
        make(&d.join("1.wav"), &[("title", "b"), ("artist", "Zed"), ("album", "A"), ("track", "1")], None);
        make(&d.join("2.wav"), &[("title", "Z2"), ("artist", "abe"), ("album", "Y"), ("disc", "2"), ("track", "1")], None);
        make(&d.join("3.wav"), &[("title", "Z1"), ("artist", "abe"), ("album", "Y"), ("disc", "1"), ("track", "9")], None);
        make(&d.join("4.wav"), &[("title", "A0"), ("artist", "abe"), ("album", "y"), ("disc", "1"), ("track", "2")], None);
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        let titles: Vec<_> = t.iter().map(|t| t.title.as_str()).collect();
        // abe/Y/d1/t2 (A0, album "y" sorts equal to "Y" case-insensitively) < t9 < disc 2 < Zed.
        assert_eq!(titles, ["A0", "Z1", "Z2", "b"]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn skips_hidden_and_unsupported() {
        let d = tmp_dir("skip");
        make(&d.join("ok.wav"), &[], None);
        make(&d.join(".hidden.wav"), &[], None);
        make(&d.join(".hiddendir").join("a.wav"), &[], None);
        fs::write(d.join("notes.txt"), "x").unwrap();
        fs::write(d.join("song.wma"), "x").unwrap();
        fs::write(d.join("noext"), "x").unwrap();
        #[cfg(unix)]
        {
            let real = tmp_dir("skip-real");
            make(&real.join("linked.wav"), &[], None);
            std::os::unix::fs::symlink(&real, d.join("linkdir")).unwrap();
            let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
            assert_eq!(t.len(), 1, "{t:?}");
            let _ = fs::remove_dir_all(&real);
        }
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        assert_eq!(t.len(), 1);
        assert!(t[0].path.ends_with("ok.wav"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn unchanged_entries_are_reused_without_reading() {
        let d = tmp_dir("reuse");
        make(&d.join("a.wav"), &[("title", "Real")], None);
        let art = d.join("art");
        let mut first = run(std::slice::from_ref(&d), &[], &art);
        first[0].title = "Fake".into();
        let again = run(std::slice::from_ref(&d), &first, &art);
        assert_eq!(again[0].title, "Fake");
        // A changed size makes it re-read.
        first[0].size += 1;
        let again = run(std::slice::from_ref(&d), &first, &art);
        assert_eq!(again[0].title, "Real");
        // So does a changed mtime.
        first[0].size -= 1;
        first[0].mtime += 1;
        assert_eq!(run(std::slice::from_ref(&d), &first, &art)[0].title, "Real");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reuse_needs_its_cover_file() {
        let d = tmp_dir("reusecover");
        make(&d.join("a.wav"), &[("title", "Real"), ("album", "Al"), ("artist", "Me")], Some(png(50, 50)));
        let art = d.join("art");
        let mut first = run(std::slice::from_ref(&d), &[], &art);
        let cover = first[0].cover.clone().expect("cover");
        assert!(cover.exists());
        first[0].title = "Fake".into();
        assert_eq!(run(std::slice::from_ref(&d), &first, &art)[0].title, "Fake");
        fs::remove_file(&cover).unwrap();
        let again = run(std::slice::from_ref(&d), &first, &art);
        assert_eq!(again[0].title, "Real");
        assert!(again[0].cover.as_ref().unwrap().exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn embedded_cover_is_resized_and_shared_by_album() {
        let d = tmp_dir("cover");
        let art = d.join("art");
        let tags = [("album", "Al"), ("albumartist", "Me")];
        make(&d.join("a.wav"), &[tags[0], tags[1], ("title", "1")], Some(png(1200, 800)));
        make(&d.join("b.wav"), &[tags[0], tags[1], ("title", "2")], None);
        let t = run(std::slice::from_ref(&d), &[], &art);
        assert_eq!(t[0].cover, t[1].cover);
        let cover = t[0].cover.clone().expect("cover");
        assert_eq!(cover.parent().unwrap(), art);
        let name = cover.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 16 + 4);
        assert_eq!(name, format!("{}.jpg", hash16("Me\0Al")));
        let img = image::open(&cover).unwrap();
        assert_eq!((img.width(), img.height()), (600, 400));
        assert_eq!(fs::read_dir(&art).unwrap().count(), 1);
        // An existing thumbnail isn't rewritten.
        fs::write(&cover, b"marker").unwrap();
        let t = run(std::slice::from_ref(&d), &[], &art);
        assert_eq!(t[0].cover.as_ref(), Some(&cover));
        assert_eq!(fs::read(&cover).unwrap(), b"marker");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn folder_cover_fallback() {
        let d = tmp_dir("foldercover");
        let art = d.join("art");
        make(&d.join("alb").join("a.wav"), &[], None);
        fs::write(d.join("alb").join("Folder.PNG"), png(40, 40)).unwrap();
        let t = run(std::slice::from_ref(&d), &[], &art);
        let c = t[0].cover.clone().expect("cover");
        assert!(c.starts_with(&art) && c.exists());
        // The cover file isn't an audio file, and a second folder without one has no cover.
        make(&d.join("other").join("b.wav"), &[], None);
        let t = run(std::slice::from_ref(&d), &[], &art);
        assert_eq!(t.len(), 2);
        assert_eq!(t.iter().filter(|t| t.cover.is_some()).count(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_compilation_without_an_album_artist_is_by_various_artists() {
        let d = tmp_dir("compilation");
        make(&d.join("a.wav"), &[("title", "A"), ("artist", "Ann"), ("album", "Hits"), ("compilation", "1")], None);
        make(&d.join("b.wav"), &[("title", "B"), ("artist", "Bo"), ("album", "Solo")], None);
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        let a = t.iter().find(|t| t.title == "A").unwrap();
        assert!(a.compilation && a.album_artist_tagged);
        assert_eq!(a.album_artist, VARIOUS_ARTISTS);
        let b = t.iter().find(|t| t.title == "B").unwrap();
        assert!(!b.compilation && !b.album_artist_tagged);
        assert_eq!(b.album_artist, "Bo");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn numbers_and_flags_read_leniently() {
        assert_eq!(leading_number("3/12"), Some(3));
        assert_eq!(leading_number(" 03 of 12"), Some(3));
        assert_eq!(leading_number("0"), None);
        assert_eq!(leading_number("A1"), None);
        assert!(flag("1") && flag("TRUE") && !flag("0") && !flag(""));
        for yes in ["CD1", "cd 2", "Disc 1", "disk_03", "DISC-4"] {
            assert!(is_disc_folder(Path::new(yes)), "{yes}");
        }
        for no in ["CD", "Discography", "Disco 2", "1"] {
            assert!(!is_disc_folder(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_disc_folder_takes_the_cover_of_the_album_folder() {
        let d = tmp_dir("disccover");
        let art = d.join("art");
        make(&d.join("Album").join("CD1").join("a.wav"), &[("title", "A"), ("album", "Al"), ("artist", "Me")], None);
        make(&d.join("Album").join("CD2").join("b.wav"), &[("title", "B"), ("album", "Al"), ("artist", "Me")], None);
        fs::write(d.join("Album").join("front.jpeg"), {
            let img = image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]));
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
            out.into_inner()
        })
        .unwrap();
        // Not a disc folder: the folder above is not looked at.
        make(&d.join("Album").join("Bonus").join("c.wav"), &[("title", "C"), ("album", "Other"), ("artist", "Me")], None);
        let t = run(std::slice::from_ref(&d), &[], &art);
        let cover = |title: &str| t.iter().find(|t| t.title == title).unwrap().cover.clone();
        assert!(cover("A").is_some());
        assert_eq!(cover("A"), cover("B"));
        assert_eq!(cover("C"), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_file_still_gets_an_entry() {
        let d = tmp_dir("broken");
        fs::write(d.join("junk.mp3"), b"not audio").unwrap();
        let t = run(std::slice::from_ref(&d), &[], &d.join("art"));
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].title, "junk");
        assert_eq!(t[0].duration, 0.0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unreachable_music_folder_keeps_its_songs() {
        let d = tmp_dir("offline");
        let (drive, home) = (d.join("drive"), d.join("home"));
        make(&drive.join("a.wav"), &[("title", "On the drive")], None);
        make(&home.join("b.wav"), &[("title", "At home")], None);
        let folders = [drive.clone(), home.clone()];
        let art = d.join("art");
        let first = run(&folders, &[], &art);
        assert_eq!(first.len(), 2);
        assert!(offline_roots(&folders).is_empty());
        // The drive is unplugged: its song stays as it was, the other folder is scanned.
        fs::rename(&drive, d.join("away")).unwrap();
        assert_eq!(offline_roots(&folders), [drive.clone()]);
        let again = run(&folders, &first, &art);
        assert_eq!(again, first);
        // A file gone from a folder that is there does leave.
        fs::remove_file(home.join("b.wav")).unwrap();
        let again = run(&folders, &first, &art);
        assert_eq!(again.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["On the drive"]);
        let _ = fs::remove_dir_all(&d);
    }

    /// Timing of a first scan and a rescan of 3000 tagged files (run by hand:
    /// `cargo test -p uzumaki scan_timing -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn scan_timing() {
        let d = tmp_dir("timing");
        for i in 0..3000 {
            let album = i / 12;
            make(
                &d.join(format!("Artist {}", album / 8)).join(format!("Album {album}")).join(format!("{i}.wav")),
                &[("title", &format!("Song {i}")), ("artist", &format!("Artist {}", album / 8)), ("album", &format!("Album {album}")), ("track", &format!("{}", i % 12 + 1))],
                None,
            );
        }
        let art = d.join("art");
        let t = std::time::Instant::now();
        let first = run(std::slice::from_ref(&d), &[], &art);
        let first_took = t.elapsed();
        let t = std::time::Instant::now();
        let again = run(std::slice::from_ref(&d), &first, &art);
        let again_took = t.elapsed();
        let t = std::time::Instant::now();
        let (songs, view) = crate::local::view::from_index(&again, std::slice::from_ref(&d));
        let derive_took = t.elapsed();
        eprintln!("3000 files: first scan {first_took:?}, rescan {again_took:?}, derive {derive_took:?} ({} songs, {} albums)", songs.len(), view.albums.len());
        assert_eq!(again, first);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn progress_is_reported() {
        let d = tmp_dir("progress");
        for i in 0..3 {
            fs::write(d.join(format!("{i}.mp3")), b"x").unwrap();
        }
        let mut calls = Vec::new();
        scan(std::slice::from_ref(&d), &[], &d.join("art"), |n| calls.push(n));
        assert_eq!(calls.last(), Some(&3));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn index_round_trip_and_version_mismatch() {
        let d = tmp_dir("index");
        let p = d.join("sub").join("idx.json");
        assert!(load_index(&p).is_empty());
        let t = vec![LocalTrack {
            path: "/m/a.flac".into(),
            mtime: 5,
            size: 6,
            title: "T".into(),
            artist: "A".into(),
            album: "B".into(),
            album_fallback: false, guessed: Default::default(),
            album_artist: "A".into(),
            album_artist_tagged: true,
            compilation: true,
            track: Some(1),
            disc: None,
            year: Some("2001".into()),
            genre: None,
            duration: 12.5,
            cover: Some("/c.jpg".into()),
        }];
        save_index(&p, &t);
        assert_eq!(load_index(&p), t);
        assert!(!d.join("sub").join("idx.json.tmp").exists());
        fs::write(&p, r#"{"version": 2, "tracks": [{"path": "/m/a.flac"}]}"#).unwrap();
        assert!(load_index(&p).is_empty(), "an older index is read again from the files");
        fs::write(&p, r#"{"version": 3, "tracks": [{"bogus": 1}]}"#).unwrap();
        assert!(load_index(&p).is_empty());
        fs::write(&p, "garbage").unwrap();
        assert!(load_index(&p).is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
