//! Uzumaki on the session bus (Linux), for desktop widgets: the KDE panel widget in
//! `packaging/kde` is the first. A widget can't open the control socket (QML has no Unix
//! sockets), but every desktop's widgets speak D-Bus. MPRIS (`mpris.rs`) stays what every
//! player offers; this adds the queue, lyrics, playlists and the star.
//!
//! No second protocol: `Request` takes the line `uzu` writes on the socket (an
//! [`uzumaki_ctl::Request`] as JSON) and returns the line it would read back. `Changed` says that
//! what [`uzumaki_ctl::Status`] tells is different, so a widget reads again without a timer.
//!
//! The bus is the user's own, as the socket is, so this opens nothing to anyone else. Until a
//! first request came nobody listens, and [`sync`] is one atomic read. With no session bus, or
//! the name taken, only the widgets miss out.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use zbus::object_server::SignalEmitter;

use crate::ctl::Answer;
use crate::state::State;
use crate::state::ctl::play_state;

/// The well-known name; the object's path and interface follow from it.
pub const NAME: &str = crate::APP_ID;
pub const PATH: &str = "/io/github/hanami117/uzumaki";

/// A listener counts the seconds itself; only a clock this far from the song's is news (a seek).
const CLOCK_SLACK: f64 = 1.0;

struct Control {
    answer: Answer,
}

#[zbus::interface(name = "io.github.hanami117.uzumaki.Control")]
impl Control {
    /// Answered on a thread of its own: some requests wait for the UI thread or for Apple.
    async fn request(&self, request: String) -> String {
        ASKED.store(true, Ordering::Relaxed);
        let answer = self.answer.clone();
        blocking::unblock(move || uzumaki_ctl::answer_line(&request, &*answer)).await
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// A request came, so somebody wants [`Control::changed`].
static ASKED: AtomicBool = AtomicBool::new(false);
/// The thread that sends the signal, and what the last one was about.
static LINK: Mutex<Option<(Sender<()>, Option<Told>)>> = Mutex::new(None);

/// Takes the name on a thread of its own, so a slow bus never holds the start.
pub fn start(answer: Answer) {
    let (tx, rx) = mpsc::channel();
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some((tx, None));
    let _ = std::thread::Builder::new().name("uzumaki-bus".into()).spawn(move || {
        if let Err(e) = serve(answer, &rx) {
            eprintln!("uzumaki: not on D-Bus, so desktop widgets won't see it: {e}");
        }
    });
}

/// Serves `answer` and sends `Changed` for each message, until the sender is gone.
fn serve(answer: Answer, rx: &mpsc::Receiver<()>) -> zbus::Result<()> {
    let conn = zbus::blocking::connection::Builder::session()?.serve_at(PATH, Control { answer })?.name(NAME)?.build()?;
    let object = conn.object_server().interface::<_, Control>(PATH)?;
    while rx.recv().is_ok() {
        // Several changes at once are one piece of news.
        while rx.try_recv().is_ok() {}
        zbus::block_on(Control::changed(object.signal_emitter()))?;
    }
    Ok(())
}

/// After every message, every request of a client and every frame: sends `Changed` when a
/// listener would show something else.
pub fn sync(s: &State) {
    if !ASKED.load(Ordering::Relaxed) {
        return;
    }
    if let Some((tx, last)) = LINK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let now = Told::of(s, crate::clock::now());
        if last.as_ref().is_none_or(|l| l.is_old(&now)) {
            *last = Some(now);
            let _ = tx.send(());
        }
    }
}

/// What a listener was last told, and the clock it runs from there.
struct Told {
    print: u64,
    position: f64,
    playing: bool,
    at: Instant,
}

impl Told {
    fn of(s: &State, at: Instant) -> Told {
        Told { print: fingerprint(s), position: s.playback.heard_now(), playing: play_state(s.playback.state) == uzumaki_ctl::PlayState::Playing, at }
    }

    fn is_old(&self, now: &Told) -> bool {
        let passed = if self.playing { now.at.saturating_duration_since(self.at) } else { Duration::ZERO };
        self.print != now.print || (self.position + passed.as_secs_f64() - now.position).abs() > CLOCK_SLACK
    }
}

/// `Status` without what moves by itself (the position) and without the queue's songs: how many
/// there are, and where in them the music is, says enough, and costs nothing with thousands.
/// Runs every frame while the window shows, so it copies nothing and never touches the disk.
fn fingerprint(s: &State) -> u64 {
    let mut h = DefaultHasher::new();
    let p = &s.playback;
    if let Some(song) = &p.song {
        (&song.id, &song.title, &song.artist, &song.album).hash(&mut h);
        (s.can_favourite(song), s.is_favourite(song)).hash(&mut h);
    }
    (play_state(p.state) as u8, p.shuffle, crate::state::ctl::repeat_mode(p.repeat) as u8).hash(&mut h);
    (p.duration.to_bits(), (p.volume * 100.0).round() as i64).hash(&mut h);
    let q = &s.queue;
    (&q.source, q.run, q.pos, q.context.len(), q.user.len(), q.autoplay.len()).hash(&mut h);
    (s.session.bridge_up, s.session.authorized, &s.session.error, s.settings.autoplay).hash(&mut h);
    (s.vinyl_mode(), s.vinyl_mode() && s.side_over()).hash(&mut h);
    if let Some(speaker) = s.ctl_airplay_now() {
        (speaker.name, speaker.connecting, speaker.also).hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use uzumaki_ctl::{Reply, Request, Status};
    use zbus::blocking::{Connection, Proxy};

    use super::*;

    /// The object on a private bus: a request gets the socket's answer, a bad one an error, and
    /// each piece of news is a signal. Runs only inside `dbus-run-session` with
    /// `UZUMAKI_PRIVATE_BUS=1` (the Linux check's `bus` step), never on the user's own bus.
    #[test]
    fn a_widget_asks_and_hears_of_changes_on_a_private_bus() {
        if !std::env::var("UZUMAKI_PRIVATE_BUS").is_ok_and(|v| v == "1") {
            eprintln!("not on a private session bus (UZUMAKI_PRIVATE_BUS=1 under dbus-run-session): skipping");
            return;
        }
        let (tx, rx) = mpsc::channel();
        let served = std::thread::spawn(move || {
            let answer: Answer = Arc::new(|req| match req {
                // Slow, as an answer from Apple is.
                Request::Sync => {
                    std::thread::sleep(Duration::from_millis(600));
                    Reply::Cast { lines: vec!["slow".into()] }
                }
                Request::Status => Reply::Status(Status { queued: 3, ..Default::default() }),
                other => Reply::Error { message: format!("{other:?}") },
            });
            serve(answer, &rx)
        });
        let conn = Connection::session().unwrap();
        let proxy = Proxy::new(&conn, NAME, PATH, "io.github.hanami117.uzumaki.Control").unwrap();
        let ask = |p: &Proxy, line: &str| p.call::<_, _, String>("Request", &(line,));
        let started = Instant::now();
        let status = loop {
            match ask(&proxy, r#"{"cmd":"status"}"#) {
                Ok(text) => break text,
                Err(e) if started.elapsed() > Duration::from_secs(5) => panic!("no answer: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        assert!(status.starts_with(r#"{"reply":"status""#) && status.contains(r#""queued":3"#), "{status}");
        assert!(ask(&proxy, "nonsense").unwrap().contains("bad request"));
        // A slow answer holds up nobody else's.
        std::thread::scope(|s| {
            let slow = s.spawn(|| ask(&proxy, r#"{"cmd":"sync"}"#).unwrap());
            std::thread::sleep(Duration::from_millis(100));
            let started = Instant::now();
            ask(&proxy, r#"{"cmd":"status"}"#).unwrap();
            assert!(started.elapsed() < Duration::from_millis(300), "{:?}", started.elapsed());
            assert!(slow.join().unwrap().contains("slow"));
        });
        let mut news = proxy.receive_signal("Changed").unwrap();
        tx.send(()).unwrap();
        assert!(news.next().is_some());
        drop(tx);
        served.join().unwrap().unwrap();
    }

    /// What a widget shows is news; the song's own clock is not.
    #[test]
    fn a_change_is_what_a_widget_would_show() {
        let song = |id: &str| crate::models::Song::parse(&serde_json::json!({"id": id, "attributes": {"name": id, "playParams": {"id": id}}})).unwrap();
        let mut s = State::offline();
        let mut last = fingerprint(&s);
        let mut news = |s: &State, what: &str| {
            let now = fingerprint(s);
            assert_ne!(now, last, "{what}");
            last = now;
        };
        s.play_list(&[song("1"), song("2"), song("3")], 0, "Mix");
        news(&s, "a list plays");
        s.playback.position = 17.0;
        s.playback.position_at = None;
        let before = fingerprint(&s);
        s.playback.position = 18.0;
        assert_eq!(fingerprint(&s), before, "the clock moves by itself");
        s.playback.state = crate::bridge::PlayState::Playing;
        news(&s, "it starts");
        s.playback.state = crate::bridge::PlayState::Paused;
        news(&s, "it pauses");
        s.playback.volume = 0.25;
        news(&s, "the volume");
        s.set_shuffle(true);
        news(&s, "shuffle");
        s.add_to_queue(&[song("9")]);
        news(&s, "a song added");
        s.session.authorized = true;
        news(&s, "signed in: the star can be set");
        s.ctl_favourite(Some(true), Some("1")).unwrap();
        news(&s, "the star");
    }

    /// A listener keeps its own clock: time passing is no news, a seek and a stall are.
    #[test]
    fn the_clock_is_news_only_when_it_jumps() {
        let start = Instant::now();
        let told = |position: f64, playing: bool, after: f64| Told { print: 1, position, playing, at: start + Duration::from_secs_f64(after) };
        assert!(!told(10.0, true, 0.0).is_old(&told(40.3, true, 30.0)));
        assert!(told(10.0, true, 0.0).is_old(&told(90.0, true, 30.0)), "a seek");
        assert!(told(10.0, true, 0.0).is_old(&told(12.0, true, 30.0)), "it stood still meanwhile");
        assert!(!told(10.0, false, 0.0).is_old(&told(10.0, false, 30.0)), "paused");
        assert!(told(10.0, false, 0.0).is_old(&told(50.0, false, 30.0)), "a seek while paused");
        assert!(told(10.0, true, 0.0).is_old(&Told { print: 2, ..told(10.0, true, 0.0) }));
    }
}
