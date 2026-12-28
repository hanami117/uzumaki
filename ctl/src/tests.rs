//! Drives the command runner through a real `Client` against a fake app on a temp socket.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use uzumaki_ctl::{serve, Client, CollectionInfo, Kind, PickAction, PlayState, Queue, Reply, Request, Server, SongInfo, Status};

use crate::cli;
use crate::run::{self, Env, Fail, Term, Timing};

pub(crate) fn song(i: usize) -> SongInfo {
    let (title, artist) = [("Lose Yourself to Dance", "Daft Punk"), ("Instant Crush", "Daft Punk"), ("Around the World", "Daft Punk"), ("Midnight City", "M83")][i % 4];
    SongInfo { id: format!("s{i}"), title: title.into(), artist: artist.into(), album: "Album".into(), duration: 200.0 + i as f64 * 7.0, playable: i != 5, ..Default::default() }
}

fn collection(kind: Kind, id: &str, title: &str, subtitle: &str, favorites: bool) -> CollectionInfo {
    CollectionInfo { kind, id: id.into(), title: title.into(), subtitle: subtitle.into(), count: Some(6), favorites, editable: kind == Kind::Playlist, year: None, pinned: None }
}

#[derive(Default)]
struct Fake {
    current: usize,
    /// (song to switch to, `Status` polls left before it does): MusicKit switches late.
    pending: Option<(usize, u32)>,
    /// Paused (`Toggle` flips it); like MusicKit, the reply to `Toggle` still shows the old state.
    paused: bool,
    /// The edited Up Next that `Move`/`Remove` answer (song numbers; `None`: songs 1 to 3).
    edited: Option<Vec<usize>>,
}

fn fake_handler() -> impl Fn(Request) -> Reply + Send + Sync + 'static {
    fake_handler_logged(Arc::default())
}

/// The canned app; every request it gets is also pushed to `log`.
pub(crate) fn fake_handler_logged(log: Arc<Mutex<Vec<Request>>>) -> impl Fn(Request) -> Reply + Send + Sync + 'static {
    let state = Mutex::new(Fake::default());
    move |req| {
        let mut f = state.lock().unwrap();
        log.lock().unwrap().push(req.clone());
        let status = |f: &Fake| Status {
            state: if f.paused { PlayState::Paused } else { PlayState::Playing },
            song: Some(song(f.current)),
            position: 83.0,
            duration: song(f.current).duration,
            volume: 0.8,
            source: "Anima ;)".into(),
            index: Some(f.current),
            count: 6,
            queued: 2,
            connected: true,
            signed_in: true,
            ..Default::default()
        };
        match req {
            Request::Status => {
                if let Some((to, polls)) = f.pending {
                    if polls == 0 {
                        f.current = to;
                        f.pending = None;
                    } else {
                        f.pending = Some((to, polls - 1));
                    }
                }
                Reply::Status(status(&f))
            }
            Request::Toggle => {
                let before = status(&f);
                f.paused = !f.paused;
                Reply::Status(before)
            }
            Request::Next => {
                f.pending = Some((f.current + 1, 2));
                Reply::Status(status(&f))
            }
            Request::PlayCollection { index, .. } => {
                f.pending = Some((index.unwrap_or(0), 1));
                Reply::Status(status(&f))
            }
            Request::Playlists => Reply::Collections {
                items: vec![
                    collection(Kind::Playlist, "p.fav", "Favourite Songs", "", true),
                    collection(Kind::Playlist, "p.anima", "Anima ;)", "", false),
                    collection(Kind::Playlist, "p.road", "Road Trip", "", false),
                    collection(Kind::Playlist, "p.road2", "Road Trip Two", "", false),
                ],
            },
            Request::Albums => Reply::Collections {
                items: vec![collection(Kind::Album, "l.1", "Discovery", "Daft Punk", false), collection(Kind::Album, "l.2", "Hurry Up, We're Dreaming", "M83", false)],
            },
            Request::Tracks { kind, id } => Reply::Tracks { collection: collection(kind, &id, "Anima ;)", "", false), songs: (0..6).map(song).collect() },
            Request::Queue => Reply::Queue(Queue { current: Some(song(f.current)), up_next: (1..30).map(song).collect(), queued: 2, source: "Anima ;)".into(), ..Default::default() }),
            Request::Search { .. } => Reply::Songs { songs: (0..6).map(song).collect() },
            // Edits answer a short list that really changes (a move moves the song).
            Request::Move { from, to, .. } => {
                let mut up = f.edited.take().unwrap_or_else(|| (1..4).collect());
                if from < up.len() && to < up.len() {
                    let x = up.remove(from);
                    up.insert(to, x);
                }
                f.edited = Some(up.clone());
                Reply::Queue(Queue { current: Some(song(f.current)), up_next: up.into_iter().map(song).collect(), queued: 0, ..Default::default() })
            }
            Request::Remove { .. } => {
                f.edited = Some((1..4).collect());
                Reply::Queue(Queue { current: Some(song(f.current)), up_next: (1..4).map(song).collect(), queued: 0, ..Default::default() })
            }
            Request::Seek { .. } | Request::Pick { .. } | Request::Jump { .. } | Request::Prev | Request::Pause => Reply::Status(status(&f)),
            Request::Quit => Reply::Status(status(&f)),
            Request::Lyrics => fake_lyrics(&song(f.current).id),
            _ => Reply::Error { message: "not in the fake".into() },
        }
    }
}

/// Three timed lines (the first with word timing, the third sung by the second voice).
pub(crate) fn fake_lyrics(song_id: &str) -> Reply {
    use uzumaki_ctl::{LyricLine, LyricWord, LyricsStatus};
    let w = |start: f64, end: f64, text: &str| LyricWord { start, end, text: text.into() };
    Reply::Lyrics {
        song_id: song_id.into(),
        status: LyricsStatus::Synced,
        lines: vec![
            LyricLine { start: 10.0, end: 14.0, text: "one two three four".into(), second_voice: false, words: vec![w(10.0, 11.0, "one "), w(11.0, 12.0, "two "), w(12.0, 13.0, "three "), w(13.0, 14.0, "four")], ..Default::default() },
            LyricLine { start: 14.0, end: 18.0, text: "second line here".into(), ..Default::default() },
            LyricLine { start: 18.0, end: 20.0, text: "answer".into(), second_voice: true, ..Default::default() },
        ],
        credit: None,
        extras: None,
    }
}

pub(crate) fn socket(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("uzu-test-{}-{name}", std::process::id())).join("ctl.sock")
}

pub(crate) fn start_fake(name: &str) -> (Server, PathBuf) {
    let path = socket(name);
    (serve(&path, fake_handler()).unwrap(), path)
}

fn last_file(socket: &Path) -> PathBuf {
    let mut p = socket.as_os_str().to_owned();
    p.push(".last");
    PathBuf::from(p)
}

fn drive(path: &Path, line: &str) -> (Result<(), Fail>, String) {
    let args: Vec<String> = line.split_whitespace().map(String::from).collect();
    let inv = cli::parse(&args).unwrap();
    let stop = AtomicBool::new(false);
    let timing = Timing { poll: Duration::from_millis(5), wait: Duration::from_millis(500), watch: Duration::from_millis(10) };
    let env = Env { term: Term { width: 80, color: false, tty: false }, timing, stop: &stop, last: Some(last_file(path)) };
    let mut client = Client::connect_to(path).unwrap();
    let mut out = Vec::new();
    let result = run::run(&inv, &mut client, &env, &mut out);
    (result, String::from_utf8(out).unwrap())
}

#[test]
fn commands_against_a_fake_app() {
    let (_server, path) = start_fake("integration");

    let (r, out) = drive(&path, "status");
    assert!(r.is_ok());
    assert!(out.starts_with("Daft Punk - Lose Yourself to Dance\n[playing] #1/6   1:23/3:20 (41%)   "), "{out}");

    // `status --line` is one line from a format; the fake plays "Lose Yourself to Dance" at 1:23/3:20.
    let (r, out) = drive(&path, "status --format={artist}:{title}:{elapsed}/{duration}:{percent}%");
    assert!(r.is_ok());
    assert_eq!(out, "Daft Punk:Lose Yourself to Dance:1:23/3:20:41%\n");
    let (_, out) = drive(&path, "status --line");
    assert_eq!(out, "Daft Punk — Lose Yourself to Dance\n", "no format anywhere: the built-in one");

    // `next` answers before the song changes; the runner polls until it has.
    let (r, out) = drive(&path, "next");
    assert!(r.is_ok());
    assert!(out.starts_with("Daft Punk - Instant Crush\n"), "{out}");

    let (_, out) = drive(&path, "-q next");
    assert_eq!(out, "");

    let (_, out) = drive(&path, "playlist anima");
    assert!(out.starts_with("Anima ;) — 6 songs, "), "{out}");
    assert!(out.contains("▶ 3  Around the World"), "{out}");

    let (r, out) = drive(&path, "playlist road");
    assert_eq!(out, "");
    let fail = r.unwrap_err();
    assert_eq!(fail.code, 1);
    assert!(fail.msg.contains("matches several playlists") && fail.msg.contains("Road Trip Two"), "{}", fail.msg);

    let (_, out) = drive(&path, "play road trip two 3");
    assert!(out.contains("[playing]"), "{out}");

    let (_, out) = drive(&path, "albums hurry");
    assert!(out.starts_with("  2  Hurry Up, We're Dreaming  M83"), "{out}");

    let (_, out) = drive(&path, "queue");
    assert!(out.starts_with("Now playing\n  "), "{out}");
    assert!(out.contains("Queued\n   1  ") && out.contains("Continue playing from Anima ;)\n"), "{out}");
    assert!(out.trim_end().ends_with("… and 9 more (uzu queue -a)"), "{out}");

    // `drive` writes to a pipe: the results only, no hint line among them.
    let (_, out) = drive(&path, "search daft");
    assert!(out.contains("Lose Yourself to Dance") && !out.contains("uzu pick <n>"), "{out}");

    let (r, _) = drive(&path, "show");
    assert_eq!(r.unwrap_err().msg, "uzu: not in the fake");
}

/// The requests the fake got after `from`, minus the status polls, without the song ids that
/// go along with numbers (`bare`; the tests of those ids look at them).
fn acted(log: &Mutex<Vec<Request>>, from: usize) -> Vec<Request> {
    log.lock().unwrap()[from..].iter().filter(|r| !matches!(r, Request::Status | Request::Playlists | Request::Albums | Request::Queue | Request::Tracks { .. })).cloned().map(bare).collect()
}

/// `req` without the song ids that ride along with numbers (`Jump::id`, `Pick::ids`, …).
pub(crate) fn bare(req: Request) -> Request {
    match req {
        Request::Jump { index, .. } => Request::Jump { index, id: None },
        Request::History { index, .. } => Request::History { index, id: None },
        Request::Move { from, to, .. } => Request::Move { from, to, id: None },
        Request::Remove { indices, .. } => Request::Remove { indices, ids: vec![] },
        Request::Pick { indices, action, .. } => Request::Pick { indices, action, ids: vec![] },
        Request::PlayCollection { kind, id, index, order, .. } => Request::PlayCollection { kind, id, index, order, song_id: None },
        other => other,
    }
}

#[test]
fn play_number_follows_the_last_list() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("lastlist");
    let _server = serve(&path, fake_handler_logged(log.clone())).unwrap();
    let mark = |log: &Mutex<Vec<Request>>| log.lock().unwrap().len();

    // No record: playlist n, as before.
    let m = mark(&log);
    drive(&path, "play 3").0.unwrap();
    assert_eq!(acted(&log, m), [Request::PlayCollection { kind: Kind::Playlist, id: "p.road".into(), index: None, order: None, song_id: None }]);

    // After a search, the number is a result.
    drive(&path, "search daft").0.unwrap();
    let m = mark(&log);
    drive(&path, "play 2").0.unwrap();
    assert_eq!(acted(&log, m), [Request::Pick { indices: vec![1], action: cli_play(), ids: vec![] }]);
    // ... but `play 3 5` and `play -p 2` keep their meaning.
    let m = mark(&log);
    drive(&path, "play 3 5").0.unwrap();
    drive(&path, "play -p 2").0.unwrap();
    drive(&path, "play album 2").0.unwrap();
    assert_eq!(
        acted(&log, m),
        [
            Request::PlayCollection { kind: Kind::Playlist, id: "p.road".into(), index: Some(4), order: None, song_id: None },
            Request::PlayCollection { kind: Kind::Playlist, id: "p.anima".into(), index: None, order: None, song_id: None },
            Request::PlayCollection { kind: Kind::Album, id: "l.2".into(), index: None, order: None, song_id: None },
        ]
    );

    // A filtered album list keeps its numbering.
    drive(&path, "albums hurry").0.unwrap();
    let m = mark(&log);
    drive(&path, "play 2").0.unwrap();
    assert_eq!(acted(&log, m), [Request::PlayCollection { kind: Kind::Album, id: "l.2".into(), index: None, order: None, song_id: None }]);
    let (r, _) = drive(&path, "play 3");
    assert!(r.unwrap_err().msg.contains("only 2 albums"));

    // A collection's songs: play from song n.
    drive(&path, "playlist anima").0.unwrap();
    let m = mark(&log);
    drive(&path, "play 4").0.unwrap();
    assert_eq!(acted(&log, m), [Request::PlayCollection { kind: Kind::Playlist, id: "p.anima".into(), index: Some(3), order: None, song_id: None }]);

    // The queue: jump to the song's current place in up next.
    drive(&path, "queue").0.unwrap();
    let m = mark(&log);
    drive(&path, "play 3").0.unwrap();
    assert_eq!(acted(&log, m), [Request::Jump { index: 2, id: None }]);
    let (r, _) = drive(&path, "play 25");
    assert!(r.unwrap_err().msg.contains("only 20 songs"));
    // A song that left the queue (the fake's queue is s1..s29; pretend s40 was printed).
    super::last::save(&last_file(&path), &super::last::Last::Queue { ids: vec!["s40".into()] });
    let (r, _) = drive(&path, "play 1");
    assert_eq!(r.unwrap_err().msg, "uzu: song 1 of the list uzu queue printed is no longer in the queue (see: uzu queue)");
}

fn cli_play() -> uzumaki_ctl::PickAction {
    uzumaki_ctl::PickAction::Play
}

#[test]
fn jump_by_title_move_and_del() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("queueedit");
    let _server = serve(&path, fake_handler_logged(log.clone())).unwrap();
    // The fake's up next is s1.. : Instant Crush, Around the World, Midnight City, Lose Yourself, ...
    let (r, _) = drive(&path, "jump midnight");
    assert!(r.is_ok());
    assert!(acted(&log, 0).contains(&Request::Jump { index: 2, id: None }));
    let (r, _) = drive(&path, "jump daft punk");
    assert!(r.unwrap_err().msg.contains("no song in Up Next matches 'daft punk'"));
    let (_, _) = drive(&path, "jump lose");
    assert!(acted(&log, 0).contains(&Request::Jump { index: 3, id: None })); // first in queue order

    let m = log.lock().unwrap().len();
    let (r, out) = drive(&path, "move 3 1");
    assert!(r.is_ok());
    assert_eq!(acted(&log, m), [Request::Move { from: 2, to: 0, id: None }]);
    assert!(out.starts_with("Now playing\n") && out.contains("Continue playing"), "{out}");
    let m = log.lock().unwrap().len();
    let (_, out) = drive(&path, "-q del 2 1");
    assert_eq!(out, "");
    // The numbers are those `move` printed (s3 s1 s2): #2 is s1, #1 is s3, found where they are in
    // the queue now (this fake's `Queue` still lists s1, s2, s3, …), with their ids.
    assert_eq!(acted(&log, m), [Request::Remove { indices: vec![0, 2], ids: vec![] }]);
    assert_eq!(log.lock().unwrap().last(), Some(&Request::Remove { indices: vec![0, 2], ids: vec![song(1).id, song(3).id] }));
}

#[test]
fn watch_draws_until_stopped_and_restores_the_cursor() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("watch");
    let _server = serve(&path, fake_handler_logged(log.clone())).unwrap();
    let inv = cli::parse(&["watch".to_string()]).unwrap();
    let stop = AtomicBool::new(false);
    let env = Env { term: Term { width: 60, color: false, tty: true }, timing: Timing { watch: Duration::from_millis(5), ..Timing::default() }, stop: &stop, last: None };
    let mut client = Client::connect_to(&path).unwrap();
    let mut out = Vec::new();
    std::thread::scope(|s| {
        // Stopped once a third status is asked: by then two frames were drawn (the second
        // redraws over the first), however slowly the loop runs.
        s.spawn(|| {
            while log.lock().unwrap().iter().filter(|r| matches!(r, Request::Status)).count() < 3 {
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        run::run(&inv, &mut client, &env, &mut out).unwrap();
    });
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("\x1b[?25l") && text.ends_with("\x1b[?25h"));
    assert!(text.contains("\x1b[3F\x1b[2KDaft Punk - "), "{text:?}");
}

/// The fake app with "Road Trip Two" pinned on top and "Anima ;)" second. The reply keeps the
/// old order on purpose: uzu puts pinned playlists first whatever order they arrive in.
pub(crate) fn pinned_handler(log: Arc<Mutex<Vec<Request>>>) -> impl Fn(Request) -> Reply + Send + Sync + 'static {
    let inner = fake_handler_logged(log);
    move |req| match inner(req) {
        Reply::Collections { mut items } if items.iter().any(|c| c.kind == Kind::Playlist) => {
            for c in items.iter_mut() {
                c.pinned = match c.id.as_str() {
                    "p.road2" => Some(0),
                    "p.anima" => Some(1),
                    _ => None,
                };
            }
            Reply::Collections { items }
        }
        reply => reply,
    }
}

#[test]
fn pinned_playlists_print_first_and_numbers_follow() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("pinned");
    let _server = serve(&path, pinned_handler(log.clone())).unwrap();
    let mark = |log: &Mutex<Vec<Request>>| log.lock().unwrap().len();

    let (_, out) = drive(&path, "playlists");
    assert_eq!(out, "  1  Road Trip Two    pinned  6 songs\n  2  Anima ;)         pinned  6 songs\n  3  Favourite Songs          6 songs\n  4  Road Trip                6 songs\n");
    let m = mark(&log);
    drive(&path, "play 1").0.unwrap();
    drive(&path, "play -p 4").0.unwrap();
    // Two match "road": the pinned one wins.
    drive(&path, "play road").0.unwrap();
    assert_eq!(
        acted(&log, m),
        [
            Request::PlayCollection { kind: Kind::Playlist, id: "p.road2".into(), index: None, order: None, song_id: None },
            Request::PlayCollection { kind: Kind::Playlist, id: "p.road".into(), index: None, order: None, song_id: None },
            Request::PlayCollection { kind: Kind::Playlist, id: "p.road2".into(), index: None, order: None, song_id: None },
        ]
    );
    // No record of a list: playlist n is still the printed n.
    let _ = std::fs::remove_file(last_file(&path));
    let m = mark(&log);
    drive(&path, "play 2").0.unwrap();
    assert_eq!(acted(&log, m), [Request::PlayCollection { kind: Kind::Playlist, id: "p.anima".into(), index: None, order: None, song_id: None }]);
}

#[test]
fn offline_listing_puts_the_settings_pins_first() {
    let dir = std::env::temp_dir().join(format!("uzu-offline-pins-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("playlists.json"), r#"{"saved_at":1,"data":[{"id":"p.1","title":"Mine","track_count":4},{"id":"p.2","title":"Favourite Songs","favorites":true},{"id":"p.3","title":"Gym"}]}"#).unwrap();
    std::fs::write(dir.join("settings.json"), r#"{"pins":[{"kind":"Playlist","id":"p.3","title":"Gym"},{"kind":"Album","id":"p.1","title":"Not a playlist"}]}"#).unwrap();
    let inv = cli::parse(&["playlists".to_string()]).unwrap();
    let stop = AtomicBool::new(false);
    let env = Env { term: Term { width: 60, color: false, tty: true }, timing: Timing::default(), stop: &stop, last: None };
    let mut out = Vec::new();
    run::run(&inv, &mut run::Offline { dir: dir.clone(), settings: Some(dir.join("settings.json")) }, &env, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "(Uzumaki isn't running — from the cache)\n  1  Gym              pinned\n  2  Favourite Songs\n  3  Mine                     4 songs\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offline_listing_uses_the_cache_note() {
    let dir = std::env::temp_dir().join(format!("uzu-offline-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("playlists.json"), r#"{"saved_at":1,"data":[{"id":"p.1","title":"Mine","track_count":4},{"id":"p.2","title":"Favourite Songs","favorites":true}]}"#).unwrap();
    let inv = cli::parse(&["playlists".to_string()]).unwrap();
    let stop = AtomicBool::new(false);
    let env = Env { term: Term { width: 60, color: false, tty: true }, timing: Timing::default(), stop: &stop, last: None };
    let mut out = Vec::new();
    run::run(&inv, &mut run::Offline { dir: dir.clone(), settings: None }, &env, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "(Uzumaki isn't running — from the cache)\n  1  Favourite Songs\n  2  Mine             4 songs\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Not a test: `UZU_FAKE_SOCKET=/tmp/uzu-fake/ctl.sock cargo test -p uzumaki-ctl fake_server -- --ignored`
/// serves the canned app for ten minutes so the real `uzu` binary can be tried against it.
#[test]
#[ignore]
fn fake_server_for_manual_checks() {
    let path = PathBuf::from(std::env::var_os("UZU_FAKE_SOCKET").expect("set UZU_FAKE_SOCKET"));
    let _server = serve(&path, fake_handler()).unwrap();
    std::thread::sleep(Duration::from_secs(600));
}

#[test]
fn quit_replies_then_the_app_goes_away() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("quit");
    let server = serve(&path, fake_handler_logged(log.clone())).unwrap();
    // The fake app stops listening shortly after it has answered Quit.
    let watcher = {
        let log = log.clone();
        std::thread::spawn(move || {
            while !log.lock().unwrap().contains(&Request::Quit) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(100));
            drop(server);
        })
    };
    let mut out = Vec::new();
    let was_running = crate::quit(&path, Duration::from_secs(5), &mut out).unwrap();
    watcher.join().unwrap();
    assert!(was_running);
    assert_eq!(String::from_utf8(out).unwrap(), "Uzumaki quit.\n");
    assert_eq!(acted(&log, 0), [Request::Quit]);
    assert!(Client::connect_to(&path).is_err());
}

#[test]
fn quit_fails_when_the_app_stays_up() {
    let (_server, path) = start_fake("quitstuck");
    // Quit answers, but this fake never stops listening.
    let mut out = Vec::new();
    let err = crate::quit(&path, Duration::from_millis(300), &mut out).unwrap_err();
    assert!(err.msg.contains("still running"), "{}", err.msg);
    assert!(out.is_empty());
}

/// On Windows the accept thread is woken by a connection of our own, and a client that connects at
/// that moment must not swallow it (the app would hang while closing).
#[cfg(windows)]
#[test]
fn stopping_while_clients_connect_never_hangs() {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for round in 0..200u64 {
            let path = socket(&format!("stop{round}"));
            let server = serve(&path, autoplay_app(true)).unwrap();
            let clients: Vec<_> = (0..3)
                .map(|_| {
                    let path = path.clone();
                    std::thread::spawn(move || drop(Client::connect_to(&path)))
                })
                .collect();
            // Stops at a different point of the clients' connecting each time.
            std::thread::sleep(Duration::from_micros(round * 7 % 400));
            drop(server);
            for c in clients {
                c.join().unwrap();
            }
        }
        let _ = done.send(());
    });
    wait.recv_timeout(Duration::from_secs(90)).expect("the server stopped");
}

#[test]
fn quit_with_nothing_running_says_so() {
    let path = socket("quitnone");
    let mut out = Vec::new();
    assert!(!crate::quit(&path, Duration::from_millis(100), &mut out).unwrap());
    assert_eq!(String::from_utf8(out).unwrap(), "Uzumaki isn't running.\n");
}

// ------------------------------------------------------------------------------------ autoplay

/// An app with AutoPlay: the setting starts on and the answer to `Autoplay` is the new queue.
fn autoplay_app(offered: bool) -> impl Fn(Request) -> Reply + Send + Sync + 'static {
    let on = Mutex::new(true);
    move |req| match req {
        Request::Autoplay { on: want } => {
            let mut on = on.lock().unwrap();
            *on = want.unwrap_or(!*on);
            Reply::Queue(Queue { autoplay_on: offered.then_some(*on), ..Default::default() })
        }
        _ => Reply::Error { message: "not in the fake".into() },
    }
}

#[test]
fn autoplay_prints_the_new_state() {
    let path = socket("autoplay");
    let _server = serve(&path, autoplay_app(true)).unwrap();
    // No argument toggles (the fake starts with AutoPlay on), like `uzu shuffle`.
    assert_eq!(drive(&path, "autoplay").1, "autoplay: off\n");
    assert_eq!(drive(&path, "autoplay").1, "autoplay: on\n");
    assert_eq!(drive(&path, "autoplay toggle").1, "autoplay: off\n");
    assert_eq!(drive(&path, "toggle autoplay").1, "autoplay: on\n");
    assert_eq!(drive(&path, "autoplay off").1, "autoplay: off\n");
    assert_eq!(drive(&path, "autoplay off").1, "autoplay: off\n", "setting it again keeps it");
    assert_eq!(drive(&path, "autoplay on").1, "autoplay: on\n");
    // -q: the same, silently.
    assert_eq!(drive(&path, "-q autoplay off").1, "");
    assert_eq!(drive(&path, "autoplay").1, "autoplay: on\n");
}

#[test]
fn autoplay_says_why_it_cannot() {
    // Local files or a station: the app answers with an error (an old reading of the queue too).
    let path = socket("autoplay-error");
    let _server = serve(&path, |_| Reply::Error { message: "AutoPlay isn't offered here (local files only, or a station is playing)".into() }).unwrap();
    let fail = drive(&path, "autoplay").0.unwrap_err();
    assert_eq!((fail.code, fail.msg.as_str()), (1, "uzu: AutoPlay isn't offered here (local files only, or a station is playing)"));
    // A queue without the state says the same, and prints nothing.
    let path = socket("autoplay-none");
    let _server = serve(&path, autoplay_app(false)).unwrap();
    let (r, out) = drive(&path, "autoplay on");
    assert_eq!(out, "");
    assert!(r.unwrap_err().msg.contains("isn't offered here"));
    // An app from before AutoPlay doesn't know the command.
    let path = socket("autoplay-old");
    let _server = serve(&path, |_| Reply::Error { message: "bad request: unknown variant `autoplay`".into() }).unwrap();
    let fail = drive(&path, "autoplay").0.unwrap_err();
    assert_eq!(fail.msg, "uzu: this Uzumaki is too old for AutoPlay (update it)");
}

#[test]
fn autoplay_sends_the_asked_state() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let path = socket("autoplay-sent");
    let _server = serve(&path, {
        let inner = autoplay_app(true);
        let log = log.clone();
        move |req| {
            log.lock().unwrap().push(req.clone());
            inner(req)
        }
    })
    .unwrap();
    for line in ["autoplay", "autoplay on", "autoplay off", "toggle autoplay"] {
        drive(&path, line).0.unwrap();
    }
    assert_eq!(*log.lock().unwrap(), [Request::Autoplay { on: None }, Request::Autoplay { on: Some(true) }, Request::Autoplay { on: Some(false) }, Request::Autoplay { on: None }]);
}

// ------------------------------------------------------------------- review 2026-11-23 (uzu)
// Repro tests for ../uzumaki-notes/reviews/2026-11-23-uzu.md. Each one FAILS on main `d9b1f64`.

mod review {
    use super::*;

    /// A queue that moves on by itself (the song ended) between two `uzu` commands.
    fn moving_queue(log: Arc<Mutex<Vec<Request>>>) -> (impl Fn(Request) -> Reply + Send + Sync + 'static, Arc<Mutex<Vec<SongInfo>>>) {
        let up: Arc<Mutex<Vec<SongInfo>>> = Arc::new(Mutex::new((1..6).map(song).collect()));
        let up2 = up.clone();
        let handler = move |req: Request| {
            log.lock().unwrap().push(req.clone());
            let q = |l: &Vec<SongInfo>| Queue { current: Some(song(0)), up_next: l.clone(), source: "Mix".into(), ..Default::default() };
            let mut l = up2.lock().unwrap();
            match req {
                Request::Queue => Reply::Queue(q(&l)),
                Request::Remove { indices, .. } => {
                    let mut idx = indices.clone();
                    idx.sort_unstable();
                    for i in idx.into_iter().rev() {
                        l.remove(i);
                    }
                    Reply::Queue(q(&l))
                }
                Request::Jump { index, .. } => {
                    let x = l.remove(index);
                    Reply::Status(Status { state: PlayState::Playing, song: Some(x), ..Default::default() })
                }
                _ => Reply::Status(Status { state: PlayState::Playing, song: Some(song(0)), ..Default::default() }),
            }
        };
        (handler, up)
    }

    /// R4: `uzu del <n>` (and `move`, `jump <n>`) take n as a live index, while `uzu play <n>`
    /// after `uzu queue` follows the printed list by song id. One song ending between the two
    /// commands is enough for `del 2` to remove the song printed as 3.
    #[test]
    fn r4_del_n_removes_the_song_printed_as_n() {
        let log: Arc<Mutex<Vec<Request>>> = Arc::default();
        let (handler, up) = moving_queue(log);
        let path = socket("review-del");
        let _server = serve(&path, handler).unwrap();
        let (r, out) = drive(&path, "queue");
        assert!(r.is_ok());
        let line2 = out.lines().find(|l| l.trim_start().starts_with("2 ")).unwrap().to_string();
        assert!(line2.contains(&song(2).title), "{out}");
        // The playing song ends: song 1 plays, the list moves up by one.
        up.lock().unwrap().remove(0);
        let (r, _) = drive(&path, "del 2");
        assert!(r.is_ok());
        let left: Vec<String> = up.lock().unwrap().iter().map(|s| s.id.clone()).collect();
        assert!(!left.contains(&song(2).id), "printed #2 ({}) should be gone; left {left:?}", song(2).id);
    }

    /// R4b: the same for `jump <n>`.
    #[test]
    fn r4b_jump_n_plays_the_song_printed_as_n() {
        let log: Arc<Mutex<Vec<Request>>> = Arc::default();
        let (handler, up) = moving_queue(log);
        let path = socket("review-jump");
        let _server = serve(&path, handler).unwrap();
        let _ = drive(&path, "queue");
        up.lock().unwrap().remove(0);
        let (r, out) = drive(&path, "-q jump 2");
        assert!(r.is_ok(), "{out}");
        let left: Vec<String> = up.lock().unwrap().iter().map(|s| s.id.clone()).collect();
        // A jump removes the songs before it in the real app; this fake only takes the target out.
        assert!(!left.contains(&song(2).id), "printed #2 should be the one played; left {left:?}");
    }

    /// R5: in a pipe (`uzu playlists | grep`, `uzu queue -a > file`) the lists are cut to 80
    /// columns with `…`: `Term::detect` falls back to 80 when stdout isn't a terminal (and
    /// `$COLUMNS` isn't exported by shells). `drive` uses width 80 and no colour, which is
    /// exactly what a pipe gets.
    #[test]
    fn r5_piped_lists_keep_whole_titles() {
        let long = "An Extremely Long Song Title That Goes On (Deluxe Anniversary Remastered Edition)";
        let handler = move |req: Request| match req {
            Request::Queue => Reply::Queue(Queue { current: Some(song(0)), up_next: vec![SongInfo { id: "x".into(), title: long.into(), artist: "Some Artist With A Long Name".into(), duration: 200.0, playable: true, ..Default::default() }], ..Default::default() }),
            _ => Reply::Status(Status::default()),
        };
        let path = socket("review-pipe");
        let _server = serve(&path, handler).unwrap();
        let (r, out) = drive(&path, "queue");
        assert!(r.is_ok());
        assert!(out.contains(long), "title cut in a pipe:\n{out}");
    }

    /// R3b: the one-shot form of R3. `uzu playlist Mix` records `Last::Songs { id }` and
    /// `uzu play 2` sends index 1 of whatever the playlist holds by then.
    #[test]
    fn r3b_play_n_after_playlist_plays_the_printed_song() {
        let songs: Arc<Mutex<Vec<SongInfo>>> = Arc::new(Mutex::new((1..4).map(song).collect()));
        let played: Arc<Mutex<Option<String>>> = Arc::default();
        let info = collection(Kind::Playlist, "p.mix", "Mix", "", false);
        let handler = {
            let (songs, played) = (songs.clone(), played.clone());
            move |req: Request| match req {
                Request::Playlists => Reply::Collections { items: vec![info.clone()] },
                Request::Tracks { .. } => Reply::Tracks { collection: info.clone(), songs: songs.lock().unwrap().clone() },
                Request::PlayCollection { index, .. } => {
                    let x = songs.lock().unwrap().get(index.unwrap_or(0)).cloned();
                    *played.lock().unwrap() = x.as_ref().map(|x| x.id.clone());
                    Reply::Status(Status { state: PlayState::Playing, song: x, ..Default::default() })
                }
                _ => Reply::Status(Status { state: PlayState::Playing, song: Some(song(9)), ..Default::default() }),
            }
        };
        let path = socket("review-play-n");
        let _server = serve(&path, handler).unwrap();
        let (r, out) = drive(&path, "playlist mix");
        assert!(r.is_ok(), "{out}");
        assert!(out.lines().nth(2).unwrap().contains(&song(2).title), "{out}");
        songs.lock().unwrap().insert(0, song(7)); // a song added at the top meanwhile
        let (r, _) = drive(&path, "-q play 2");
        assert!(r.is_ok());
        assert_eq!(played.lock().unwrap().as_deref(), Some(song(2).id.as_str()), "printed #2 is {}", song(2).id);
    }
}

// ------------------------------------------------------------------------------- vinyl mode

/// A record of nine songs on two sides (5 and 4), as the app sends it in vinyl mode. It starts on
/// the third song.
pub(crate) struct Turntable {
    pub on: bool,
    pub at: usize,
    pub over: bool,
}

impl Turntable {
    pub(crate) fn new() -> Self {
        Turntable { on: true, at: 2, over: false }
    }

    fn song(i: usize) -> SongInfo {
        SongInfo { id: format!("r{i}"), title: format!("Track {}", i + 1), artist: "Daft Punk".into(), album: "Discovery".into(), duration: 240.0, playable: true, ..Default::default() }
    }

    fn place(&self) -> (usize, usize) {
        if self.at < 5 { (0, self.at) } else { (1, self.at - 5) }
    }

    pub(crate) fn status(&self) -> Status {
        let (side, song) = self.place();
        let at = uzumaki_ctl::RecordAt { side, sides: 2, song, songs: [5, 4][side], over: self.over };
        Status {
            state: if self.over { PlayState::Paused } else { PlayState::Playing },
            song: Some(Self::song(self.at)),
            position: if self.over { 240.0 } else { 60.0 },
            duration: 240.0,
            volume: 0.8,
            source: "Discovery".into(),
            index: Some(self.at),
            count: 9,
            connected: true,
            signed_in: true,
            vinyl: self.on.then_some(uzumaki_ctl::Vinyl { record: Some(at) }),
            queue_rev: Some(self.queue().rev()),
            ..Default::default()
        }
    }

    pub(crate) fn queue(&self) -> Queue {
        let (side, song) = self.place();
        let sides = vec![(0..5).map(Self::song).collect(), (5..9).map(Self::song).collect()];
        Queue {
            current: Some(Self::song(self.at)),
            up_next: (self.at + 1..9).map(Self::song).collect(),
            history: vec![song_named("Before")],
            source: "Discovery".into(),
            run: Some(1),
            record: self.on.then_some(uzumaki_ctl::Record { sides, side, song }),
            ..Default::default()
        }
    }
}

fn song_named(title: &str) -> SongInfo {
    SongInfo { id: title.into(), title: title.into(), duration: 200.0, playable: true, ..Default::default() }
}

/// The app in vinyl mode; `log` gets the requests.
pub(crate) fn turntable(t: Arc<Mutex<Turntable>>, log: Arc<Mutex<Vec<Request>>>) -> impl Fn(Request) -> Reply + Send + Sync + 'static {
    let library = fake_handler();
    move |req| {
        log.lock().unwrap().push(req.clone());
        let mut t = t.lock().unwrap();
        match req {
            Request::Status | Request::Pause => Reply::Status(t.status()),
            Request::Queue => Reply::Queue(t.queue()),
            Request::Vinyl { on } => {
                t.on = on.unwrap_or(!t.on);
                Reply::Status(t.status())
            }
            Request::Flip if !t.over => Reply::Error { message: "Side A isn't over yet.".into() },
            Request::Flip | Request::Play | Request::Toggle => {
                if std::mem::take(&mut t.over) {
                    t.at = 5;
                }
                Reply::Status(t.status())
            }
            Request::PlayCollection { .. } => Reply::Status(t.status()),
            Request::Playlists if t.on => Reply::Collections { items: vec![] },
            Request::Search { albums: false, .. } if t.on => Reply::Error { message: "Vinyl mode plays whole albums only.".into() },
            Request::Search { query, .. } if t.on && query == "nothing" => Reply::Collections { items: vec![] },
            Request::Search { .. } if t.on => Reply::Collections {
                items: [("900", "Homework"), ("901", "Discovery"), ("902", "Alive 2007")].map(|(id, title)| CollectionInfo { count: Some(14), ..collection(Kind::Album, id, title, "Daft Punk", false) }).into(),
            },
            req => library(req),
        }
    }
}

#[test]
fn vinyl_mode_from_the_command_line() {
    let p = |s: &str| cli::parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>()).map(|i| i.cmd);
    assert_eq!(p("vinyl"), Ok(cli::Command::Vinyl(None)));
    assert_eq!(p("toggle vinyl"), Ok(cli::Command::Vinyl(None)));
    assert_eq!(p("vinyl on"), Ok(cli::Command::Vinyl(Some(true))));
    assert_eq!(p("vinyl off"), Ok(cli::Command::Vinyl(Some(false))));
    assert_eq!(p("flip"), Ok(cli::Command::Flip));
    assert!(p("vinyl loud").is_err() && p("flip a").is_err());

    let t = Arc::new(Mutex::new(Turntable::new()));
    let path = socket("vinyl");
    let _server = serve(&path, turntable(t.clone(), Arc::default())).unwrap();
    let line = |cmd: &str| drive(&path, cmd).1;

    let out = line("status");
    assert!(out.ends_with("volume: 80%   from: Discovery\nvinyl mode: Side A, song 3 of 5\n"), "no repeat or shuffle: {out}");
    assert_eq!(line("status --format={title}|{side}"), "Track 3|Side A\n");
    let out = line("queue");
    assert!(out.starts_with("Discovery — 9 songs, 36:00\n\nSide A — 5 songs, 20:00\n  1  Track 1"), "{out}");
    assert!(out.contains("\n▶ 3  Track 3") && out.contains("\n\nSide B — 4 songs, 16:00\n  6  Track 6"), "{out}");
    assert!(!out.contains("Before") && !out.contains("Up next"), "{out}");

    let (r, _) = drive(&path, "flip");
    assert_eq!(r.unwrap_err().msg, "uzu: Side A isn't over yet.");
    (t.lock().unwrap().at, t.lock().unwrap().over) = (4, true);
    assert!(line("status").ends_with("vinyl mode: Side A is over (uzu play turns the record over)\n"));
    assert_eq!(line("status -f {side}"), "Side A is over\n");
    assert!(line("queue").ends_with("\n\nSide A is over (uzu play turns the record over)\n"));
    assert!(line("flip").ends_with("vinyl mode: Side B, song 1 of 4\n"));

    assert_eq!(line("vinyl off"), "vinyl mode: off\n");
    assert_eq!(line("-q vinyl"), "");
    assert_eq!(line("vinyl"), "vinyl mode: off\n");
    assert!(line("status").contains("repeat: off") && !line("status").contains("vinyl"));
    assert_eq!(line("status -f {title}{side}"), "Track 6\n");
}

/// The numbers of a record are its songs': `play 7` after `uzu queue` is track 7, whatever has
/// been played of it since.
#[test]
fn the_numbers_of_a_record_are_its_songs() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let t = Arc::new(Mutex::new(Turntable::new()));
    let path = socket("vinyl-numbers");
    let _server = serve(&path, turntable(t.clone(), log.clone())).unwrap();
    drive(&path, "queue").0.unwrap();
    t.lock().unwrap().on = false;
    drive(&path, "play 7").0.unwrap();
    let jump = log.lock().unwrap().iter().find(|r| matches!(r, Request::Jump { .. })).cloned();
    assert_eq!(jump, Some(Request::Jump { index: 3, id: Some("r6".into()) }));
    let (r, _) = drive(&path, "play 1");
    assert!(r.unwrap_err().msg.contains("no longer in the queue"), "played already");
}

/// In vinyl mode a search finds albums, and their numbers play them.
#[test]
fn a_search_in_vinyl_mode_finds_albums() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let t = Arc::new(Mutex::new(Turntable::new()));
    let path = socket("vinyl-search");
    let _server = serve(&path, turntable(t.clone(), log.clone())).unwrap();
    let played = || log.lock().unwrap().iter().rev().find(|r| matches!(r, Request::PlayCollection { .. })).cloned();
    let album = |id: &str| Some(Request::PlayCollection { kind: Kind::Album, id: id.into(), index: None, order: None, song_id: None });
    let (r, out) = drive(&path, "search daft punk");
    r.unwrap();
    assert_eq!(out, "  1  Homework    Daft Punk  14 songs\n  2  Discovery   Daft Punk  14 songs\n  3  Alive 2007  Daft Punk  14 songs\n");
    drive(&path, "play 2").0.unwrap();
    assert_eq!(played(), album("901"));
    drive(&path, "pick 3").0.unwrap();
    assert_eq!(played(), album("902"));
    let said = |cmd: &str| drive(&path, cmd).0.unwrap_err().msg;
    assert_eq!(said("play 4"), "uzu: the last list has only 3 albums");
    assert_eq!(said("pick 1 2"), "uzu: the last search found albums, and one plays at a time: uzu play <n>");
    assert_eq!(said("add 1"), "uzu: the last search found albums, not songs for the queue: uzu play <n> plays one");
    assert!(!log.lock().unwrap().iter().any(|r| matches!(r, Request::Pick { .. })));
    assert_eq!(drive(&path, "search nothing").1, "no albums found for 'nothing'\n");

    // The mode off: songs again, picked as ever.
    t.lock().unwrap().on = false;
    assert!(drive(&path, "search daft punk").1.contains("Instant Crush"));
    drive(&path, "add 1").0.unwrap();
    assert!(matches!(log.lock().unwrap().iter().rev().find(|r| matches!(r, Request::Pick { .. })), Some(Request::Pick { action: PickAction::Add, .. })));
}

/// An app from before vinyl mode answers "bad request".
#[test]
fn an_older_app_has_no_vinyl_mode() {
    let path = socket("vinyl-old");
    let _server = serve(&path, |_| Reply::Error { message: "bad request: unknown variant".into() }).unwrap();
    let (r, _) = drive(&path, "vinyl on");
    assert_eq!(r.unwrap_err().msg, "uzu: this Uzumaki is too old for vinyl mode (update it)");
}
