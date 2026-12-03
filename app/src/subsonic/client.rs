//! A Subsonic / OpenSubsonic REST client (blocking; call it from worker threads only).
//!
//! Every request carries `v`, `c=Uzumaki`, `f=json` and the credentials: the classic token
//! scheme (`u`, `t = md5(password + salt)`, `s` = a fresh random salt per request), or an
//! OpenSubsonic API key (`apiKey`, no `u`) when the user chose one. The password itself never
//! goes over the wire.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

/// The REST API version we speak (Subsonic 1.16.1, which OpenSubsonic servers answer).
pub const API_VERSION: &str = "1.16.1";
/// Our client name (`c`), as servers show it in their "now playing" and player lists.
pub const CLIENT: &str = "Uzumaki";

/// API calls: one exchange, body included.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Streams: connecting and the first byte only (the body runs as long as the song).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest JSON answer read (a 50k-song page of search3 is far below this).
const MAX_JSON: u64 = 64 << 20;

/// How the client proves who it is. The secret stays in memory only (it comes from the OS
/// credential store, `secret.rs`).
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    /// The account's password, sent only as `t = md5(password + salt)`.
    Password { user: String, password: String },
    /// An OpenSubsonic API key (`apiKeyAuthentication`).
    ApiKey(String),
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Auth::Password { user, .. } => write!(f, "Password({user}, …)"),
            Auth::ApiKey(_) => write!(f, "ApiKey(…)"),
        }
    }
}

/// What went wrong, worded for the user (`Display`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No answer: server down, wrong address, no network, timeout.
    Network(String),
    /// The server refused the credentials (Subsonic codes 40, 41, 42, 43, 44) or forbids the
    /// call (50).
    Auth { code: u32, message: String },
    /// Any other Subsonic error (`status: failed`).
    Server { code: u32, message: String },
    /// An answer that isn't a Subsonic answer (an HTML page, a proxy's error, garbage).
    Protocol(String),
}

impl Error {
    pub fn is_auth(&self) -> bool {
        matches!(self, Error::Auth { .. })
    }

    #[cfg(test)]
    pub fn is_network(&self) -> bool {
        matches!(self, Error::Network(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Network(e) => write!(f, "Couldn't reach the server ({e})"),
            Error::Auth { code: 40, .. } => write!(f, "Wrong username or password"),
            Error::Auth { code: 41, .. } => {
                write!(f, "This server can't check a password token for this account (LDAP?). Use an API key instead")
            }
            Error::Auth { code: 42, .. } => write!(f, "The server doesn't accept this way of signing in. Try the other one (password or API key)"),
            Error::Auth { code: 44, .. } => write!(f, "The server refused the API key"),
            Error::Auth { code: 50, message } => write!(f, "Not allowed for this account: {message}"),
            Error::Auth { message, .. } => write!(f, "Sign-in refused: {message}"),
            Error::Server { code: 70, message } => write!(f, "Not found on the server: {message}"),
            Error::Server { message, .. } => write!(f, "The server said: {message}"),
            Error::Protocol(e) => write!(f, "That doesn't look like a Subsonic server ({e})"),
        }
    }
}

/// The base address as the user typed it, made into `scheme://host[:port][/path]` without the
/// `/rest` suffix or a trailing slash. No scheme means https.
pub fn normalize_url(url: &str) -> String {
    let mut u = url.trim().to_string();
    if u.is_empty() {
        return u;
    }
    if !u.contains("://") {
        u = format!("https://{u}");
    }
    while u.ends_with('/') {
        u.pop();
    }
    if let Some(stripped) = u.strip_suffix("/rest") {
        u = stripped.to_string();
    }
    u
}

/// Lowercase hex of the md5 of `s` (the token scheme).
pub fn md5_hex(s: &str) -> String {
    use md5::{Digest, Md5};
    Md5::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// A fresh random salt (12 hex characters; the spec asks for at least six).
fn salt() -> String {
    let mut b = [0u8; 6];
    if getrandom::fill(&mut b).is_err() {
        // No OS randomness (never seen): time and a counter still never repeat a salt.
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        b.copy_from_slice(&(t ^ N.fetch_add(1, Ordering::Relaxed).rotate_left(32)).to_le_bytes()[..6]);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Percent-encodes a query value (RFC 3986 unreserved characters stay).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One server and one account.
#[derive(Clone)]
pub struct Client {
    base: String,
    auth: Auth,
    agent: ureq::Agent,
    stream_agent: ureq::Agent,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Client({}, {:?})", self.base, self.auth)
    }
}

impl Client {
    pub fn new(url: &str, auth: Auth) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(CALL_TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(format!("Uzumaki/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        let stream_agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(FIRST_BYTE_TIMEOUT))
            .http_status_as_error(false)
            .user_agent(format!("Uzumaki/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { base: normalize_url(url), auth, agent, stream_agent }
    }

    /// The agent for audio streams (no overall time limit).
    pub(crate) fn stream_agent(&self) -> &ureq::Agent {
        &self.stream_agent
    }

    /// The query string's credentials and fixed parameters (a new salt each time).
    fn auth_query(&self) -> String {
        let fixed = format!("v={API_VERSION}&c={CLIENT}&f=json");
        match &self.auth {
            Auth::Password { user, password } => {
                let s = salt();
                format!("u={}&t={}&s={s}&{fixed}", encode(user), md5_hex(&format!("{password}{s}")))
            }
            Auth::ApiKey(key) => format!("apiKey={}&{fixed}", encode(key)),
        }
    }

    /// The full signed URL of `endpoint` with `params` (for `stream`, `download`, `getCoverArt`).
    pub fn url(&self, endpoint: &str, params: &[(&str, String)]) -> String {
        let mut u = format!("{}/rest/{endpoint}?{}", self.base, self.auth_query());
        for (k, v) in params {
            u.push('&');
            u.push_str(k);
            u.push('=');
            u.push_str(&encode(v));
        }
        u
    }

    /// Calls `endpoint` and returns the `subsonic-response` object of a successful answer.
    pub fn get(&self, endpoint: &str, params: &[(&str, String)]) -> Result<Value, Error> {
        let url = self.url(endpoint, params);
        let resp = retry_connect(|| self.agent.get(&url).call()).map_err(|e| Error::Network(short_io(&e.to_string())))?;
        let status = resp.status().as_u16();
        let body = resp.into_body().with_config().limit(MAX_JSON).read_to_vec().map_err(|e| Error::Network(short_io(&e.to_string())))?;
        parse_response(status, &body)
    }
}

/// Runs `call` again once when it couldn't connect in time. Seen on a server behind Tailscale
/// (2026-12-03): about one new connection in twelve took 6.4 s to set up (a lost SYN sent
/// again), right past `CONNECT_TIMEOUT`, while a fresh one is up in 50 ms. A server that is
/// really unreachable still fails, after two tries. Refused connections fail at once.
pub(crate) fn retry_connect<T>(call: impl Fn() -> Result<T, ureq::Error>) -> Result<T, ureq::Error> {
    match call() {
        Err(ureq::Error::Timeout(ureq::Timeout::Connect)) => call(),
        other => other,
    }
}

/// Short wording for transport errors (ureq's are long and technical).
pub(crate) fn short_io(e: &str) -> String {
    let l = e.to_ascii_lowercase();
    if l.contains("timeout: connect") || l.contains("timeout: resolve") {
        "no answer to the connection, timed out".into()
    } else if l.contains("timeout: receive response") {
        "it took the request but didn't answer in time".into()
    } else if l.contains("timed out") || l.contains("timeout") {
        "timed out".into()
    } else if l.contains("refused") {
        "connection refused".into()
    } else if l.contains("dns") || l.contains("resolve") || l.contains("lookup") || l.contains("not known") {
        "unknown host".into()
    } else if l.contains("certificate") || l.contains("tls") {
        format!("secure connection failed: {e}")
    } else {
        e.to_string()
    }
}

/// A server's answer to an API call: the `subsonic-response` object, or why not.
pub fn parse_response(status: u16, body: &[u8]) -> Result<Value, Error> {
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) if status == 401 || status == 403 => return Err(Error::Auth { code: 40, message: format!("HTTP {status}") }),
        Err(_) if status >= 400 => return Err(Error::Protocol(format!("HTTP {status}"))),
        Err(e) => return Err(Error::Protocol(format!("not JSON: {e}"))),
    };
    let Some(r) = v.get("subsonic-response") else {
        return Err(Error::Protocol(if status >= 400 { format!("HTTP {status}") } else { "no subsonic-response".into() }));
    };
    match r["status"].as_str() {
        Some("ok") => Ok(r.clone()),
        Some("failed") => {
            let code = r["error"]["code"].as_u64().unwrap_or(0) as u32;
            let message = r["error"]["message"].as_str().unwrap_or("unknown error").to_string();
            Err(match code {
                40..=44 | 50 => Error::Auth { code, message },
                _ => Error::Server { code, message },
            })
        }
        _ => Err(Error::Protocol("no status".into())),
    }
}

/// What "Test connection" learned.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ServerInfo {
    /// "navidrome", "gonic", … (OpenSubsonic `type`), else empty.
    pub kind: String,
    pub server_version: String,
    pub api_version: String,
    pub open_subsonic: bool,
    pub api_key_auth: bool,
    pub transcode_offset: bool,
    pub song_lyrics: bool,
    pub license_valid: bool,
}

impl ServerInfo {
    /// One line for Settings: "Navidrome 0.65.0 · OpenSubsonic · API keys".
    pub fn summary(&self) -> String {
        let mut name = if self.kind.is_empty() { "Subsonic server".to_string() } else { title_case(&self.kind) };
        if !self.server_version.is_empty() {
            name.push(' ');
            name.push_str(self.server_version.split_whitespace().next().unwrap_or(""));
        }
        let mut parts = vec![name];
        if self.open_subsonic {
            parts.push("OpenSubsonic".into());
        }
        if self.api_key_auth {
            parts.push("API keys".into());
        }
        parts.join(" \u{b7} ")
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

impl Client {
    /// `ping`, `getLicense` and (OpenSubsonic) `getOpenSubsonicExtensions`.
    pub fn test(&self) -> Result<ServerInfo, Error> {
        let r = self.get("ping", &[])?;
        let mut info = ServerInfo {
            kind: r["type"].as_str().unwrap_or("").to_string(),
            server_version: r["serverVersion"].as_str().unwrap_or("").to_string(),
            api_version: r["version"].as_str().unwrap_or("").to_string(),
            open_subsonic: r["openSubsonic"].as_bool().unwrap_or(false),
            ..Default::default()
        };
        info.license_valid = self.get("getLicense", &[]).map(|l| l["license"]["valid"].as_bool().unwrap_or(true)).unwrap_or(true);
        if info.open_subsonic
            && let Ok(e) = self.get("getOpenSubsonicExtensions", &[])
        {
            let names: Vec<&str> = e["openSubsonicExtensions"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
            info.api_key_auth = names.contains(&"apiKeyAuthentication");
            info.transcode_offset = names.contains(&"transcodeOffset");
            info.song_lyrics = names.contains(&"songLyrics");
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_connect_timeout_is_tried_once_more_and_nothing_else_is() {
        use std::cell::Cell;
        let calls = Cell::new(0);
        let r = super::retry_connect(|| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 { Err(ureq::Error::Timeout(ureq::Timeout::Connect)) } else { Ok(7) }
        });
        assert_eq!((r.ok(), calls.get()), (Some(7), 2));
        calls.set(0);
        let r: Result<u8, _> = super::retry_connect(|| {
            calls.set(calls.get() + 1);
            Err(ureq::Error::Timeout(ureq::Timeout::RecvResponse))
        });
        assert!(r.is_err() && calls.get() == 1, "a slow answer isn't asked twice");
        calls.set(0);
        let r: Result<u8, _> = super::retry_connect(|| {
            calls.set(calls.get() + 1);
            Err(ureq::Error::Timeout(ureq::Timeout::Connect))
        });
        assert!(r.is_err() && calls.get() == 2, "two tries, then it fails");
    }

    #[test]
    fn timeouts_say_which_wait_ran_out() {
        assert_eq!(super::short_io("timeout: connect"), "no answer to the connection, timed out");
        assert_eq!(super::short_io("timeout: receive response"), "it took the request but didn't answer in time");
        assert_eq!(super::short_io("io: operation timed out"), "timed out");
        assert_eq!(super::short_io("io: Connection refused (os error 61)"), "connection refused");
    }

    use super::*;

    #[test]
    fn urls_are_normalized() {
        assert_eq!(normalize_url(" http://nas:4533/ "), "http://nas:4533");
        assert_eq!(normalize_url("http://nas:4533/rest/"), "http://nas:4533");
        assert_eq!(normalize_url("music.example.org/navidrome"), "https://music.example.org/navidrome");
        assert_eq!(normalize_url(""), "");
    }

    #[test]
    fn token_is_md5_of_password_and_salt() {
        // The example from the Subsonic API documentation.
        assert_eq!(md5_hex("sesamec19b2d"), "26719a1196d2a940705a59634eb18eab");
    }

    #[test]
    fn every_request_gets_a_new_salt_and_never_the_password() {
        let c = Client::new("http://h", Auth::Password { user: "ann bo".into(), password: "sesame".into() });
        let a = c.url("ping", &[]);
        let b = c.url("ping", &[]);
        assert_ne!(a, b);
        assert!(!a.contains("sesame"));
        assert!(a.starts_with("http://h/rest/ping?u=ann%20bo&t="));
        assert!(a.contains("&v=1.16.1&c=Uzumaki&f=json"));
        let salt = a.split("&s=").nth(1).unwrap().split('&').next().unwrap();
        let token = a.split("&t=").nth(1).unwrap().split('&').next().unwrap();
        assert_eq!(token, md5_hex(&format!("sesame{salt}")));
    }

    #[test]
    fn api_key_sends_no_user() {
        let c = Client::new("http://h", Auth::ApiKey("k/1".into()));
        let u = c.url("stream", &[("id", "a b".into())]);
        assert_eq!(u.split('?').nth(1).unwrap(), "apiKey=k%2F1&v=1.16.1&c=Uzumaki&f=json&id=a%20b");
    }

    #[test]
    fn errors_are_classified() {
        let fail = |code: u32| format!(r#"{{"subsonic-response":{{"status":"failed","version":"1.16.1","error":{{"code":{code},"message":"m"}}}}}}"#);
        assert!(parse_response(200, fail(40).as_bytes()).unwrap_err().is_auth());
        assert!(parse_response(200, fail(44).as_bytes()).unwrap_err().is_auth());
        assert_eq!(parse_response(200, fail(70).as_bytes()).unwrap_err(), Error::Server { code: 70, message: "m".into() });
        assert!(matches!(parse_response(200, b"<html>"), Err(Error::Protocol(_))));
        assert!(matches!(parse_response(401, b"nope"), Err(Error::Auth { .. })));
        assert!(parse_response(200, br#"{"subsonic-response":{"status":"ok"}}"#).is_ok());
        assert_eq!(Error::Auth { code: 40, message: String::new() }.to_string(), "Wrong username or password");
    }

    #[test]
    fn summary_reads_well() {
        let i = ServerInfo { kind: "navidrome".into(), server_version: "0.65.0 (b2debbb3)".into(), open_subsonic: true, api_key_auth: true, ..Default::default() };
        assert_eq!(i.summary(), "Navidrome 0.65.0 \u{b7} OpenSubsonic \u{b7} API keys");
    }
}
