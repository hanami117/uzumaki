//! Settings → Sound in the app state, and the local player's next song (gapless, crossfade).
//!
//! The app tells the local player which song follows the current one (`sync_local_next`, from
//! every local event, so a queue edit, shuffle or repeat change is followed within ~250 ms).
//! The player opens it ahead and moves on by itself; its first event for that song carries the
//! generation given here, and `local_followed` makes it the current song without starting
//! anything. Should the queue have changed in between, the app starts the right song instead.
//! Apple Music songs never take part: only a local song after a local song is sent.

use super::*;
use crate::local::dsp::{Preset, Sound};

/// The next song as sent to the player: its generation, id and album flag.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalNext {
    pub generation: u64,
    pub id: String,
    pub album: bool,
}

impl State {
    /// A fresh generation for the local player (a play, or a next song named ahead).
    pub(super) fn new_local_gen(&mut self) -> u64 {
        self.local_gen_top += 1;
        self.local_gen_top
    }

    /// The queue plays `song`'s album in order: shuffle off and a neighbour in the list from the
    /// same album (album ReplayGain).
    pub(super) fn album_in_order(&self, song: &Song) -> bool {
        if self.playback.shuffle || song.album.is_empty() {
            return false;
        }
        let q = &self.queue;
        let same = |o: &Song| o.album == song.album && (o.album_id.is_none() || o.album_id == song.album_id);
        let Some(i) = q.context.iter().position(|s| s.id == song.id) else { return false };
        (i > 0 && same(&q.context[i - 1])) || q.context.get(i + 1).is_some_and(same)
    }

    /// The song that should follow the current local one by itself, if any.
    fn wanted_local_next(&self) -> Option<Song> {
        if !self.playback.local {
            return None;
        }
        let cur = self.playback.song.as_ref().filter(|s| s.is_local())?;
        if self.playback.repeat == Repeat::One {
            return Some(cur.clone());
        }
        if self.last_station_one_off() || self.at_side_end() {
            return None;
        }
        self.queue.peek_next(self.playback.repeat).filter(|s| s.is_local() && s.playable).cloned()
    }

    /// Tells the local player what follows (only when that changed).
    pub(super) fn sync_local_next(&mut self) {
        let want = self.wanted_local_next();
        let album = match (&want, &self.playback.song) {
            (Some(n), Some(cur)) => !self.playback.shuffle && !n.album.is_empty() && n.album == cur.album && n.album_id == cur.album_id,
            _ => false,
        };
        let same = match (&want, &self.local_next) {
            (Some(w), Some(n)) => w.id == n.id && album == n.album,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.local_next = match &want {
            Some(w) => Some(LocalNext { generation: self.new_local_gen(), id: w.id.clone(), album }),
            None => None,
        };
        #[cfg(test)]
        self.local_sent.borrow_mut().push(match &want {
            Some(w) => format!("next {}", w.title),
            None => "next none".into(),
        });
        if let Some(p) = &self.local {
            p.set_next(want.as_ref().zip(self.local_next.as_ref()).map(|(w, n)| (n.generation, w, n.album)));
        }
    }

    /// The local player moved on to the song named ahead (`generation`): the queue follows.
    /// Returns false when the event isn't about it.
    pub(super) fn local_followed(&mut self, generation: u64, song: &Song) -> bool {
        if self.local_next.as_ref().map(|n| n.generation) != Some(generation) || !self.playback.local {
            return false;
        }
        self.local_next = None;
        self.local_gen = generation;
        let next = if self.playback.repeat == Repeat::One { self.playback.song.clone() } else { self.queue.advance(self.playback.repeat) };
        match next {
            Some(n) if n.id == song.id => self.begin_current_with(n, 0.0, true),
            // The queue changed since the player was told: play what the queue says.
            Some(n) => self.begin_current(n),
            None => {
                self.begin_current_with(song.clone(), 0.0, true);
            }
        }
        true
    }

    /// The playback clock's rate: the speed for local files, 1 for Apple songs.
    pub(super) fn sync_rate(&mut self) {
        self.playback.rate = if self.playback.local { f64::from(self.settings.sound.speed) } else { 1.0 };
    }

    /// Changes Settings → Sound (and tells the player).
    pub fn set_sound(&mut self, change: impl FnOnce(&mut Sound)) {
        self.set_sound_opt(change, true);
    }

    /// `set_sound`, saving the settings file only when `save` (sliders save at the end of a drag).
    pub fn set_sound_opt(&mut self, change: impl FnOnce(&mut Sound), save: bool) {
        let mut s = self.settings.sound.clone();
        change(&mut s);
        let s = s.clamped();
        if s == self.settings.sound {
            if save {
                self.save_settings();
            }
            return;
        }
        // Keep the clock continuous across a speed change.
        self.playback.set_state(self.playback.state);
        self.settings.sound = s;
        if save {
            self.save_settings();
        }
        if let Some(p) = &self.local {
            p.set_sound(&self.settings.sound);
        }
        self.sync_rate();
    }

    /// A slider of the equalizer moved: from a preset, the bands become Custom.
    #[cfg(test)]
    pub fn set_eq_band(&mut self, band: usize, db: f32) {
        self.set_eq_band_opt(band, db, true);
    }

    pub fn set_eq_band_opt(&mut self, band: usize, db: f32, save: bool) {
        self.set_sound_opt(|s| {
            if s.eq_preset != Preset::Custom {
                s.eq_custom = s.shown_gains();
                s.eq_preset = Preset::Custom;
            }
            if let Some(g) = s.eq_custom.get_mut(band) {
                *g = (db * 2.0).round() / 2.0;
            }
            s.eq = true;
        }, save);
    }

    /// `uzu eq`: a preset name, "on", "off" or "toggle". Returns what is set now.
    pub fn eq_command(&mut self, arg: Option<&str>) -> Result<String, String> {
        match arg.map(str::trim) {
            None | Some("") => {}
            Some("on") => self.set_sound(|s| s.eq = true),
            Some("off") => self.set_sound(|s| s.eq = false),
            Some("toggle") => self.set_sound(|s| s.eq = !s.eq),
            Some(name) => {
                let Some(p) = Preset::from_id(name) else {
                    let names: Vec<&str> = Preset::ALL.iter().map(|p| p.id()).collect();
                    return Err(format!("no preset “{name}” (one of: {}, on, off, toggle)", names.join(", ")));
                };
                self.set_sound(|s| {
                    s.eq_preset = p;
                    s.eq = true;
                });
            }
        }
        let s = &self.settings.sound;
        Ok(if s.eq { format!("equalizer on: {}", s.eq_preset.label()) } else { format!("equalizer off ({})", s.eq_preset.label()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_song(n: u32, album: &str) -> Song {
        let mut s = super::super::tests::song(&format!("file:///m/{n}.flac"));
        s.title = format!("Song {n}");
        s.album = album.into();
        s
    }

    fn state_with(songs: &[Song]) -> State {
        let mut s = State::offline();
        s.queue = PlayQueue::start(songs, 0, false, "test", Default::default());
        s.begin_current(songs[0].clone());
        s
    }

    #[test]
    fn album_in_order_needs_a_neighbour_and_no_shuffle() {
        let songs = [local_song(1, "A"), local_song(2, "A"), local_song(3, "B")];
        let mut s = state_with(&songs);
        assert!(s.album_in_order(&songs[0]));
        assert!(s.album_in_order(&songs[1]), "the last of its album: the one before counts");
        assert!(!s.album_in_order(&songs[2]));
        s.playback.shuffle = true;
        assert!(!s.album_in_order(&songs[0]));
    }

    #[test]
    fn the_next_local_song_is_sent_once_and_followed_without_a_new_play() {
        let songs = [local_song(1, "A"), local_song(2, "A"), local_song(3, "A")];
        let mut s = state_with(&songs);
        assert!(s.playback.local);
        let sent = s.local_sent.borrow().clone();
        assert_eq!(sent, ["play Song 1", "next Song 2"], "{sent:?}");
        s.sync_local_next();
        assert_eq!(s.local_sent.borrow().len(), 2, "unchanged: not sent again");
        let next_gen = s.local_next.as_ref().unwrap().generation;
        assert!(s.local_next.as_ref().unwrap().album);
        // The player moved on by itself.
        s.local_sent.borrow_mut().clear();
        assert!(s.apply_local(next_gen, Event::NowPlaying(Some(songs[1].clone()))));
        assert_eq!(s.playback.song.as_ref().unwrap().id, songs[1].id);
        assert_eq!(s.queue.current().unwrap().id, songs[1].id);
        let sent = s.local_sent.borrow().clone();
        assert_eq!(sent, ["next Song 3"], "no play: the player already plays it");
        // Its later events are current.
        assert!(s.apply_local(next_gen, Event::PlayState(PlayState::Playing)));
        assert_eq!(s.playback.state, PlayState::Playing);
    }

    #[test]
    fn a_queue_edit_renames_the_next_song_and_a_stale_follow_plays_the_queue() {
        let songs = [local_song(1, "A"), local_song(2, "A"), local_song(3, "A")];
        let mut s = state_with(&songs);
        let stale = s.local_next.as_ref().unwrap().generation;
        s.queue.play_next(&[songs[2].clone()]);
        s.sync_local_next();
        assert_eq!(s.local_sent.borrow().last().unwrap(), "next Song 3");
        // The player had already moved to song 2 under the old name: dropped as stale…
        assert!(!s.apply_local(stale, Event::NowPlaying(Some(songs[1].clone()))));
        // …and if it moved to the named one while the queue changed again, the queue wins.
        let named = s.local_next.as_ref().unwrap().generation;
        s.queue.play_next(&[songs[0].clone()]);
        s.local_sent.borrow_mut().clear();
        assert!(s.apply_local(named, Event::NowPlaying(Some(songs[2].clone()))));
        assert!(s.local_sent.borrow().iter().any(|x| x == "play Song 1"), "{:?}", s.local_sent.borrow());
    }

    #[test]
    fn apple_songs_never_follow_and_repeat_one_follows_itself() {
        let mut apple = super::super::tests::song("1440");
        apple.album = "A".into();
        let songs = [local_song(1, "A"), apple];
        let mut s = state_with(&songs);
        assert_eq!(s.local_sent.borrow().clone(), ["play Song 1"], "no next: an Apple song follows");
        s.playback.repeat = Repeat::One;
        s.sync_local_next();
        assert_eq!(s.local_sent.borrow().last().unwrap(), "next Song 1");
    }

    #[test]
    fn speed_runs_the_clock_and_eq_commands() {
        let songs = [local_song(1, "A")];
        let mut s = state_with(&songs);
        s.set_sound(|x| x.speed = 2.0);
        assert_eq!(s.playback.rate, 2.0);
        assert_eq!(s.eq_command(Some("bass boost")).unwrap(), "equalizer on: Bass boost");
        assert_eq!(s.eq_command(Some("off")).unwrap(), "equalizer off (Bass boost)");
        assert!(s.eq_command(Some("polka")).is_err());
        s.set_eq_band(0, 3.3);
        assert_eq!(s.settings.sound.eq_preset, Preset::Custom);
        assert_eq!(s.settings.sound.eq_custom[0], 3.5);
        assert_eq!(s.settings.sound.eq_custom[1], 5.0, "the other bands keep the preset's");
        assert!(s.settings.sound.eq);
    }
}
