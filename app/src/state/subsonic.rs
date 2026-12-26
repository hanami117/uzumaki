//! The Subsonic source in the app's state: the library snapshot, the connection, Settings →
//! Subsonic's fields and buttons, stars and scrobbles. Network and credential store calls run on
//! threads; their answers come back through the app handle, tagged with a generation so an
//! answer for an older setup (another server, signed out) is dropped.

use std::path::PathBuf;
use std::sync::Arc;

use rune::TextEdit;

use super::*;
use crate::subsonic::library::{self, Library, Synced};
use crate::subsonic::{self as ss, Client, ServerInfo};

/// Library refresh while the app runs (Sync on the Subsonic pages and in Settings asks at once).
/// Cheap when nothing changed: the scan stamp, playlists and stars, a handful of small requests.
const RESYNC: Duration = Duration::from_secs(5 * 60);
const RETRY: [Duration; 3] = [Duration::from_secs(30), Duration::from_secs(2 * 60), Duration::from_secs(10 * 60)];

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Status {
    /// Not set up, or switched off.
    #[default]
    Off,
    /// Reading the saved library and the password at startup.
    Starting,
    /// No password or API key saved yet.
    NoSecret,
    Connecting,
    Online,
    /// Can't reach the server: the saved library stays browsable.
    Offline(String),
    /// The server refused the password or key.
    Refused(String),
}

/// A play reported to the server: the song, the player run it belongs to, whether the play
/// itself (`submission=true`) went out yet.
#[derive(Clone, Debug, PartialEq)]
struct Scrobble {
    id: String,
    run: u64,
    started_ms: u64,
    submitted: bool,
}

pub struct Subsonic {
    pub lib: Arc<Library>,
    pub status: Status,
    /// What a sync is doing ("Albums…"), while it runs.
    pub progress: Option<String>,
    pub info: Option<ServerInfo>,
    /// Settings → Test connection.
    pub test: Load<String>,
    /// Settings fields (the secret field is never filled from the store; it stays empty).
    pub url: TextEdit,
    pub user: TextEdit,
    pub secret: TextEdit,
    /// A secret is saved in the credential store (as far as this session knows).
    pub has_secret: bool,
    secret_value: Option<String>,
    generation: u64,
    retries: usize,
    scrobble: Option<Scrobble>,
    /// Bumped when stars change (lists rebuild their rows).
    pub star_rev: u64,
    /// The Subsonic artist page on screen: its songs and its albums.
    pub page: Option<(Route, Vec<Song>, Vec<Collection>)>,
    /// The library's artists as links (Artists tab).
    pub artists: Vec<crate::models::Artist>,
    dir: Option<PathBuf>,
}

impl Default for Subsonic {
    fn default() -> Self {
        Self {
            lib: Arc::default(),
            status: Status::Off,
            progress: None,
            info: None,
            test: Load::Idle,
            url: TextEdit::new(""),
            user: TextEdit::new(""),
            secret: TextEdit::new("").secure(),
            has_secret: false,
            secret_value: None,
            generation: 0,
            retries: 0,
            scrobble: None,
            star_rev: 0,
            page: None,
            artists: Vec::new(),
            dir: None,
        }
    }
}

impl Subsonic {
    /// The library pages have something to show (synced now, or saved from before).
    pub fn has_library(&self) -> bool {
        !self.lib.is_empty()
    }

    /// The songs of the Subsonic artist page `route` (empty when another page is filled).
    pub fn page_songs(&self, route: &Route) -> &[Song] {
        match &self.page {
            Some((r, songs, _)) if r == route => songs,
            _ => &[],
        }
    }

    /// One line for Settings and the pages' headers.
    pub fn status_line(&self) -> String {
        let server = self.info.as_ref().map(|i| i.summary()).unwrap_or_else(|| "Subsonic server".into());
        match &self.status {
            Status::Off => "Off".into(),
            Status::Starting => "Starting\u{2026}".into(),
            Status::NoSecret => "Enter the password (or API key) and press Save".into(),
            Status::Connecting => match &self.progress {
                Some(p) => format!("Syncing: {p}"),
                None => "Connecting\u{2026}".into(),
            },
            Status::Online => format!("Connected \u{b7} {server}"),
            Status::Offline(e) => format!("Offline: {e}. Showing the saved library."),
            Status::Refused(e) => format!("{e}. Check Settings \u{2192} Subsonic."),
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl State {
    /// Subsonic is set up and on: its pages, sidebar entries and search tab show.
    pub fn subsonic_on(&self) -> bool {
        self.settings.subsonic.configured()
    }

    fn subsonic_dir(&self) -> Option<PathBuf> {
        self.subsonic.dir.clone().or_else(|| self.cache.as_ref().map(|c| library::dir_beside(c.dir())))
    }

    /// Fills Settings' fields from the settings (the secret field stays empty).
    pub fn subsonic_fill_fields(&mut self) {
        let c = &self.settings.subsonic;
        self.subsonic.url.replace_text(&c.url);
        self.subsonic.user.replace_text(&c.user);
        self.subsonic.secret.clear();
    }

    /// Startup: the saved library and the secret, read on a thread, then a sync.
    pub fn subsonic_start(&mut self) {
        self.subsonic_fill_fields();
        if !self.subsonic_on() {
            self.subsonic.status = Status::Off;
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        self.subsonic.generation += 1;
        self.subsonic.status = Status::Starting;
        let generation = self.subsonic.generation;
        let cfg = self.settings.subsonic.clone();
        let dir = self.subsonic_dir();
        let _ = std::thread::Builder::new().name("subsonic-start".into()).spawn(move || {
            let lib = dir.as_deref().and_then(|d| library::load(d, &cfg.owner()));
            let secret = ss::secret::load(&cfg.account());
            handle.update_if(move |s: &mut State, _tx| s.subsonic_started(generation, lib, secret));
        });
    }

    fn subsonic_started(&mut self, generation: u64, lib: Option<Library>, secret: Result<Option<String>, String>) -> bool {
        if generation != self.subsonic.generation {
            return false;
        }
        if let Some(lib) = lib {
            self.subsonic_set_library(lib);
        }
        match secret {
            Ok(Some(secret)) => {
                self.subsonic.has_secret = true;
                self.subsonic.secret_value = Some(secret);
                self.subsonic_connect();
            }
            Ok(None) => self.subsonic.status = Status::NoSecret,
            Err(e) => self.subsonic.status = Status::Refused(e),
        }
        true
    }

    /// Headless scenes: a library as if synced from a server that is up (or `status`).
    pub fn subsonic_scene(&mut self, lib: Library, status: Status) {
        self.subsonic.info = Some(ServerInfo {
            kind: "navidrome".into(),
            server_version: "0.65.0".into(),
            api_version: "1.16.1".into(),
            open_subsonic: true,
            api_key_auth: true,
            transcode_offset: true,
            song_lyrics: true,
            license_valid: true,
        });
        self.subsonic.status = status;
        self.subsonic.has_secret = true;
        self.subsonic.secret_value = Some(String::new());
        self.subsonic_set_library(lib);
    }

    fn subsonic_set_library(&mut self, lib: Library) {
        self.subsonic.artists = lib.artists.iter().map(|a| a.artist.clone()).collect();
        self.subsonic.lib = Arc::new(lib);
        // Subsonic albums and playlists opened before hold the old songs: built again on view.
        self.collections.retain(|id, _| !(ss::is_album_id(id) || ss::is_playlist_id(id)));
        self.subsonic.star_rev += 1;
        self.fill_subsonic_page();
    }

    pub(super) fn subsonic_client(&self) -> Option<Client> {
        let secret = self.subsonic.secret_value.clone()?;
        Some(self.settings.subsonic.client(secret))
    }

    /// The player and the art cache stream from this server from now on.
    fn subsonic_activate(&self) {
        let Some(client) = self.subsonic_client() else {
            ss::set_active(None);
            return;
        };
        ss::set_active(Some(ss::play::Active {
            client: Arc::new(client),
            quality: self.settings.subsonic.quality,
            time_offset: self.subsonic.info.as_ref().is_some_and(|i| i.transcode_offset),
            extras: Arc::new(self.subsonic.lib.extras.clone()),
        }));
    }

    /// Connects and syncs the library on a thread (the saved library stays shown meanwhile).
    pub fn subsonic_connect(&mut self) {
        let Some(client) = self.subsonic_client() else {
            self.subsonic.status = Status::NoSecret;
            return;
        };
        self.subsonic_activate();
        let Some(handle) = self.handle.clone() else { return };
        self.subsonic.generation += 1;
        let generation = self.subsonic.generation;
        self.subsonic.status = Status::Connecting;
        self.subsonic.progress = None;
        let owner = self.settings.subsonic.owner();
        let old = self.subsonic.lib.clone();
        let dir = self.subsonic_dir();
        let _ = std::thread::Builder::new().name("subsonic-sync".into()).spawn(move || {
            let h = handle.clone();
            let progress = move |p: &str| {
                let p = p.to_string();
                h.update_if(move |s: &mut State, _tx| {
                    if s.subsonic.generation != generation {
                        return false;
                    }
                    s.subsonic.progress = Some(p);
                    true
                });
            };
            let result = client.test().and_then(|info| {
                let started = Instant::now();
                let (lib, how) = library::sync(&client, &owner, &old, &progress)?;
                eprintln!(
                    "uzumaki: subsonic: {} sync, {} artists, {} albums, {} songs, {} playlists in {:.1} s",
                    if how == Synced::Full { "full" } else { "light" },
                    lib.artists.len(),
                    lib.albums.len(),
                    lib.songs.len(),
                    lib.playlists.len(),
                    started.elapsed().as_secs_f64()
                );
                if let Some(d) = &dir
                    && let Err(e) = library::save(d, &lib)
                {
                    eprintln!("uzumaki: subsonic: couldn't save the library: {e}");
                }
                Ok((info, lib))
            });
            handle.update_if(move |s: &mut State, _tx| s.subsonic_synced(generation, result));
        });
    }

    fn subsonic_synced(&mut self, generation: u64, result: Result<(ServerInfo, Library), ss::Error>) -> bool {
        if generation != self.subsonic.generation {
            return false;
        }
        self.subsonic.progress = None;
        match result {
            Ok((info, lib)) => {
                self.subsonic.info = Some(info);
                self.subsonic.status = Status::Online;
                self.subsonic.retries = 0;
                self.subsonic_set_library(lib);
                self.subsonic_activate();
                self.subsonic_again(RESYNC);
            }
            Err(e) => {
                eprintln!("uzumaki: subsonic: {e}");
                if e.is_auth() {
                    self.subsonic.status = Status::Refused(e.to_string());
                } else {
                    self.subsonic.status = Status::Offline(e.to_string());
                    let wait = RETRY[self.subsonic.retries.min(RETRY.len() - 1)];
                    self.subsonic.retries += 1;
                    self.subsonic_again(wait);
                }
            }
        }
        self.library_sync_observe(); // Sync Library may have waited for this
        true
    }

    /// Syncs again after `wait`, unless the setup changed meanwhile.
    fn subsonic_again(&self, wait: Duration) {
        let Some(handle) = self.handle.clone() else { return };
        let generation = self.subsonic.generation;
        let _ = std::thread::Builder::new().name("subsonic-timer".into()).spawn(move || {
            std::thread::sleep(wait);
            handle.update_if(move |s: &mut State, _tx| {
                if s.subsonic.generation != generation || !s.subsonic_on() {
                    return false;
                }
                s.subsonic_connect();
                true
            });
        });
    }

    /// Settings → Subsonic → Sync now, and Sync on the Subsonic pages.
    pub fn subsonic_sync_now(&mut self) {
        if self.subsonic.status != Status::Connecting {
            self.subsonic_connect();
        }
    }

    // ------------------------------------------------------------ Settings

    /// The setup as the fields say (for Save and Test connection).
    fn subsonic_from_fields(&self) -> ss::Config {
        let mut c = self.settings.subsonic.clone();
        c.url = ss::client::normalize_url(&self.subsonic.url.text);
        c.user = self.subsonic.user.text.trim().to_string();
        c
    }

    /// Why the fields can't be used yet, in the user's words.
    fn subsonic_fields_problem(&self, c: &ss::Config, secret: Option<&str>) -> Option<&'static str> {
        if c.url.is_empty() {
            Some("Enter the server address")
        } else if !c.api_key && c.user.is_empty() {
            Some("Enter the username")
        } else if secret.is_none_or(str::is_empty) {
            Some(if c.api_key { "Enter the API key" } else { "Enter the password" })
        } else {
            None
        }
    }

    /// The secret typed in the field, else the saved one (when the account didn't change).
    fn subsonic_secret_for(&self, c: &ss::Config) -> Option<String> {
        let typed = self.subsonic.secret.text.clone();
        if !typed.is_empty() {
            return Some(typed);
        }
        (c.account() == self.settings.subsonic.account()).then(|| self.subsonic.secret_value.clone()).flatten()
    }

    /// Settings → Subsonic → Test connection: ping, license and extensions, nothing saved.
    pub fn subsonic_test(&mut self) {
        let c = self.subsonic_from_fields();
        let secret = self.subsonic_secret_for(&c);
        if let Some(p) = self.subsonic_fields_problem(&c, secret.as_deref()) {
            self.subsonic.test = Load::Failed(p.into());
            return;
        }
        let client = c.client(secret.unwrap_or_default());
        self.subsonic.test = Load::Loading;
        let Some(handle) = self.handle.clone() else { return };
        let _ = std::thread::Builder::new().name("subsonic-test".into()).spawn(move || {
            let r = client.test();
            handle.update(move |s: &mut State, _tx| {
                s.subsonic.test = match r {
                    Ok(info) => {
                        let mut msg = format!("Connected: {}", info.summary());
                        if !info.license_valid {
                            msg.push_str(" (the server says its license isn't valid)");
                        }
                        Load::Ready(msg)
                    }
                    Err(e) => Load::Failed(e.to_string()),
                };
            });
        });
    }

    /// Settings → Subsonic → Save: keeps the address and user in the settings and the secret in
    /// the credential store, then connects.
    pub fn subsonic_save(&mut self) {
        let mut c = self.subsonic_from_fields();
        let secret = self.subsonic_secret_for(&c);
        if let Some(p) = self.subsonic_fields_problem(&c, secret.as_deref()) {
            self.subsonic.test = Load::Failed(p.into());
            return;
        }
        let secret = secret.unwrap_or_default();
        c.enabled = true;
        let old_account = self.settings.subsonic.account();
        let old_owner = self.settings.subsonic.owner();
        let typed = !self.subsonic.secret.text.is_empty();
        let new_account = c.account();
        if c.owner() != old_owner {
            // Another server or user: the old library goes.
            self.subsonic.lib = Arc::default();
            self.subsonic.info = None;
            if let Some(d) = self.subsonic_dir() {
                library::forget(&d);
            }
        }
        self.settings.subsonic = c;
        self.save_settings();
        self.subsonic.secret.clear();
        self.subsonic.secret_value = Some(secret.clone());
        self.subsonic.has_secret = true;
        self.subsonic.test = Load::Idle;
        if typed || new_account != old_account {
            let handle = self.handle.clone();
            let _ = std::thread::Builder::new().name("subsonic-secret".into()).spawn(move || {
                let r = ss::secret::save(&new_account, &secret);
                if r.is_ok() && old_account != new_account {
                    let _ = ss::secret::delete(&old_account);
                }
                if let (Err(e), Some(h)) = (r, handle) {
                    h.update(move |s: &mut State, _tx| s.toast = Some(e));
                }
            });
        }
        self.subsonic_connect();
    }

    /// Settings → Subsonic switch.
    pub fn subsonic_set_enabled(&mut self, on: bool) {
        if self.settings.subsonic.enabled == on {
            return;
        }
        self.settings.subsonic.enabled = on;
        self.save_settings();
        if on {
            self.subsonic_start();
        } else {
            self.subsonic_off();
        }
    }

    /// Off: nothing shown, nothing synced; songs already queued fail with a message.
    fn subsonic_off(&mut self) {
        self.subsonic.generation += 1;
        self.subsonic.status = Status::Off;
        self.subsonic.progress = None;
        ss::set_active(None);
        self.back_stack.retain(|r| !r.subsonic());
        if self.route.subsonic() {
            self.route = self.home_route();
            self.ui.route_changed();
            self.remember_route();
        }
    }

    /// Settings → Subsonic → Sign out: the secret leaves the credential store, the saved
    /// library leaves the disk, the address stays for next time.
    pub fn subsonic_sign_out(&mut self) {
        let account = self.settings.subsonic.account();
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new().name("subsonic-secret".into()).spawn(move || {
            if let (Err(e), Some(h)) = (ss::secret::delete(&account), handle) {
                h.update(move |s: &mut State, _tx| s.toast = Some(e));
            }
        });
        if let Some(d) = self.subsonic_dir() {
            library::forget(&d);
        }
        self.subsonic.lib = Arc::default();
        self.subsonic.info = None;
        self.subsonic.secret_value = None;
        self.subsonic.has_secret = false;
        self.subsonic.test = Load::Idle;
        self.settings.subsonic.enabled = false;
        self.save_settings();
        self.subsonic_off();
    }

    pub fn subsonic_set_api_key(&mut self, on: bool) {
        self.settings.subsonic.api_key = on;
        self.subsonic.test = Load::Idle;
        self.save_settings();
    }

    pub fn subsonic_set_quality(&mut self, q: ss::Quality) {
        self.settings.subsonic.quality = q;
        self.save_settings();
        if self.subsonic.secret_value.is_some() {
            self.subsonic_activate();
        }
    }

    pub fn subsonic_set_scrobble(&mut self, on: bool) {
        self.settings.subsonic.scrobble = on;
        self.save_settings();
    }

    // ------------------------------------------------------------ stars

    pub fn subsonic_starred(&self, song: &Song) -> bool {
        self.subsonic.lib.starred.contains(&song.id)
    }

    /// Stars can change: the server is known and a secret is there.
    pub fn subsonic_can_star(&self) -> bool {
        self.subsonic.secret_value.is_some() && self.subsonic_on()
    }

    /// Stars or un-stars Subsonic songs: shown at once, sent on a thread, turned back with a
    /// message when the server says no.
    pub fn subsonic_star(&mut self, songs: &[&Song], on: bool) {
        let changed: Vec<String> = songs.iter().filter(|s| s.is_subsonic() && self.subsonic_starred(s) != on).map(|s| s.id.clone()).collect();
        if changed.is_empty() {
            return;
        }
        let Some(client) = self.subsonic_client() else {
            self.toast = Some("Connect to the Subsonic server in Settings to star songs.".into());
            return;
        };
        self.subsonic_mark_starred(&changed, on);
        let what = match songs {
            [one] => format!("“{}”", one.title),
            many => format!("{} songs", many.len()),
        };
        self.toast = Some(if on { format!("Starred {what} on the server") } else { format!("Unstarred {what} on the server") });
        let Some(handle) = self.handle.clone() else { return };
        let _ = std::thread::Builder::new().name("subsonic-star".into()).spawn(move || {
            let params: Vec<(&str, String)> = changed.iter().map(|id| ("id", ss::raw_id(id).to_string())).collect();
            let r = client.get(if on { "star" } else { "unstar" }, &params);
            if let Err(e) = r {
                handle.update(move |s: &mut State, _tx| {
                    s.subsonic_mark_starred(&changed, !on);
                    s.toast = Some(format!("Couldn't change the star: {e}"));
                });
            }
        });
    }

    fn subsonic_mark_starred(&mut self, ids: &[String], on: bool) {
        let lib = Arc::make_mut(&mut self.subsonic.lib);
        for id in ids {
            if on {
                lib.starred.insert(id.clone());
            } else {
                lib.starred.remove(id);
            }
        }
        self.subsonic.star_rev += 1;
    }

    // ------------------------------------------------------------ scrobbles

    /// After every applied event: tells the server a Subsonic song started (`submission=false`)
    /// and, once half of it (at most 4 minutes) has played, that it was played.
    pub(super) fn subsonic_observe(&mut self) {
        let Some(song) = self.playback.song.as_ref().filter(|s| s.is_subsonic()) else {
            self.subsonic.scrobble = None;
            return;
        };
        if !self.settings.subsonic.scrobble || self.subsonic.secret_value.is_none() {
            return;
        }
        let run = self.local_gen;
        let playing = self.playback.state == PlayState::Playing;
        let fresh = self.subsonic.scrobble.as_ref().is_none_or(|c| c.id != song.id || c.run != run);
        if fresh {
            if !playing {
                return;
            }
            let c = Scrobble { id: song.id.clone(), run, started_ms: now_ms(), submitted: false };
            self.subsonic_send_scrobble(&c.id, false, c.started_ms);
            self.subsonic.scrobble = Some(c);
            return;
        }
        let threshold = (song.duration / 2.0).min(240.0);
        let due = playing && song.duration >= 30.0 && self.playback.position_now() >= threshold;
        if let Some(c) = self.subsonic.scrobble.as_mut().filter(|c| !c.submitted && due) {
            c.submitted = true;
            let (id, at) = (c.id.clone(), c.started_ms);
            self.subsonic_send_scrobble(&id, true, at);
        }
    }

    fn subsonic_send_scrobble(&self, id: &str, submission: bool, at_ms: u64) {
        let Some(client) = self.subsonic_client() else { return };
        #[cfg(test)]
        self.local_sent.borrow_mut().push(format!("scrobble {id} {submission}"));
        if self.handle.is_none() {
            return;
        }
        let params = vec![("id", ss::raw_id(id).to_string()), ("submission", submission.to_string()), ("time", at_ms.to_string())];
        let _ = std::thread::Builder::new().name("subsonic-scrobble".into()).spawn(move || {
            if let Err(e) = client.get("scrobble", &params) {
                eprintln!("uzumaki: subsonic scrobble: {e}");
            }
        });
    }

    // ------------------------------------------------------------ pages

    /// A Subsonic album or playlist as a page: its songs from the snapshot at once; a
    /// playlist's songs (or an album the snapshot lacks) are asked of the server.
    pub fn subsonic_collection(&self, id: &str) -> Option<Collection> {
        let lib = &self.subsonic.lib;
        if ss::is_album_id(id) {
            let mut c = lib.album(id)?.clone();
            c.tracks = lib.album_songs(id);
            return Some(c);
        }
        lib.playlist(id).cloned()
    }

    /// Fills the page on screen when it is one of Subsonic's (`load_route_data`).
    pub(super) fn fill_subsonic_page(&mut self) {
        match self.route.clone() {
            Route::Collection { id, .. } if ss::is_album_id(&id) || ss::is_playlist_id(&id) => {
                let have = matches!(self.collections.get(&id), Some(Load::Ready(c)) if !c.tracks.is_empty());
                if have {
                    return;
                }
                let c = self.subsonic_collection(&id);
                let complete = c.as_ref().is_some_and(|c| !c.tracks.is_empty());
                match c {
                    Some(c) => {
                        self.collections.insert(id.clone(), Load::Ready(c));
                    }
                    None if self.subsonic.secret_value.is_none() => {
                        self.collections.insert(id.clone(), Load::Failed("This isn't in the saved Subsonic library.".into()));
                    }
                    None => {
                        self.collections.insert(id.clone(), Load::Loading);
                    }
                }
                if !complete {
                    self.subsonic_fetch_collection(&id);
                }
            }
            r @ Route::Artist { .. } if r.subsonic() => {
                let Route::Artist { id, .. } = &r else { unreachable!() };
                let songs = self.subsonic.lib.artist_songs(id);
                let albums = self.subsonic.lib.artist_albums(id);
                self.subsonic.page = Some((r.clone(), songs, albums));
            }
            _ => {}
        }
    }

    /// Asks the server for an album's or playlist's songs.
    pub(super) fn subsonic_fetch_collection(&mut self, id: &str) {
        let (Some(client), Some(handle)) = (self.subsonic_client(), self.handle.clone()) else { return };
        let id = id.to_string();
        let generation = self.subsonic.generation;
        let _ = std::thread::Builder::new().name("subsonic-page".into()).spawn(move || {
            let r = if ss::is_album_id(&id) { library::album_detail(&client, &id) } else { library::playlist_detail(&client, &id) };
            handle.update_if(move |s: &mut State, _tx| {
                if s.subsonic.generation != generation {
                    return false;
                }
                match r {
                    Ok((c, extras)) => {
                        let lib = Arc::make_mut(&mut s.subsonic.lib);
                        lib.extras.extend(extras);
                        s.collections.insert(id.clone(), Load::Ready(c));
                        s.subsonic_activate();
                    }
                    Err(e) => {
                        // A page already shown from the snapshot stays as it is.
                        if !matches!(s.collections.get(&id), Some(Load::Ready(_))) {
                            s.collections.insert(id.clone(), Load::Failed(e.to_string()));
                        }
                    }
                }
                s.pending_play_landed(&id, false);
                true
            });
        });
    }
}

impl Route {
    /// One of Subsonic's pages (the library tabs, an album, artist or playlist on the server).
    pub fn subsonic(&self) -> bool {
        match self {
            Route::Subsonic(_) => true,
            Route::Collection { id, .. } => ss::is_album_id(id) || ss::is_playlist_id(id),
            Route::Artist { id, .. } => ss::is_artist_id(id),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subsonic::library::Library;

    fn song(id: &str, dur: f64) -> Song {
        ss::song(&serde_json::json!({"id": id, "title": id, "album": "A", "albumId": "al", "duration": dur})).unwrap()
    }

    fn state_with_library() -> State {
        ss::secret::use_memory_store();
        let mut s = State::offline();
        s.settings.subsonic = ss::Config { enabled: true, url: "http://127.0.0.1:9".into(), user: "ann".into(), scrobble: true, ..Default::default() };
        let lib = Library {
            owner: s.settings.subsonic.owner(),
            albums: vec![ss::album(&serde_json::json!({"id":"al","name":"A","artist":"Ann","artistId":"ar","songCount":2})).unwrap()],
            songs: vec![song("2", 100.0), song("1", 100.0)],
            ..Default::default()
        };
        s.subsonic.lib = Arc::new(lib);
        s.subsonic.secret_value = Some("pw".into());
        s
    }

    #[test]
    fn an_album_page_comes_from_the_saved_library() {
        let mut s = state_with_library();
        s.navigate(Route::Collection { kind: crate::models::CollectionKind::Album, id: "subsonic-album:al".into() });
        let Some(Load::Ready(c)) = s.collections.get("subsonic-album:al") else { panic!("no page") };
        assert_eq!(c.tracks.len(), 2);
        assert!(!s.route.needs_apple());
    }

    #[test]
    fn stars_change_at_once() {
        let mut s = state_with_library();
        let a = s.subsonic.lib.songs[0].clone();
        assert!(s.can_favourite(&a));
        assert!(!s.is_favourite(&a));
        s.subsonic_star(&[&a], true);
        assert!(s.is_favourite(&a));
        s.toggle_favourite_songs(std::slice::from_ref(&a));
        assert!(!s.is_favourite(&a));
    }

    #[test]
    fn scrobbles_now_playing_then_the_play_once() {
        let mut s = state_with_library();
        let a = s.subsonic.lib.songs[0].clone();
        s.playback.song = Some(a.clone());
        s.playback.state = PlayState::Playing;
        s.subsonic_observe();
        s.playback.position = 10.0;
        s.subsonic_observe();
        s.playback.position = 51.0;
        s.subsonic_observe();
        s.subsonic_observe();
        let sent: Vec<String> = s.local_sent.borrow().iter().filter(|l| l.starts_with("scrobble")).cloned().collect();
        assert_eq!(sent, vec![format!("scrobble {} false", a.id), format!("scrobble {} true", a.id)]);
    }

    #[test]
    fn fields_say_what_is_missing() {
        let mut s = State::offline();
        s.settings.subsonic.enabled = true;
        s.subsonic_test();
        assert_eq!(s.subsonic.test, Load::Failed("Enter the server address".into()));
        s.subsonic.url.replace_text("http://h");
        s.subsonic_test();
        assert_eq!(s.subsonic.test, Load::Failed("Enter the username".into()));
        s.subsonic.user.replace_text("ann");
        s.subsonic_test();
        assert_eq!(s.subsonic.test, Load::Failed("Enter the password".into()));
    }
}
