//! The last numbered list `uzu` printed, so `uzu play <n>` means what the user saw. It is a small
//! JSON file next to the control socket ([`uzumaki_ctl::last_path`]). Every failure to read or
//! write it is ignored: a missing record just means "playlist n", as before.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uzumaki_ctl::Kind;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "list", rename_all = "snake_case")]
pub enum Last {
    /// `playlists` / `albums`: the ids in printed numbering (a filter keeps the original numbers).
    Collections { kind: Kind, ids: Vec<String> },
    /// `playlist X` / `album X`: the songs of that collection, with their ids as printed (empty
    /// in a record from an older uzu: then n is the song's place in the list now).
    Songs {
        kind: Kind,
        id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        songs: Vec<String>,
    },
    /// `search`: the app keeps the results; `ids` are the songs as printed (empty in a record
    /// from an older uzu: then n is a result of the app's last search, whoever made it).
    /// `albums`: they are albums (vinyl mode).
    Search {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        albums: bool,
    },
    /// `queue`: the up-next song ids as printed (in vinyl mode, all of the record's).
    Queue { ids: Vec<String> },
}

pub fn save(path: &Path, last: &Last) {
    if let Ok(text) = serde_json::to_string(last) {
        // Windows: the record is a file in the state folder (a pipe has no folder of its own),
        // and that folder may not exist yet.
        #[cfg(windows)]
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

pub fn load(path: &Path) -> Option<Last> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_tolerates_garbage() {
        let dir = std::env::temp_dir().join(format!("uzu-last-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ctl.sock.last");
        assert_eq!(load(&path), None);
        for last in [
            Last::Collections { kind: Kind::Album, ids: vec!["l.1".into(), "l.2".into()] },
            Last::Songs { kind: Kind::Playlist, id: "p.x".into(), songs: vec![] },
            Last::Songs { kind: Kind::Playlist, id: "p.x".into(), songs: vec!["a".into(), "b".into()] },
            Last::Search { ids: vec![], albums: false },
            Last::Search { ids: vec!["a".into()], albums: false },
            Last::Search { ids: vec!["a".into()], albums: true },
            Last::Queue { ids: vec!["s1".into(), "s1".into()] },
        ] {
            save(&path, &last);
            assert_eq!(load(&path), Some(last));
        }
        // Records written by an older uzu still read.
        std::fs::write(&path, r#"{"list":"search"}"#).unwrap();
        assert_eq!(load(&path), Some(Last::Search { ids: vec![], albums: false }));
        std::fs::write(&path, r#"{"list":"songs","kind":"album","id":"l.1"}"#).unwrap();
        assert_eq!(load(&path), Some(Last::Songs { kind: Kind::Album, id: "l.1".into(), songs: vec![] }));
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
