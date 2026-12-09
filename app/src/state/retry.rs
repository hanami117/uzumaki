//! Pages of the library's lists asked again when they fail for a passing reason.
//!
//! A Sync, or the first load of a big library, reads hundreds of pages; one Apple 5xx
//! (`HTTP 500 (50001)`), a 429 or a network hiccup in the middle used to stop the whole list.
//! Such a page is now asked again, up to `WAITS.len()` times, after a growing wait (or Apple's
//! `Retry-After`, when it sends one). Errors that won't pass by waiting (401, 403, 404, the
//! engine gone) are handed on at once, as before.
//!
//! The log names the list and the page (ids in the path blanked, so no account data) and
//! Apple's code; never a token.

use std::time::Duration;

use serde_json::Value;

use crate::bridge::ENGINE_STOPPED;
use crate::models::api;

/// The waits before the 2nd, 3rd and 4th try of a page.
pub(crate) const WAITS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];

/// Apple's `Retry-After` is followed up to this; a longer one waits this long.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// A failure that may pass: what it was, and Apple's `Retry-After` if it sent one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Passing {
    pub why: String,
    pub after: Option<Duration>,
}

/// Whether a reply is a failure worth asking again for: Apple's error body with a 5xx or 429
/// status, or a bridge error that isn't the engine gone or a client error.
pub(crate) fn passing(r: &Result<Value, String>) -> Option<Passing> {
    match r {
        Ok(v) => {
            let e = api::reply_error(v)?;
            let status: u16 = e.status.parse().ok()?;
            (status == 429 || (500..600).contains(&status)).then(|| Passing { why: e.to_string(), after: retry_after(v) })
        }
        Err(e) if e == ENGINE_STOPPED || client_error(e) => None,
        Err(e) => Some(Passing { why: e.clone(), after: None }),
    }
}

/// `HTTP 4xx` in a bridge error (other than 429): asking again won't change it.
fn client_error(e: &str) -> bool {
    e.match_indices("HTTP 4").any(|(i, _)| {
        let code = &e[i + 5..];
        let digits: String = code.chars().take_while(char::is_ascii_digit).collect();
        digits.len() == 3 && digits != "429"
    })
}

/// The bridge puts Apple's `Retry-After` header (seconds) beside the error body as `retryAfter`.
fn retry_after(v: &Value) -> Option<Duration> {
    let secs = match &v["retryAfter"] {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(MAX_RETRY_AFTER.as_secs_f64())))
}

/// The wait before try `tried + 2`: the growing wait, or Apple's `Retry-After` when longer.
pub(crate) fn wait(tried: usize, after: Option<Duration>) -> Duration {
    let base = WAITS[tried.min(WAITS.len() - 1)];
    after.map_or(base, |a| a.min(MAX_RETRY_AFTER).max(base))
}

/// The page for the log: which list, and its path with ids blanked plus the offset.
pub(crate) fn describe(path: &str, params: &Value) -> String {
    let (bare, query) = path.split_once('?').unwrap_or((path, ""));
    let blanked: Vec<&str> = bare.split('/').map(|s| if is_id(s) { "…" } else { s }).collect();
    let offset = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("offset="))
        .map(String::from)
        .or_else(|| params["offset"].as_u64().map(|n| n.to_string()).or_else(|| params["offset"].as_str().map(String::from)))
        .unwrap_or_else(|| "0".into());
    format!("{} page (offset {offset}, {})", list_name(bare), blanked.join("/"))
}

/// An id in a path: a library id (`l.…`, `p.…`, `i.…`) or a catalog number. The root folder's
/// fixed name is kept.
fn is_id(s: &str) -> bool {
    if s == "p.playlistsroot" {
        return false;
    }
    let b = s.as_bytes();
    (b.len() > 2 && b[0].is_ascii_lowercase() && b[1] == b'.' && s[2..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        || (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}

fn list_name(path: &str) -> &'static str {
    let has = |p: &str| path.contains(p);
    if has("/playlist-folders/") {
        "playlist folder"
    } else if has("/library/playlists/") && has("/tracks") {
        "playlist tracks"
    } else if has("/library/playlists") {
        "playlists"
    } else if has("/library/songs") {
        "songs"
    } else if has("/library/albums") {
        "albums"
    } else if has("/library/artists") {
        "artists"
    } else if has("/library/recently-added") {
        "recently added"
    } else if has("/ratings/") || has("favorite") {
        "favourites"
    } else {
        "list"
    }
}

/// What gets the final reply (on the bridge's reader thread, as `Bridge::api`'s handler).
pub(crate) type OnReply<M> = Box<dyn FnOnce(Result<Value, String>) -> Option<M> + Send>;

/// Sends `path` with `ask` and hands the reply to `done`, asking again after `later`'s wait
/// while it fails for a passing reason (at most `WAITS.len()` more times). `ask` is the bridge's
/// `api`; `later` runs a closure after a wait, off the reader thread.
pub(crate) fn ask<M, A, L>(ask: A, later: L, path: String, params: Value, done: OnReply<M>)
where
    M: 'static,
    A: Fn(&str, Value, OnReply<M>) + Clone + Send + 'static,
    L: Fn(Duration, Box<dyn FnOnce() + Send>) + Clone + Send + 'static,
{
    attempt(ask, later, path, params, 0, done);
}

fn attempt<M, A, L>(ask: A, later: L, path: String, params: Value, tried: usize, done: OnReply<M>)
where
    M: 'static,
    A: Fn(&str, Value, OnReply<M>) + Clone + Send + 'static,
    L: Fn(Duration, Box<dyn FnOnce() + Send>) + Clone + Send + 'static,
{
    let again = (ask.clone(), later, path.clone(), params.clone());
    ask(
        &path,
        params,
        Box::new(move |r| {
            let Some(failure) = passing(&r) else { return done(r) };
            let (ask, later, path, params) = again;
            let page = describe(&path, &params);
            if tried >= WAITS.len() {
                eprintln!("uzumaki: {page} failed {} times, giving up: {}", tried + 1, failure.why);
                return done(r);
            }
            let wait = wait(tried, failure.after);
            eprintln!(
                "uzumaki: {page} failed: {}; asking again in {:.0} s (try {} of {})",
                failure.why,
                wait.as_secs_f64().ceil(),
                tried + 2,
                WAITS.len() + 1
            );
            let then = later.clone();
            later(wait, Box::new(move || attempt(ask, then, path, params, tried + 1, done)));
            None
        }),
    );
}

/// `later` for the app: a short-lived thread that sleeps, then asks.
pub(crate) fn after_thread(wait: Duration, f: Box<dyn FnOnce() + Send>) {
    let spawned = std::thread::Builder::new().name("page-retry".into()).spawn(move || {
        std::thread::sleep(wait);
        f();
    });
    if let Err(e) = spawned {
        eprintln!("uzumaki: page retry: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    fn error(status: u16) -> Result<Value, String> {
        Ok(json!({"errors": [{"status": status.to_string(), "code": format!("{status}01")}]}))
    }

    /// Runs `ask` against scripted replies; returns the final reply, the paths sent and the waits.
    fn run(replies: Vec<Result<Value, String>>, path: &str) -> (Option<Result<Value, String>>, Vec<String>, Vec<Duration>) {
        let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let waits = Arc::new(Mutex::new(Vec::new()));
        let result = Arc::new(Mutex::new(None));
        let (r, s, w, out) = (replies.clone(), sent.clone(), waits.clone(), result.clone());
        let asker = move |p: &str, _: Value, on: OnReply<()>| {
            s.lock().unwrap().push(p.to_string());
            let reply = r.lock().unwrap().pop_front().expect("asked more often than scripted");
            on(reply);
        };
        let later = move |d: Duration, f: Box<dyn FnOnce() + Send>| {
            w.lock().unwrap().push(d);
            f();
        };
        ask(
            asker,
            later,
            path.to_string(),
            json!({"limit": 100}),
            Box::new(move |r| {
                *out.lock().unwrap() = Some(r);
                None
            }),
        );
        assert!(replies.lock().unwrap().is_empty(), "replies left over");
        let result = result.lock().unwrap().take();
        let sent = sent.lock().unwrap().clone();
        let waits = waits.lock().unwrap().clone();
        (result, sent, waits)
    }

    #[test]
    fn a_5xx_page_is_asked_again_and_the_good_reply_goes_on() {
        let good = Ok(json!({"data": [{"id": "i.1"}], "next": "/v1/me/library/songs?offset=400"}));
        let (r, sent, waits) = run(vec![error(500), error(503), good.clone()], "/v1/me/library/songs?offset=300");
        assert_eq!(r, Some(good));
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().all(|p| p == "/v1/me/library/songs?offset=300"), "the same page each time");
        assert_eq!(waits, WAITS[..2].to_vec(), "growing waits");
        assert!(waits[0] < waits[1]);
    }

    #[test]
    fn a_page_that_keeps_failing_is_handed_on_after_the_last_try() {
        let replies = vec![error(500); WAITS.len() + 1];
        let (r, sent, waits) = run(replies, "/v1/me/library/albums");
        assert_eq!(sent.len(), WAITS.len() + 1);
        assert_eq!(waits, WAITS.to_vec());
        let r = r.expect("a final reply");
        assert_eq!(api::reply_error(r.as_ref().unwrap()).unwrap().status, "500", "Apple's error goes on as it was");
    }

    #[test]
    fn errors_that_wont_pass_are_not_asked_again() {
        for status in [400, 401, 403, 404] {
            let (r, sent, waits) = run(vec![error(status)], "/v1/me/library/playlists");
            assert_eq!(sent.len(), 1, "{status}");
            assert!(waits.is_empty(), "{status}");
            assert_eq!(r, Some(error(status)));
        }
        let (_, sent, _) = run(vec![Err(ENGINE_STOPPED.into())], "/v1/me/library/songs");
        assert_eq!(sent.len(), 1, "the engine gone");
        let (_, sent, _) = run(vec![Err("HTTP 401".into())], "/v1/me/library/songs");
        assert_eq!(sent.len(), 1, "a client error from the bridge");
    }

    #[test]
    fn a_429_and_a_network_error_are_asked_again() {
        let ok = Ok(json!({"data": []}));
        let (r, sent, _) = run(vec![error(429), ok.clone()], "/v1/me/library/artists");
        assert_eq!((r, sent.len()), (Some(ok.clone()), 2));
        let (r, sent, _) = run(vec![Err("Failed to fetch".into()), Err("HTTP 502".into()), ok.clone()], "/v1/me/library/artists");
        assert_eq!((r, sent.len()), (Some(ok), 3));
    }

    #[test]
    fn retry_after_is_followed_and_capped() {
        let throttled = |after: Value| {
            let mut v = error(429).unwrap();
            v["retryAfter"] = after;
            Ok(v)
        };
        let ok = Ok(json!({"data": []}));
        let (_, _, waits) = run(vec![throttled(json!("12")), ok.clone()], "/v1/me/library/songs");
        assert_eq!(waits, vec![Duration::from_secs(12)]);
        let (_, _, waits) = run(vec![throttled(json!(3600)), ok.clone()], "/v1/me/library/songs");
        assert_eq!(waits, vec![MAX_RETRY_AFTER]);
        // Shorter than the growing wait: the growing wait.
        let (_, _, waits) = run(vec![throttled(json!(0)), ok.clone()], "/v1/me/library/songs");
        assert_eq!(waits, vec![WAITS[0]]);
        let (_, _, waits) = run(vec![throttled(json!("soon")), ok], "/v1/me/library/songs");
        assert_eq!(waits, vec![WAITS[0]], "an unreadable Retry-After is ignored");
    }

    #[test]
    fn the_log_names_the_list_and_offset_without_ids() {
        let none = json!({});
        assert_eq!(
            describe("/v1/me/library/playlists/p.AbC123xyz/tracks?offset=200", &none),
            "playlist tracks page (offset 200, /v1/me/library/playlists/…/tracks)"
        );
        assert_eq!(describe("/v1/me/library/songs", &json!({"limit": 100})), "songs page (offset 0, /v1/me/library/songs)");
        assert_eq!(
            describe("/v1/me/library/playlist-folders/p.playlistsroot/children", &none),
            "playlist folder page (offset 0, /v1/me/library/playlist-folders/p.playlistsroot/children)"
        );
        assert_eq!(
            describe("/v1/me/library/playlist-folders/p.f00Ba4/children?offset=100", &none),
            "playlist folder page (offset 100, /v1/me/library/playlist-folders/…/children)"
        );
        assert_eq!(describe("/v1/me/library/albums?offset=300&l=en", &none), "albums page (offset 300, /v1/me/library/albums)");
        assert_eq!(describe("/v1/me/library/artists", &json!({"offset": 25})), "artists page (offset 25, /v1/me/library/artists)");
        assert_eq!(describe("/v1/catalog/us/albums/1440857781/tracks", &none), "list page (offset 0, /v1/catalog/us/albums/…/tracks)");
    }

    #[test]
    fn client_errors_are_read_from_bridge_messages() {
        assert!(client_error("HTTP 401"));
        assert!(client_error("request failed: HTTP 403 Forbidden"));
        assert!(!client_error("HTTP 429"));
        assert!(!client_error("HTTP 500"));
        assert!(!client_error("Failed to fetch"));
        assert!(!client_error("HTTP 4"));
    }
}
