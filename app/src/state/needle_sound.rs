//! Vinyl mode's own sounds (`crate::needle_sound`) in the app state: what the needle does, from
//! what plays. `media_sync` looks after every change and every time report.
//!
//! At the end of a side (and of the record) the needle stays in the run-out groove for a few
//! turns, on the turntable in Now Playing too (`run_out`); then the arm is lifted.

use super::*;
use crate::needle_sound::{Heard, Needle, NeedlePlayer, RUN_OUT, loudness};

#[derive(Default)]
pub struct NeedleSound {
    /// None in headless runs and tests, and when nothing may be heard.
    player: Option<NeedlePlayer>,
    /// What it was told last, and when.
    told: Option<(Heard, Instant)>,
    /// Since when the needle is in the run-out groove.
    run_out: Option<Instant>,
    /// The needle was put down by hand, and the music there is still to come.
    pub(super) landing: bool,
}

impl NeedleSound {
    pub fn start(&mut self) {
        self.player = NeedlePlayer::spawn();
    }

    #[cfg(test)]
    pub(crate) fn told(&self) -> Needle {
        self.told.as_ref().map(|(h, _)| h.needle.clone()).unwrap_or_default()
    }
}

impl State {
    /// Follows what plays. Cheap: only what is new is passed on.
    pub(super) fn needle_sync(&mut self) {
        if self.playback.state.is_active() {
            self.needle_sound.landing = false; // the music is there
        }
        let needle = self.needle();
        if needle != Needle::RunOut {
            self.needle_sound.run_out = None;
        } else if self.needle_sound.run_out.is_none() {
            self.needle_sound.run_out = Some(crate::clock::now());
        }
        let heard = Heard { needle, gain: self.needle_gain(), crackle: self.settings.needle_crackle };
        let now = crate::clock::now();
        if self.needle_sound.told.as_ref().is_some_and(|(told, at)| told.goes_on(&heard, now.saturating_duration_since(*at))) {
            return;
        }
        if let Some(p) = &self.needle_sound.player {
            p.now(heard.clone());
        }
        self.needle_sound.told = Some((heard, now));
    }

    fn needle(&self) -> Needle {
        let p = &self.playback;
        let on = self.vinyl_mode() && self.settings.needle_sounds && !self.ui.vinyl.arm_held();
        let Some(song) = p.song.as_ref().filter(|_| on) else { return Needle::Up };
        if self.side_over() || self.record_over() {
            // Only from the groove: not in a side that was over when the app started, nor when
            // the arm has been lifted since.
            let was_down = self.needle_sound.told.as_ref().is_some_and(|(h, _)| h.needle != Needle::Up);
            return if was_down { Needle::RunOut } else { Needle::Up };
        }
        let down = p.state.is_active()
            || self.needle_sound.landing
            // Between two songs.
            || matches!(p.state, PlayState::Ended | PlayState::Completed) && self.queue.more_to_play();
        if !down {
            return Needle::Up;
        }
        let rec = crate::vinyl::Record::of(&self.queue, song, 0.0, 0.0);
        let rate = match p.state {
            PlayState::Playing if p.rate > 0.0 => p.rate,
            PlayState::Playing => 1.0,
            _ => 0.0,
        };
        Needle::Groove { side: (rec.id, rec.side), at: p.position_now(), secs: p.duration, rate }
    }

    /// As loud as the music is (the volume), and only where it is.
    fn needle_gain(&self) -> f32 {
        if self.output() != super::output_volume::Output::ThisComputer {
            return 0.0;
        }
        self.playback.volume as f32 * loudness(self.settings.needle_volume)
    }

    /// How much longer the needle stays in the run-out groove; None: it isn't there.
    pub fn run_out(&self) -> Option<Duration> {
        RUN_OUT.checked_sub(crate::clock::since(self.needle_sound.run_out?)).filter(|left| !left.is_zero())
    }

    /// Settings → Playback → Record player sounds.
    pub fn set_needle_sounds(&mut self, on: bool) {
        self.settings.needle_sounds = on;
        self.save_settings();
        self.needle_sync();
        if on && self.needle() == Needle::Up {
            self.needle_sample();
        }
    }

    /// Their volume (0..1). `done`: the slider was let go: saved, and heard once.
    pub fn set_needle_volume(&mut self, volume: f32, done: bool) {
        self.settings.needle_volume = volume.clamp(0.0, 1.0);
        self.needle_sync();
        if done {
            self.save_settings();
            self.needle_sample();
        }
    }

    pub fn set_needle_crackle(&mut self, on: bool) {
        self.settings.needle_crackle = on;
        self.save_settings();
        self.needle_sync();
    }

    /// The needle lands once, with nothing playing: to hear how loud it is, and in the tours.
    pub fn needle_sample(&self) {
        if let Some(p) = self.needle_sound.player.as_ref().filter(|_| self.settings.needle_sounds) {
            p.sample(self.needle_gain());
        }
    }
}

#[cfg(test)]
#[path = "needle_sound_tests.rs"]
mod tests;
