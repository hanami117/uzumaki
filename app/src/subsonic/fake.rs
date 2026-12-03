//! A tiny fake Subsonic server for tests: HTTP/1.1 on 127.0.0.1 (never the network), canned
//! JSON answers, and `stream` serving a WAV with byte ranges. Checks the token like a real
//! server (password "sesame").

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
        "getOpenSubsonicExtensions" => ok(json!({"openSubsonicExtensions": [{"name": "apiKeyAuthentication", "versions": [1]}, {"name": "transcodeOffset", "versions": [1]}]})),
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

fn serve(mut c: TcpStream, audio: &[u8], log: &Mutex<Vec<String>>, streams: &AtomicUsize) {
    let mut r = BufReader::new(c.try_clone().expect("clone"));
    loop {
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
        } else if endpoint == "stream" || endpoint == "download" {
            streams.fetch_add(1, Ordering::SeqCst);
            let from = range.unwrap_or(0).min(audio.len() as u64);
            log.lock().unwrap().push(format!("{endpoint} bytes={from}- format={}", q.get("format").map_or("", |s| s.as_str())));
            let body = &audio[from as usize..];
            let cr = format!("Content-Type: audio/wav\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {from}-{}/{}\r\n", audio.len().saturating_sub(1), audio.len());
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
    let (l2, s2) = (log.clone(), streams.clone());
    let audio = Arc::new(wav(20));
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let (log, streams, audio) = (l2.clone(), s2.clone(), audio.clone());
            std::thread::spawn(move || serve(c, &audio, &log, &streams));
        }
    });
    Fake { url, log, streams }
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
            extra: Some(super::super::Extra { suffix: "wav".into(), rg: None }),
            quality: super::super::Quality::Original,
            time_offset: true,
        };
        let o = r.open(0.0, false).unwrap();
        assert!(!o.transcoded && o.hint.as_deref() == Some("wav"));
        let bad = super::super::play::Remote { client: std::sync::Arc::new(client(&f, "nope")), ..r.clone() };
        assert_eq!(bad.open(0.0, false).err().unwrap(), "Wrong username or password");
        let high = super::super::play::Remote { quality: super::super::Quality::High, ..r };
        let o = high.open(30.0, false).unwrap();
        assert!(o.transcoded && o.starts_at == 30.0);
        let log = f.log.lock().unwrap().clone();
        assert!(log.iter().any(|e| e.ends_with("format=mp3")), "{log:?}");
    }
}
