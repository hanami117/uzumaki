use super::*;

const AB: [(u64, usize); 2] = [(1, 0), (1, 1)];

fn groove(side: (u64, usize), at: f64, rate: f64) -> Heard {
    Heard { needle: Needle::Groove { side, at, secs: 200.0, rate }, gain: 1.0, crackle: false }
}

fn up() -> Heard {
    Heard { gain: 1.0, ..Heard::default() }
}

fn after(t: Instant, secs: f64) -> Instant {
    t + Duration::from_secs_f64(secs)
}

#[test]
fn the_needle_lands_on_play_on_another_side_and_when_put_down_again() {
    let (mut d, t) = (Director::default(), Instant::now());
    assert!(!d.see(t, up()));
    assert!(d.see(after(t, 1.0), groove(AB[0], 0.0, 0.0)), "Play");
    assert!(!d.see(after(t, 2.0), groove(AB[0], 0.0, 1.0)), "the music starts");
    assert!(!d.see(after(t, 202.0), groove(AB[0], 0.0, 1.0)), "the next song");
    assert!(!d.see(after(t, 203.0), up()), "Pause");
    assert!(d.see(after(t, 205.0), groove(AB[0], 1.0, 1.0)), "and Play");
    assert!(!d.see(after(t, 206.0), up()));
    assert!(!d.see(after(t, 206.1), groove(AB[0], 1.0, 1.0)), "a player's hiccup isn't a landing");
    assert!(d.see(after(t, 210.0), groove(AB[1], 0.0, 1.0)), "turned over while it plays on");
    assert!(!d.see(after(t, 300.0), Heard { needle: Needle::RunOut, ..up() }));
    assert!(d.see(after(t, 305.0), groove(AB[1], 0.0, 0.0)), "from the run-out to the start of the side");
}

#[test]
fn the_groove_is_heard_between_songs_and_until_the_music_comes() {
    let (mut d, t) = (Director::default(), Instant::now());
    d.see(t, up());
    assert_eq!(d.levels(t), (0.0, 0.0));
    assert!(!d.audible(t), "no output is open for a needle that is up");
    d.see(t, groove(AB[0], 0.0, 0.0));
    assert!(d.audible(t));
    assert_eq!(d.levels(after(t, 5.0)).0, 1.0, "loading");
    assert_eq!(d.levels(after(t, 13.0)).0, 0.0, "not for ever");
    let t = after(t, 20.0);
    d.see(t, groove(AB[0], 0.0, 1.0));
    let at = |d: &Director, secs: f64| d.levels(after(t, secs)).0;
    assert_eq!(at(&d, 0.5), 1.0);
    assert_eq!((at(&d, 2.5), at(&d, 100.0), at(&d, 197.0)), (0.0, 0.0, 0.0), "under the music there is none");
    assert!(at(&d, 199.0) > 0.4 && at(&d, 199.8) == 1.0);
    assert!(d.next(after(t, 100.0)) >= Duration::from_secs(1) && d.next(after(t, 197.2)) < Duration::from_millis(1100), "it wakes up in time");

    d.see(after(t, 50.0), Heard { crackle: true, ..groove(AB[0], 50.0, 1.0) });
    assert_eq!(d.levels(after(t, 51.0)), (0.0, 1.0));
    d.see(after(t, 60.0), up());
    assert_eq!(d.levels(after(t, 60.0)), (0.0, 0.0), "lifted");
    // Put down in the middle of a song.
    d.see(after(t, 70.0), groove(AB[0], 100.0, 1.0));
    assert_eq!(d.levels(after(t, 70.5)).0, 1.0);
    assert_eq!(d.levels(after(t, 73.0)).0, 0.0);
}

#[test]
fn the_volume_can_be_tried_with_the_needle_up() {
    let (mut d, t) = (Director::default(), Instant::now());
    d.see(t, Heard { gain: 0.0, ..up() });
    d.sample(after(t, 1.0), 0.5);
    assert!(d.audible(after(t, 1.0)) && d.levels(after(t, 1.5)).0 == 1.0);
    assert!(!d.audible(after(t, 4.0)));
    assert_eq!((loudness(0.0), loudness(0.5), loudness(1.0)), (0.0, 1.0, 4.0));
}

#[test]
fn a_song_that_goes_on_is_no_news() {
    let a = groove(AB[0], 10.0, 1.0);
    let s = Duration::from_secs;
    assert!(a.goes_on(&groove(AB[0], 15.02, 1.0), s(5)));
    assert!(!a.goes_on(&groove(AB[0], 40.0, 1.0), s(5)), "moved");
    assert!(!a.goes_on(&groove(AB[0], 15.0, 0.0), s(5)));
    assert!(!a.goes_on(&Heard { gain: 0.5, ..groove(AB[0], 15.0, 1.0) }, s(5)));
    assert!(up().goes_on(&up(), s(5)) && !up().goes_on(&a, s(5)));
}

// ---- the sound ------------------------------------------------------------------------------

/// `secs` of what is heard with the dials as `set` leaves them, left and right.
fn hear(s: &mut Surface, secs: f32) -> Vec<[f32; 2]> {
    (0..(secs * RATE as f32) as usize).map(|_| [s.next().unwrap(), s.next().unwrap()]).collect()
}

fn surface(set: impl FnOnce(&Dials)) -> Surface {
    let dials = Arc::new(Dials::default());
    dials.gain.set(1.0);
    let s = Surface::new(dials.clone(), 7);
    set(&dials);
    s
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

fn peak(v: &[[f32; 2]]) -> f32 {
    db(v.iter().flatten().fold(0.0f32, |a, x| a.max(x.abs())))
}

/// The level of the quieter half of the 10 ms pieces: the noise without the clicks.
fn noise(v: &[[f32; 2]]) -> f32 {
    let mut p: Vec<f32> = v.chunks(480).map(|c| c.iter().map(|x| x[0] * x[0]).sum::<f32>() / c.len() as f32).collect();
    p.sort_by(f32::total_cmp);
    db(p[p.len() / 4].sqrt())
}

/// Times (seconds) something louder than `over` starts, at least 0.5 s apart.
fn starts(v: &[[f32; 2]], over: f32) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    for (i, x) in v.iter().enumerate() {
        let t = i as f32 / RATE as f32;
        if x[0].abs().max(x[1].abs()) > over && out.last().is_none_or(|l| t - l > 0.5) {
            out.push(t);
        }
    }
    out
}

#[test]
fn nothing_is_heard_with_the_needle_up() {
    assert!(hear(&mut surface(|_| ()), 2.0).iter().flatten().all(|x| *x == 0.0));
}

#[test]
fn the_groove_is_faint() {
    let mut s = surface(|d| d.groove.set(1.0));
    let v = hear(&mut s, 20.0);
    let (noise, peak) = (noise(&v), peak(&v));
    println!("groove: noise {noise:.1} dB, peak {peak:.1} dB");
    assert!((-56.0..-46.0).contains(&noise), "{noise}");
    assert!((-36.0..-20.0).contains(&peak), "{peak}");
    let mean = v.iter().map(|x| x[0]).sum::<f32>() / v.len() as f32;
    assert!(mean.abs() < 1e-3);
    // Lifted: silent within a moment.
    s.dials.groove.set(0.0);
    hear(&mut s, 0.8);
    assert!(hear(&mut s, 1.0).iter().flatten().all(|x| x.abs() < 1e-6));
}

#[test]
fn the_needle_lands_softly() {
    let v = hear(&mut surface(|d| { d.lands.fetch_add(1, Ordering::Release); }), 2.0);
    let peak = peak(&v);
    println!("landing: peak {peak:.1} dB");
    assert!((-20.0..-12.0).contains(&peak), "{peak}");
    let loudest = v.iter().position(|x| db(x[0].abs()) > peak - 1.0).unwrap();
    assert!(loudest < 48 * 40, "at once: {loudest}");
    assert!(self::peak(&v[48 * 600..]) < -45.0, "and short");
    // No step in the samples that would click.
    assert!(v.windows(2).all(|w| (w[0][0] - w[1][0]).abs() < 0.08));
}

#[test]
fn the_run_out_groove_ticks_once_a_turn_and_fades() {
    let mut s = surface(|d| d.run_out.store(1, Ordering::Release));
    let v = hear(&mut s, RUN_OUT.as_secs_f32() + 2.0);
    let ticks = starts(&v, 0.05);
    println!("run-out: ticks at {ticks:?}, peak {:.1} dB", peak(&v));
    assert!(ticks.len() >= 4);
    for t in &ticks {
        let turns = (t + TURN / 2.0) / TURN;
        assert!((turns - turns.round()).abs() < 0.02, "{t}");
    }
    assert!((-28.0..-14.0).contains(&peak(&v)));
    assert!(peak(&v[48_000 * 12..48_000 * 13]) < peak(&v[48_000..48_000 * 3]) - 6.0, "it fades");
    assert!(v[RUN_OUT.as_secs() as usize * 48_000..].iter().flatten().all(|x| x.abs() < 1e-3));
}

#[test]
fn it_never_comes_near_clipping() {
    let mut s = surface(|d| {
        d.gain.set(4.0);
        d.groove.set(1.0);
        d.crackle.set(1.0);
        d.lands.fetch_add(1, Ordering::Release);
    });
    let p = peak(&hear(&mut s, 30.0));
    println!("as loud as it goes: peak {p:.1} dB");
    assert!(p < -1.5, "{p}");
}

// ---- the output -----------------------------------------------------------------------------

/// An output without a device; counts how often it was opened and closed.
#[derive(Clone, Default)]
struct Counted {
    opened: Arc<AtomicU32>,
    closed: Arc<AtomicU32>,
    moved: Arc<AtomicU32>,
}

impl Output for Counted {
    fn sink(&mut self) -> Result<Sink, String> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        self.moved.store(0, Ordering::SeqCst);
        Ok(Sink::new().0)
    }
    fn close(&mut self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
    fn moved(&mut self) -> bool {
        self.moved.load(Ordering::SeqCst) != 0
    }
}

#[test]
fn the_output_is_open_only_while_the_needle_is_down() {
    let out = Counted::default();
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn({ let out = out.clone(); move || run(rx, out) });
    let count = || (out.opened.load(Ordering::SeqCst), out.closed.load(Ordering::SeqCst));
    let until = |want: (u32, u32)| {
        let t = Instant::now();
        while count() != want {
            assert!(t.elapsed() < Duration::from_secs(10), "{:?} for {want:?}", count());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    tx.send(Cmd::Now(up())).unwrap();
    tx.send(Cmd::Now(Heard { gain: 0.0, ..groove(AB[0], 0.0, 1.0) })).unwrap(); // on a speaker, say
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(count(), (0, 0));
    tx.send(Cmd::Now(groove(AB[0], 0.0, 1.0))).unwrap();
    until((1, 0));
    tx.send(Cmd::Now(up())).unwrap();
    until((1, 1));
    tx.send(Cmd::Sample(1.0)).unwrap();
    until((2, 1));
    until((2, 2));
    drop(tx);
    thread.join().unwrap();
}

/// The real sound card, too quiet to be heard: `cargo test needle_sound -- --ignored the_sound_card`.
#[test]
#[ignore]
fn the_sound_card_takes_it() {
    let mut out = DeviceOutput::default();
    let sink = out.sink().expect("an output");
    let dials = Arc::new(Dials::default());
    dials.gain.set(1e-5);
    dials.groove.set(1.0);
    sink.append(Surface::new(dials, 1));
    std::thread::sleep(Duration::from_millis(1500));
    let played = sink.get_pos();
    println!("played {played:?}");
    assert!(played > Duration::from_millis(1000));
    drop(sink);
    out.close();
}

/// Writes what a side sounds like without its music, to listen to:
/// `NEEDLE_WAV=/tmp/needle.wav cargo test -p uzumaki needle_sound -- --ignored a_recording`.
#[test]
#[ignore]
fn a_recording() {
    let Ok(path) = std::env::var("NEEDLE_WAV") else { return };
    let mut s = surface(|d| {
        d.groove.set(1.0);
        d.lands.fetch_add(1, Ordering::Release);
    });
    let mut v = hear(&mut s, 5.0);
    s.dials.groove.set(0.0);
    s.dials.run_out.store(1, Ordering::Release);
    v.extend(hear(&mut s, RUN_OUT.as_secs_f32()));
    let data: Vec<u8> = v.iter().flatten().flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 4).to_le_bytes());
    out.extend(b"\x04\0\x10\0data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    std::fs::write(path, out).unwrap();
}
