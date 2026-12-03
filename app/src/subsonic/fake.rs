//! A tiny fake Subsonic server for tests: HTTP/1.1 on 127.0.0.1 (never the network), canned
//! JSON answers, and `stream` serving a WAV with byte ranges. Checks the token like a real
//! server (password "sesame").
//!
//! `stream` behaves like Navidrome: `format=raw` (or none, or the file's own `wav`) is the file
//! with ranges (206, a length); any other format is a "transcode": 200, no length, no ranges
//! (`Accept-Ranges: none`), closed at the end, starting at `timeOffset` seconds. The song `s404`
//! is missing (Subsonic error 70). Switches on `Fake` make it misbehave: `drops` connections cut
//! after `cut_after` bytes, `delay_ms` before the first byte, `down` (every connection closed),
//! and act like Navidrome's other answers to a transcode: `passthrough` (the file itself,
//! `timeOffset` ignored) or `kept` (a conversion from the offset, with a length and ranges).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

pub const PASSWORD: &str = "sesame";

pub struct Fake {
    pub url: String,
    /// Requests seen, as "endpoint" or "stream bytes=N-".
    pub log: Arc<Mutex<Vec<String>>>,
    pub streams: Arc<AtomicUsize>,
    pub faults: Arc<Faults>,
}

/// See the module docs.
#[derive(Default)]
pub struct Faults {
    /// The next this many stream answers are cut after `cut_after` body bytes.
    pub drops: AtomicUsize,
    pub cut_after: AtomicUsize,
    pub delay_ms: AtomicUsize,
    pub down: std::sync::atomic::AtomicBool,
    pub passthrough: std::sync::atomic::AtomicBool,
    pub kept: std::sync::atomic::AtomicBool,
}

/// A WAV header for `bytes` of 8 kHz mono 16-bit data.
fn wav_header(bytes: u32) -> Vec<u8> {
    let mut v = wav(0);
    v[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    v[40..44].copy_from_slice(&bytes.to_le_bytes());
    v
}

fn ok(extra: Value) -> Value {
    let mut r = json!({"status": "ok", "version": "1.16.1", "type": "fake", "serverVersion": "1.0", "openSubsonic": true});
    if let (Some(o), Some(e)) = (r.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    json!({ "subsonic-response": r })
}

fn failed(code: u32, message: &str) -> Value {
    json!({"subsonic-response": {"status": "failed", "version": "1.16.1", "error": {"code": code, "message": message}}})
}

/// A WAV of `secs` seconds of a 440 Hz tone, 8 kHz mono 16-bit.
pub fn wav(secs: u32) -> Vec<u8> {
    let rate = 8000u32;
    let n = rate * secs;
    let mut v = Vec::with_capacity(44 + n as usize * 2);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + n * 2).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(n * 2).to_le_bytes());
    for i in 0..n {
        let x = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 8000.0) as i16;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v
}

fn song(id: &str, title: &str, album: &str, album_id: &str, track: u32) -> Value {
    json!({"id": id, "title": title, "album": album, "albumId": album_id, "artist": "Ann", "artistId": "ar1", "track": track,
           "duration": 20, "suffix": "wav", "coverArt": format!("al-{album_id}")})
}

fn answer(endpoint: &str, q: &HashMap<String, String>) -> Value {
    let page = |k: &str| q.get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    match endpoint {
        "ping" | "star" | "unstar" | "scrobble" => ok(json!({})),
        "getLicense" => ok(json!({"license": {"valid": true}})),
        "getOpenSubsonicExtensions" => ok(json!({"openSubsonicExtensions": [{"name": "apiKeyAuthentication", "versions": [1]}, {"name": "transcodeOffset", "versions": [1]}, {"name": "songLyrics", "versions": [1]}]})),
        "getScanStatus" => ok(json!({"scanStatus": {"scanning": false, "count": 3, "lastScan": "2026-12-01T00:00:00Z"}})),
        "getArtists" => ok(json!({"artists": {"lastModified": 1000, "index": [{"name": "A", "artist": [{"id": "ar1", "name": "Ann", "albumCount": 2}]}]}})),
        "getAlbumList2" if page("offset") > 0 => ok(json!({"albumList2": {}})),
        "getAlbumList2" => ok(json!({"albumList2": {"album": [
            {"id": "al1", "name": "One", "artist": "Ann", "artistId": "ar1", "songCount": 2},
            {"id": "al2", "name": "Two", "artist": "Ann", "artistId": "ar1", "songCount": 1}]}})),
        "search3" if page("songOffset") > 0 => ok(json!({"searchResult3": {}})),
        "search3" => ok(json!({"searchResult3": {"song": [song("s3", "C", "Two", "al2", 1), song("s1", "A", "One", "al1", 1), song("s2", "B", "One", "al1", 2)]}})),
        "getAlbum" => ok(json!({"album": {"id": "al1", "name": "One", "artist": "Ann", "song": [song("s1", "A", "One", "al1", 1)]}})),
        "getPlaylists" => ok(json!({"playlists": {"playlist": [{"id": "p1", "name": "Mix", "owner": "ann", "songCount": 2}]}})),
        "getPlaylist" => ok(json!({"playlist": {"id": "p1", "name": "Mix", "entry": [song("s2", "B", "One", "al1", 2), song("s1", "A", "One", "al1", 1)]}})),
        "getStarred2" => ok(json!({"starred2": {"song": [song("s2", "B", "One", "al1", 2)]}})),
        // s1 has synced lyrics on the server; the others have none. s404 isn't on the server.
        "getLyricsBySongId" if q.get("id").is_some_and(|i| i == "s404") => failed(70, "data not found"),
        "getLyricsBySongId" if q.get("id").is_some_and(|i| i == "s1") => ok(json!({"lyricsList": {"structuredLyrics": [
            {"lang": "xxx", "synced": true, "offset": 0, "line": [{"start": 1000, "value": "From the server"}, {"start": 4000, "value": "Line two"}]}]}})),
        "getLyricsBySongId" => ok(json!({"lyricsList": {}})),
        "getLyrics" if q.get("title").is_some_and(|t| t == "A") => ok(json!({"lyrics": {"artist": "Ann", "title": "A", "value": "Plain from the server"}})),
        "getLyrics" => ok(json!({"lyrics": {}})),
        _ => failed(70, "no such endpoint"),
    }
}

fn query(path: &str) -> (String, HashMap<String, String>) {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    let endpoint = p.rsplit('/').next().unwrap_or("").to_string();
    let decode = |s: &str| {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    let map = q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
    (endpoint, map)
}

fn authed(q: &HashMap<String, String>) -> bool {
    if let Some(k) = q.get("apiKey") {
        return k == "good-key";
    }
    match (q.get("t"), q.get("s")) {
        (Some(t), Some(s)) => *t == super::client::md5_hex(&format!("{PASSWORD}{s}")),
        _ => false,
    }
}

/// The song `sopus`'s file: 3 s of Ogg Opus (see `local::opus`).
pub const OPUS: &[u8] = include_bytes!("../../fixtures/audio/tone-gap-tone.opus");

fn serve(mut c: TcpStream, audio: &[u8], log: &Mutex<Vec<String>>, streams: &AtomicUsize, faults: &Faults) {
    let mut r = BufReader::new(c.try_clone().expect("clone"));
    loop {
        if faults.down.load(Ordering::SeqCst) {
            return;
        }
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut range: Option<u64> = None;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                break;
            }
            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                range = v.trim().trim_end_matches('-').parse().ok();
            }
        }
        let (endpoint, q) = query(&path);
        let write = |c: &mut TcpStream, status: &str, headers: &str, body: &[u8]| {
            let head = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n", body.len());
            c.write_all(head.as_bytes()).and_then(|_| c.write_all(body))
        };
        let res = if !authed(&q) {
            log.lock().unwrap().push(format!("{endpoint} refused"));
            write(&mut c, "200 OK", "Content-Type: application/json\r\n", failed(40, "Wrong username or password").to_string().as_bytes())
        } else if (endpoint == "stream" || endpoint == "download") && q.get("id").is_some_and(|id| id == "s404") {
            log.lock().unwrap().push(format!("{endpoint} missing"));
            write(&mut c, "200 OK", "Content-Type: application/json\r\n", failed(70, "Song not found").to_string().as_bytes())
        } else if endpoint == "stream" || endpoint == "download" {
            streams.fetch_add(1, Ordering::SeqCst);
            let format = q.get("format").map_or("", |s| s.as_str()).to_string();
            let offset: u32 = q.get("timeOffset").and_then(|v| v.parse().ok()).unwrap_or(0);
            let transcode = !matches!(format.as_str(), "" | "raw" | "wav") && endpoint == "stream" && !faults.passthrough.load(Ordering::SeqCst);
            let delay = faults.delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay as u64));
            }
            let left = faults.drops.load(Ordering::SeqCst);
            let cut = left > 0 && faults.drops.compare_exchange(left, left - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok();
            let limit = if cut { faults.cut_after.load(Ordering::SeqCst) } else { usize::MAX };
            if transcode && faults.kept.load(Ordering::SeqCst) {
                log.lock().unwrap().push(format!("{endpoint} kept format={format} timeOffset={offset}"));
                let data = &audio[44..];
                let skip = (offset as usize * 16000).min(data.len());
                let mut kept = wav_header((data.len() - skip) as u32);
                kept.extend_from_slice(&data[skip..]);
                let from = range.unwrap_or(0).min(kept.len() as u64);
                let cr = format!("Content-Type: audio/mpeg\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {from}-{}/{}\r\n", kept.len() - 1, kept.len());
                let res = write(&mut c, if range.is_some() { "206 Partial Content" } else { "200 OK" }, &cr, &kept[from as usize..]);
                if res.is_err() {
                    return;
                }
                continue;
            }
            if transcode {
                log.lock().unwrap().push(format!("{endpoint} transcode format={format} timeOffset={offset}"));
                // From `offset` seconds: a new header, the rest of the samples, no length.
                let data = &audio[44..];
                let skip = (offset as usize * 16000).min(data.len());
                let mut body = wav_header((data.len() - skip) as u32);
                body.extend_from_slice(&data[skip..]);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n";
                let _ = c.write_all(head.as_bytes()).and_then(|_| c.write_all(&body[..body.len().min(limit)]));
                return;
            }
            // `sopus`: an Ogg Opus original (served as Navidrome does, `audio/ogg`).
            let (audio, ctype) = if q.get("id").is_some_and(|id| id == "sopus") { (OPUS, "audio/ogg") } else { (audio, "audio/wav") };
            let from = range.unwrap_or(0).min(audio.len() as u64);
            log.lock().unwrap().push(format!("{endpoint} bytes={from}- format={format}"));
            let body = &audio[from as usize..];
            let cr = format!("Content-Type: {ctype}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {from}-{}/{}\r\n", audio.len().saturating_sub(1), audio.len());
            if cut {
                // The whole length announced, part of it sent, then the connection is gone.
                let head = format!("HTTP/1.1 206 Partial Content\r\n{cr}Content-Length: {}\r\n\r\n", body.len());
                let _ = c.write_all(head.as_bytes()).and_then(|_| c.write_all(&body[..body.len().min(limit)]));
                return;
            }
            write(&mut c, if range.is_some() { "206 Partial Content" } else { "200 OK" }, &cr, body)
        } else {
            log.lock().unwrap().push(endpoint.clone());
            write(&mut c, "200 OK", "Content-Type: application/json\r\n", answer(&endpoint, &q).to_string().as_bytes())
        };
        if res.is_err() {
            return;
        }
    }
}

/// Starts the server on a free port; it lives as long as the test process.
pub fn start() -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
    let url = format!("http://{}", l.local_addr().expect("addr"));
    let log = Arc::new(Mutex::new(Vec::new()));
    let streams = Arc::new(AtomicUsize::new(0));
    let faults = Arc::new(Faults::default());
    let (l2, s2, f2) = (log.clone(), streams.clone(), faults.clone());
    let audio = Arc::new(wav(20));
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let (log, streams, audio, faults) = (l2.clone(), s2.clone(), audio.clone(), f2.clone());
            std::thread::spawn(move || serve(c, &audio, &log, &streams, &faults));
        }
    });
    Fake { url, log, streams, faults }
}

#[cfg(test)]
mod tests {
    use super::super::library;
    use super::super::stream::{HttpSource, HttpStream};
    use super::*;
    use crate::subsonic::{Auth, Client};

    fn client(f: &Fake, password: &str) -> Client {
        Client::new(&f.url, Auth::Password { user: "ann".into(), password: password.into() })
    }

    #[test]
    fn lyrics_come_from_the_server_synced_or_plain() {
        let f = start();
        let c = client(&f, PASSWORD);
        assert!(c.test().unwrap().song_lyrics);
        let l = c.lyrics("subsonic:s1", "Ann", "A", true).unwrap().unwrap();
        assert!(l.synced);
        assert_eq!(l.lines.iter().map(|l| (l.start, l.text.as_str())).collect::<Vec<_>>(), [(1.0, "From the server"), (4.0, "Line two")]);
        assert_eq!(c.lyrics("subsonic:s2", "Ann", "B", true).unwrap(), None);
        assert_eq!(c.lyrics("subsonic:s404", "Ann", "X", true).unwrap(), None, "a song gone from the server has none");
        let plain = c.lyrics("subsonic:s1", "Ann", "A", false).unwrap().unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines[0].text, "Plain from the server");
        assert!(f.log.lock().unwrap().iter().any(|e| e == "getLyricsBySongId"));
    }

    #[test]
    fn test_connection_reads_the_server() {
        let f = start();
        let info = client(&f, PASSWORD).test().unwrap();
        assert!(info.open_subsonic && info.api_key_auth && info.transcode_offset && info.license_valid);
        let key = Client::new(&f.url, Auth::ApiKey("good-key".into())).test();
        assert!(key.is_ok());
    }

    #[test]
    fn a_wrong_password_or_key_says_so() {
        let f = start();
        let e = client(&f, "nope").test().unwrap_err();
        assert_eq!(e.to_string(), "Wrong username or password");
        assert!(Client::new(&f.url, Auth::ApiKey("bad".into())).test().unwrap_err().is_auth());
    }

    #[test]
    fn a_server_that_is_down_is_a_network_error() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let e = Client::new(&url, Auth::ApiKey("k".into())).test().unwrap_err();
        assert!(e.is_network(), "{e:?}");
    }

    #[test]
    fn sync_reads_everything_then_only_playlists_and_stars() {
        let f = start();
        let c = client(&f, PASSWORD);
        let (lib, how) = library::sync(&c, "o", &library::Library::default(), &|_| {}).unwrap();
        assert_eq!(how, library::Synced::Full);
        assert_eq!((lib.artists.len(), lib.albums.len(), lib.songs.len(), lib.playlists.len()), (1, 2, 3, 1));
        // In album order, then track order.
        assert_eq!(lib.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
        assert!(lib.starred.contains("subsonic:s2"));
        assert_eq!(lib.extras["subsonic:s1"].suffix, "wav");
        assert_eq!(lib.album_songs("subsonic-album:al1").len(), 2);
        f.log.lock().unwrap().clear();
        let (again, how) = library::sync(&c, "o", &lib, &|_| {}).unwrap();
        assert_eq!(how, library::Synced::Light);
        assert_eq!(again.songs, lib.songs);
        let log = f.log.lock().unwrap().clone();
        assert!(!log.iter().any(|e| e == "search3" || e == "getAlbumList2"), "{log:?}");
        let (p, _) = library::playlist_detail(&c, "subsonic-playlist:p1").unwrap();
        assert_eq!(p.tracks.len(), 2);
    }

    #[test]
    fn a_stream_decodes_and_seeks_with_ranges() {
        use rodio::Source;
        let f = start();
        let c = client(&f, PASSWORD);
        let url = c.url("stream", &[("id", "s1".into()), ("format", "raw".into())]);
        let s = HttpStream::open(std::sync::Arc::new(HttpSource { agent: c.stream_agent().clone(), url })).unwrap();
        assert!(s.seekable());
        let len = s.len();
        let mut d = rodio::Decoder::builder().with_data(s).with_seekable(true).with_byte_len(len.unwrap()).with_hint("wav").build().unwrap();
        assert_eq!(d.sample_rate(), 8000);
        assert!(d.by_ref().take(800).count() == 800);
        d.try_seek(std::time::Duration::from_secs(15)).unwrap();
        let rest = d.count();
        // About five seconds left at 8 kHz.
        assert!((35_000..=45_000).contains(&rest), "{rest}");
        let log = f.log.lock().unwrap().clone();
        assert!(log.iter().any(|e| e.starts_with("stream bytes=0-")), "{log:?}");
    }

    #[test]
    fn the_player_opens_a_remote_song_in_each_quality() {
        let f = start();
        let r = super::super::play::Remote {
            client: std::sync::Arc::new(client(&f, PASSWORD)),
            id: "s1".into(),
            extra: Some(super::super::Extra { suffix: "wav".into(), rg: None, size: 0 }),
            quality: super::super::Quality::Original,
            time_offset: true,
        };
        let o = r.open(0.0, false).unwrap();
        assert!(!o.transcoded && o.hint.as_deref() == Some("wav"));
        let bad = super::super::play::Remote { client: std::sync::Arc::new(client(&f, "nope")), ..r.clone() };
        assert_eq!(bad.open(0.0, false).err().unwrap(), "Wrong username or password");
        let high = super::super::play::Remote { quality: super::super::Quality::High, ..r.clone() };
        let o = high.open(12.0, false).unwrap();
        assert!(o.transcoded && o.starts_at == 12.0 && !o.stream.seekable());
        assert_eq!(o.hint.as_deref(), Some("mp3"), "from the Content-Type");
        let log = f.log.lock().unwrap().clone();
        assert!(log.iter().any(|e| e == "stream transcode format=mp3 timeOffset=12"), "{log:?}");
        // The server sends the file itself for the transcode (already small enough): played as
        // an original, from 0, whatever `timeOffset` said; told by its size.
        let sized = super::super::play::Remote {
            extra: Some(super::super::Extra { suffix: "wav".into(), rg: None, size: wav(20).len() as u64 }),
            ..high.clone()
        };
        f.faults.passthrough.store(true, Ordering::SeqCst);
        let o = sized.open(12.0, false).unwrap();
        assert!(!o.transcoded && o.starts_at == 0.0, "the file, from 0");
        f.faults.passthrough.store(false, Ordering::SeqCst);
        // A conversion the server kept from an earlier play: a length and ranges, but it starts
        // at the offset, so it is opened again to seek.
        f.faults.kept.store(true, Ordering::SeqCst);
        let o = sized.open(12.0, false).unwrap();
        assert!(o.stream.seekable() && o.transcoded && o.starts_at == 12.0);
        // …and a whole one kept from 0 seeks by bytes.
        let o = sized.open(0.0, false).unwrap();
        assert!(!o.transcoded && o.starts_at == 0.0);
        f.faults.kept.store(false, Ordering::SeqCst);
        // A song gone from the server.
        let gone = super::super::play::Remote { id: "s404".into(), ..r };
        assert_eq!(gone.open(0.0, false).err().unwrap(), "Not found on the server: Song not found");
    }

    #[test]
    fn a_cut_connection_is_opened_again_from_where_it_stopped() {
        use std::io::Read;
        let f = start();
        let c = client(&f, PASSWORD);
        f.faults.cut_after.store(100_000, Ordering::SeqCst);
        f.faults.drops.store(2, Ordering::SeqCst);
        let url = c.url("stream", &[("id", "s1".into()), ("format", "raw".into())]);
        let mut s = HttpStream::open(std::sync::Arc::new(HttpSource { agent: c.stream_agent().clone(), url })).unwrap();
        let health = s.health();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        assert_eq!(all, wav(20), "every byte, in order, across the cuts");
        assert!(health.error().is_none());
        let log = f.log.lock().unwrap().clone();
        assert!(log.iter().any(|e| e == "stream bytes=100000- format=raw"), "{log:?}");
        assert!(log.iter().any(|e| e == "stream bytes=200000- format=raw"), "{log:?}");
    }

    #[test]
    fn a_cut_transcode_fails_with_the_reason() {
        use std::io::Read;
        let f = start();
        let c = client(&f, PASSWORD);
        f.faults.cut_after.store(50_000, Ordering::SeqCst);
        f.faults.drops.store(1, Ordering::SeqCst);
        let url = c.url("stream", &[("id", "s1".into()), ("format", "mp3".into())]);
        let mut s = HttpStream::open(std::sync::Arc::new(HttpSource { agent: c.stream_agent().clone(), url })).unwrap();
        let health = s.health();
        let mut all = Vec::new();
        // A body closed without a length can't be told from its end by the stream itself; the
        // player sees a song shorter than it is. A reset connection is an error, though.
        let _ = s.read_to_end(&mut all);
        assert_eq!(all.len(), 50_000);
        assert!(health.error().is_none() || health.error().unwrap().starts_with("Couldn't reach the server"));
    }

    #[test]
    fn a_server_that_is_down_fails_the_stream_as_a_server_problem() {
        let f = start();
        let c = client(&f, PASSWORD);
        f.faults.down.store(true, Ordering::SeqCst);
        let url = c.url("stream", &[("id", "s1".into()), ("format", "raw".into())]);
        let e = HttpStream::open(std::sync::Arc::new(HttpSource { agent: c.stream_agent().clone(), url })).err().unwrap();
        assert!(super::super::play::server_wide(&e), "{e}");
    }
}
