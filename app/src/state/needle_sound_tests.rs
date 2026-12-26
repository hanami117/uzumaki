use super::*;
use crate::bridge::Event;
use crate::clock;

/// 10 songs of 4 minutes, in two sides of 5, put on in vinyl mode.
fn on(flip: bool) -> State {
    clock::freeze();
    let mut s = State::offline();
    (s.session.bridge_up, s.session.authorized) = (true, true);
    s.set_vinyl_mode(true);
    s.set_vinyl_flip(flip);
    let song = |i: usize| {
        serde_json::json!({
            "id": format!("a{i}"), "title": format!("a{i}"), "artist": "Artist", "album": "A", "duration": 240.0,
            "track_number": i + 1, "disc_number": 1, "explicit": false, "playable": true,
        })
    };
    let c: Collection = serde_json::from_value(serde_json::json!({
        "kind": "Album", "id": "1", "title": "A", "subtitle": "Artist", "artwork": null, "year": null, "genre": null,
        "description": null, "track_count": 10, "tracks": (0..10).map(song).collect::<Vec<_>>(),
    }))
    .unwrap();
    s.play_collection(&c, 0);
    s
}

/// What a message of the bridge does, `apply` without a window.
fn bridge(s: &mut State, e: Event) {
    s.apply_msg(Msg::Bridge(e));
    s.media_sync(false);
}

fn state(s: &mut State, p: PlayState) {
    bridge(s, Event::PlayState(p));
}

/// (the side it is on, seconds into the song, the music plays)
fn groove(s: &State) -> Option<(usize, f64, bool)> {
    match s.needle_sound.told() {
        Needle::Groove { side, at, rate, .. } => Some((side.1, at.round(), rate > 0.0)),
        _ => None,
    }
}

fn play_song(s: &mut State, i: usize) {
    let song = s.queue.context[i].clone();
    bridge(s, Event::NowPlaying(Some(song)));
    state(s, PlayState::Playing);
    s.starting = None;
}

/// The song plays to its last second and MusicKit's queue ends there.
fn play_out(s: &mut State) {
    (s.playback.duration, s.playback.position, s.playback.position_at) = (240.0, 239.5, None);
    s.playback.seek_target = None;
    state(s, PlayState::Completed);
}

#[test]
fn the_needle_follows_what_plays() {
    let mut s = on(false);
    assert_eq!(groove(&s), Some((0, 0.0, false)), "down while the music loads");
    play_song(&mut s, 0);
    assert_eq!(groove(&s), Some((0, 0.0, true)));
    clock::advance(Duration::from_secs(30));
    bridge(&mut s, Event::Time { current: 30.0, duration: 240.0 });
    assert_eq!(groove(&s), Some((0, 0.0, true)), "it goes on: nothing new to say");
    state(&mut s, PlayState::Paused);
    assert_eq!(s.needle_sound.told(), Needle::Up);
    state(&mut s, PlayState::Playing);
    assert_eq!(groove(&s), Some((0, 30.0, true)));
    state(&mut s, PlayState::Waiting);
    assert_eq!(groove(&s), Some((0, 30.0, false)), "a pause in the stream");
    // MusicKit's word between two songs isn't the needle going up.
    state(&mut s, PlayState::Ended);
    assert_eq!(groove(&s).map(|g| g.2), Some(false));
    for i in 1..6 {
        play_song(&mut s, i);
    }
    assert_eq!(groove(&s).map(|g| g.0), Some(1), "the other side");
}

#[test]
fn at_the_end_of_a_side_it_is_in_the_run_out_groove() {
    let mut s = on(true);
    for i in 0..5 {
        play_song(&mut s, i);
    }
    assert_eq!(s.run_out(), None);
    play_out(&mut s);
    assert!(s.side_over());
    assert_eq!((s.needle_sound.told(), s.run_out()), (Needle::RunOut, Some(RUN_OUT)));
    clock::advance(RUN_OUT);
    s.media_sync(false);
    assert_eq!((s.needle_sound.told(), s.run_out()), (Needle::RunOut, None), "the arm is lifted after a few turns");
    s.play();
    assert_eq!(groove(&s), Some((1, 0.0, false)));
    for i in 5..10 {
        play_song(&mut s, i);
    }
    play_out(&mut s);
    assert!(!s.side_over());
    assert_eq!((s.needle_sound.told(), s.run_out()), (Needle::RunOut, Some(RUN_OUT)), "the record's last side too");

    // Over since the last run: the needle isn't down.
    let mut s = on(true);
    s.needle_sound.told = None;
    s.vinyl_state.side_over = true;
    s.playback.state = PlayState::Paused;
    s.media_sync(false);
    assert_eq!((s.needle_sound.told(), s.run_out()), (Needle::Up, None));
}

#[test]
fn put_down_by_hand_it_is_heard_before_the_music_comes() {
    let mut s = on(false);
    play_song(&mut s, 0);
    state(&mut s, PlayState::Paused);
    assert_eq!(s.needle_sound.told(), Needle::Up);
    s.needle_down(0, 100.0);
    assert_eq!(groove(&s).map(|g| (g.0, g.2)), Some((0, false)), "MusicKit still says paused");
    state(&mut s, PlayState::Playing);
    assert_eq!(groove(&s).map(|g| g.2), Some(true));
    // Paused right after: up again.
    state(&mut s, PlayState::Paused);
    assert_eq!(s.needle_sound.told(), Needle::Up);
    s.needle_back();
    assert!(groove(&s).is_some());
    s.pause();
    state(&mut s, PlayState::Paused);
    s.media_sync(false);
    assert_eq!(s.needle_sound.told(), Needle::Up);
}

#[test]
fn it_is_as_loud_as_the_music_and_only_heard_where_the_music_is() {
    let gain = |s: &State| s.needle_sound.told.as_ref().unwrap().0.gain;
    let mut s = on(false);
    play_song(&mut s, 0);
    s.set_volume(0.5);
    assert_eq!(gain(&s), 0.5);
    s.set_needle_volume(1.0, true);
    assert_eq!(gain(&s), 2.0);
    s.cast.state = uzumaki_cast::State::Paused { name: "TV".into() };
    s.media_sync(false);
    assert_eq!(gain(&s), 0.0, "not from this computer while the TV plays");
}

#[test]
fn it_is_silent_without_vinyl_mode_or_with_the_sounds_off() {
    let mut s = on(true);
    play_song(&mut s, 0);
    s.set_needle_sounds(false);
    assert_eq!(s.needle_sound.told(), Needle::Up);
    s.set_needle_sounds(true);
    assert!(groove(&s).is_some());
    s.set_vinyl_mode(false);
    assert_eq!(s.needle_sound.told(), Needle::Up);
    // Off, a side ends as before: the arm is lifted at once.
    let mut s = on(true);
    s.set_needle_sounds(false);
    for i in 0..5 {
        play_song(&mut s, i);
    }
    play_out(&mut s);
    assert!(s.side_over() && s.run_out().is_none());
}
