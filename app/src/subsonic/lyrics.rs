//! A Subsonic song's lyrics from its server (`State::want_lyrics` asks on a thread).
//!
//! - **OpenSubsonic `songLyrics`** (`getLyricsBySongId`, Navidrome 0.55 and later): the server
//!   reads them from a `.lrc` or `.txt` beside the song and from the song's own tags. Synced
//!   lyrics win over plain ones. They go through the same LRC reader as a local file's, so a
//!   `.lrc` moved from the computer to the server shows the same.
//! - **Plain `getLyrics`** (artist and title) on a server without the extension: plain text.
//!
//! With nothing on the server, LRCLIB is asked when it is on (`state::lrclib::subsonic_lyrics`).

use serde_json::Value;

use super::{Client, Error};
use crate::lyrics::{Line, Lyrics, parse_lrc};

/// Lyrics in a `getLyricsBySongId` answer: the first synced set with text, else the first plain
/// one. None when the server has none.
pub fn parse_structured(r: &Value) -> Option<Lyrics> {
    let sets = r["lyricsList"]["structuredLyrics"].as_array()?;
    let synced = sets.iter().filter(|s| s["synced"].as_bool().unwrap_or(false)).find_map(as_lyrics);
    synced.or_else(|| sets.iter().filter(|s| !s["synced"].as_bool().unwrap_or(false)).find_map(as_lyrics))
}

/// One structured set: synced lines as LRC text read by `parse_lrc` (offset and pauses as for a
/// file), plain lines as they are.
fn as_lyrics(set: &Value) -> Option<Lyrics> {
    let lines = set["line"].as_array()?;
    let texts = lines.iter().map(|l| l["value"].as_str().unwrap_or("").replace(['\r', '\n'], " "));
    let mut l = if set["synced"].as_bool().unwrap_or(false) {
        let mut lrc = String::new();
        if let Some(off) = set["offset"].as_i64().filter(|o| *o != 0) {
            lrc.push_str(&format!("[offset:{off}]\n"));
        }
        for (l, text) in lines.iter().zip(texts) {
            let ms = l["start"].as_u64()?;
            lrc.push_str(&format!("[{:02}:{:02}.{:03}]{text}\n", ms / 60_000, ms / 1000 % 60, ms % 1000));
        }
        parse_lrc(&lrc)?
    } else {
        plain(texts)?
    };
    if let Some(lang) = set["lang"].as_str().and_then(lang_code) {
        l.lang = Some(lang.to_string());
    }
    Some(l)
}

/// Plain lines (empty ones dropped, as `parse_lrc` does), with the language guessed.
fn plain(texts: impl Iterator<Item = String>) -> Option<Lyrics> {
    let lines: Vec<Line> = texts.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty()).map(|text| Line { text, ..Line::default() }).collect();
    if lines.is_empty() {
        return None;
    }
    let mut l = Lyrics { synced: false, lines, ..Lyrics::default() };
    l.detect_lang();
    Some(l)
}

/// The server's language tag (ISO 639-2 like "jpn", or "ja") as the lyrics view keeps it, for
/// the languages it treats apart; others (and "xxx", unknown) are guessed from the text.
fn lang_code(tag: &str) -> Option<&'static str> {
    match tag.to_ascii_lowercase().split(['-', '_']).next()? {
        "ja" | "jpn" => Some("ja"),
        "ko" | "kor" => Some("ko"),
        "zh" | "zho" | "chi" => Some("zh"),
        _ => None,
    }
}

/// Plain lyrics in a `getLyrics` answer.
pub fn parse_plain(r: &Value) -> Option<Lyrics> {
    plain(r["lyrics"]["value"].as_str()?.lines().map(str::to_string))
}

impl Client {
    /// The song's lyrics on the server. `structured`: the server has OpenSubsonic `songLyrics`
    /// (else the plain call by artist and title). Ok(None): the server has none, or doesn't know
    /// the song any more.
    pub fn lyrics(&self, id: &str, artist: &str, title: &str, structured: bool) -> Result<Option<Lyrics>, Error> {
        let r = if structured {
            self.get("getLyricsBySongId", &[("id", super::raw_id(id).to_string())]).map(|r| parse_structured(&r))
        } else {
            self.get("getLyrics", &[("artist", artist.to_string()), ("title", title.to_string())]).map(|r| parse_plain(&r))
        };
        match r {
            Err(Error::Server { code: 70, .. }) => Ok(None),
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn synced_lines_win_and_keep_their_times() {
        let r = json!({"lyricsList": {"structuredLyrics": [
            {"lang": "xxx", "synced": false, "line": [{"value": "plain one"}]},
            {"lang": "jpn", "synced": true, "offset": 0, "line": [
                {"start": 1500, "value": "first"}, {"start": 61250, "value": "second"}, {"start": 70000, "value": ""}]}
        ]}});
        let l = parse_structured(&r).unwrap();
        assert!(l.synced);
        assert_eq!(l.lang.as_deref(), Some("ja"));
        assert_eq!(l.lines.iter().map(|l| (l.start, l.text.as_str())).collect::<Vec<_>>(), [(1.5, "first"), (61.25, "second")]);
        assert_eq!(l.lines[1].end, 70.0);
    }

    #[test]
    fn the_offset_is_read_as_a_file_s_would_be() {
        let r = json!({"lyricsList": {"structuredLyrics": [{"synced": true, "offset": 500, "line": [{"start": 1000, "value": "a"}]}]}});
        let file = parse_lrc("[offset:500]\n[00:01.000]a\n").unwrap();
        assert_eq!(parse_structured(&r).unwrap().lines[0].start, file.lines[0].start);
    }

    #[test]
    fn plain_lyrics_stay_text_even_with_brackets() {
        let r = json!({"lyricsList": {"structuredLyrics": [{"synced": false, "line": [{"value": "[Chorus]"}, {"value": "la la"}]}]}});
        let l = parse_structured(&r).unwrap();
        assert!(!l.synced);
        assert_eq!(l.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["[Chorus]", "la la"]);
    }

    #[test]
    fn none_on_the_server_is_none() {
        assert_eq!(parse_structured(&json!({"lyricsList": {}})), None);
        assert_eq!(parse_structured(&json!({"lyricsList": {"structuredLyrics": [{"synced": true, "line": []}]}})), None);
        assert_eq!(parse_plain(&json!({"lyrics": {}})), None);
        assert_eq!(parse_plain(&json!({"lyrics": {"artist": "A", "title": "B", "value": "one\ntwo"}})).unwrap().lines.len(), 2);
    }
}
