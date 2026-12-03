//! How the local player opens a Subsonic song: `stream` (or `download` when `stream` is
//! refused) as an `HttpStream`, in the quality asked for.
//!
//! - Original: the file as it is (`format=raw`), unless its type is one this build can't decode
//!   (`decodes`), which is asked for as MP3 320 instead. The player also falls back to that
//!   transcode when the original won't decode after all (an Opus file named `.ogg`).
//! - High / Data saver: MP3 at 320 / 128 kbps. A transcode has no length, so it can't seek by
//!   bytes: the player opens it again at the new time (`timeOffset`, OpenSubsonic
//!   `transcodeOffset`; without it, from the start).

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
                Ok(Opened { stream, hint: Some(format.to_string()), starts_at: if offset { at.floor() } else { 0.0 }, transcoded: true })
            }
            None => {
                let hint = self.extra.as_ref().map(|e| e.suffix.to_ascii_lowercase()).filter(|s| !s.is_empty());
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
                Ok(Opened { stream, hint, starts_at: 0.0, transcoded: false })
            }
        }
    }
}

/// The song `id` (ours) on the active server, or why it can't play.
pub fn remote(active: Option<Arc<Active>>, id: &str) -> Result<Remote, String> {
    let a = active.ok_or_else(|| "the Subsonic server isn't connected (Settings \u{2192} Subsonic)".to_string())?;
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
            extra: Some(Extra { suffix: suffix.into(), rg: None }),
            quality,
            time_offset: true,
        }
    }

    #[test]
    fn plans() {
        assert_eq!(r(Quality::Original, "flac").plan(), None);
        assert_eq!(r(Quality::Original, "opus").plan(), Some(("mp3", 320)));
        assert_eq!(r(Quality::DataSaver, "flac").plan(), Some(("mp3", 128)));
        assert_eq!(r(Quality::Original, "").plan(), None);
    }

    #[test]
    fn nothing_listening_fails_fast_with_a_message() {
        let e = r(Quality::Original, "flac").open(0.0, false).err().unwrap();
        assert!(!e.is_empty());
    }
}
