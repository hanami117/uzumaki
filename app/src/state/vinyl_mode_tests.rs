use super::*;
use crate::bridge::Event;
use crate::cache::{Cached, Stored};
use crate::local::view::{from_index, tests::track};
use crate::settings::{MusicSource, StartPage};

/// `n` songs of 240 s of the album `album` (its ids start with `id`).
fn songs(id: &str, album: &str, n: usize) -> Vec<Song> {
    let song = |i: usize| {
        serde_json::from_value(serde_json::json!({
            "id": format!("{id}{i}"), "title": format!("{id}{i}"), "artist": "Artist", "album": album, "duration": 240.0,
            "track_number": i + 1, "disc_number": 1, "explicit": false, "playable": true,
        }))
        .unwrap()
    };
    (0..n).map(song).collect()
}

fn coll(kind: CollectionKind, id: &str, title: &str, tracks: Vec<Song>) -> Collection {
    serde_json::from_value(serde_json::json!({
        "kind": kind, "id": id, "title": title, "subtitle": "Artist", "artwork": null, "year": null, "genre": null,
        "description": null, "track_count": tracks.len(), "tracks": tracks,
    }))
    .unwrap()
}

fn album(id: &str, title: &str, n: usize) -> Collection {
    coll(CollectionKind::Album, id, title, songs(&format!("{title}-"), title, n))
}

/// Signed in to Apple Music, in vinyl mode.
fn vinyl() -> State {
    let mut s = State::offline();
    (s.session.bridge_up, s.session.authorized) = (true, true);
    s.set_vinyl_mode(true);
    s
}

fn title(s: &State) -> &str {
    s.playback.song.as_ref().map_or("", |x| x.title.as_str())
}

fn bridge(s: &mut State, e: Event) {
    s.apply_msg(Msg::Bridge(e));
}

/// MusicKit plays the song it was given to its last second, and its queue ends there.
fn play_out(s: &mut State) {
    let song = s.playback.song.clone();
    bridge(s, Event::NowPlaying(song));
    bridge(s, Event::PlayState(PlayState::Playing));
    s.starting = None;
    s.playback.duration = 240.0;
    s.playback.position = 239.5;
    s.playback.position_at = None;
    s.playback.seek_target = None;
    bridge(s, Event::PlayState(PlayState::Completed));
}

#[test]
fn an_album_plays_from_its_first_song_and_nothing_else_does() {
    let mut s = vinyl();
    let a = album("1", "A", 4);
    s.play_collection(&a, 2);
    assert_eq!(title(&s), "A-0", "whatever song was asked for");
    assert_eq!(s.queue.up_next_len(), 3);

    s.toast = None;
    let p = coll(CollectionKind::Playlist, "pl.1", "Mix", songs("p", "P", 5));
    s.play_collection(&p, 0);
    assert_eq!((title(&s), s.toast.as_deref()), ("A-0", Some(WHOLE_ALBUMS)));
    s.toast = None;
    s.play_list(&a.tracks, 2, "A");
    assert_eq!((title(&s), s.toast.as_deref()), ("A-0", Some(WHOLE_ALBUMS)));
    s.toast = None;
    s.play_songs(&a.tracks, 1);
    s.shuffle_play(&a.tracks, "A");
    s.shuffle_collection(&a);
    assert_eq!((title(&s), s.playback.shuffle), ("A-0", false));
    s.play_collection(&album("2", "One Song - Single", 1), 0);
    assert_eq!(title(&s), "A-0");
    assert!(s.toast.take().unwrap().contains("is a single"));
}

#[test]
fn a_record_isnt_skipped_sought_shuffled_repeated_or_queued() {
    let mut s = vinyl();
    s.play_collection(&album("1", "A", 4), 0);
    s.playback.set_state(PlayState::Playing);
    s.playback.position = 100.0;
    let more = songs("b", "B", 2);
    let order = |s: &State| s.queue.up_next().map(|x| x.title.clone()).collect::<Vec<_>>();
    let was = order(&s);
    type Act = Box<dyn Fn(&mut State)>;
    let acts: [(&str, Act); 14] = [
        ("next", Box::new(|s| s.next())),
        ("previous", Box::new(|s| s.previous())),
        ("seek_by", Box::new(|s| s.seek_by(10.0))),
        ("seek_to", Box::new(|s| s.seek_to(0.5))),
        ("seek_seconds", Box::new(|s| s.seek_seconds(3.0))),
        ("shuffle", Box::new(|s| s.toggle_shuffle())),
        ("repeat", Box::new(|s| s.cycle_repeat())),
        ("play next", Box::new({ let m = more.clone(); move |s| s.play_next(&m) })),
        ("add to queue", Box::new(move |s| s.add_to_queue(&more))),
        ("jump", Box::new(|s| s.play_up_next(1))),
        ("remove", Box::new(|s| s.remove_up_next(0))),
        ("remove many", Box::new(|s| s.remove_up_next_many(&[0, 1]))),
        ("move", Box::new(|s| { s.move_up_next(0, 1); })),
        ("history", Box::new(|s| s.play_history(0))),
    ];
    for (name, act) in acts {
        s.toast = None;
        act(&mut s);
        assert_eq!((title(&s), s.playback.position, order(&s)), ("A-0", 100.0, was.clone()), "{name}");
        assert_eq!((s.playback.shuffle, s.playback.repeat), (false, Repeat::Off), "{name}");
        assert!(s.toast.is_some(), "{name} says why");
    }
    assert!(!s.autoplay_offered() && !s.autoplay_applies(), "a record ends");
    s.toast = None;
    s.toggle_play();
    s.toggle_play();
    assert_eq!((title(&s), s.toast.as_deref()), ("A-0", None), "pausing works as ever");
}

#[test]
fn switching_it_on_keeps_the_album_that_plays_and_switching_it_off_brings_the_modes_back() {
    let mut s = State::offline();
    s.set_repeat(Repeat::All);
    let a = album("1", "A", 4);
    s.play_collection(&a, 1);
    s.play_next(&songs("q", "Q", 2));
    s.set_vinyl_mode(true);
    assert_eq!((title(&s), s.playback.repeat), ("A-1", Repeat::Off));
    assert_eq!(s.queue.up_next().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["A-2", "A-3"], "the rest of the record, not the queue");
    assert!(s.on_table(&a));
    assert_eq!(s.settings.repeat, Repeat::All, "the saved mode stays");
    s.set_vinyl_mode(false);
    assert_eq!(s.playback.repeat, Repeat::All);

    // A playlist: its song is the last one.
    let mut s = State::offline();
    s.set_shuffle(true);
    let mut mix = songs("a", "One", 1);
    mix.extend(songs("b", "Two", 3));
    s.play_list(&mix, 0, "Mix");
    s.set_vinyl_mode(true);
    assert_eq!((title(&s), s.queue.up_next_len(), s.playback.shuffle), ("a0", 0, false));
    s.set_vinyl_mode(false);
    assert!(s.playback.shuffle);
}

#[test]
fn only_pages_with_albums_open() {
    let mut s = State::offline();
    s.navigate(Route::Radio);
    s.navigate(Route::Library(LibraryTab::Albums));
    s.navigate(Route::Home);
    s.set_vinyl_mode(true);
    assert_eq!(s.route, Route::Library(LibraryTab::Albums), "Home goes");
    assert!(s.back_stack.iter().all(Route::has_records));
    for r in [Route::Home, Route::Stats, Route::Library(LibraryTab::Songs), Route::LocalFiles, Route::Subsonic(SubsonicTab::Songs)] {
        s.navigate(r);
        assert_eq!(s.route, Route::Library(LibraryTab::Albums));
    }
    s.navigate(Route::Collection { kind: CollectionKind::Playlist, id: "p.1".into() });
    assert_eq!(s.route, Route::Library(LibraryTab::Albums));
    // The music folders' albums have their pages beside Apple Music too; they go with the mode.
    s.navigate(Route::LocalAlbums);
    assert_eq!(s.route, Route::LocalAlbums);
    s.set_vinyl_mode(false);
    assert_eq!(s.route, Route::LocalFiles);
    assert!(s.back_stack.iter().all(|r| !r.local_library()));

    let mut s = State::offline();
    s.settings.music_source = MusicSource::LocalOnly;
    s.route = Route::LocalFiles;
    s.set_vinyl_mode(true);
    assert_eq!(s.route, Route::LocalAlbums);
    s.set_vinyl_mode(false);
    assert_eq!(s.route, Route::LocalAlbums, "a page of local only mode as well");
}

#[test]
fn the_page_the_app_opens_on_has_albums() {
    let open = |s: &Settings| if s.last_route.as_ref().is_some_and(Route::has_records) { s.last_route.clone().unwrap() } else { records_home(s) };
    let mut s = Settings { vinyl_mode: true, start_page: StartPage::Last, last_route: Some(Route::Home), ..Settings::default() };
    assert_eq!(open(&s), Route::Library(LibraryTab::Albums));
    s.last_route = Some(Route::RecentlyAdded);
    assert_eq!(open(&s), Route::RecentlyAdded);
    s.music_source = MusicSource::LocalOnly;
    s.last_route = None;
    assert_eq!(open(&s), Route::LocalAlbums);
}

#[test]
fn a_library_album_with_songs_missing_plays_and_shows_as_apples_whole_one() {
    let mut s = vinyl();
    let part = album("l.1", "A", 3);
    s.collections.insert("l.1".into(), Load::Ready(part.clone()));
    s.sent.borrow_mut().clear();
    s.play_collection(&part, 0);
    assert_eq!(title(&s), "", "asked first");
    assert!(s.sent.borrow().iter().any(|r| r.starts_with("/v1/me/library/albums/l.1/catalog")), "{:?}", s.sent.borrow());
    s.apply_msg(Msg::WholeAlbum { id: "l.1".into(), result: Ok(Some(("77".into(), 10))) });
    assert_eq!(title(&s), "", "its songs come first");
    assert!(s.pending_play.as_ref().is_some_and(|p| p.id == "77"));
    s.apply_msg(Msg::Collection { id: "77".into(), result: Ok((album("77", "A", 10), None)) });
    assert_eq!((title(&s), s.queue.context.len()), ("A-0", 10));

    // Its page: replaced by the whole album's, and Back skips it.
    s.navigate(Route::Library(LibraryTab::Albums));
    s.navigate(Route::Collection { kind: CollectionKind::Album, id: "l.1".into() });
    assert_eq!(s.route, Route::Collection { kind: CollectionKind::Album, id: "77".into() });
    // It says how much of it is the library's, and that nothing was added to it.
    let whole = album("77", "A", 10);
    assert_eq!(s.songs_owned(&whole), Some((3, 10)));
    assert_eq!(s.songs_owned(&album("78", "B", 10)), None, "another album");
    assert!(!s.sent.borrow().iter().any(|r| r.starts_with("POST") || r.contains("library?ids")), "only read: {:?}", s.sent.borrow());
    s.settings.vinyl_mode = false;
    assert_eq!(s.songs_owned(&whole), None);
    s.settings.vinyl_mode = true;
    // Once something is added the count may be wrong: gone until the library's album is read again.
    s.apply_msg(Msg::AddedToLibrary { what: "“A”".into(), result: Err("offline".into()) });
    assert_eq!(s.songs_owned(&whole), Some((3, 10)));
    s.apply_msg(Msg::AddedToLibrary { what: "“A”".into(), result: Ok(()) });
    assert_eq!(s.songs_owned(&whole), None);
    assert_eq!(s.route, Route::Collection { kind: CollectionKind::Album, id: "77".into() });
    s.apply_msg(Msg::Collection { id: "l.1".into(), result: Ok((album("l.1", "A", 10), None)) });
    assert_eq!(s.songs_owned(&whole), None, "all of it now");
    s.back();
    assert_eq!(s.route, Route::Library(LibraryTab::Albums));
}

#[test]
fn a_library_album_apple_doesnt_have_or_that_is_whole_plays_as_it_is() {
    for result in [Ok(None), Ok(Some(("77".into(), 3))), Err("offline".to_string())] {
        let failed = result.is_err();
        let mut s = vinyl();
        let part = album("l.1", "A", 3);
        s.collections.insert("l.1".into(), Load::Ready(part.clone()));
        s.play_collection(&part, 0);
        s.apply_msg(Msg::WholeAlbum { id: "l.1".into(), result });
        assert_eq!((title(&s), s.queue.context.len()), ("A-0", 3));
        s.sent.borrow_mut().clear();
        s.restart_record();
        s.play_collection(&part, 0);
        let asked = s.sent.borrow().iter().any(|r| r.contains("/catalog"));
        assert_eq!(asked, failed, "once a session, unless it failed");
    }
}

#[test]
fn the_answer_about_a_library_album() {
    let reply = serde_json::json!({ "data": [{ "id": "77", "type": "albums", "attributes": { "name": "A", "artistName": "Artist", "trackCount": 12 } }] });
    assert_eq!(whole_reply(&reply), Ok(Some(("77".into(), 12))));
    assert_eq!(whole_reply(&serde_json::json!({ "data": [] })), Ok(None));
}

#[test]
fn singles_are_not_records() {
    let mut s = vinyl();
    assert!(s.is_record(&album("1", "A", 10)));
    assert!(s.is_record(&album("1", "Four Songs - EP", 4)));
    assert!(!s.is_record(&album("1", "One Song - Single", 1)));
    assert!(!s.is_record(&coll(CollectionKind::Playlist, "p.1", "Mix", Vec::new())));
    // What `uzu search` lists.
    let found = s.ctl_found(&[album("1", "One Song - Single", 1), album("2", "A", 10)]);
    assert_eq!(found.iter().map(|c| (c.id.as_str(), c.title.as_str(), c.count)).collect::<Vec<_>>(), [("2", "A", Some(10))]);
    // Files: by how much there is (180 s each).
    let mut files = vec![track("/m/A/1.flac", "One", "Ann", "Short", "", None, Some(1))];
    files.extend((1..=5).map(|i| track(&format!("/m/B/{i}.flac"), "T", "Ann", "Long", "", None, Some(i))));
    let (songs, view) = from_index(&files, &["/m".into()]);
    s.set_local_index(songs, view);
    let kept: Vec<&str> = s.local_lib.view.albums.iter().filter(|c| s.is_record(c)).map(|c| c.title.as_str()).collect();
    assert_eq!(kept, ["Long"]);
}

#[test]
fn play_goes_on_where_the_needle_is_and_starts_a_finished_record_again() {
    let mut s = vinyl();
    let a = album("1", "A", 4);
    s.collections.insert("1".into(), Load::Ready(a.clone()));
    s.play_collection(&a, 0);
    s.queue.pos = 2;
    s.playback.song = Some(a.tracks[2].clone());
    s.playback.set_state(PlayState::Paused);
    s.playback.position = 50.0;
    s.play_collection(&a, 0);
    assert_eq!((title(&s), s.playback.position), ("A-2", 50.0));
    s.restart_record();
    assert_eq!((title(&s), s.queue.pos), ("A-0", 0));
    // The last song is over: Play puts the needle back.
    s.queue.pos = 3;
    s.playback.song = Some(a.tracks[3].clone());
    (s.playback.duration, s.playback.position, s.playback.position_at) = (240.0, 240.0, None);
    s.playback.set_state(PlayState::Completed);
    s.play();
    assert_eq!((title(&s), s.queue.pos), ("A-0", 0));
}

#[test]
fn with_the_record_turned_by_hand_the_music_stops_at_the_end_of_a_side() {
    let mut s = vinyl();
    s.set_vinyl_flip(true);
    // 10 songs of 4 minutes: two sides of 5.
    s.play_collection(&album("1", "A", 10), 0);
    assert_eq!(s.queue.upcoming_ids(), ["A-1", "A-2", "A-3", "A-4"], "MusicKit gets the side only");
    for i in 1..5 {
        let song = s.queue.context[i].clone();
        bridge(&mut s, Event::NowPlaying(Some(song)));
    }
    assert_eq!(title(&s), "A-4");
    play_out(&mut s);
    assert!(s.side_over() && !s.playback.state.is_active());
    assert_eq!(title(&s), "A-4", "nothing else starts");
    assert_eq!(s.toast.take().as_deref(), Some("Side A is over. Press Play to turn the record over."));
    // MusicKit's last words change nothing.
    bridge(&mut s, Event::NowPlaying(None));
    bridge(&mut s, Event::PlayState(PlayState::Stopped));
    assert!(s.side_over());
    s.toggle_play();
    assert_eq!((title(&s), s.side_over()), ("A-5", false));
    assert_eq!(s.queue.upcoming_ids(), ["A-6", "A-7", "A-8", "A-9"]);
    // The last side ends the record.
    for i in 6..10 {
        let song = s.queue.context[i].clone();
        bridge(&mut s, Event::NowPlaying(Some(song)));
    }
    play_out(&mut s);
    assert!(!s.side_over());

    // Without the setting the sides follow each other.
    let mut s = vinyl();
    s.play_collection(&album("1", "A", 10), 0);
    assert_eq!(s.queue.upcoming_ids().len(), 9);
    s.set_vinyl_flip(true);
    assert_eq!(s.queue.upcoming_ids().len(), 4, "switched on in the middle of a side");
    s.set_vinyl_flip(false);
    assert_eq!(s.queue.upcoming_ids().len(), 9);
}

#[test]
fn a_side_that_was_over_when_the_app_closed_is_turned_over_by_play() {
    let mut s = vinyl();
    s.set_vinyl_flip(true);
    s.play_collection(&album("1", "A", 10), 0);
    s.queue.pos = 4;
    s.playback.song = s.queue.context.get(4).cloned();
    s.plan_side();
    play_out(&mut s);
    let saved = serde_json::to_vec(&s.resume_snapshot().unwrap()).unwrap();
    let load = || serde_json::from_slice::<crate::resume::Snapshot>(&saved).unwrap().prepare(false, |_| true).unwrap();
    let mut s = vinyl();
    s.settings.vinyl_flip = true;
    assert!(s.restore_playback(load()));
    assert!(s.side_over());
    assert_eq!((title(&s), s.playback.position), ("A-4", s.playback.duration), "shown at its end");
    assert!(s.playback.duration > 0.0);
    s.play();
    assert_eq!(title(&s), "A-5");
    // Turned over by itself meanwhile: the song is simply the one to play.
    let mut s = vinyl();
    assert!(s.restore_playback(load()));
    assert_eq!((title(&s), s.side_over(), s.playback.position), ("A-4", false, 0.0));
}

/// MusicKit goes on to the songs `range` of the queue.
fn hear(s: &mut State, range: std::ops::Range<usize>) {
    for i in range {
        let song = s.queue.context[i].clone();
        bridge(s, Event::NowPlaying(Some(song)));
    }
}

/// 10 songs in two sides of 5, turned over by hand, the first one playing.
fn by_hand(change: impl FnOnce(&mut Collection)) -> State {
    let mut s = vinyl();
    s.set_vinyl_flip(true);
    let mut a = album("1", "A", 10);
    change(&mut a);
    s.play_collection(&a, 0);
    s
}

#[test]
fn a_side_that_ends_on_greyed_songs_is_over_after_the_last_one_that_plays() {
    let mut s = by_hand(|a| a.tracks[4].playable = false);
    assert_eq!(s.queue.upcoming_ids(), ["A-1", "A-2", "A-3"]);
    hear(&mut s, 1..4);
    play_out(&mut s);
    assert!(s.side_over());
    s.play();
    assert_eq!(title(&s), "A-5");
    // Nothing on side B plays: no use turning the record over, and Play starts it again.
    let mut s = by_hand(|a| a.tracks[5..].iter_mut().for_each(|t| t.playable = false));
    hear(&mut s, 1..5);
    play_out(&mut s);
    assert!(!s.side_over());
    s.play();
    assert_eq!(title(&s), "A-0");
}

#[test]
fn a_side_whose_last_song_cant_be_played_is_over_too() {
    let mut s = by_hand(|_| {});
    hear(&mut s, 1..4);
    let last = s.queue.advance(Repeat::Off).unwrap();
    s.begin_current(last);
    s.queue_failed("A-4", "NOT_FOUND");
    assert_eq!((title(&s), s.side_over()), ("A-4", true));
    assert!(s.toast.take().unwrap().contains("isn't available"));
    s.play();
    assert_eq!(title(&s), "A-5");
}

#[test]
fn switching_it_off_at_the_end_of_a_side_leaves_the_next_song_waiting() {
    let offs: [(&str, fn(&mut State)); 2] = [("the mode", |s| s.set_vinyl_mode(false)), ("the setting", |s| s.set_vinyl_flip(false))];
    for (name, off) in offs {
        let mut s = by_hand(|_| {});
        hear(&mut s, 1..5);
        play_out(&mut s);
        assert!(s.side_over());
        off(&mut s);
        assert!(!s.side_over(), "{name}");
        assert_eq!((title(&s), s.playback.position, s.playback.state), ("A-5", 0.0, PlayState::Paused), "{name}");
        s.play();
        s.starting = None;
        // MusicKit is listened to again.
        hear(&mut s, 5..6);
        bridge(&mut s, Event::PlayState(PlayState::Playing));
        assert!(s.playback.state.is_active(), "{name}");
        hear(&mut s, 6..7);
        assert_eq!(title(&s), "A-6", "{name}");
    }
}

#[test]
fn a_song_musickit_already_held_plays_on_to_the_end_of_its_side() {
    let mut s = vinyl();
    s.play_collection(&album("1", "A", 10), 0);
    hear(&mut s, 1..5);
    s.set_vinyl_flip(true); // in the last seconds of side A, with side B's first song handed over
    hear(&mut s, 5..6);
    assert_eq!(s.queue.upcoming_ids(), ["A-6", "A-7", "A-8", "A-9"]);
}

#[test]
fn a_song_that_breaks_off_isnt_the_end_of_its_side() {
    let mut s = by_hand(|_| {});
    hear(&mut s, 1..5);
    bridge(&mut s, Event::PlayState(PlayState::Playing));
    s.starting = None;
    (s.playback.duration, s.playback.position, s.playback.position_at) = (240.0, 100.0, None);
    bridge(&mut s, Event::PlayState(PlayState::Stopped));
    assert!(!s.side_over());
    // MusicKit has no song any more: it ended before its listed length, and the side with it.
    bridge(&mut s, Event::NowPlaying(None));
    assert!(s.side_over());
}

#[test]
fn one_song_or_a_part_of_an_album_isnt_the_record_on_the_table() {
    let mut s = State::offline();
    let a = album("1", "A", 10);
    let mut mix = a.tracks[..1].to_vec();
    mix.extend(songs("b", "Two", 3));
    s.play_list(&mix, 0, "Mix");
    s.playback.set_state(PlayState::Playing);
    s.set_vinyl_mode(true);
    assert!(!s.on_table(&a));
    s.play_collection(&a, 0);
    assert!(s.on_table(&a) && s.queue.context.len() == 10);
    // A greyed song is left out of what the last run saved: still that record.
    s.queue.original.remove(3);
    let mut greyed = a.clone();
    greyed.tracks[3].playable = false;
    assert!(s.on_table(&greyed));
}

#[test]
fn a_play_waiting_for_songs_isnt_lost_and_doesnt_outlive_the_mode() {
    let wait = |s: &mut State| s.pending_play = Some(PendingPlay { id: "l.1".into(), title: "A".into(), start: Start::At(0) });
    let mut s = vinyl();
    wait(&mut s);
    s.apply_msg(Msg::WholeAlbum { id: "l.1".into(), result: Ok(None) });
    assert!(s.pending_play.is_some(), "its songs are still to come");
    s.set_vinyl_mode(false);
    assert!(s.pending_play.is_none());

    // The bridge stops with a question open: it is asked again later.
    let mut s = vinyl();
    let part = album("l.1", "A", 3);
    s.collections.insert("l.1".into(), Load::Ready(part.clone()));
    s.play_collection(&part, 0);
    assert_eq!(title(&s), "");
    s.stop_bridge();
    s.play_collection(&part, 0);
    assert_eq!(title(&s), "A-0", "the library's copy meanwhile");
}

#[test]
fn live_radio_stops_when_the_mode_is_switched_on() {
    let mut s = State::offline();
    s.queue = PlayQueue::for_station("ra.1", "Radio", None);
    s.playback.song = Some(Song { duration: 0.0, ..songs("r", "Live", 1).remove(0) });
    s.playback.set_state(PlayState::Playing);
    s.set_vinyl_mode(true);
    assert!(s.playback.song.is_none() && s.resume.is_none() && s.queue.station.is_none());
}

#[test]
fn local_files_stop_at_the_end_of_a_side_too() {
    let mut s = vinyl();
    s.set_vinyl_flip(true);
    let files: Vec<_> = (1..=10).map(|i| crate::local::LocalTrack { duration: 240.0, ..track(&format!("/m/B/{i:02}.flac"), &format!("T{i}"), "Ann", "Long", "", None, Some(i)) }).collect();
    let (list, view) = from_index(&files, &["/m".into()]);
    s.set_local_index(list, view);
    let c = s.local_album(&s.local_lib.view.albums[0].id.clone()).unwrap();
    s.play_collection(&c, 0);
    assert_eq!(title(&s), "T1");
    for _ in 0..3 {
        let next = s.queue.advance(Repeat::Off).unwrap();
        s.begin_current(next);
    }
    assert_eq!((title(&s), s.local_next.is_some()), ("T4", true), "T5 follows without a gap");
    let next = s.queue.advance(Repeat::Off).unwrap();
    s.begin_current(next);
    s.sync_local_next();
    assert!(s.local_next.is_none(), "nothing follows the side's last song");
    let generation = s.local_gen;
    s.apply_msg(Msg::Local { generation, event: Event::PlayState(PlayState::Ended) });
    assert!(s.side_over());
    assert_eq!(title(&s), "T5");
    s.play();
    assert_eq!(title(&s), "T6");
}

#[test]
fn uzu_is_told_what_vinyl_mode_refuses() {
    let mut s = vinyl();
    let a = album("1", "A", 4);
    assert!(s.ctl_play_collection(&a, Some(2), None, None).is_err());
    assert!(s.ctl_play_collection(&coll(CollectionKind::Playlist, "p.1", "Mix", songs("p", "P", 3)), None, None, None).is_err());
    assert!(s.ctl_play_collection(&album("2", "One Song - Single", 1), None, None, None).is_err());
    assert_eq!(title(&s), "");
    assert!(s.ctl_play_collection(&a, None, None, None).is_ok());
    assert_eq!(title(&s), "A-0");
    s.library_albums.items = vec![a, album("2", "One Song - Single", 1)];
    assert_eq!(s.ctl_albums().len(), 1);
    assert!(s.ctl_playlist_entries().is_empty());
}

#[test]
fn uzu_sees_the_record_and_turns_it_over() {
    let mut s = by_hand(|_| {});
    hear(&mut s, 1..3);
    let at = |s: &State| s.ctl_status().vinyl.expect("on").record;
    let place = |side, song, over| Some(uzumaki_ctl::RecordAt { side, sides: 2, song, songs: 5, over });
    assert_eq!(at(&s), place(0, 2, false));
    let rec = s.ctl_queue().record.expect("the record");
    assert_eq!(rec.sides.iter().map(Vec::len).collect::<Vec<_>>(), [5, 5]);
    assert_eq!((rec.at(), rec.sides[0][2].title.as_str(), rec.sides[1][0].title.as_str()), (2, "A-2", "A-5"));
    assert_eq!(s.ctl_flip(), Err("Side A isn't over yet.".into()));

    hear(&mut s, 3..5);
    let rev = s.ctl_status().queue_rev;
    play_out(&mut s);
    assert_eq!(at(&s), place(0, 4, true));
    assert_eq!(s.ctl_flip(), Ok(()));
    assert_eq!((title(&s), at(&s)), ("A-5", place(1, 0, false)));
    assert_ne!(s.ctl_status().queue_rev, rev);
    assert_eq!(s.ctl_flip(), Err("Side B isn't over yet, and it is the last one.".into()));
    // With the arm on its rest it is turned at any time, back to side A too.
    s.rest_needle();
    bridge(&mut s, Event::PlayState(PlayState::Paused));
    assert_eq!(s.ctl_flip(), Ok(()));
    assert_eq!(title(&s), "A-0");

    // Turned over by itself: nothing to do but wait.
    s.set_vinyl_flip(false);
    assert!(s.ctl_flip().unwrap_err().contains("by itself"));
    let mut s = vinyl();
    assert!(at(&s).is_none() && s.ctl_queue().record.is_none());
    assert!(s.ctl_flip().unwrap_err().starts_with("There is no record on."));
    s.play_collection(&album("2", "B", 4), 0);
    assert_eq!(s.ctl_flip(), Err("This record has only one side.".into()));
    s.set_vinyl_mode(false);
    let q = s.ctl_queue();
    assert!(s.ctl_status().vinyl.is_none() && q.record.is_none());
    assert!(s.ctl_flip().unwrap_err().ends_with("uzu vinyl on"));
}

/// Vinyl mode switched on during a playlist: that song is a record of its own.
#[test]
fn a_lone_song_is_no_album_to_uzu() {
    let mut s = vinyl();
    s.set_vinyl_mode(false);
    s.play_collection(&coll(CollectionKind::Playlist, "p.1", "Mix", songs("p", "P", 3).into_iter().rev().collect()), 0);
    s.set_vinyl_mode(true);
    assert_eq!(s.ctl_status().vinyl, Some(uzumaki_ctl::Vinyl { record: None }));
    let rec = s.ctl_queue().record.unwrap();
    assert_eq!((rec.songs().count(), rec.sides[0][0].title.as_str()), (1, "p2"));
}

#[test]
fn search_asks_apple_for_albums_only() {
    let mut s = vinyl();
    s.search("blue");
    let sent = s.sent.borrow().join("\n");
    assert!(sent.contains("\"types\":\"albums\""), "{sent}");
}

#[test]
fn the_end_of_a_side_follows_what_the_account_allows() {
    let start = || {
        let mut s = by_hand(|a| [2, 4].into_iter().for_each(|i| a.tracks[i].explicit = true));
        bridge(&mut s, Event::Restricted(true));
        assert_eq!(s.queue.upcoming_ids(), ["A-1", "A-3"], "MusicKit's stored answer: no explicit songs");
        s
    };
    // The account's own answer, a moment later: the side has its last song back.
    let mut s = start();
    bridge(&mut s, Event::Restricted(false));
    assert_eq!(s.queue.upcoming_ids(), ["A-1", "A-2", "A-3", "A-4"]);
    hear(&mut s, 1..4);
    play_out(&mut s);
    assert!(!s.side_over(), "one more song on this side");
    // Not allowed: the side ends before it, and Play turns the record over.
    let mut s = start();
    hear(&mut s, 1..2);
    hear(&mut s, 3..4);
    play_out(&mut s);
    assert!(s.side_over());
    s.play();
    assert_eq!(title(&s), "A-5");
    // Allowed only while the side is over: nothing starts by itself, and Play plays the rest of it first.
    let mut s = start();
    hear(&mut s, 1..2);
    hear(&mut s, 3..4);
    play_out(&mut s);
    bridge(&mut s, Event::Restricted(false));
    assert_eq!((title(&s), s.side_over(), s.playback.state.is_active()), ("A-3", true, false));
    s.play();
    assert_eq!((title(&s), s.side_over()), ("A-4", false));
    play_out(&mut s);
    assert!(s.side_over());
    s.play();
    assert_eq!(title(&s), "A-5");
}

#[test]
fn switched_off_again_during_the_same_song_up_next_is_back() {
    let names = |s: &State| s.queue.up_next().map(|x| x.title.clone()).collect::<Vec<_>>();
    // An album with songs queued by hand.
    let mut s = State::offline();
    s.play_collection(&album("1", "A", 6), 1);
    s.play_next(&songs("q", "Q", 2));
    let was = names(&s);
    assert_eq!(was, ["q0", "q1", "A-2", "A-3", "A-4", "A-5"]);
    s.set_vinyl_mode(true);
    assert_eq!(names(&s), ["A-2", "A-3", "A-4", "A-5"]);
    s.set_vinyl_mode(false);
    assert_eq!((title(&s), names(&s)), ("A-1", was.clone()));
    // A shuffled playlist, in the order it had, and one of the queued songs playing.
    let mut s = State::offline();
    s.set_shuffle(true);
    s.play_list(&songs("p", "P", 8), 3, "Mix");
    s.play_next(&songs("q", "Q", 2));
    let next = s.queue.advance(Repeat::Off).unwrap();
    s.begin_current(next);
    let was = names(&s);
    assert_eq!((title(&s), was.len()), ("q0", 8));
    s.set_vinyl_mode(true);
    assert!(names(&s).is_empty());
    s.set_vinyl_mode(false);
    assert_eq!((title(&s), names(&s), s.playback.shuffle), ("q0", was, true));
    // The record went on, or another one is on: what plays now stays as it is.
    let mut s = State::offline();
    s.play_collection(&album("1", "A", 6), 1);
    s.play_next(&songs("q", "Q", 2));
    s.set_vinyl_mode(true);
    hear(&mut s, 2..3);
    s.set_vinyl_mode(false);
    assert_eq!((title(&s), names(&s)), ("A-2", vec!["A-3".to_string(), "A-4".into(), "A-5".into()]));
    let mut s = State::offline();
    s.play_collection(&album("1", "A", 6), 0);
    s.play_next(&songs("q", "Q", 2));
    s.set_vinyl_mode(true);
    s.play_collection(&album("2", "B", 4), 0);
    s.play_collection(&album("1", "A", 6), 0);
    s.set_vinyl_mode(false);
    assert_eq!((title(&s), s.queue.up_next_len()), ("A-0", 5), "put on again since: not the old queue");
}

fn open(id: &str) -> Route {
    Route::Collection { kind: CollectionKind::Album, id: id.into() }
}

fn landed(s: &mut State, c: Collection) {
    s.apply_msg(Msg::Collection { id: c.id.clone(), result: Ok((c, None)) });
}

fn known(s: &mut State, id: &str, whole: Option<(&str, u32)>) {
    s.apply_msg(Msg::WholeAlbum { id: id.into(), result: Ok(whole.map(|(id, n)| (id.to_string(), n))) });
}

fn asked(s: &State, path: &str) -> usize {
    s.sent.borrow().iter().filter(|r| r.contains(path)).count()
}

/// Vinyl mode with the library album l.1 "A" in the library's list, by 3 songs.
fn with_part() -> State {
    let mut s = vinyl();
    let mut listed = album("l.1", "A", 3);
    listed.tracks.clear();
    (s.library_albums.items, s.library_albums.load) = (vec![listed], Load::Ready(()));
    s.sent.borrow_mut().clear();
    s
}

#[test]
fn the_part_in_the_library_doesnt_flash_by_before_the_whole_album() {
    let cover = |url: &str| Some(Artwork { template: url.into(), bg: None });
    let shown = |s: &State| crate::ui::page_songs(s).len();
    let mut s = with_part();
    s.navigate(open("l.1"));
    // Both are asked for at once, and the header shows from the library's list.
    assert_eq!((asked(&s, "/library/albums/l.1/catalog"), asked(&s, "/library/albums/l.1 ")), (1, 1), "{:?}", s.sent.borrow());
    assert!(s.page_held("l.1"));
    assert_eq!(s.page_collection("l.1").map(|c| c.title.as_str()), Some("A"));
    // The answer comes first: the whole album is asked for without waiting for the library's songs.
    known(&mut s, "l.1", Some(("77", 10)));
    assert_eq!(asked(&s, "/albums/77"), 1);
    assert_eq!(s.songs_owned(s.page_collection("l.1").unwrap()), Some((3, 10)));
    landed(&mut s, Collection { artwork: cover("library"), ..album("l.1", "A", 3) });
    assert_eq!((s.page_held("l.1"), shown(&s), &s.route), (true, 0, &open("l.1")), "not the three songs");
    assert_eq!(asked(&s, "/albums/77"), 1, "once");
    let key = s.page_key("l.1").to_string();
    landed(&mut s, Collection { artwork: cover("catalog"), ..album("77", "A", 10) });
    assert_eq!((&s.route, shown(&s), s.hold_left()), (&open("77"), 10, None));
    // The same page to the view, with the cover it had.
    let whole = s.page_collection("77").unwrap();
    assert_eq!((s.page_key("77"), s.cover_of(whole)), (key.as_str(), cover("library").as_ref()));
    // Opened by itself later (from search), it is its own page with its own cover.
    s.navigate(Route::Search);
    s.navigate(open("77"));
    let whole = s.page_collection("77").unwrap();
    assert_eq!((s.page_key("77"), s.cover_of(whole)), ("77", cover("catalog").as_ref()));
    assert_eq!(s.songs_owned(whole), Some((3, 10)));
}

#[test]
fn a_play_pressed_before_the_songs_are_in_plays_the_whole_album() {
    let mut s = with_part();
    s.navigate(open("l.1"));
    let c = s.page_collection("l.1").cloned().unwrap();
    s.play_collection(&c, 0);
    landed(&mut s, album("l.1", "A", 3));
    known(&mut s, "l.1", Some(("77", 10)));
    assert_eq!(title(&s), "");
    landed(&mut s, album("77", "A", 10));
    assert_eq!((title(&s), s.queue.context.len(), &s.route), ("A-0", 10, &open("77")));
}

#[test]
fn a_page_that_is_whole_or_whose_whole_album_doesnt_come_shows_the_librarys_songs() {
    let shown = |s: &State| crate::ui::page_songs(s).len();
    // All of it is in the library, Apple has none, or the question failed.
    for result in [Ok(Some(("77".to_string(), 3))), Ok(None), Err("offline".to_string())] {
        let mut s = with_part();
        s.navigate(open("l.1"));
        landed(&mut s, album("l.1", "A", 3));
        assert_eq!((s.page_held("l.1"), shown(&s)), (true, 0));
        s.apply_msg(Msg::WholeAlbum { id: "l.1".into(), result });
        assert_eq!((s.page_held("l.1"), shown(&s), &s.route), (false, 3, &open("l.1")));
        s.load_route_data(); // after a failure it is asked again, without hiding them
        assert_eq!((s.page_held("l.1"), shown(&s)), (false, 3));
    }
    // The whole album failed, or the library's copy did (its page then says so).
    let mut s = with_part();
    s.navigate(open("l.1"));
    landed(&mut s, album("l.1", "A", 3));
    known(&mut s, "l.1", Some(("77", 10)));
    s.apply_msg(Msg::Collection { id: "77".into(), result: Err("offline".into()) });
    assert_eq!((s.page_held("l.1"), shown(&s)), (false, 3));
    let mut s = with_part();
    s.navigate(open("l.1"));
    s.apply_msg(Msg::Collection { id: "l.1".into(), result: Err("offline".into()) });
    assert!(!s.page_held("l.1"));
    // Apple can't be asked: nothing to wait for.
    let mut s = with_part();
    s.session.bridge_up = false;
    s.collections.insert("l.1".into(), Load::Ready(album("l.1", "A", 3)));
    s.navigate(open("l.1"));
    assert_eq!((s.page_held("l.1"), shown(&s)), (false, 3));
}

#[test]
fn a_page_waits_for_the_whole_album_only_so_long() {
    crate::clock::freeze();
    let mut s = with_part();
    s.navigate(open("l.1"));
    crate::clock::advance(HOLD * 2);
    assert_eq!((s.hold_left(), s.page_held("l.1")), (None, true), "nothing else to show yet");
    landed(&mut s, album("l.1", "A", 3));
    assert_eq!(s.hold_left(), Some(HOLD));
    crate::clock::advance(HOLD);
    assert_eq!(s.hold_left(), Some(Duration::ZERO));
    s.show_part(); // as the next frame does
    assert_eq!((s.hold_left(), crate::ui::page_songs(&s).len()), (None, 3));
    known(&mut s, "l.1", Some(("77", 10)));
    assert!(!s.page_held("l.1"), "what shows isn't taken away again");
    landed(&mut s, album("77", "A", 10));
    assert_eq!(s.route, open("77"));
}

#[test]
fn switching_it_on_doesnt_hide_the_songs_of_the_page_showing() {
    let mut s = with_part();
    s.set_vinyl_mode(false);
    s.navigate(open("l.1"));
    landed(&mut s, album("l.1", "A", 3));
    s.set_vinyl_mode(true);
    assert_eq!((asked(&s, "/l.1/catalog"), s.page_held("l.1"), crate::ui::page_songs(&s).len()), (1, false, 3));
    known(&mut s, "l.1", Some(("77", 10)));
    assert!(!s.page_held("l.1"));
    landed(&mut s, album("77", "A", 10));
    assert_eq!(s.route, open("77"));
}

#[test]
fn an_answer_from_an_earlier_session_opens_the_whole_album_at_once() {
    let saved = |whole: Whole| Cached { authorized: true, whole_albums: HashMap::from([("l.1".to_string(), whole)]), ..Default::default() };
    let ten = Some(("77".to_string(), 10));
    // From the disk: both pages are there before the bridge is.
    let mut s = State::offline();
    s.settings.vinyl_mode = true;
    s.apply_cached(saved(ten.clone()));
    s.navigate(open("l.1"));
    s.apply_cached_collection("l.1".into(), Some(Stored { saved_at: cache::now_secs(), data: album("l.1", "A", 3) }));
    assert!(!s.page_held("l.1"), "offline without the whole album: the library's songs");
    let mut s = State::offline();
    s.settings.vinyl_mode = true;
    s.apply_cached(saved(ten.clone()));
    s.collections.insert("77".into(), Load::Ready(album("77", "A", 10)));
    s.navigate(open("l.1"));
    assert!(s.page_held("l.1"));
    s.apply_cached_collection("l.1".into(), Some(Stored { saved_at: 0, data: album("l.1", "A", 3) }));
    assert_eq!((&s.route, s.songs_owned(&album("77", "A", 10))), (&open("77"), Some((3, 10))));
    assert!(s.sent.borrow().is_empty());
    // Once Apple can be asked, the library's old copy is checked behind the page, once.
    s.session.bridge_up = true;
    s.load_route_data();
    s.load_route_data();
    assert_eq!(asked(&s, "/library/albums/l.1 "), 1, "{:?}", s.sent.borrow());
    landed(&mut s, album("l.1", "A", 5));
    assert_eq!(s.songs_owned(&album("77", "A", 10)), Some((5, 10)));

    // Signed in: the whole album is asked for at once, and the answer checked beside it, once.
    let mut s = vinyl();
    s.apply_cached(saved(ten));
    s.sent.borrow_mut().clear();
    s.navigate(open("l.1"));
    assert_eq!((asked(&s, "/l.1/catalog"), asked(&s, "/albums/77")), (1, 1), "{:?}", s.sent.borrow());
    landed(&mut s, album("77", "A", 10));
    landed(&mut s, album("l.1", "A", 3));
    assert_eq!(s.route, open("77"));
    known(&mut s, "l.1", Some(("77", 10)));
    s.back();
    s.navigate(open("l.1"));
    assert_eq!((&s.route, asked(&s, "/l.1/catalog")), (&open("77"), 1));
    // Another account's answers go.
    s.drop_account();
    assert!(s.vinyl_state.whole.is_empty() && s.vinyl_state.asked.is_empty());
}

#[test]
fn an_album_has_one_pin_whichever_copy_it_was_pinned_from() {
    let pins = |s: &State| s.settings.pins.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    let whole = album("77", "A", 10);
    // From the whole album's page, the library's copy is pinned: it opens there again, and in the
    // normal mode the user's own songs do.
    let mut s = with_part();
    known(&mut s, "l.1", Some(("77", 10)));
    s.pin_collection(&whole);
    assert_eq!(pins(&s), ["l.1"]);
    assert!(s.is_pinned("l.1") && s.is_pinned("77") && !s.is_pinned("78"));
    s.pin_collection(&whole);
    s.pin_collection(&album("l.1", "A", 3));
    assert_eq!(pins(&s), ["l.1"], "once");
    s.unpin("77");
    assert!(pins(&s).is_empty());
    // Pinned before the mode knew: both pins are the one album, and go together.
    s.set_vinyl_mode(false);
    s.pin_collection(&whole);
    s.pin_collection(&album("l.1", "A", 3));
    s.pin_collection(&album("78", "B", 4));
    assert_eq!(pins(&s), ["78", "l.1", "77"], "the normal mode has a page for each");
    s.unpin("77");
    assert_eq!(pins(&s), ["78", "l.1"]);
    s.pin_collection(&whole);
    s.set_vinyl_mode(true);
    s.unpin("l.1");
    assert_eq!(pins(&s), ["78"]);
    // An album the library doesn't have is pinned as it is.
    s.pin_collection(&album("79", "C", 4));
    assert_eq!(pins(&s), ["79", "78"]);
}

#[test]
fn a_pin_of_an_album_removed_from_the_library_leads_to_apples() {
    let mut s = with_part();
    known(&mut s, "l.1", Some(("77", 10)));
    s.pin_collection(&album("l.1", "A", 3));
    s.apply_msg(Msg::RemovedFromLibrary { kind: "albums", id: "l.1".into(), title: "A".into(), result: Ok(()) });
    assert_eq!(s.settings.pins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["77"]);
}

/// The library's copy is looked for on disk for the count on Apple's page, and isn't there: a Play
/// of its card later asks Apple for it, once.
#[test]
fn an_album_that_isnt_on_disk_can_still_be_played() {
    let mut s = with_part();
    s.collections.insert("l.1".into(), Load::Loading);
    s.coll_cache.insert("l.1".into(), CollCache::Reading);
    s.apply_cached_collection("l.1".into(), None);
    let card = s.library_albums.items[0].clone();
    s.play_collection(&card, 0);
    s.play_collection(&card, 0);
    assert_eq!(asked(&s, "/library/albums/l.1 "), 1, "{:?}", s.sent.borrow());
    landed(&mut s, album("l.1", "A", 3));
    known(&mut s, "l.1", None);
    assert_eq!((title(&s), s.queue.context.len()), ("A-0", 3));
}

/// Back at an album's page, and through the disk: the whole album there is shown without asking.
#[test]
fn the_whole_album_is_read_from_disk_before_apple_is_asked() {
    let mut s = with_part();
    s.navigate(open("l.1"));
    landed(&mut s, album("l.1", "A", 3));
    // As `lookup_cache` leaves it while the file is being read.
    s.collections.insert("77".into(), Load::Loading);
    s.coll_cache.insert("77".into(), CollCache::Reading);
    known(&mut s, "l.1", Some(("77", 10)));
    assert_eq!((s.page_held("l.1"), asked(&s, "/albums/77")), (true, 0));
    s.apply_cached_collection("77".into(), None);
    assert_eq!((s.page_held("l.1"), asked(&s, "/albums/77")), (true, 1), "not there");
    s.coll_cache.insert("77".into(), CollCache::Reading);
    let mut found = album("77", "A", 10);
    found.artists = vec![Artist { id: "5".into(), name: "Artist".into() }];
    s.apply_cached_collection("77".into(), Some(Stored { saved_at: cache::now_secs(), data: found }));
    assert_eq!((&s.route, asked(&s, "/albums/77")), (&open("77"), 1), "recent enough");
}

/// The arm, moved by hand: the only way to start elsewhere, and only on the side that is up.
#[test]
fn the_needle_is_put_down_where_the_hand_puts_it() {
    let at = |s: &State| (title(s).to_string(), s.playback.position_now().round());
    let mut s = by_hand(|_| {});
    let side = s.queue.hold_at.unwrap() + 1;
    assert!(s.needle_down(3, 42.0));
    assert_eq!((at(&s), s.queue.pos), (("A-3".into(), 42.0), 3));
    assert_eq!((s.queue.hold_at, s.queue.up_next_len()), (Some(side - 1), 10 - 1 - 3), "the rest of the record follows, to the end of the side");
    assert!(s.toast.is_none());
    // Back to the first song; the buttons still don't.
    assert!(s.needle_down(0, 0.0));
    assert_eq!(at(&s), ("A-0".into(), 0.0));
    s.next();
    s.seek_to(0.5);
    assert_eq!((at(&s), s.toast.as_deref()), (("A-0".into(), 0.0), Some(NO_SKIPPING)));
    // In the same song it only moves the player.
    s.playback.local = true;
    s.starting = None;
    s.playback.state = PlayState::Paused;
    s.local_sent.borrow_mut().clear();
    assert!(s.needle_down(0, 100.0));
    assert_eq!(*s.local_sent.borrow(), ["seek 100", "resume"]);
    // Past the end of the side there is nothing.
    s.needle_down(99, 0.0);
    assert_eq!(s.queue.pos, side - 1);
}

#[test]
fn the_needle_on_a_greyed_song_plays_the_next_one() {
    let mut s = by_hand(|c| c.tracks[1].playable = false);
    assert!(s.needle_down(1, 60.0));
    assert_eq!((title(&s), s.playback.position_now().round()), ("A-2", 0.0));
    let mut s = by_hand(|c| c.tracks[1..].iter_mut().for_each(|t| t.playable = false));
    assert!(!s.needle_down(2, 0.0));
    assert_eq!(title(&s), "A-0");
    assert!(s.toast.is_some());
}

#[test]
fn a_side_that_is_over_can_be_played_again() {
    let mut s = by_hand(|_| {});
    let side = s.queue.hold_at.unwrap() + 1;
    hear(&mut s, 1..side);
    play_out(&mut s);
    assert!(s.side_over());
    // From the start of the last song that was heard, then from its first.
    assert!(s.needle_down(side - 1, 0.0));
    assert_eq!((s.side_over(), s.queue.pos, s.playback.position_now().round()), (false, side - 1, 0.0));
    s.needle_down(0, 0.0);
    assert_eq!((title(&s), s.queue.hold_at), ("A-0", Some(side - 1)));
}

#[test]
fn with_the_arm_on_its_rest_the_record_can_be_turned_over() {
    let mut s = by_hand(|_| {});
    let side = s.queue.hold_at.unwrap() + 1;
    s.playback.state = PlayState::Playing;
    s.playback.position = 30.0;
    s.rest_needle();
    assert!(!s.needle_off(), "until the pause has come");
    s.playback.set_state(PlayState::Paused);
    assert!(s.needle_off());
    s.turn_record();
    assert_eq!((title(&s), s.queue.pos, s.needle_off()), (format!("A-{side}").as_str(), side, false));
    s.turn_record();
    assert_eq!(title(&s), "A-0", "after the last side comes the first");
    // Play puts the needle back where it was.
    s.playback.set_state(PlayState::Paused);
    s.rest_needle();
    s.play();
    assert!(!s.needle_off());
}

#[test]
fn a_playback_resumed_from_the_last_run_takes_the_needle_too() {
    let mut s = by_hand(|_| {});
    s.starting = None;
    s.playback.set_state(PlayState::Paused);
    s.resume = Some(crate::state::resume::Pending::default());
    s.needle_down(0, 90.0);
    assert_eq!((title(&s), s.playback.position_now().round(), s.resume.is_some()), ("A-0", 90.0, false), "and plays");
    s.resume = Some(crate::state::resume::Pending::default());
    s.needle_down(2, 10.0);
    assert_eq!((title(&s), s.playback.position_now().round(), s.resume.is_some()), ("A-2", 10.0, false));
}
