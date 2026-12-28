//! In-process player for local files. CONTRACT (owned by the main session; the bodies are the
//! local-files agent's job):
//!
//! - One thread ("local-player") owns the audio output. It opens the default output device
//!   lazily on the first `play` and closes it on `stop`, so headless runs, tests and an app
//!   that never plays a local file never touch the sound card.
//! - Every `play` carries a generation number from the app. Every event the thread sends is
//!   tagged with the generation of the song it is about; the app drops events of older
//!   generations (a late `Ended` must never skip the song the user just clicked).
//! - Events, through `on_event(gen, event)`, in this order for a normal song:
//!   `NowPlaying(Some(song))`, `PlayState(Loading)`, `PlayState(Playing)`, then
//!   `Time { current, duration }` about 4 times a second while playing, and finally
//!   `PlayState(Ended)` once when the file has played to its end. `pause`/`resume` send
//!   `PlayState(Paused)`/`PlayState(Playing)`. A file that can't be opened or decoded sends
//!   `Error("Couldn't play “Title”: …")` then `PlayState(Stopped)`.
//! - `active` is true from `play` until `stop` (shared with `main.rs`).
//! - The output follows the system: when the default device changes (headphones plugged in,
//!   AirPods taken), or the device stops taking audio (unplugged: the position stops moving for
//!   `STALL_TICKS`), the song moves to the default device where it was. With no device left it
//!   pauses (`PlayState(Paused)`); Play tries again.
//! - `UZUMAKI_MUTE=1` (the agents' test switch, as for the bridge; the old `CADENCE_MUTE=1`
//!   still works) forces volume 0.
//! - AirPlay: the decoder is wrapped in a `tap::Tap` that copies the audio to the speaker
//!   session and silences this computer while a speaker takes it
//!   (the volume setting stays as it is). The thread tells the session whether a song is loaded,
//!   so one speaker session follows the hand-overs between this player and the bridge.
//! - Sound (Settings → Sound, `dsp`/`chain`): each song plays through
//!   `Track → Deck → Fx → Tap`, so ReplayGain, the equalizer, the speed and crossfades reach the
//!   speakers too. `SetNext` names the song after this one (the app keeps it up to date): near
//!   the end of the current song (`PRELOAD_S` + the crossfade) the thread opens it and either
//!   appends its chain to the sink (gapless: the sink's queue moves on without a gap) or offers
//!   it to the current deck (crossfade). When the player moves on by itself it sends the next
//!   song's generation: `NowPlaying(Some(next))`, `PlayState(Playing)`, `Time` (no `Ended`).
//! - The position is the song's clock (`TrackCtl`): song seconds, whatever the speed.
//! - Subsonic streams (`Media::Remote`) never block this thread or the audio callback: they are
//!   opened on a "stream-open" thread (the answer comes back as `Cmd::Opened`, tagged with a
//!   ticket so a late one for a song replaced since is dropped) and decoded on their own thread
//!   (`feed::Feed`). While one opens, Pause/Seek/Stop/Play act at once on what is wanted. A
//!   stream that runs dry plays silence and says `Loading` (the clock stands still), then
//!   `Playing`. A stream that breaks is opened again where it was (`MAX_RECOVER` times, with a
//!   pause), then `Error` + `Stopped`. A transcode seeks by opening again at the time.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};

use super::chain::{BoxSource, Deck, DeckCtl, Fx, Track, TrackCtl};
use super::dsp::{self, RgTags, Shared, Sound};
use super::feed::Feed;
use super::opus;
use super::resample::Resample;
use super::tap::{CastSink, Gain, Tap};
use crate::bridge::{Event, PlayState};
use crate::models::Song;

/// Commands to the player thread.
#[derive(Debug)]
pub enum Cmd {
    /// Start `media` from `start_at` seconds at `volume` (0..1), replacing whatever plays.
    /// `album`: the queue plays the song's album in order (album ReplayGain).
    Play { generation: u64, song: Song, media: Media, start_at: f64, volume: f64, album: bool },
    /// The song after the current one, to open ahead (gapless, crossfade); `None`: nothing
    /// follows by itself (the app decides at `Ended`).
    SetNext(Option<NextSong>),
    /// Settings → Sound changed.
    Sound(Sound),
    Pause,
    Resume,
    /// Seconds from the start.
    Seek(f64),
    /// 0..1, linear (as MusicKit's volume).
    Volume(f64),
    /// Stop and close the output device.
    Stop,
    /// A stream opened off this thread (internal).
    Opened(Landed),
}

/// A stream opened on a "stream-open" thread, for the open of `ticket`.
pub struct Landed {
    ticket: u64,
    result: Result<Src, String>,
}

impl fmt::Debug for Landed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Landed({}, {})", self.ticket, if self.result.is_ok() { "ok" } else { "failed" })
    }
}

/// The song to play after the current one, under its own generation.
#[derive(Clone, Debug)]
pub struct NextSong {
    pub generation: u64,
    pub song: Song,
    pub media: Media,
    pub album: bool,
}

/// Where a song's audio comes from.
#[derive(Clone, Debug)]
pub enum Media {
    File(PathBuf),
    /// Streamed from the Subsonic server.
    Remote(Arc<crate::subsonic::play::Remote>),
    /// Can't play, and why (the server is off, say): the player says so as for a bad file.
    Missing(String),
}

impl Media {
    /// A local file's path, or a Subsonic song's stream; `None` for Apple songs.
    pub fn of(song: &Song) -> Option<Media> {
        if let Some(p) = song.local_path() {
            return Some(Media::File(p.to_path_buf()));
        }
        if song.is_subsonic() {
            return Some(match crate::subsonic::remote(&song.id) {
                Ok(r) => Media::Remote(Arc::new(r)),
                Err(e) => Media::Missing(e),
            });
        }
        None
    }

    /// ReplayGain values: the file's tags, or what the server said.
    fn replaygain(&self) -> RgTags {
        match self {
            Media::File(p) => super::replaygain::read(p),
            Media::Remote(r) => r.replaygain(),
            Media::Missing(_) => RgTags::default(),
        }
    }
}

/// Handle to the player thread. Cheap to clone.
#[derive(Clone)]
pub struct LocalPlayer {
    tx: Sender<Cmd>,
    active: Arc<AtomicBool>,
    /// The tap's gain: its hold is set here, on the caller's thread, before a quiet seek is sent.
    gain: Gain,
}

impl LocalPlayer {
    /// Starts the thread (it sleeps until the first command). `active` is shared with `main.rs`.
    pub fn spawn(on_event: impl Fn(u64, Event) + Send + 'static, active: Arc<AtomicBool>) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let gain = Gain::new(1.0);
        let g = gain.clone();
        std::thread::Builder::new()
            .name("local-player".into())
            .spawn({
                let tx = tx.clone();
                move || run(rx, tx, on_event, g)
            })
            .expect("spawn local-player thread");
        Self { tx, active, gain }
    }

    pub fn play(&self, generation: u64, song: &Song, start_at: f64, volume: f64, album: bool) {
        let Some(media) = Media::of(song) else { return };
        self.active.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Play { generation, song: song.clone(), media, start_at, volume, album });
    }

    /// The song that follows the current one by itself (`None`: none).
    pub fn set_next(&self, next: Option<(u64, &Song, bool)>) {
        let next = next.and_then(|(generation, song, album)| Some(NextSong { generation, media: Media::of(song)?, song: song.clone(), album }));
        let _ = self.tx.send(Cmd::SetNext(next));
    }

    pub fn set_sound(&self, sound: &Sound) {
        let _ = self.tx.send(Cmd::Sound(sound.clone()));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(Cmd::Resume);
    }

    pub fn seek(&self, seconds: f64) {
        let _ = self.tx.send(Cmd::Seek(seconds));
    }

    /// A seek nobody may hear on its way: this computer stays silent from now until it has landed
    /// (then fades in). Back from the speakers, the old place would be heard for a moment otherwise.
    pub fn seek_quiet(&self, seconds: f64) {
        self.gain.hold(true);
        if self.tx.send(Cmd::Seek(seconds)).is_err() {
            self.gain.hold(false);
        }
    }

    pub fn set_volume(&self, volume: f64) {
        let _ = self.tx.send(Cmd::Volume(volume));
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
    }
}

/// How often the thread wakes up to report the position and look for the end of the file.
const TICK: Duration = Duration::from_millis(250);
/// While playing, the default output device is looked at every this many ticks (2 s).
const DEVICE_TICKS: u32 = 8;
/// Playing, but the position hasn't moved for this many ticks (3 s): the device stopped taking
/// audio (unplugged, Bluetooth gone). The song moves to the default device.
const STALL_TICKS: u32 = 12;
/// Reopens for a stall before giving up (paused, `Session::lost`).
const MAX_STALLS: u32 = 2;
/// The next song is opened this long (seconds) before the current one ends, plus the crossfade.
const PRELOAD_S: f64 = 10.0;
/// A stream starts once this much audio is decoded (or it ended).
const PREROLL_S: f64 = 0.4;
/// …and gives up when that takes longer than this (the stream's own stall limit is 25 s).
const READY_TIMEOUT: Duration = Duration::from_secs(40);
/// A stream that broke while playing is opened again this many times in a row.
const MAX_RECOVER: u32 = 3;
/// Played this far past the place it was opened again at: the count starts over.
const RECOVERED_S: f64 = 20.0;

/// The pause before opening a broken stream again, try `n` (1-based): 0, 2, 4 s.
fn recover_delay(n: u32) -> Duration {
    let unit = if cfg!(test) { 20 } else { 2000 };
    Duration::from_millis(unit * u64::from(n.saturating_sub(1)))
}

/// Where sinks come from: the real sound card, or (in tests) a device-less queue.
pub(crate) trait Output {
    /// A fresh sink, opening the device when it isn't open yet (or isn't the default any more).
    fn sink(&mut self) -> Result<Sink, String>;
    /// Closes the device.
    fn close(&mut self);
    /// Whether the system's default device is another one than the device open now.
    fn moved(&mut self) -> bool;
}

/// The default output device, opened lazily.
#[derive(Default)]
pub(crate) struct DeviceOutput {
    stream: Option<OutputStream>,
    /// The name the default device had when the stream was opened.
    device: Option<String>,
}

/// The system's default output device's name, None when there is none (or no name).
fn default_device() -> Option<String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    rodio::cpal::default_host().default_output_device()?.name().ok()
}

impl Output for DeviceOutput {
    fn sink(&mut self) -> Result<Sink, String> {
        if self.stream.is_some() && self.moved() {
            self.close();
        }
        if self.stream.is_none() {
            let mut stream = OutputStreamBuilder::open_default_stream().map_err(|e| format!("no audio output ({e})"))?;
            stream.log_on_drop(false);
            self.stream = Some(stream);
            self.device = default_device();
        }
        let stream = self.stream.as_ref().expect("just opened");
        let cfg = stream.config();
        Ok(connect(stream.mixer(), cfg.channel_count(), cfg.sample_rate()))
    }

    fn close(&mut self) {
        self.stream = None;
        self.device = None;
    }

    fn moved(&mut self) -> bool {
        // No name (or no device at all) says nothing: the stall check covers a device that's gone.
        self.stream.is_some() && default_device().is_some_and(|d| self.device.as_ref() != Some(&d))
    }
}

/// A sink on the device's mixer. Its audio reaches the mixer already in the device's format
/// (`resample`), so rodio's linear converter (`Sink::connect_new`) never touches it.
pub(crate) fn connect(mixer: &rodio::mixer::Mixer, channels: u16, rate: u32) -> Sink {
    let (sink, out) = Sink::new();
    mixer.add(Resample::new(out, channels, rate));
    sink
}

/// How the next song was set up.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ahead {
    /// Its own chain, after the current one in the sink's queue.
    Queued,
    /// Offered to the current deck for a crossfade.
    Mixed,
}

/// The next song, opened.
struct Next {
    generation: u64,
    song: Song,
    media: Media,
    reseek: bool,
    album: bool,
    rg: RgTags,
    track: Arc<TrackCtl>,
    /// Its own deck (queued) or the current one (mixed).
    deck: Arc<DeckCtl>,
    duration: f64,
    ahead: Ahead,
    feed: Option<Arc<Feed>>,
}

/// The song that is loaded.
struct Session {
    generation: u64,
    sink: Sink,
    duration: f64,
    ended: bool,
    /// The song's clock and ReplayGain; the deck it plays in, and its switches seen so far.
    track: Arc<TrackCtl>,
    deck: Arc<DeckCtl>,
    switched: u64,
    rg: RgTags,
    album: bool,
    /// The next song, once opened.
    next: Option<Next>,
    /// What plays, to open it again on another device.
    song: Song,
    media: Media,
    /// A stream that can't seek by bytes (a transcode): a seek opens it again at the time.
    reseek: bool,
    /// The position at the last tick and for how many ticks it hasn't moved while playing.
    last_pos: f64,
    still: u32,
    /// Reopens for a stall in a row without the position moving since.
    stalls: u32,
    /// The device went away and no other could be opened: paused until Play tries again.
    lost: bool,
    /// A stream's decoder (`Media::Remote`).
    feed: Option<Arc<Feed>>,
    /// The stream ran dry and `Loading` was said.
    buffering: bool,
    /// Times the stream was opened again after breaking, and where the last one started.
    recover: u32,
    recovered_at: f64,
}

impl Session {
    fn position(&self) -> f64 {
        let current = self.track.position();
        if self.duration > 0.0 { current.min(self.duration) } else { current }
    }
}

/// The playing logic, independent of the sound card.
struct Engine<O: Output, E: Fn(u64, Event)> {
    output: O,
    emit: E,
    session: Option<Session>,
    volume: f64,
    mute: bool,
    /// AirPlay: where the tapped audio goes, and the app's volume for the copy.
    tap: Option<Arc<dyn CastSink>>,
    tap_gain: Gain,
    /// Ticks since the default device was last looked at.
    device_ticks: u32,
    /// Settings → Sound, and what the audio thread reads of it.
    sound: Sound,
    shared: Arc<Shared>,
    /// The song the app wants after the current one.
    want: Option<NextSong>,
    /// To send `Cmd::Opened` back; `None` (tests): streams open on this thread.
    self_tx: Option<Sender<Cmd>>,
    /// The last ticket given to an open.
    ticket: u64,
    /// A song being opened off this thread (no session meanwhile).
    pending: Option<Pending>,
    /// The next song being opened off this thread: (ticket, its generation).
    preloading: Option<(u64, u64)>,
}

/// Why a stream is being opened.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Play,
    /// A seek in a transcode.
    Reload,
    /// It broke while playing; this is try number `n`.
    Recover(u32),
}

/// A song being opened off the player thread, and what was asked of it meanwhile.
struct Pending {
    ticket: u64,
    generation: u64,
    song: Song,
    media: Media,
    album: bool,
    start_at: f64,
    paused: bool,
    /// Seeked to `start_at` after the open was sent.
    dirty: bool,
    kind: Kind,
}

/// A decoder ready for a track: where it starts, whether a seek must open it again, and its
/// feed (streams).
pub struct Src {
    source: BoxSource,
    start: f64,
    reseek: bool,
    feed: Option<Arc<Feed>>,
}

/// Opens `media` at `start_at` seconds (blocking: the network for streams). `length`: the
/// song's, in seconds (0: unknown).
fn source_of(media: &Media, start_at: f64, length: f64) -> Result<Src, String> {
    match media {
        Media::File(path) => {
            let mut decoder = open_decoder(path)?;
            // Seek the decoder itself: `Sink::try_seek` waits for the audio thread.
            let start = if start_at > 0.0 && decoder.try_seek(Duration::from_secs_f64(start_at)).is_ok() { start_at } else { 0.0 };
            Ok(Src { source: decoder, start, reseek: false, feed: None })
        }
        Media::Remote(r) => open_remote(r, start_at, length),
        Media::Missing(e) => Err(e.clone()),
    }
}

/// A file opened for the chain: its track, the track's handle and ReplayGain values, and its
/// length (the song's when it has one, else the decoder's).
struct Opened {
    track: Track,
    ctl: Arc<TrackCtl>,
    rg: RgTags,
    duration: f64,
    /// See `Session::reseek`.
    reseek: bool,
    feed: Option<Arc<Feed>>,
}

/// Opens a Subsonic stream for rodio at `at` seconds, decoding on its own thread: the decoder,
/// the song time it starts at, whether a seek must open it again. Returns once `PREROLL_S` of
/// audio is ready. An original that won't decode is tried once more as a transcode.
///
/// A transcode has no length, so a server that closes it early would sound like its end: one
/// that stops well before `length` (more than 10 s or 5 %) is taken as broken instead (the
/// player opens it again there). Originals know their length (`HttpStream` checks it).
fn open_remote(r: &crate::subsonic::play::Remote, at: f64, length: f64) -> Result<Src, String> {
    let attempt = |force: bool| -> Result<Src, String> {
        let o = r.open(at, force)?;
        let len = o.stream.len();
        let seekable = o.stream.seekable();
        let health = o.stream.health();
        // A stream that broke while the decoder read its header says so, not "can't decode".
        let mut decoder = decoder_of(o.stream, len, seekable, o.hint.as_deref())
            .map_err(|e| health.error().unwrap_or_else(|| format!("can't decode it: {e}")))?;
        let (start, reseek) = if o.transcoded || !seekable {
            (o.starts_at, true)
        } else {
            (if at > 0.0 && decoder.try_seek(Duration::from_secs_f64(at)).is_ok() { at } else { 0.0 }, false)
        };
        let cancel = health.clone();
        let short = (reseek && length > 0.0).then(|| length - (length * 0.05).max(10.0));
        let failure = move |end: f64| {
            health.error().or_else(|| short.filter(|&s| start + end < s).map(|_| format!("the stream ended early, at {:.0} s", start + end)))
        };
        let (source, feed) = Feed::start(decoder, failure, move || cancel.cancel());
        feed.wait_ready(PREROLL_S, READY_TIMEOUT)?;
        Ok(Src { source: Box::new(source), start, reseek, feed: Some(feed) })
    };
    match attempt(false) {
        Ok(x) => Ok(x),
        Err(e) if r.plan().is_none() && e.starts_with("can't decode") => {
            eprintln!("uzumaki: subsonic {}: {e}; asking for a transcode", r.id);
            attempt(true)
        }
        Err(e) => Err(e),
    }
}

/// Opens `path` for rodio: byte length and extension hint help seeking and m4a.
fn open_decoder(path: &Path) -> Result<BoxSource, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    decoder_of(BufReader::new(file), Some(len), true, ext.as_deref())
}

/// A decoder for `data`: Ogg Opus through `opus::OpusSource` (symphonia 0.5 has no Opus
/// decoder), everything else through rodio's symphonia. Only Ogg-looking data (by `hint`, or
/// none) is sniffed, so a stream that can't rewind is never read ahead of its decoder.
fn decoder_of<R: Read + Seek + Send + Sync + 'static>(mut data: R, len: Option<u64>, seekable: bool, hint: Option<&str>) -> Result<BoxSource, String> {
    if matches!(hint, None | Some("ogg" | "oga" | "opus")) && opus::sniff(&mut data) {
        return Ok(Box::new(opus::OpusSource::new(data, len, seekable)?));
    }
    let mut builder = Decoder::builder().with_data(data).with_seekable(seekable);
    if let Some(len) = len {
        builder = builder.with_byte_len(len);
    }
    if let Some(h) = hint {
        builder = builder.with_hint(h);
    }
    Ok(Box::new(builder.build().map_err(|e| e.to_string())?))
}

impl<O: Output, E: Fn(u64, Event)> Engine<O, E> {
    fn new(output: O, emit: E, mute: bool) -> Self {
        let sound = Sound::default();
        let shared = Arc::new(Shared::new(&sound));
        Self {
            output,
            emit,
            session: None,
            volume: 1.0,
            mute,
            tap: None,
            tap_gain: Gain::new(1.0),
            device_ticks: 0,
            sound,
            shared,
            want: None,
            self_tx: None,
            ticket: 0,
            pending: None,
            preloading: None,
        }
    }

    fn with_tap(mut self, tap: Option<Arc<dyn CastSink>>) -> Self {
        self.tap = tap;
        self
    }

    fn gain(&self) -> f32 {
        if self.mute { 0.0 } else { self.volume.clamp(0.0, 1.0) as f32 }
    }

    fn handle(&mut self, cmd: Cmd) {
        self.handle_cmd(cmd);
        self.tap_gain.set(self.volume as f32);
        if let Some(t) = &self.tap {
            t.set_active(self.session.is_some() || self.pending.is_some());
        }
    }

    fn handle_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Play { generation, song, media, start_at, volume, album } => {
                self.want = None;
                self.play(generation, song, &media, start_at, volume, album)
            }
            Cmd::SetNext(next) => self.set_next(next),
            Cmd::Sound(sound) => self.set_sound(sound),
            Cmd::Opened(l) => self.landed(l),
            Cmd::Pause => {
                if let Some(p) = self.pending.as_mut() {
                    p.paused = true;
                    (self.emit)(p.generation, Event::PlayState(PlayState::Paused));
                    return;
                }
                if let Some(s) = self.session.as_ref().filter(|s| !s.ended) {
                    s.sink.pause();
                    (self.emit)(s.generation, Event::PlayState(PlayState::Paused));
                }
            }
            Cmd::Resume => {
                if let Some(p) = self.pending.as_mut() {
                    p.paused = false;
                    (self.emit)(p.generation, Event::PlayState(PlayState::Loading));
                    return;
                }
                let Some(s) = self.session.as_ref().filter(|s| !s.ended) else { return };
                // Lost, or the default device changed while paused: play on the default one.
                if s.lost || self.output.moved() {
                    return self.reopen(false, 0);
                }
                if let Some(s) = self.session.as_mut() {
                    s.still = 0;
                    s.sink.play();
                    let state = if s.buffering { PlayState::Loading } else { PlayState::Playing };
                    (self.emit)(s.generation, Event::PlayState(state));
                }
            }
            Cmd::Seek(secs) => {
                if let Some(p) = self.pending.as_mut() {
                    // Opening: it starts there instead (`landed`).
                    let d = p.song.duration;
                    p.start_at = if d > 0.0 { secs.min(d) } else { secs }.max(0.0);
                    p.dirty = true;
                    let (generation, current) = (p.generation, p.start_at);
                    (self.emit)(generation, Event::Time { current, duration: d });
                    self.tap_gain.hold(false);
                    return;
                }
                // A fade that has begun belongs to the next song now: say so before the seek
                // (which lands in it, `Deck::try_seek`).
                self.follow();
                if self.session.as_ref().is_some_and(|s| s.reseek && !s.ended) {
                    let target = self.session.as_ref().map_or(0.0, |s| if s.duration > 0.0 { secs.min(s.duration) } else { secs }.max(0.0));
                    if self.self_tx.is_some() && self.session.as_ref().is_some_and(|s| matches!(s.media, Media::Remote(_))) {
                        self.reopen_at(target, Kind::Reload, Duration::ZERO);
                        self.tap_gain.hold(false);
                        return;
                    }
                    self.reload(target);
                    self.tap_gain.hold(false);
                    self.send_time();
                    return;
                }
                if let Some(s) = self.session.as_mut().filter(|s| !s.ended) {
                    let target = if s.duration > 0.0 { secs.min(s.duration) } else { secs }.max(0.0);
                    // The track's clock follows its seek.
                    let _ = s.sink.try_seek(Duration::from_secs_f64(target));
                    s.last_pos = target;
                    s.still = 0;
                }
                // `try_seek` returns once the audio thread has taken the seek: a quiet seek is over.
                self.tap_gain.hold(false);
                self.send_time();
            }
            Cmd::Volume(v) => {
                self.volume = v;
                if let Some(s) = &self.session {
                    s.sink.set_volume(self.gain());
                }
            }
            Cmd::Stop => {
                self.session = None;
                self.pending = None;
                self.preloading = None;
                self.want = None;
                self.output.close();
            }
        }
    }

    fn play(&mut self, generation: u64, song: Song, media: &Media, start_at: f64, volume: f64, album: bool) {
        if let Some(old) = self.session.take() {
            old.sink.stop();
        }
        self.pending = None;
        self.preloading = None;
        self.volume = volume;
        (self.emit)(generation, Event::NowPlaying(Some(song.clone())));
        (self.emit)(generation, Event::PlayState(PlayState::Loading));
        if self.opens_apart(media) {
            let ticket = self.spawn_open(media.clone(), start_at, song.duration, Duration::ZERO);
            let media = media.clone();
            self.pending = Some(Pending { ticket, generation, song, media, album, start_at, paused: false, dirty: false, kind: Kind::Play });
            return;
        }
        match self.load(generation, &song, media, start_at, album) {
            Ok(session) => {
                self.session = Some(session);
                (self.emit)(generation, Event::PlayState(PlayState::Playing));
                self.send_time();
            }
            Err(e) => {
                (self.emit)(generation, Event::Error(format!("Couldn't play “{}”: {e}", song.title)));
                (self.emit)(generation, Event::PlayState(PlayState::Stopped));
            }
        }
    }

    /// Opens `media` from `start_at` seconds as a track at its ReplayGain.
    fn open(&self, song: &Song, media: &Media, start_at: f64, album: bool) -> Result<Opened, String> {
        Ok(self.track_of(song, media, source_of(media, start_at, song.duration)?, album))
    }

    /// An opened decoder as a track at its ReplayGain.
    fn track_of(&self, song: &Song, media: &Media, src: Src, album: bool) -> Opened {
        let rg = if self.sound.replaygain == dsp::RgMode::Off { RgTags::default() } else { media.replaygain() };
        let gain = dsp::rg_gain(&rg, &self.sound, album);
        let (track, ctl) = Track::new(src.source, src.start, gain);
        let track = match &src.feed {
            Some(f) => track.with_gaps(f.silent()),
            None => track,
        };
        let duration = if song.duration > 0.0 { song.duration } else { ctl.duration().unwrap_or(0.0) };
        Opened { track, ctl, rg, duration, reseek: src.reseek, feed: src.feed }
    }

    /// Streams open on a thread of their own (unless there's no way back: tests).
    fn opens_apart(&self, media: &Media) -> bool {
        self.self_tx.is_some() && matches!(media, Media::Remote(_))
    }

    /// Opens `media` at `start_at` on a "stream-open" thread, after `delay`; the result comes
    /// back as `Cmd::Opened` under the returned ticket.
    fn spawn_open(&mut self, media: Media, start_at: f64, length: f64, delay: Duration) -> u64 {
        self.ticket += 1;
        let ticket = self.ticket;
        let Some(tx) = self.self_tx.clone() else { return ticket };
        let spawned = std::thread::Builder::new().name("stream-open".into()).spawn(move || {
            std::thread::sleep(delay);
            // The engine may be gone (the app quit): the stream is dropped with the message.
            let _ = tx.send(Cmd::Opened(Landed { ticket, result: source_of(&media, start_at, length) }));
        });
        if let Err(e) = spawned {
            let tx = self.self_tx.clone().expect("checked");
            let _ = tx.send(Cmd::Opened(Landed { ticket, result: Err(format!("no thread to open it ({e})")) }));
        }
        ticket
    }

    /// Stops the current stream and opens it again at `at` off this thread, paused if it was.
    fn reopen_at(&mut self, at: f64, kind: Kind, delay: Duration) {
        let Some(old) = self.session.take() else { return };
        let paused = old.sink.is_paused();
        old.sink.stop();
        self.preloading = None;
        let ticket = self.spawn_open(old.media.clone(), at, old.song.duration, delay);
        let generation = old.generation;
        self.pending = Some(Pending { ticket, generation, song: old.song, media: old.media, album: old.album, start_at: at, paused, dirty: false, kind });
        if !paused {
            (self.emit)(generation, Event::PlayState(PlayState::Loading));
        }
        (self.emit)(generation, Event::Time { current: at, duration: old.duration });
    }

    /// A stream opened off this thread: it becomes the session (or the next song), unless it
    /// was replaced since.
    fn landed(&mut self, l: Landed) {
        if let Some((ticket, generation)) = self.preloading
            && ticket == l.ticket
        {
            self.preloading = None;
            return self.next_landed(generation, l.result);
        }
        if self.pending.as_ref().is_none_or(|p| p.ticket != l.ticket) {
            return; // replaced since: dropping it closes the stream
        }
        let mut p = self.pending.take().expect("checked");
        let mut src = match l.result {
            Ok(src) => src,
            Err(e) => return self.open_failed(p, e),
        };
        if p.dirty {
            // Seeked while it opened: a transcode opens again there, a file seeks.
            if src.reseek {
                p.dirty = false;
                p.ticket = self.spawn_open(p.media.clone(), p.start_at, p.song.duration, Duration::ZERO);
                self.pending = Some(p);
                return;
            }
            if src.source.try_seek(Duration::from_secs_f64(p.start_at)).is_ok() {
                src.start = p.start_at;
            }
        }
        let o = self.track_of(&p.song, &p.media, src, p.album);
        match self.start_session(p.generation, &p.song, &p.media, p.album, o) {
            Ok(mut s) => {
                if p.paused {
                    s.sink.pause();
                }
                if let Kind::Recover(n) = p.kind {
                    s.recover = n;
                    s.recovered_at = p.start_at;
                }
                self.session = Some(s);
                if !p.paused {
                    (self.emit)(p.generation, Event::PlayState(PlayState::Playing));
                }
                self.send_time();
            }
            Err(e) => self.open_failed(p, e),
        }
    }

    /// An open off this thread failed: a stream that broke while playing is tried again a few
    /// times; otherwise the app hears why (it skips or stops, `state::local`).
    fn open_failed(&mut self, mut p: Pending, e: String) {
        if let Kind::Recover(n) = p.kind
            && n < MAX_RECOVER
        {
            eprintln!("uzumaki: stream of “{}” still broken ({e}); trying again", p.song.title);
            p.kind = Kind::Recover(n + 1);
            p.ticket = self.spawn_open(p.media.clone(), p.start_at, p.song.duration, recover_delay(n + 1));
            self.pending = Some(p);
            return;
        }
        let message = match p.kind {
            Kind::Recover(_) => format!("Lost the stream of “{}”: {e}", p.song.title),
            _ => format!("Couldn't play “{}”: {e}", p.song.title),
        };
        (self.emit)(p.generation, Event::Error(message));
        (self.emit)(p.generation, Event::PlayState(PlayState::Stopped));
    }

    /// The current stream broke and won't come back by itself: open it again where it was.
    fn recover(&mut self, e: String) {
        let Some(s) = self.session.as_ref() else { return };
        let at = s.position();
        let tries = if at > s.recovered_at + RECOVERED_S { 0 } else { s.recover };
        if !self.opens_apart(&s.media) || tries >= MAX_RECOVER {
            let s = self.session.take().expect("checked");
            s.sink.stop();
            (self.emit)(s.generation, Event::Error(format!("Lost the stream of “{}”: {e}", s.song.title)));
            (self.emit)(s.generation, Event::PlayState(PlayState::Stopped));
            return;
        }
        eprintln!("uzumaki: stream of “{}” broke at {at:.1} s ({e}); opening it again", s.song.title);
        self.reopen_at(at, Kind::Recover(tries + 1), recover_delay(tries + 1));
    }

    /// The next song, opened off this thread, arrived.
    fn next_landed(&mut self, generation: u64, result: Result<Src, String>) {
        let Some(want) = self.want.clone().filter(|w| w.generation == generation) else { return };
        match result {
            Ok(src) => {
                let o = self.track_of(&want.song, &want.media, src, want.album);
                self.attach_next(want, o);
            }
            // It can't be opened: the app finds out when it plays it (`Ended` first).
            Err(_) => self.want = None,
        }
    }

    /// A deck's chain as the sink plays it: the EQ and speed, then the tap.
    fn chain(&self, deck: Deck) -> BoxSource {
        let fx = Fx::new(deck, self.shared.clone());
        match &self.tap {
            Some(t) => {
                self.tap_gain.set(self.volume as f32);
                Box::new(Tap::new(fx, t.clone(), self.tap_gain.clone()))
            }
            None => Box::new(fx),
        }
    }

    fn load(&mut self, generation: u64, song: &Song, media: &Media, start_at: f64, album: bool) -> Result<Session, String> {
        let o = self.open(song, media, start_at, album)?;
        self.start_session(generation, song, media, album, o)
    }

    /// A sink playing `o`.
    fn start_session(&mut self, generation: u64, song: &Song, media: &Media, album: bool, o: Opened) -> Result<Session, String> {
        let sink = self.output.sink()?;
        sink.pause(); // no blip from the start while we seek
        sink.set_volume(self.gain());
        let (deck, deck_ctl) = Deck::new(o.track);
        sink.append(self.chain(deck));
        sink.play();
        let at = o.ctl.position();
        Ok(Session {
            generation,
            sink,
            duration: o.duration,
            ended: false,
            track: o.ctl,
            deck: deck_ctl,
            switched: 0,
            rg: o.rg,
            album,
            next: None,
            song: song.clone(),
            media: media.clone(),
            reseek: o.reseek,
            last_pos: at,
            still: 0,
            stalls: 0,
            lost: false,
            feed: o.feed,
            buffering: false,
            recover: 0,
            recovered_at: 0.0,
        })
    }

    /// The app named the song after this one.
    fn set_next(&mut self, next: Option<NextSong>) {
        if self.want.as_ref().map(|n| n.generation) == next.as_ref().map(|n| n.generation) {
            return;
        }
        self.want = next;
        self.preloading = None;
        self.drop_next();
    }

    /// Lets go of the next song opened for another one. A fade that has begun stays (the tick
    /// moves on to it; the app then corrects).
    fn drop_next(&mut self) {
        let Some(s) = self.session.as_mut() else { return };
        let Some(n) = s.next.as_ref() else { return };
        let gone = match n.ahead {
            Ahead::Mixed => n.deck.withdraw(),
            // Already playing once the current file gave its last sample.
            Ahead::Queued => !s.track.done() && {
                n.deck.cancel();
                true
            },
        };
        if gone {
            s.next = None;
        }
    }

    fn set_sound(&mut self, sound: Sound) {
        let sound = sound.clamped();
        let rg_was_off = self.sound.replaygain == dsp::RgMode::Off;
        let ahead_was = (self.sound.crossfade > 0.0, self.sound.gapless);
        self.sound = sound;
        self.shared.set(&self.sound);
        let sound = &self.sound;
        if let Some(s) = self.session.as_mut() {
            // Tags weren't read while ReplayGain was off.
            if rg_was_off && sound.replaygain != dsp::RgMode::Off {
                s.rg = s.media.replaygain();
                if let Some(n) = s.next.as_mut() {
                    n.rg = n.media.replaygain();
                }
            }
            s.track.set_gain(dsp::rg_gain(&s.rg, sound, s.album));
            if let Some(n) = &s.next {
                n.track.set_gain(dsp::rg_gain(&n.rg, sound, n.album));
            }
        }
        // Crossfade or gapless switched: the next song is set up again the new way.
        if ahead_was != (self.sound.crossfade > 0.0, self.sound.gapless) {
            self.drop_next();
        }
    }

    /// Opens the next song when the current one is close enough to its end.
    fn preload(&mut self) {
        let fade = f64::from(self.sound.crossfade);
        if fade <= 0.0 && !self.sound.gapless {
            return;
        }
        let Some(want) = self.want.clone() else { return };
        let Some(s) = self.session.as_ref() else { return };
        if s.next.is_some() || s.ended || s.lost {
            return;
        }
        let known = s.track.duration().filter(|d| *d > 0.0);
        let left = known.or((s.duration > 0.0).then_some(s.duration)).map(|d| d - s.position());
        if left.is_some_and(|l| l > PRELOAD_S + fade) {
            return;
        }
        if self.opens_apart(&want.media) {
            if self.preloading.is_none() {
                let ticket = self.spawn_open(want.media.clone(), 0.0, want.song.duration, Duration::ZERO);
                self.preloading = Some((ticket, want.generation));
            }
            return;
        }
        let o = match self.open(&want.song, &want.media, 0.0, want.album) {
            Ok(o) => o,
            // It can't be opened: the app finds out when it plays it (`Ended` first).
            Err(_) => {
                self.want = None;
                return;
            }
        };
        self.attach_next(want, o);
    }

    /// Sets the opened next song up after the current one (gapless) or for a crossfade.
    fn attach_next(&mut self, want: NextSong, o: Opened) {
        let fade = f64::from(self.sound.crossfade);
        let Some(s) = self.session.as_ref() else { return };
        if s.next.is_some() || s.ended || s.lost {
            return;
        }
        let known = s.track.duration().filter(|d| *d > 0.0);
        // A crossfade needs the current file's length (the fade starts that far from its end),
        // and takes at most half of either song.
        let (ahead, deck) = match known {
            Some(cur) if fade > 0.0 => {
                let secs = fade.min(cur / 2.0).min(if o.duration > 0.0 { o.duration / 2.0 } else { fade });
                s.deck.offer(o.track, secs as f32, s.track.rate);
                (Ahead::Mixed, s.deck.clone())
            }
            _ if self.sound.gapless || fade > 0.0 => {
                let (deck, ctl) = Deck::new(o.track);
                s.sink.append(self.chain(deck));
                (Ahead::Queued, ctl)
            }
            _ => return,
        };
        let s = self.session.as_mut().expect("checked");
        s.next = Some(Next {
            generation: want.generation,
            song: want.song,
            media: want.media,
            reseek: o.reseek,
            album: want.album,
            rg: o.rg,
            track: o.ctl,
            deck,
            duration: o.duration,
            ahead,
            feed: o.feed,
        });
    }

    /// The player moved on to the next song by itself (gapless, or a fade began): it is the
    /// current song now, and the app hears so under its generation.
    fn follow(&mut self) {
        let Some(s) = self.session.as_mut() else { return };
        let moved = match s.next.as_ref().map(|n| n.ahead) {
            Some(Ahead::Mixed) => s.deck.switched() != s.switched,
            Some(Ahead::Queued) => s.track.done(),
            None => false,
        };
        if !moved {
            return;
        }
        let n = s.next.take().expect("checked");
        if n.ahead == Ahead::Queued {
            s.deck = n.deck;
        }
        s.switched = s.deck.switched();
        s.generation = n.generation;
        s.song = n.song;
        s.media = n.media;
        s.reseek = n.reseek;
        s.feed = n.feed;
        s.buffering = false;
        s.recover = 0;
        s.track = n.track;
        s.rg = n.rg;
        s.album = n.album;
        s.duration = n.duration;
        s.ended = false;
        s.last_pos = s.track.position();
        s.still = 0;
        s.stalls = 0;
        self.want = None;
        let (generation, song) = (s.generation, s.song.clone());
        (self.emit)(generation, Event::NowPlaying(Some(song)));
        (self.emit)(generation, Event::PlayState(PlayState::Playing));
        self.send_time();
    }

    fn send_time(&self) {
        if let Some(s) = &self.session {
            (self.emit)(s.generation, Event::Time { current: s.position(), duration: s.duration });
        }
    }

    /// Opens the song again at `at` seconds on the same device, paused if it was (a seek in a
    /// stream that can't seek by bytes).
    fn reload(&mut self, at: f64) {
        let Some(old) = self.session.take() else { return };
        let paused = old.sink.is_paused();
        old.sink.stop();
        match self.load(old.generation, &old.song, &old.media, at, old.album) {
            Ok(mut s) => {
                if paused {
                    s.sink.pause();
                }
                s.stalls = old.stalls;
                self.session = Some(s);
            }
            Err(e) => {
                (self.emit)(old.generation, Event::Error(format!("Couldn't play “{}”: {e}", old.song.title)));
                (self.emit)(old.generation, Event::PlayState(PlayState::Stopped));
            }
        }
    }

    /// Moves the song to the default device, where it was: paused if it was paused, or playing
    /// (`keep_paused` false: Play). No device: paused and `lost`, until Play tries again.
    fn reopen(&mut self, keep_paused: bool, stalls: u32) {
        let Some(old) = self.session.take() else { return };
        let at = if old.lost { old.last_pos } else { old.position() };
        let paused = keep_paused && old.sink.is_paused();
        old.sink.stop();
        self.output.close();
        match self.load(old.generation, &old.song, &old.media, at, old.album) {
            Ok(mut s) => {
                // The new decoder starts at `at` (or at 0 when it can't seek: then it says so).
                if paused {
                    s.sink.pause();
                }
                s.stalls = stalls;
                let generation = s.generation;
                self.session = Some(s);
                if !keep_paused {
                    (self.emit)(generation, Event::PlayState(PlayState::Playing));
                }
                self.send_time();
            }
            Err(_) => {
                let generation = old.generation;
                let was_lost = old.lost;
                self.session = Some(Session { lost: true, last_pos: at, still: 0, next: None, ..old });
                if !was_lost || !keep_paused {
                    (self.emit)(generation, Event::PlayState(PlayState::Paused));
                }
            }
        }
    }

    /// Periodic work: the position, `Ended` (once) when the sink ran dry, and the device.
    fn tick(&mut self) {
        self.follow();
        let Some(s) = self.session.as_mut() else { return };
        if s.ended || s.lost || s.sink.is_paused() {
            return;
        }
        if s.sink.empty() {
            s.ended = true;
            let generation = s.generation;
            (self.emit)(generation, Event::PlayState(PlayState::Ended));
            return;
        }
        if let Some(f) = s.feed.clone() {
            if let Some(e) = f.failed() {
                return self.recover(e);
            }
            let s = self.session.as_mut().expect("checked");
            let starving = f.starving();
            if starving != s.buffering {
                s.buffering = starving;
                let state = if starving { PlayState::Loading } else { PlayState::Playing };
                (self.emit)(s.generation, Event::PlayState(state));
            }
            if starving {
                // Waiting for the network, not a device that stopped taking audio.
                s.still = 0;
                return;
            }
        }
        let s = self.session.as_mut().expect("checked");
        let pos = s.position();
        if (pos - s.last_pos).abs() < 1e-3 {
            s.still += 1;
        } else {
            s.still = 0;
            s.stalls = 0;
        }
        s.last_pos = pos;
        let stalled = s.still >= STALL_TICKS;
        if stalled && s.stalls >= MAX_STALLS {
            // Reopened and still nothing: no device takes audio. Paused until Play.
            s.lost = true;
            s.sink.pause();
            let generation = s.generation;
            (self.emit)(generation, Event::PlayState(PlayState::Paused));
            return;
        }
        let stalls = s.stalls + u32::from(stalled);
        self.device_ticks += 1;
        let moved = self.device_ticks >= DEVICE_TICKS && {
            self.device_ticks = 0;
            self.output.moved()
        };
        if stalled || moved {
            return self.reopen(true, stalls);
        }
        self.send_time();
        self.preload();
    }

    fn run(&mut self, rx: mpsc::Receiver<Cmd>) {
        let mut last_tick = Instant::now();
        loop {
            // Asleep until a command when nothing plays; otherwise wake for the next tick.
            let cmd = if self.session.as_ref().is_some_and(|s| !s.ended) {
                match rx.recv_timeout(TICK.saturating_sub(last_tick.elapsed())) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            };
            if let Some(c) = cmd {
                self.handle(c);
            }
            if last_tick.elapsed() >= TICK {
                last_tick = Instant::now();
                self.tick();
            }
        }
    }
}

/// The agents' test switch: nothing may be heard.
pub(crate) fn muted() -> bool {
    ["UZUMAKI_MUTE", "CADENCE_MUTE"].iter().any(|k| std::env::var(k).is_ok_and(|v| v == "1"))
}

/// The player thread.
fn run(rx: mpsc::Receiver<Cmd>, tx: Sender<Cmd>, on_event: impl Fn(u64, Event), gain: Gain) {
    // AirPlay: the way to the speaker (None in tests; it carries nothing until one is connected).
    let tap: Option<Arc<dyn CastSink>> = match (crate::airplay::local_feed(), crate::cast::local_feed()) {
        (Some(a), Some(c)) => Some(Arc::new(super::tap::Both(a, c))),
        (Some(a), None) => Some(Arc::new(a)),
        (None, Some(c)) => Some(Arc::new(c)),
        (None, None) => None,
    };
    let mut engine = Engine::new(DeviceOutput::default(), on_event, muted()).with_tap(tap);
    engine.tap_gain = gain;
    engine.self_tx = Some(tx);
    engine.run(rx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Sinks without a device; the queue outputs are kept so a test can "play" them.
    #[derive(Clone, Default)]
    struct FakeOutput {
        queues: Arc<Mutex<Vec<rodio::queue::SourcesQueueOutput>>>,
        closed: Arc<AtomicBool>,
        /// The system's default device changed (cleared when a sink is made).
        moved: Arc<AtomicBool>,
        /// No device can be opened.
        none: Arc<AtomicBool>,
    }

    impl Output for FakeOutput {
        fn sink(&mut self) -> Result<Sink, String> {
            if self.none.load(Ordering::SeqCst) {
                return Err("no audio output".into());
            }
            self.moved.store(false, Ordering::SeqCst);
            let (sink, out) = Sink::new();
            self.queues.lock().unwrap().push(out);
            Ok(sink)
        }
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn moved(&mut self) -> bool {
            self.moved.load(Ordering::SeqCst)
        }
    }

    type Log = Arc<Mutex<Vec<(u64, Event)>>>;

    fn engine(out: FakeOutput) -> (Engine<FakeOutput, impl Fn(u64, Event)>, Log) {
        let log: Log = Arc::default();
        let l = log.clone();
        (Engine::new(out, move |g, e| l.lock().unwrap().push((g, e)), true), log)
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("uzumaki-player-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn crc8(data: &[u8]) -> u8 {
        let mut crc = 0u8;
        for &b in data {
            crc ^= b;
            for _ in 0..8 {
                crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
            }
        }
        crc
    }

    fn crc16(data: &[u8]) -> u16 {
        let mut crc = 0u16;
        for &b in data {
            crc ^= (b as u16) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
            }
        }
        crc
    }

    /// `secs` seconds of silence as a mono 16-bit 8 kHz FLAC with verbatim subframes.
    fn flac_bytes(secs: u32) -> Vec<u8> {
        let total = 8000 * secs;
        let mut v = b"fLaC".to_vec();
        v.extend([0x80, 0, 0, 34]); // last metadata block, STREAMINFO
        v.extend(4096u16.to_be_bytes());
        v.extend(4096u16.to_be_bytes());
        v.extend([0u8; 6]); // frame sizes unknown
        // 20 bits rate (8000), 3 bits channels-1, 5 bits bps-1, 36 bits total samples
        let packed: u64 = (8000u64 << 44) | (15u64 << 36) | total as u64;
        v.extend(packed.to_be_bytes());
        v.extend([0u8; 16]); // md5 unset
        let mut left = total;
        let mut frame_no = 0u8;
        while left > 0 {
            let n = left.min(4096);
            left -= n;
            let mut f = vec![0xFF, 0xF8, 0x70, 0x08, frame_no];
            f.extend(((n - 1) as u16).to_be_bytes());
            f.push(crc8(&f));
            f.push(0x02);
            f.extend(std::iter::repeat_n(0u8, n as usize * 2));
            let c = crc16(&f);
            f.extend(c.to_be_bytes());
            v.extend(f);
            frame_no += 1;
        }
        v
    }

    /// `secs` seconds of silence as a mono 16-bit 8 kHz PCM WAV.
    fn pcm_wav(secs: u32) -> Vec<u8> {
        let data = 8000 * secs * 2;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes()); // PCM
        v.extend(1u16.to_le_bytes()); // mono
        v.extend(8000u32.to_le_bytes());
        v.extend(16000u32.to_le_bytes()); // byte rate
        v.extend(2u16.to_le_bytes()); // block align
        v.extend(16u16.to_le_bytes()); // bits per sample
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v.extend(std::iter::repeat_n(0u8, data as usize));
        v
    }

    #[test]
    fn wav_files_decode() {
        let dir = tmp_dir("wav");
        let path = dir.join("a.WAV");
        std::fs::write(&path, pcm_wav(2)).unwrap();
        let d = open_decoder(&path).expect("PCM WAV needs rodio's symphonia-pcm feature");
        let secs = d.total_duration().unwrap().as_secs_f64();
        assert!((secs - 2.0).abs() < 0.01, "{secs}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn song(title: &str, duration: f64) -> Song {
        Song {
            album_artist: None,
            id: "file:///x".into(),
            catalog_id: None,
            title: title.into(),
            artist: "A".into(),
            album: "B".into(),
            album_is_fallback: false, guessed: Default::default(),
            duration,
            track_number: None,
            disc_number: None,
            explicit: false,
            artwork: None,
            playable: true,
            genre: None,
            year: None,
            album_id: None,
            artists: Vec::new(),
        }
    }

    fn play_cmd(generation: u64, title: &str, duration: f64, path: &Path, start_at: f64) -> Cmd {
        Cmd::Play { generation, song: song(title, duration), media: Media::File(path.to_path_buf()), start_at, volume: 0.5, album: false }
    }

    fn states(log: &Log) -> Vec<PlayState> {
        log.lock().unwrap().iter().filter_map(|(_, e)| if let Event::PlayState(s) = e { Some(*s) } else { None }).collect()
    }

    #[test]
    fn play_event_order_and_duration_from_decoder() {
        let dir = tmp_dir("order");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(2)).unwrap();
        let (mut e, log) = engine(FakeOutput::default());
        e.handle(play_cmd(7, "A", 0.0, &path, 0.0));
        {
            let l = log.lock().unwrap();
            assert!(matches!(l[0].1, Event::NowPlaying(Some(_))));
            assert!(matches!(l[1].1, Event::PlayState(PlayState::Loading)));
            assert!(matches!(l[2].1, Event::PlayState(PlayState::Playing)), "{l:?}");
            let Event::Time { duration, .. } = l[3].1 else { panic!("{:?}", l[3]) };
            assert!((duration - 2.0).abs() < 0.01, "duration {duration}");
            assert!(l.iter().all(|(g, _)| *g == 7));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_at_seeks_and_song_duration_wins() {
        let dir = tmp_dir("startat");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let (mut e, log) = engine(FakeOutput::default());
        e.handle(play_cmd(1, "A", 100.0, &path, 2.0));
        let l = log.lock().unwrap();
        let Event::Time { current, duration } = l.last().unwrap().1 else { panic!() };
        assert_eq!(duration, 100.0);
        assert!((current - 2.0).abs() < 0.1, "current {current}");
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ends_exactly_once_and_pause_blocks_tick() {
        let dir = tmp_dir("ended");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(1)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(3, "A", 0.0, &path, 0.0));
        e.tick();
        assert!(!states(&log).contains(&PlayState::Ended));
        e.handle(Cmd::Pause);
        assert_eq!(states(&log).last(), Some(&PlayState::Paused));
        e.handle(Cmd::Resume);
        assert_eq!(states(&log).last(), Some(&PlayState::Playing));
        // "Play" the whole file through the fake device.
        let n = out.queues.lock().unwrap()[0].by_ref().take(9000).count();
        assert_eq!(n, 9000);
        e.tick();
        e.tick();
        e.tick();
        assert_eq!(states(&log).iter().filter(|s| **s == PlayState::Ended).count(), 1);
        e.handle(Cmd::Stop);
        assert!(out.closed.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_subsonic_transcode_seeks_by_opening_again_at_the_time() {
        use crate::subsonic::{self as ss, fake};
        let f = fake::start();
        let client = Arc::new(ss::Client::new(&f.url, ss::Auth::Password { user: "ann".into(), password: fake::PASSWORD.into() }));
        let remote = |quality| ss::play::Remote { client: client.clone(), id: "s1".into(), extra: None, quality, time_offset: true };
        let (mut e, log) = engine(FakeOutput::default());
        let media = Media::Remote(Arc::new(remote(ss::Quality::High)));
        e.handle(Cmd::Play { generation: 1, song: song("Remote", 20.0), media, start_at: 0.0, volume: 0.5, album: false });
        assert_eq!(states(&log), [PlayState::Loading, PlayState::Playing]);
        assert!(e.session.as_ref().unwrap().reseek);
        e.handle(Cmd::Seek(12.0));
        let s = e.session.as_ref().unwrap();
        assert!((s.position() - 12.0).abs() < 0.1, "{}", s.position());
        assert_eq!(f.streams.load(std::sync::atomic::Ordering::SeqCst), 2, "opened again for the seek");
        // An original seeks inside its stream (by bytes), with no new song request.
        let media = Media::Remote(Arc::new(remote(ss::Quality::Original)));
        e.handle(Cmd::Play { generation: 2, song: song("Remote", 20.0), media, start_at: 0.0, volume: 0.5, album: false });
        assert!(!e.session.as_ref().unwrap().reseek);
        // A server that is off: an error, then stopped (no hang).
        let media = Media::Missing("the Subsonic server isn't connected".into());
        e.handle(Cmd::Play { generation: 3, song: song("Gone", 20.0), media, start_at: 0.0, volume: 0.5, album: false });
        let l = log.lock().unwrap();
        assert!(l.iter().any(|(g, ev)| *g == 3 && matches!(ev, Event::Error(m) if m.contains("isn't connected"))));
        assert!(matches!(l.last(), Some((3, Event::PlayState(PlayState::Stopped)))));
    }

    #[test]
    fn a_subsonic_opus_original_plays_as_it_is_and_seeks_by_bytes() {
        use crate::subsonic::{self as ss, fake};
        let f = fake::start();
        let client = Arc::new(ss::Client::new(&f.url, ss::Auth::Password { user: "ann".into(), password: fake::PASSWORD.into() }));
        let extra = Some(ss::Extra { suffix: "opus".into(), rg: None, size: fake::OPUS.len() as u64 });
        let r = ss::play::Remote { client, id: "sopus".into(), extra, quality: ss::Quality::Original, time_offset: true };
        let src = open_remote(&r, 1.5, 3.0).unwrap();
        assert!(!src.reseek && src.start == 1.5, "an original seeks inside its stream");
        assert_eq!((src.source.channels(), src.source.sample_rate()), (2, 48_000));
        // What plays is the rest of the song: 0.5 s of silence, then the 880 Hz tone at 2 s.
        let feed = src.feed.clone().unwrap();
        // The whole rest (1.5 s) decoded first: a feed that runs dry plays silence.
        feed.wait_ready(1.45, Duration::from_secs(20)).unwrap();
        let mut pcm = Vec::new();
        let mut source = src.source;
        while pcm.len() < 72_000 * 2 {
            match source.next() {
                Some(s) => pcm.push(s),
                None => break,
            }
        }
        assert_eq!(feed.failed(), None);
        let level = |a: usize, b: usize| (pcm[a * 96..b * 96].iter().map(|s| s * s).sum::<f32>() / ((b - a) * 96) as f32).sqrt();
        // In 10 ms windows (480 frames, 960 samples / 10 = 96 per ms).
        assert!(level(0, 450) < 0.01, "the silence first: {}", level(0, 450));
        assert!(level(550, 1400) > 0.2, "then the tone: {}", level(550, 1400));
        let log = f.log.lock().unwrap().clone();
        assert!(log.iter().all(|e| !e.contains("transcode")), "no conversion asked for: {log:?}");
        assert!(log.iter().any(|e| e == "stream bytes=0- format=raw"), "{log:?}");
    }

    #[test]
    fn opus_files_open_by_their_content() {
        let dir = tmp_dir("opus");
        // A `.ogg` holding Opus, and a `.opus`: both decode, with the right length.
        for name in ["a.ogg", "b.opus", "c.OPUS"] {
            let path = dir.join(name);
            std::fs::write(&path, crate::subsonic::fake::OPUS).unwrap();
            let mut d = open_decoder(&path).unwrap();
            assert_eq!(d.total_duration(), Some(Duration::from_secs(3)), "{name}");
            d.try_seek(Duration::from_secs(2)).unwrap();
            let n = d.count();
            assert!(n.abs_diff(96_000) <= 2, "{name}: {n}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------ streams opened off the player thread

    fn remote_media(f: &crate::subsonic::fake::Fake, id: &str, quality: crate::subsonic::Quality) -> Media {
        use crate::subsonic as ss;
        let client = Arc::new(ss::Client::new(&f.url, ss::Auth::Password { user: "ann".into(), password: ss::fake::PASSWORD.into() }));
        let extra = Some(ss::Extra { suffix: "wav".into(), rg: None, size: 0 });
        Media::Remote(Arc::new(ss::play::Remote { client, id: id.into(), extra, quality, time_offset: true }))
    }

    /// An engine that opens streams on threads (as in the app); `land` hands it their answers.
    type AsyncEngine<E> = (Engine<FakeOutput, E>, Log, mpsc::Receiver<Cmd>);

    fn async_engine(out: FakeOutput) -> AsyncEngine<impl Fn(u64, Event)> {
        let (mut e, log) = engine(out);
        let (tx, rx) = mpsc::channel();
        e.self_tx = Some(tx);
        (e, log, rx)
    }

    fn land<O: Output, E: Fn(u64, Event)>(e: &mut Engine<O, E>, rx: &mpsc::Receiver<Cmd>) {
        let c = rx.recv_timeout(Duration::from_secs(20)).expect("an open came back");
        assert!(matches!(c, Cmd::Opened(_)), "{c:?}");
        e.handle(c);
    }

    fn play_remote(generation: u64, media: Media) -> Cmd {
        Cmd::Play { generation, song: song("Remote", 20.0), media, start_at: 0.0, volume: 0.5, album: false }
    }

    fn errors(log: &Log) -> Vec<String> {
        log.lock().unwrap().iter().filter_map(|(_, e)| if let Event::Error(m) = e { Some(m.clone()) } else { None }).collect()
    }

    #[test]
    fn a_stream_opens_off_the_player_thread_and_pause_and_seek_wait_for_it() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        f.faults.delay_ms.store(300, Ordering::SeqCst);
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        let t = Instant::now();
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::High)));
        e.handle(Cmd::Pause);
        e.handle(Cmd::Seek(12.0));
        assert!(t.elapsed() < Duration::from_millis(200), "the player thread didn't wait for the server");
        assert!(e.session.is_none() && e.pending.is_some());
        assert_eq!(events_of(&log, 1), ["now Remote", "Loading", "Paused"]);
        // The first open (at 0) lands stale: a transcode opens again at 12 s.
        land(&mut e, &rx);
        assert!(e.session.is_none());
        land(&mut e, &rx);
        let s = e.session.as_ref().expect("playing");
        assert!(s.sink.is_paused(), "still paused");
        assert!((s.position() - 12.0).abs() < 0.01, "{}", s.position());
        let log_lines = f.log.lock().unwrap().clone();
        assert!(log_lines.iter().any(|l| l == "stream transcode format=mp3 timeOffset=12"), "{log_lines:?}");
        assert_eq!(events_of(&log, 1), ["now Remote", "Loading", "Paused"], "no Playing while paused");
        e.handle(Cmd::Resume);
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Playing"));
        // Some audio from 12 s on, decoded first: a feed that runs dry plays silence.
        let feed = e.session.as_ref().unwrap().feed.clone().unwrap();
        feed.wait_ready(1.2, Duration::from_secs(20)).unwrap();
        pull(&out, 8000);
        assert!((e.session.as_ref().unwrap().position() - 13.0).abs() < 0.01);
    }

    #[test]
    fn a_play_while_one_opens_replaces_it_and_stop_drops_it() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        f.faults.delay_ms.store(200, Ordering::SeqCst);
        let (mut e, log, rx) = async_engine(FakeOutput::default());
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::Original)));
        e.handle(play_remote(2, remote_media(&f, "s1", Quality::Original)));
        land(&mut e, &rx); // generation 1's: dropped
        land(&mut e, &rx);
        assert_eq!(e.session.as_ref().unwrap().generation, 2);
        assert_eq!(events_of(&log, 1), ["now Remote", "Loading"]);
        assert_eq!(events_of(&log, 2), ["now Remote", "Loading", "Playing"]);
        e.handle(play_remote(3, remote_media(&f, "s1", Quality::Original)));
        e.handle(Cmd::Stop);
        land(&mut e, &rx);
        assert!(e.session.is_none() && e.pending.is_none());
    }

    #[test]
    fn a_seek_in_a_transcode_opens_it_again_at_the_time() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::DataSaver)));
        land(&mut e, &rx);
        pull(&out, 8000);
        e.handle(Cmd::Seek(15.0));
        assert!(e.pending.is_some(), "opening again");
        land(&mut e, &rx);
        let s = e.session.as_ref().unwrap();
        assert!((s.position() - 15.0).abs() < 0.01, "{}", s.position());
        assert!(f.log.lock().unwrap().iter().any(|l| l == "stream transcode format=mp3 timeOffset=15"));
        assert_eq!(events_of(&log, 1), ["now Remote", "Loading", "Playing", "Loading", "Playing"]);
        // An original seeks inside its stream instead (no new request).
        let before = f.streams.load(Ordering::SeqCst);
        e.handle(play_remote(2, remote_media(&f, "s1", Quality::Original)));
        land(&mut e, &rx);
        assert!(!e.session.as_ref().unwrap().reseek);
        assert_eq!(f.streams.load(Ordering::SeqCst), before + 1);
    }

    #[test]
    fn a_stream_running_dry_says_loading_and_the_clock_stands_still() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::Original)));
        land(&mut e, &rx);
        // Starve it by hand: drop what is decoded, and pull more than there is.
        let feed = e.session.as_ref().unwrap().feed.clone().unwrap();
        pull(&out, 8000);
        let at = e.session.as_ref().unwrap().position();
        // The decode thread is ahead; force a moment of silence with a seek it hasn't served yet.
        {
            let mut q = out.queues.lock().unwrap();
            let last = q.last_mut().unwrap();
            let _ = last.try_seek(Duration::from_secs_f64(at));
            // Right after the seek, nothing is decoded for the new place: silence.
            let first: Vec<f32> = last.by_ref().take(4).collect();
            assert_eq!(first, [0.0; 4]);
        }
        assert!(feed.starving());
        e.tick();
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Loading"));
        assert!((e.session.as_ref().unwrap().position() - at).abs() < 0.01, "silence isn't song time");
        feed.wait_ready(0.5, Duration::from_secs(5)).unwrap();
        pull(&out, 800);
        e.tick();
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Playing"));
    }

    #[test]
    fn a_transcode_cut_short_is_opened_again_where_it_broke() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        // 5 s of audio, then the server closes the connection.
        f.faults.cut_after.store(44 + 16000 * 5, Ordering::SeqCst);
        f.faults.drops.store(1, Ordering::SeqCst);
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::High)));
        land(&mut e, &rx);
        pull(&out, 40_000 + 2000); // the 5 s, then silence
        let feed = e.session.as_ref().unwrap().feed.clone().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while feed.failed().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.tick();
        assert!(e.pending.is_some(), "opening again");
        land(&mut e, &rx);
        let s = e.session.as_ref().expect("playing again");
        assert!((s.position() - 5.0).abs() < 0.01, "{}", s.position());
        assert!(f.log.lock().unwrap().iter().any(|l| l == "stream transcode format=mp3 timeOffset=5"));
        assert!(errors(&log).is_empty());
        assert!(!events_of(&log, 1).contains(&"Ended".to_string()));
    }

    #[test]
    fn a_server_gone_while_playing_stops_with_a_server_message() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        f.faults.cut_after.store(60_000, Ordering::SeqCst);
        f.faults.drops.store(1, Ordering::SeqCst);
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::Original)));
        land(&mut e, &rx);
        f.faults.down.store(true, Ordering::SeqCst);
        pull(&out, 60_000);
        let feed = e.session.as_ref().unwrap().feed.clone().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while feed.failed().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        e.tick();
        for _ in 0..MAX_RECOVER {
            land(&mut e, &rx);
        }
        assert!(e.session.is_none() && e.pending.is_none());
        let errs = errors(&log);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].starts_with("Lost the stream of “Remote”: Couldn't reach the server"), "{errs:?}");
        assert!(crate::subsonic::play::server_wide(&errs[0]));
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Stopped"));
    }

    #[test]
    fn a_song_missing_on_the_server_fails_with_not_found() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        let (mut e, log, rx) = async_engine(FakeOutput::default());
        e.handle(play_remote(1, remote_media(&f, "s404", Quality::Original)));
        land(&mut e, &rx);
        assert_eq!(errors(&log), ["Couldn't play “Remote”: Not found on the server: Song not found"]);
        assert_eq!(events_of(&log, 1), ["now Remote", "Loading", "Stopped"]);
        assert!(!crate::subsonic::play::server_wide(&errors(&log)[0]));
    }

    #[test]
    fn the_next_stream_opens_off_the_thread_and_plays_gapless() {
        use crate::subsonic::{Quality, fake};
        let f = fake::start();
        let out = FakeOutput::default();
        let (mut e, log, rx) = async_engine(out.clone());
        e.handle(Cmd::Sound(Sound { gapless: true, ..Sound::default() }));
        e.handle(play_remote(1, remote_media(&f, "s1", Quality::Original)));
        land(&mut e, &rx);
        let next = NextSong { generation: 2, song: song("Next", 20.0), media: remote_media(&f, "s2", Quality::Original), album: false };
        e.handle(Cmd::SetNext(Some(next)));
        pull(&out, 8000 * 12); // 8 s left
        e.tick();
        assert!(e.preloading.is_some());
        land(&mut e, &rx);
        assert!(matches!(e.session.as_ref().unwrap().next.as_ref().map(|n| n.ahead), Some(Ahead::Queued)));
        // The rest of the first song, then the second's first second, in the same sink.
        let first = e.session.as_ref().unwrap().track.clone();
        let until = Instant::now() + Duration::from_secs(10);
        while !first.done() && Instant::now() < until {
            pull(&out, 800);
        }
        assert!(first.done());
        pull(&out, 8000);
        e.tick();
        assert_eq!(events_of(&log, 2), ["now Next", "Playing"]);
        assert_eq!(out.queues.lock().unwrap().len(), 1, "the same sink");
        let at = e.session.as_ref().unwrap().position();
        assert!(at > 0.9 && at <= 1.2, "{at}");
    }

    #[test]
    fn seek_sends_time_immediately() {
        let dir = tmp_dir("seek");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        // `Sink::try_seek` waits for the audio thread: stand in for it, slowly.
        let mut queue = out.queues.lock().unwrap().remove(0);
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let feeder = std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                let _ = queue.next();
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        let before = log.lock().unwrap().len();
        e.tap_gain.hold(true); // a quiet seek (LocalPlayer::seek_quiet sets it before sending)
        e.handle(Cmd::Seek(3.0));
        assert!(!e.tap_gain.held(), "the seek has landed: this computer may fade in");
        stop.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
        let l = log.lock().unwrap();
        assert_eq!(l.len(), before + 1);
        let Event::Time { current, .. } = l.last().unwrap().1 else { panic!() };
        assert!((current - 3.0).abs() < 0.1, "current {current}");
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replacing_song_uses_new_generation() {
        let dir = tmp_dir("replace");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(1)).unwrap();
        let (mut e, log) = engine(FakeOutput::default());
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        e.handle(play_cmd(2, "B", 0.0, &path, 0.0));
        e.tick();
        let l = log.lock().unwrap();
        assert_eq!(l.last().unwrap().0, 2);
        assert_eq!(e.session.as_ref().unwrap().generation, 2);
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_file_sends_error_then_stopped() {
        let dir = tmp_dir("bad");
        let junk = dir.join("junk.mp3");
        std::fs::write(&junk, b"this is not audio at all").unwrap();
        let missing = dir.join("missing.flac");
        for p in [junk, missing] {
            let (mut e, log) = engine(FakeOutput::default());
            e.handle(play_cmd(5, "Title", 0.0, &p, 0.0));
            let l = log.lock().unwrap();
            let n = l.len();
            let Event::Error(msg) = &l[n - 2].1 else { panic!("{l:?}") };
            assert!(msg.starts_with("Couldn't play “Title”: "), "{msg}");
            assert!(matches!(l[n - 1].1, Event::PlayState(PlayState::Stopped)));
            assert!(l.iter().all(|(g, _)| *g == 5));
            drop(l);
            assert!(e.session.is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `secs` of a 1 kHz sine at half scale, 16-bit stereo 48 kHz WAV (not 44.1 k: the tap resamples).
    fn sine_wav(secs: u32) -> Vec<u8> {
        let frames = 48000 * secs;
        let data = frames * 4;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(48000u32.to_le_bytes());
        v.extend((48000u32 * 4).to_le_bytes());
        v.extend(4u16.to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        for i in 0..frames {
            let s = (16384.0 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48000.0).sin()) as i16;
            v.extend(s.to_le_bytes());
            v.extend(s.to_le_bytes());
        }
        v
    }

    #[test]
    fn airplay_tap_follows_the_song_and_mutes_without_touching_the_volume() {
        use crate::local::tap::tests::Recorder;
        let dir = tmp_dir("tap");
        let path = dir.join("a.wav");
        std::fs::write(&path, sine_wav(1)).unwrap();
        let out = FakeOutput::default();
        let rec = Recorder::casting();
        let log: Log = Arc::default();
        let l = log.clone();
        let mut e = Engine::new(out.clone(), move |g, ev| l.lock().unwrap().push((g, ev)), false).with_tap(Some(rec.clone()));
        assert!(!rec.active.load(Ordering::SeqCst));
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        assert!(rec.active.load(Ordering::SeqCst), "a loaded song feeds the speaker");
        // The user's volume stays on the sink (and in the engine); only the samples go quiet.
        assert!((e.session.as_ref().unwrap().sink.volume() - 0.5).abs() < 1e-6);
        let device: Vec<f32> = out.queues.lock().unwrap()[0].by_ref().take(48000).collect();
        assert!(device.iter().all(|&s| s == 0.0), "this computer is silent while casting");
        let got = rec.samples();
        assert!(got.len() >= 8192 * 2, "{} samples copied", got.len());
        // Half scale × the app's volume 0.5 → RMS ≈ 0.25/√2.
        let rms = (got.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum::<f64>() / got.len() as f64).sqrt();
        assert!((rms - 0.25 / 2f64.sqrt()).abs() < 0.01, "rms {rms}");
        e.handle(Cmd::Pause);
        assert!(rec.active.load(Ordering::SeqCst), "paused still owns the speaker (silence)");
        e.handle(Cmd::Stop);
        assert!(!rec.active.load(Ordering::SeqCst), "stopped: the bridge feeds the speaker again");
        assert_eq!(e.volume, 0.5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_tap_the_sink_gets_the_plain_decoder() {
        let dir = tmp_dir("notap");
        let path = dir.join("a.wav");
        std::fs::write(&path, sine_wav(1)).unwrap();
        let out = FakeOutput::default();
        let (mut e, _log) = engine(out.clone());
        e.mute = false;
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        let device: Vec<f32> = out.queues.lock().unwrap()[0].by_ref().take(9600).collect();
        assert!(device.iter().any(|&s| s.abs() > 0.2), "plays here as before (half scale × volume 0.5)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The headless AirPlay dry run for local files: the real controller, the stand-in helper
    /// (`scripts/airplay/fake-cliairplay.py`, measures what reaches its stdin) and a fake
    /// sound card pulled at real time. No device is opened, nothing is sent on the network.
    #[test]
    #[cfg(unix)]
    #[ignore = "dry run with python3, ~6 s: cargo test -p uzumaki airplay_dry_run -- --ignored --nocapture"]
    fn airplay_dry_run_local_file_reaches_the_helper_and_this_computer_stays_silent() {
        use std::os::unix::fs::PermissionsExt;
        use uzumaki_airplay::discover::{Device, Service};
        use uzumaki_airplay::{Cast, Config, Connect, Controller, Event};
        let dir = tmp_dir("airplay-dry");
        let journal = dir.join("journal.txt");
        let path = dir.join("sine.wav");
        std::fs::write(&path, sine_wav(5)).unwrap();
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/airplay/fake-cliairplay.py");
        let helper = dir.join("cliairplay");
        std::fs::write(&helper, format!("#!/bin/sh\nFAKE_AIRPLAY_JOURNAL='{}' exec python3 '{}' \"$@\"\n", journal.display(), fake.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let speaker = Device {
            name: "Bedroom".into(),
            ip: "127.0.0.1".parse().unwrap(),
            hostname: "localhost.".into(),
            airplay: Some(Service { instance: "Bedroom".into(), port: 7000, txt: vec![("features".into(), "0x200,0x0".into())] }),
            raop: None,
            with: Vec::new(),
        };
        let playing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let on = playing.clone();
        let ctl = Controller::new(Config { helper: Some(helper), dir: dir.join("run"), fake: vec![speaker], ..Config::from_env(1) }, move |e| {
            if matches!(e, Event::State(Cast::On { .. })) {
                on.store(true, Ordering::SeqCst);
            }
        });
        ctl.set_bridge(false); // the local player only: no bridge capture to wait for
        ctl.connect_named("Bedroom", Connect { volume: 30, password: None, auth: None });
        let t = Instant::now();
        while !playing.load(Ordering::SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(10), "the stand-in never played");
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = FakeOutput::default();
        let log: Log = Arc::default();
        let l = log.clone();
        let feed: Arc<dyn CastSink> = Arc::new(ctl.local_feed());
        let mut e = Engine::new(out.clone(), move |g, ev| l.lock().unwrap().push((g, ev)), false).with_tap(Some(feed));
        e.handle(play_cmd(1, "Sine", 0.0, &path, 0.0));
        // The sound card: 10 ms of 48 kHz stereo every 10 ms, for 4 s.
        let mut queue = out.queues.lock().unwrap().remove(0);
        let card = std::thread::spawn(move || {
            let (mut n, mut peak) = (0usize, 0f32);
            let start = Instant::now();
            for tick in 1..=400u32 {
                for s in queue.by_ref().take(960) {
                    n += 1;
                    peak = peak.max(s.abs());
                }
                if let Some(d) = (start + Duration::from_millis(10 * u64::from(tick))).checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
            }
            (n, peak)
        });
        let (pulled, peak) = card.join().unwrap();
        e.handle(Cmd::Stop);
        std::thread::sleep(Duration::from_millis(300));
        ctl.shutdown();
        let lines = std::fs::read_to_string(&journal).unwrap_or_default();
        let levels: Vec<&str> = lines.lines().filter(|l| l.starts_with("fake speaker")).collect();
        eprintln!("this computer: {pulled} samples, peak {peak}\nstand-in speaker:\n{}", levels.join("\n"));
        let rms: Vec<f64> = levels.iter().filter_map(|l| l.split("rms ").nth(1)?.split(' ').next()?.parse().ok()).collect();
        assert!(pulled >= 380 * 960, "the fake card ran ({pulled})");
        assert_eq!(peak, 0.0, "no sound out of this computer while casting");
        assert!(rms.len() >= 2, "the helper got audio: {lines}");
        // Half scale × volume 0.5 = 0.25 peak → RMS ≈ 0.177 for full seconds of the sine.
        assert!(rms.iter().any(|&r| r > 0.15), "RMS > 0 at the helper: {rms:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn volume_and_mute() {
        let dir = tmp_dir("vol");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(1)).unwrap();
        let log: Log = Arc::default();
        let l = log.clone();
        let mut e = Engine::new(FakeOutput::default(), move |g, ev| l.lock().unwrap().push((g, ev)), false);
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        assert!((e.session.as_ref().unwrap().sink.volume() - 0.5).abs() < 1e-6);
        e.handle(Cmd::Volume(0.25));
        assert!((e.session.as_ref().unwrap().sink.volume() - 0.25).abs() < 1e-6);
        e.mute = true;
        e.handle(Cmd::Volume(0.9));
        assert_eq!(e.session.as_ref().unwrap().sink.volume(), 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Review 2026-11-23 edges L3: the device stops taking audio (unplugged): the position
    /// freezes. The bar must not stay on Playing at a frozen time for good.
    #[test]
    fn review_edges_a_device_that_stops_taking_audio_does_not_stay_playing() {
        let dir = tmp_dir("stall");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        // Nobody pulls the samples (the device is gone) for 10 s of ticks.
        for _ in 0..40 {
            e.tick();
        }
        let reopened = out.queues.lock().unwrap().len() > 1;
        let last = states(&log).last().copied();
        assert!(reopened || last != Some(PlayState::Playing), "still Playing on a dead device: {:?}", states(&log));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pulls `n` samples from the newest fake device (it plays them).
    fn pull(out: &FakeOutput, n: usize) {
        let mut q = out.queues.lock().unwrap();
        let last = q.last_mut().unwrap();
        assert_eq!(last.by_ref().take(n).count(), n);
    }

    /// Review 2026-11-23 edges L3: headphones plugged in (the default device changed): the song
    /// moves to them where it was, without a word to the app but the time.
    #[test]
    fn review_edges_the_song_moves_to_the_new_default_device() {
        let dir = tmp_dir("moved");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        pull(&out, 8000); // 1 s heard
        out.moved.store(true, Ordering::SeqCst);
        for _ in 0..DEVICE_TICKS {
            e.tick();
        }
        assert_eq!(out.queues.lock().unwrap().len(), 2, "a sink on the new device");
        assert!(out.closed.load(Ordering::SeqCst), "the old device was closed");
        assert_eq!(states(&log), [PlayState::Loading, PlayState::Playing], "no state change shown");
        let Event::Time { current, .. } = log.lock().unwrap().last().unwrap().1 else { panic!() };
        assert!((current - 1.0).abs() < 0.1, "carries on at 1 s, not {current}");
        // Play after a pause moves to a device that became the default meanwhile.
        e.handle(Cmd::Pause);
        out.moved.store(true, Ordering::SeqCst);
        e.handle(Cmd::Resume);
        assert_eq!(out.queues.lock().unwrap().len(), 3);
        assert_eq!(states(&log).last(), Some(&PlayState::Playing));
        assert!(!e.session.as_ref().unwrap().sink.is_paused());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No device takes audio at all: after a few tries the song pauses (the bar says Paused);
    /// Play tries again and carries on where it stopped once a device is back.
    #[test]
    fn review_edges_with_no_device_left_the_song_pauses_and_play_tries_again() {
        let dir = tmp_dir("lost");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        pull(&out, 8000);
        e.tick();
        out.none.store(true, Ordering::SeqCst);
        for _ in 0..STALL_TICKS {
            e.tick();
        }
        assert_eq!(states(&log).last(), Some(&PlayState::Paused), "{:?}", states(&log));
        // Play with still no device: stays paused.
        e.handle(Cmd::Resume);
        assert_eq!(states(&log).last(), Some(&PlayState::Paused));
        out.none.store(false, Ordering::SeqCst);
        e.handle(Cmd::Resume);
        assert_eq!(states(&log).last(), Some(&PlayState::Playing));
        let Event::Time { current, .. } = log.lock().unwrap().last().unwrap().1 else { panic!() };
        assert!((current - 1.0).abs() < 0.1, "carries on at 1 s, not {current}");
        // A device that opens but never plays: reopened twice, then paused (no endless retries).
        let before = out.queues.lock().unwrap().len();
        for _ in 0..(STALL_TICKS * (MAX_STALLS + 1)) {
            e.tick();
        }
        assert_eq!(out.queues.lock().unwrap().len(), before + MAX_STALLS as usize);
        assert_eq!(states(&log).last(), Some(&PlayState::Paused));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn next_cmd(generation: u64, title: &str, path: &Path) -> Cmd {
        Cmd::SetNext(Some(NextSong { generation, song: song(title, 0.0), media: Media::File(path.to_path_buf()), album: false }))
    }

    fn events_of(log: &Log, generation: u64) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(g, _)| *g == generation)
            .filter_map(|(_, e)| match e {
                Event::NowPlaying(Some(s)) => Some(format!("now {}", s.title)),
                Event::PlayState(p) => Some(format!("{p:?}")),
                _ => None,
            })
            .collect()
    }

    /// Pulls everything the newest fake device would play.
    fn drain(out: &FakeOutput, max: usize) -> usize {
        let mut q = out.queues.lock().unwrap();
        q.last_mut().unwrap().by_ref().take(max).count()
    }

    #[test]
    fn gapless_the_next_file_follows_in_the_same_sink_and_the_app_hears_its_generation() {
        let dir = tmp_dir("gapless");
        let (a, b) = (dir.join("a.flac"), dir.join("b.flac"));
        std::fs::write(&a, flac_bytes(1)).unwrap();
        std::fs::write(&b, flac_bytes(2)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &a, 0.0));
        e.handle(next_cmd(2, "B", &b));
        e.tick(); // 1 s left: opened and queued
        assert!(matches!(e.session.as_ref().unwrap().next.as_ref().map(|n| n.ahead), Some(Ahead::Queued)));
        assert_eq!(out.queues.lock().unwrap().len(), 1, "the same sink, no new device");
        // A's 8000 samples and the first half second of B, back to back.
        assert_eq!(drain(&out, 8000 + 4000), 12000);
        e.tick();
        assert_eq!(events_of(&log, 1), ["now A", "Loading", "Playing"], "no Ended for A");
        assert_eq!(events_of(&log, 2), ["now B", "Playing"]);
        let Event::Time { current, duration } = log.lock().unwrap().last().unwrap().1 else { panic!() };
        assert!((current - 0.5).abs() < 0.01 && (duration - 2.0).abs() < 0.01, "{current} / {duration}");
        // B to its end: Ended under B's generation.
        drain(&out, 100_000);
        e.tick();
        assert_eq!(events_of(&log, 2).last().map(String::as_str), Some("Ended"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_next_song_renamed_before_it_starts_is_never_heard() {
        let dir = tmp_dir("renamed");
        let (a, b) = (dir.join("a.flac"), dir.join("b.flac"));
        std::fs::write(&a, flac_bytes(1)).unwrap();
        std::fs::write(&b, flac_bytes(1)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(play_cmd(1, "A", 0.0, &a, 0.0));
        e.handle(next_cmd(2, "B", &b));
        e.tick();
        e.handle(Cmd::SetNext(None));
        assert!(e.session.as_ref().unwrap().next.is_none());
        // (The fake device pads with silence after the end, so the end is told by `Ended`.)
        drain(&out, 100_000);
        e.tick();
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Ended"));
        assert!(events_of(&log, 2).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crossfade_overlaps_the_songs_and_moves_on_at_the_fade() {
        let dir = tmp_dir("xfade");
        let (a, b) = (dir.join("a.flac"), dir.join("b.flac"));
        std::fs::write(&a, flac_bytes(4)).unwrap();
        std::fs::write(&b, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(Cmd::Sound(Sound { crossfade: 1.0, ..Sound::default() }));
        e.handle(play_cmd(1, "A", 0.0, &a, 0.0));
        e.handle(next_cmd(2, "B", &b));
        e.tick();
        assert!(matches!(e.session.as_ref().unwrap().next.as_ref().map(|n| n.ahead), Some(Ahead::Mixed)));
        // Up to the fade (3 s of A): still A.
        drain(&out, 3 * 8000 - 10);
        e.tick();
        assert!(events_of(&log, 2).is_empty());
        drain(&out, 20);
        e.tick();
        assert_eq!(events_of(&log, 2), ["now B", "Playing"], "B is current from the fade's start");
        // 4 s + 4 s − 1 s overlap: B ends 7 s in.
        drain(&out, 7 * 8000 - 3 * 8000 - 10 - 80);
        e.tick();
        assert_ne!(events_of(&log, 2).last().map(String::as_str), Some("Ended"));
        drain(&out, 200);
        e.tick();
        assert_eq!(events_of(&log, 2).last().map(String::as_str), Some("Ended"));
        assert_ne!(events_of(&log, 1).last().map(String::as_str), Some("Ended"), "A never ends on its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crossfade_without_gapless_still_fades_and_off_means_the_old_way() {
        let dir = tmp_dir("oldway");
        let (a, b) = (dir.join("a.flac"), dir.join("b.flac"));
        std::fs::write(&a, flac_bytes(1)).unwrap();
        std::fs::write(&b, flac_bytes(1)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(Cmd::Sound(Sound { gapless: false, ..Sound::default() }));
        e.handle(play_cmd(1, "A", 0.0, &a, 0.0));
        e.handle(next_cmd(2, "B", &b));
        e.tick();
        assert!(e.session.as_ref().unwrap().next.is_none(), "gapless off, no crossfade: not opened ahead");
        drain(&out, 100_000);
        e.tick();
        assert_eq!(events_of(&log, 1).last().map(String::as_str), Some("Ended"), "the app starts B itself");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_equalizer_reaches_the_speakers_too() {
        use crate::local::tap::tests::Recorder;
        let dir = tmp_dir("eqtap");
        let path = dir.join("a.wav");
        std::fs::write(&path, sine_wav(1)).unwrap();
        let rms_of = |eq: bool| {
            let out = FakeOutput::default();
            let rec = Recorder::casting();
            let mut e = Engine::new(out.clone(), |_, _| {}, false).with_tap(Some(rec.clone()));
            let mut custom = [0.0; 10];
            custom[5] = -12.0; // 1 kHz, the test tone
            e.handle(Cmd::Sound(Sound { eq, eq_preset: dsp::Preset::Custom, eq_custom: custom, ..Sound::default() }));
            e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
            let _: Vec<f32> = out.queues.lock().unwrap()[0].by_ref().take(96000).collect();
            let got = rec.samples();
            let tail = &got[got.len() / 2..];
            (tail.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum::<f64>() / tail.len() as f64).sqrt()
        };
        let (flat, cut) = (rms_of(false), rms_of(true));
        let db = 20.0 * (cut / flat).log10();
        assert!((db + 12.0).abs() < 0.5, "the speaker copy is 12 dB down: {db}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RMS per 10 ms of `secs` seconds of `src` (mono mix), once that much is decoded.
    fn envelope(src: &mut Src, secs: f64) -> Vec<f64> {
        let (rate, ch) = (src.source.sample_rate() as usize, src.source.channels() as usize);
        if let Some(f) = &src.feed {
            f.wait_ready(secs, Duration::from_secs(30)).expect("decoded");
        }
        let win = rate / 100 * ch;
        let n = (secs * rate as f64) as usize * ch / win * win;
        let v: Vec<f32> = src.source.by_ref().take(n).collect();
        v.chunks(win).map(|w| (w.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / w.len() as f64).sqrt()).collect()
    }

    /// The lag (10 ms steps, ±1 s) where envelope `h` lines up best with `w`, and how well.
    fn best_lag(h: &[f64], w: &[f64]) -> (i32, f64) {
        (-100i32..=100)
            .map(|l| {
                let n = h.len().min(w.len()).saturating_sub(100);
                let (a, b) = if l >= 0 { (&h[l as usize..], w) } else { (h, &w[(-l) as usize..]) };
                (l, correlation(&a[..n.min(a.len())], &b[..n.min(b.len())]))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, 0.0))
    }

    fn correlation(a: &[f64], b: &[f64]) -> f64 {
        let n = a.len().min(b.len());
        let (a, b) = (&a[..n], &b[..n]);
        let (ma, mb) = (a.iter().sum::<f64>() / n as f64, b.iter().sum::<f64>() / n as f64);
        let cov: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
        let (va, vb): (f64, f64) = (a.iter().map(|x| (x - ma).powi(2)).sum(), b.iter().map(|y| (y - mb).powi(2)).sum());
        if va <= 0.0 || vb <= 0.0 { 0.0 } else { cov / (va * vb).sqrt() }
    }

    /// Every song of a real Subsonic server, in every quality, through the player as the app runs
    /// it (streams opened off the thread, a fake device pulling the sink): first audio, the
    /// clock, a seek (bytes for files, `timeOffset` for transcodes), and that the audio after the
    /// seek is the song at that time (its loudness envelope against the original's, opened by
    /// bytes). Never part of a normal run (needs the server; no audio device is used).
    /// `UZUMAKI_SUBSONIC_TEST_URL=… UZUMAKI_SUBSONIC_TEST_USER=… UZUMAKI_SUBSONIC_TEST_PASSWORD=…
    /// cargo test -p uzumaki live_subsonic -- --ignored --nocapture --test-threads=1`
    /// (`UZUMAKI_SUBSONIC_TEST_ONLY=<title part>`, `UZUMAKI_SUBSONIC_TEST_SUFFIX=opus` narrow it).
    #[test]
    #[ignore]
    fn live_subsonic_server_streams_every_song() {
        use crate::subsonic::{self as ss, Quality};
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
        let cfg = ss::Config { enabled: true, url: var("UZUMAKI_SUBSONIC_TEST_URL"), user: var("UZUMAKI_SUBSONIC_TEST_USER"), ..Default::default() };
        let client = Arc::new(cfg.client(var("UZUMAKI_SUBSONIC_TEST_PASSWORD")));
        let info = client.test().expect("test connection");
        println!("server: {}", info.summary());
        let (lib, _) = ss::library::sync(&client, &cfg.owner(), &Default::default(), &|_| {}).expect("sync");
        assert!(!lib.songs.is_empty());
        let only = std::env::var("UZUMAKI_SUBSONIC_TEST_ONLY").ok();
        let only_suffix = std::env::var("UZUMAKI_SUBSONIC_TEST_SUFFIX").ok();
        let mut failures = Vec::new();
        let mut per_format: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for song in lib.songs.iter().filter(|s| only.as_ref().is_none_or(|o| s.title.contains(o.as_str()))) {
            let suffix = lib.extras.get(&song.id).map_or(String::new(), |e| e.suffix.clone());
            if only_suffix.as_ref().is_some_and(|o| !suffix.eq_ignore_ascii_case(o)) {
                continue;
            }
            for quality in Quality::ALL {
                let r = Arc::new(ss::play::Remote {
                    client: client.clone(),
                    id: ss::raw_id(&song.id).into(),
                    extra: lib.extras.get(&song.id).cloned(),
                    quality,
                    time_offset: info.transcode_offset,
                });
                let label = format!("{:<8} {:<28} {:<9}", suffix, song.title.chars().take(28).collect::<String>(), format!("{quality:?}"));
                let run = || -> Result<String, String> {
                    // The player, as in the app.
                    let out = FakeOutput::default();
                    let (mut e, log, rx) = async_engine(out.clone());
                    e.mute = false; // no device anyway: the samples are only counted
                    let started = Instant::now();
                    e.handle(Cmd::Play { generation: 1, song: song.clone(), media: Media::Remote(r.clone()), start_at: 0.0, volume: 0.5, album: false });
                    let c = rx.recv_timeout(Duration::from_secs(45)).map_err(|_| "no answer to the open".to_string())?;
                    e.handle(c);
                    let first = started.elapsed();
                    if let Some(err) = errors(&log).first() {
                        return Err(err.clone());
                    }
                    let s = e.session.as_ref().ok_or("no session")?;
                    let (reseek, feed) = (s.reseek, s.feed.clone().ok_or("no feed")?);
                    feed.wait_ready(1.0, Duration::from_secs(30))?;
                    let (rate, ch) = (feed.rate() as usize, feed.channels() as usize);
                    let loud = out.queues.lock().unwrap().last_mut().unwrap().by_ref().take(rate * ch).filter(|x| x.abs() > 1e-4).count();
                    let at1 = e.session.as_ref().unwrap().position();
                    if (at1 - 1.0).abs() > 0.05 {
                        return Err(format!("clock after 1 s of audio: {at1:.3}"));
                    }
                    // Seek: by bytes (the sink takes it on the "audio thread": pull meanwhile).
                    let target = (song.duration * 0.5).min(30.0).floor().max(1.0);
                    let seek_started = Instant::now();
                    if reseek {
                        e.handle(Cmd::Seek(target));
                        let c = rx.recv_timeout(Duration::from_secs(45)).map_err(|_| "no answer to the seek".to_string())?;
                        e.handle(c);
                    } else {
                        let stop = Arc::new(AtomicBool::new(false));
                        let (o2, st) = (out.clone(), stop.clone());
                        let feeder = std::thread::spawn(move || {
                            while !st.load(Ordering::SeqCst) {
                                let _ = o2.queues.lock().unwrap().last_mut().unwrap().next();
                            }
                        });
                        e.handle(Cmd::Seek(target));
                        stop.store(true, Ordering::SeqCst);
                        feeder.join().unwrap();
                    }
                    let seek_ms = seek_started.elapsed().as_millis();
                    if let Some(err) = errors(&log).first() {
                        return Err(err.clone());
                    }
                    let at = e.session.as_ref().ok_or("no session after the seek")?.position();
                    if (at - target).abs() > 0.05 {
                        return Err(format!("clock after the seek to {target}: {at:.3}"));
                    }
                    // The audio there is the song there: this quality's stream opened at the
                    // target, against the original opened by bytes at the target (and at 0).
                    let mut here = open_remote(&r, target, song.duration)?;
                    let orig = ss::play::Remote { quality: Quality::Original, ..(*r).clone() };
                    let mut want = open_remote(&orig, target, song.duration)?;
                    let mut zero = open_remote(&orig, 0.0, song.duration)?;
                    let secs = (song.duration - target - 0.5).min(2.9);
                    if let Ok(dir) = std::env::var("UZUMAKI_SUBSONIC_TEST_DUMP") {
                        // Raw f32 PCM of both sides, to compare outside (debugging a mismatch).
                        for (name, src) in [("here", &mut here), ("want", &mut want)] {
                            let (rate, ch) = (src.source.sample_rate(), src.source.channels());
                            if let Some(f) = &src.feed {
                                let _ = f.wait_ready(2.9, Duration::from_secs(30));
                            }
                            let v: Vec<u8> = src.source.by_ref().take((rate as usize) * ch as usize * 2).flat_map(f32::to_le_bytes).collect();
                            let _ = std::fs::write(format!("{dir}/{}-{quality:?}-{name}-{rate}x{ch}.f32", song.title), v);
                        }
                        let (mut h2, mut w2) = (open_remote(&r, target, song.duration)?, open_remote(&orig, target, song.duration)?);
                        std::mem::swap(&mut here, &mut h2);
                        std::mem::swap(&mut want, &mut w2);
                    }
                    let (h, w, z) = (envelope(&mut here, secs), envelope(&mut want, secs), envelope(&mut zero, secs));
                    let (cw, cz) = (correlation(&h, &w), correlation(&h, &z));
                    // How far this stream's audio is from the original's at the same time: the lag
                    // (10 ms steps, ±1 s) where their loudness lines up best. Within ±100 ms
                    // passes: an MP3 conversion is off by its encoder delay (~26 ms) and frame
                    // size (~26 ms), and ffmpeg's cut at `timeOffset`. Checked against ffmpeg's
                    // own decode of the files (2026-12-03): byte seeks +20 ms, conversions −30 ms.
                    // A song at the wrong place is seconds off, or matches nowhere.
                    let lag = best_lag(&h, &w);
                    let lag_ms = lag.0 * 10;
                    if secs >= 1.5 && (lag_ms.abs() > 100 || lag.1 < 0.5) {
                        return Err(format!(
                            "audio after the seek isn't the song at {target} s: best match {lag_ms:+} ms off (r {:.2}; same time r {cw:.2}, at 0 s r {cz:.2}; stream from {} s, reseek {})",
                            lag.1, here.start, here.reseek
                        ));
                    }
                    // The original's own seek (the reference above) against the original decoded
                    // from its start up to the target: they must agree to the 10 ms step.
                    if quality == Quality::Original && secs >= 1.5 {
                        let mut seeked = open_remote(&orig, target, song.duration)?;
                        let mut from0 = open_remote(&orig, 0.0, song.duration)?;
                        let (rate, ch) = (from0.source.sample_rate() as usize, from0.source.channels() as usize);
                        let mut left = (target * rate as f64) as usize * ch;
                        while left > 0 {
                            let n = left.min(rate * ch / 2);
                            if let Some(f) = &from0.feed {
                                f.wait_ready(0.5, Duration::from_secs(30))?;
                            }
                            left -= from0.source.by_ref().take(n).count();
                        }
                        let (s, z) = (envelope(&mut seeked, secs), envelope(&mut from0, secs));
                        let own = best_lag(&s, &z);
                        if own.0 != 0 || own.1 < 0.9 {
                            return Err(format!("the original's seek to {target} s is {:+} ms off its decode from 0 (r {:.2})", own.0 * 10, own.1));
                        }
                    }
                    Ok(format!(
                        "first audio {:>4} ms, {} Hz × {ch}, loud {:>3}%, seek to {target:>4.0} s {} {seek_ms:>4} ms, audio {lag_ms:+4} ms off (r {:.2}; at 0 s r {cz:.2})",
                        first.as_millis(),
                        rate,
                        loud * 100 / (rate * ch),
                        if reseek { "by reopening" } else { "by bytes    " },
                        lag.1,
                    ))
                };
                match run() {
                    Ok(line) => {
                        println!("ok   {label} {line}");
                        per_format.entry(format!("{suffix} {quality:?}")).or_default().push("ok".into());
                    }
                    Err(e) => {
                        println!("FAIL {label} {e}");
                        per_format.entry(format!("{suffix} {quality:?}")).or_default().push("FAIL".into());
                        failures.push(format!("{label}: {e}"));
                    }
                }
            }
        }
        println!("\nper format and quality:");
        for (k, v) in &per_format {
            println!("  {k:<20} {}/{} ok", v.iter().filter(|x| *x == "ok").count(), v.len());
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn speed_keeps_the_reported_time_in_song_seconds() {
        let dir = tmp_dir("speed");
        let path = dir.join("a.flac");
        std::fs::write(&path, flac_bytes(4)).unwrap();
        let out = FakeOutput::default();
        let (mut e, log) = engine(out.clone());
        e.handle(Cmd::Sound(Sound { speed: 2.0, ..Sound::default() }));
        e.handle(play_cmd(1, "A", 0.0, &path, 0.0));
        drain(&out, 16000); // 2 s of song (1 s heard at 2×)
        e.tick();
        let Event::Time { current, .. } = log.lock().unwrap().last().unwrap().1 else { panic!() };
        assert!((current - 2.0).abs() < 0.01, "{current}");
        let _ = std::fs::remove_dir_all(&dir);
    }

}
