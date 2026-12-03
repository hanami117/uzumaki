//! How the local player opens a Subsonic song: `stream` (or `download` when `stream` is
//! refused) as an `HttpStream`, in the quality asked for.
//!
//! - Original: the file as it is (`format=raw`), unless its type is one this build can't decode
//!   (`decodes`), which is asked for as MP3 320 instead. The player also falls back to that
//!   transcode when the original won't decode after all (a surround Opus file, a mislabelled one).
//! - High / Data saver: MP3 at 320 / 128 kbps. A transcode has no length, so it can't seek by
//!   bytes: the player opens it again at the new time (`timeOffset`, OpenSubsonic
//!   `transcodeOffset`; without it, from the start).
//! - What the server sent decides, not what was asked. Navidrome answers a transcode request in
//!   three ways: a live conversion (no length, no ranges, from `timeOffset`); the file itself
//!   when it is already in that format at no more than that bitrate (an MP3 of 123 kbps in Data
//!   saver: length and ranges, `timeOffset` ignored, so it starts at 0); or a conversion it kept
//!   from an earlier play (length and ranges too, but from the offset it was made at). The file
//!   is told from a kept conversion by its size (`Extra::size`). A stream from 0 with ranges
//!   seeks by bytes; one from an offset, or without ranges, is opened again to seek. So the
//!   clock never says 0:30 while the song plays from 0:00, or the other way round.

use std::collections::HashMap;
use std::sync::Arc;

use super::stream::{HttpSource, HttpStream};
use super::{Client, Extra, Quality};

/// What the player needs to stream from the connected server.
#[derive(Debug)]
pub struct Active {
    pub client: Arc<Client>,
    pub quality: Quality,
    /// The server takes `timeOffset` on transcoded streams.
    pub time_offset: bool,
    /// Per song id (ours): file type and ReplayGain, from the library snapshot.
    pub extras: Arc<HashMap<String, Extra>>,
}

/// One song to open.
#[derive(Debug, Clone)]
pub struct Remote {
    pub client: Arc<Client>,
    /// The server's id.
    pub id: String,
    pub extra: Option<Extra>,
    pub quality: Quality,
    pub time_offset: bool,
}

/// A stream ready for the decoder.
pub struct Opened {
    pub stream: HttpStream,
    /// Extension hint for symphonia ("flac", "mp3").
    pub hint: Option<String>,
    /// Song seconds the stream starts at (a transcode opened at a time offset), else 0.
    pub starts_at: f64,
    /// A transcode: opened again to seek.
    pub transcoded: bool,
}

impl Remote {
    /// The transcode this song plays as unless forced: (format, kbps).
    pub fn plan(&self) -> Option<(&'static str, u32)> {
        if let Some(t) = self.quality.transcode() {
            return Some(t);
        }
        match &self.extra {
            Some(e) if !e.suffix.is_empty() && !super::decodes(&e.suffix) => Some(("mp3", 320)),
            _ => None,
        }
    }

    /// Whether the answer to a transcode request is the file itself, which starts at 0 whatever
    /// `timeOffset` said (Navidrome sends it when the file is already in that format at no more
    /// than that bitrate). A conversion the server kept from an earlier play also comes with a
    /// length and ranges, but starts at the offset asked for: told apart by the file's size, or,
    /// without one, by the format.
    fn is_the_file(&self, stream: &HttpStream, format: &str) -> bool {
        if !stream.seekable() {
            return false;
        }
        match (&self.extra, stream.len()) {
            (Some(e), Some(len)) if e.size > 0 => len == e.size,
            (Some(e), _) => e.suffix.eq_ignore_ascii_case(format),
            (None, _) => false,
        }
    }

    pub fn replaygain(&self) -> crate::local::dsp::RgTags {
        self.extra.as_ref().map(Extra::replaygain).unwrap_or_default()
    }

    /// Opens the song at `at` seconds (a transcode honours it when the server can; the original
    /// is opened at 0 and seeked by the decoder). `force`: transcode even an original.
    pub fn open(&self, at: f64, force: bool) -> Result<Opened, String> {
        let plan = self.plan().or(force.then_some(("mp3", 320)));
        let agent = self.client.stream_agent().clone();
        let id = ("id", self.id.clone());
        match plan {
            Some((format, kbps)) => {
                let mut params = vec![id, ("format", format.to_string()), ("maxBitRate", kbps.to_string())];
                let offset = self.time_offset && at >= 1.0;
                if offset {
                    params.push(("timeOffset", (at.floor() as u64).to_string()));
                }
                let url = self.client.url("stream", &params);
                let stream = HttpStream::open(Arc::new(HttpSource { agent, url }))?;
                let hint = hint_of(stream.content_type()).unwrap_or(format).to_string();
                let starts_at = if offset && !self.is_the_file(&stream, format) { at.floor() } else { 0.0 };
                // From the start and with ranges (the file, or a whole conversion the server
                // kept): seeks by bytes. Otherwise a seek opens it again at the time.
                let transcoded = !(stream.seekable() && starts_at == 0.0);
                Ok(Opened { stream, hint: Some(hint), starts_at, transcoded })
            }
            None => {
                let suffix = self.extra.as_ref().map(|e| e.suffix.to_ascii_lowercase()).filter(|s| !s.is_empty());
                let url = self.client.url("stream", &[id.clone(), ("format", "raw".into())]);
                let stream = match HttpStream::open(Arc::new(HttpSource { agent: agent.clone(), url })) {
                    Ok(s) => s,
                    // Some servers allow `download` but not `stream` for an account, or the other
                    // way round; the file is the same.
                    Err(e) => {
                        let url = self.client.url("download", &[id]);
                        HttpStream::open(Arc::new(HttpSource { agent, url })).map_err(|e2| if e2 == e { e } else { format!("{e} ({e2})") })?
                    }
                };
                let hint = suffix.or_else(|| hint_of(stream.content_type()).map(str::to_string));
                Ok(Opened { stream, hint, starts_at: 0.0, transcoded: false })
            }
        }
    }
}

/// symphonia's extension hint for a `Content-Type`.
fn hint_of(content_type: Option<&str>) -> Option<&'static str> {
    let t = content_type?.split(';').next()?.trim();
    Some(match t {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" => "mp3",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" | "audio/aacp" => "m4a",
        "audio/ogg" | "audio/vorbis" | "application/ogg" => "ogg",
        "audio/opus" | "audio/x-opus" => "opus",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/aiff" | "audio/x-aiff" => "aiff",
        _ => return None,
    })
}

/// Errors that are about the server or the account, not one song: the app stops on them
/// (with the message) instead of skipping through the queue, which would fail the same way.
pub fn server_wide(message: &str) -> bool {
    const PHRASES: [&str; 8] = [
        "Couldn't reach the server",
        "Wrong username or password",
        "can't check a password token",
        "doesn't accept this way of signing in",
        "refused the API key",
        "Sign-in refused",
        "Not allowed for this account",
        NOT_CONNECTED,
    ];
    PHRASES.iter().any(|p| message.contains(p))
}

const NOT_CONNECTED: &str = "the Subsonic server isn't connected";

/// The song `id` (ours) on the active server, or why it can't play.
pub fn remote(active: Option<Arc<Active>>, id: &str) -> Result<Remote, String> {
    let a = active.ok_or_else(|| format!("{NOT_CONNECTED} (Settings \u{2192} Subsonic)"))?;
    Ok(Remote {
        client: a.client.clone(),
        id: super::raw_id(id).to_string(),
        extra: a.extras.get(id).cloned(),
        quality: a.quality,
        time_offset: a.time_offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subsonic::Auth;

    fn r(quality: Quality, suffix: &str) -> Remote {
        Remote {
            client: Arc::new(Client::new("http://127.0.0.1:9", Auth::ApiKey("k".into()))),
            id: "s1".into(),
            extra: Some(Extra { suffix: suffix.into(), rg: None, size: 0 }),
            quality,
            time_offset: true,
        }
    }

    #[test]
    fn plans() {
        assert_eq!(r(Quality::Original, "flac").plan(), None);
        assert_eq!(r(Quality::Original, "opus").plan(), None);
        assert_eq!(r(Quality::Original, "wma").plan(), Some(("mp3", 320)));
        assert_eq!(r(Quality::DataSaver, "flac").plan(), Some(("mp3", 128)));
        assert_eq!(r(Quality::Original, "").plan(), None);
    }

    #[test]
    fn content_types_give_hints() {
        assert_eq!(hint_of(Some("audio/mpeg")), Some("mp3"));
        assert_eq!(hint_of(Some("audio/flac; charset=binary")), Some("flac"));
        assert_eq!(hint_of(Some("audio/mp4")), Some("m4a"));
        assert_eq!(hint_of(Some("audio/opus")), Some("opus"));
        assert_eq!(hint_of(Some("text/html")), None);
        assert_eq!(hint_of(None), None);
    }

    #[test]
    fn server_problems_are_told_from_song_problems() {
        use crate::subsonic::Error;
        for e in [
            Error::Network("timed out".into()),
            Error::Auth { code: 40, message: String::new() },
            Error::Auth { code: 41, message: String::new() },
            Error::Auth { code: 42, message: String::new() },
            Error::Auth { code: 43, message: "x".into() },
            Error::Auth { code: 44, message: String::new() },
            Error::Auth { code: 50, message: "no".into() },
        ] {
            assert!(server_wide(&format!("Couldn't play “A”: {e}")), "{e}");
        }
        assert!(server_wide(&remote(None, "subsonic:x").unwrap_err()));
        assert!(!server_wide(&Error::Server { code: 70, message: "Song not found".into() }.to_string()));
        assert!(!server_wide("Couldn't play “A”: can't decode it: unsupported format"));
    }

    #[test]
    fn nothing_listening_fails_fast_with_a_message() {
        let e = r(Quality::Original, "flac").open(0.0, false).err().unwrap();
        assert!(!e.is_empty());
    }
}
