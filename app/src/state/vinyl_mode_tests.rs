use super::*;
use crate::bridge::Event;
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
    assert_eq!(s.songs_owned(&whole), Some(3));
    assert_eq!(s.songs_owned(&album("78", "B", 10)), None, "another album");
    assert!(!s.sent.borrow().iter().any(|r| r.starts_with("POST") || r.contains("library?ids")), "only read: {:?}", s.sent.borrow());
    s.settings.vinyl_mode = false;
    assert_eq!(s.songs_owned(&whole), None);
    s.settings.vinyl_mode = true;
    // Once something is added the count may be wrong: gone until the library's album is read again.
    s.apply_msg(Msg::AddedToLibrary { what: "“A”".into(), result: Err("offline".into()) });
    assert_eq!(s.songs_owned(&whole), Some(3));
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
