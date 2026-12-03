//! The listening history: time actually played, kept on this computer only. Shared by the app
//! (which writes it, `app/src/listening.rs`, and draws the Stats page and the yearly recap from
//! it) and `uzu stats` (which only reads it).
//!
//! **Where:** `$XDG_DATA_HOME/uzumaki/listening/` (else `~/.local/share/uzumaki/listening/`; on
//! Windows `%APPDATA%\Uzumaki\Data\listening`), one file per local month: `2026-11.jsonl`.
//! Nothing here is ever sent anywhere.
//!
//! **Format:** one JSON object per line, a *segment* of one song heard without a break:
//!
//! ```text
//! {"v":1,"t":1764500000,"s":184.2,"p":1,"src":"apple","id":"i.abc","cid":"1440857781",
//!  "ti":"Song","ar":"Artist","al":"Album","dur":215.0,"art":"https://…/{w}x{h}bb.jpg","bg":"1d2a3b"}
//! ```
//!
//! - `v` the format version (lines of a newer version are skipped), `t` when the segment began
//!   (Unix seconds), `s` the seconds heard in it;
//! - `p` is 1 on the segment in which the song's *play* counted: 30 s heard, or half the song
//!   when that is shorter ([`play_threshold`]). Plays are the sum of `p`, time the sum of `s`;
//! - the song as it was then: ids, title, artist, album, length, cover link and Apple's colour
//!   for it, so the history reads without the library.
//!
//! A segment ends on a song change, a pause, at quit and at every quarter hour, so each one sits
//! inside one local hour in every time zone (the listening clock adds whole segments to their
//! hour) and a crash loses at most a quarter of an hour.
//!
//! **Safety:** lines are appended, one `write` each. A file whose last line was cut off (a crash
//! mid-write) gets a newline before the next one, and readers skip every line that doesn't
//! parse. Clearing the history deletes the folder.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The format version this code writes and the newest it reads.
pub const VERSION: u32 = 1;

/// Seconds that make a play (or half the song, if that is shorter).
pub const PLAY_SECS: f64 = 30.0;

/// Seconds a play must reach to count: [`PLAY_SECS`], or half of a shorter song.
pub fn play_threshold(duration: f64) -> f64 {
    if duration > 0.0 { PLAY_SECS.min(duration / 2.0) } else { PLAY_SECS }
}

fn one() -> u32 {
    1
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_zero_f(v: &f64) -> bool {
    *v == 0.0
}

/// One line of the log (see the module text for the fields).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default = "one")]
    pub v: u32,
    pub t: i64,
    pub s: f64,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub p: u8,
    /// `apple`, `local` (a file) or `subsonic` (`models::Song::source`). Nothing reads it: the
    /// sums count every source alike.
    #[serde(default)]
    pub src: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default)]
    pub ti: String,
    #[serde(default)]
    pub ar: String,
    #[serde(default)]
    pub al: String,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub dur: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
}

impl Record {
    /// The song's identity across ids: the catalog id when known, else its own.
    pub fn song_key(&self) -> &str {
        self.cid.as_deref().unwrap_or(&self.id)
    }

    /// One line of JSON with its newline, `s` to a tenth of a second.
    pub fn line(&self) -> String {
        let mut r = self.clone();
        r.v = VERSION;
        r.s = (r.s * 10.0).round() / 10.0;
        let mut l = serde_json::to_string(&r).unwrap_or_default();
        l.push('\n');
        l
    }
}

// ---------------------------------------------------------------- files

/// The history's folder (see the module text).
pub fn dir() -> PathBuf {
    #[cfg(windows)]
    return crate::paths::dir(crate::paths::Kind::Data).join("listening");
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(std::env::temp_dir);
        base.join("uzumaki").join("listening")
    }
}

/// `2026-11.jsonl`: the file of the local month `t` falls in.
pub fn file_name(t: i64, tz: &dyn Fn(i64) -> Local) -> String {
    let l = tz(t);
    format!("{:04}-{:02}.jsonl", l.year, l.month)
}

/// Appends `records` to their months' files in `dir` (made, private, if missing).
pub fn append(dir: &Path, records: &[Record], tz: &dyn Fn(i64) -> Local) -> std::io::Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    make_dir(dir)?;
    let mut by_file: Vec<(String, String)> = Vec::new();
    for r in records {
        let name = file_name(r.t, tz);
        match by_file.iter_mut().find(|(n, _)| *n == name) {
            Some((_, text)) => text.push_str(&r.line()),
            None => by_file.push((name, r.line())),
        }
    }
    for (name, text) in by_file {
        append_text(&dir.join(name), &text)?;
    }
    Ok(())
}

fn make_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// One `write` of `text` at the end of `path`, after a newline if the file's last line was cut off.
fn append_text(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().read(true).append(true).create(true).open(path)?;
    let mut buf = String::with_capacity(text.len() + 1);
    if f.metadata()?.len() > 0 {
        f.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        f.read_exact(&mut last)?;
        if last[0] != b'\n' {
            buf.push('\n');
        }
    }
    buf.push_str(text);
    f.write_all(buf.as_bytes())
}

/// Every record in `dir`, oldest month first. Lines that don't parse, of a newer version or with
/// no time are skipped (the count is returned too). A missing folder is an empty history.
pub fn read(dir: &Path) -> (Vec<Record>, usize) {
    let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| is_month_file(p)).collect(),
        Err(_) => return (Vec::new(), 0),
    };
    files.sort();
    let (mut out, mut bad) = (Vec::new(), 0);
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else { continue };
        bad += parse_into(&bytes, &mut out);
    }
    (out, bad)
}

/// The records of one file's bytes into `out`; returns how many lines were skipped.
pub fn parse_into(bytes: &[u8], out: &mut Vec<Record>) -> usize {
    let mut bad = 0;
    for line in bytes.split(|b| *b == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Record>(line) {
            Ok(r) if r.v <= VERSION && r.s.is_finite() && r.s > 0.0 && r.t > 0 => out.push(r),
            _ => bad += 1,
        }
    }
    bad
}

fn is_month_file(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(stem) = name.strip_suffix(".jsonl") else { return false };
    let b = stem.as_bytes();
    b.len() == 7 && b[4] == b'-' && b.iter().enumerate().all(|(i, c)| i == 4 || c.is_ascii_digit())
}

/// Deletes the history (the whole folder).
pub fn clear(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- local time

/// A moment in local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    /// Local days since 1970-01-01 (for streaks and "the last 7 days").
    pub days: i64,
    /// Seconds east of UTC at that moment.
    pub offset: i64,
}

/// `t` at a fixed offset from UTC (seconds east). Tests use it; [`local`] falls back to UTC.
pub fn at_offset(t: i64, offset: i64) -> Local {
    let l = t + offset;
    let days = l.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Local { year, month, day, hour: (l.rem_euclid(86_400) / 3600) as u32, days, offset }
}

/// `t` in the computer's time zone.
pub fn local(t: i64) -> Local {
    local_offset(t).map_or_else(|| at_offset(t, 0), |off| at_offset(t, off))
}

#[cfg(unix)]
fn local_offset(t: i64) -> Option<i64> {
    let tt = libc::time_t::try_from(t).ok()?;
    // SAFETY: localtime_r fills the zeroed `tm` we own; it reads `tt` only.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&tt, &mut tm) }.is_null() {
        return None;
    }
    Some(tm.tm_gmtoff as i64)
}

#[cfg(windows)]
fn local_offset(t: i64) -> Option<i64> {
    let tt = libc::time_t::try_from(t).ok()?;
    // SAFETY: localtime_s fills the zeroed `tm` we own; it reads `tt` only.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_s(&mut tm, &tt) } != 0 {
        return None;
    }
    let days = days_from_civil(tm.tm_year as i64 + 1900, tm.tm_mon as i64 + 1, tm.tm_mday as i64);
    let local = days * 86_400 + tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64;
    Some(local - t)
}

#[cfg(not(any(unix, windows)))]
fn local_offset(_t: i64) -> Option<i64> {
    None
}

/// Days since 1970-01-01 of a calendar date (Howard Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The calendar date of a day number (Hinnant's `civil_from_days`).
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
    (y, m, d)
}

pub const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// "Jan" … "Dec".
pub fn month_short(m: u32) -> &'static str {
    &MONTHS[(m.clamp(1, 12) - 1) as usize][..3]
}

// ---------------------------------------------------------------- aggregation

/// Which stretch of the history a summary covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Period {
    /// Today and the six days before.
    Week,
    /// This calendar month.
    #[default]
    Month,
    /// This calendar year.
    Year,
    All,
    /// A whole calendar year (the recap).
    YearOf(i32),
}

impl Period {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "week" | "w" | "7" => Some(Period::Week),
            "month" | "m" => Some(Period::Month),
            "year" | "y" => Some(Period::Year),
            "all" | "a" | "ever" => Some(Period::All),
            y => y.parse::<i32>().ok().filter(|y| (1970..=9999).contains(y)).map(Period::YearOf),
        }
    }

    /// "Last 7 days", "This month", …
    pub fn title(self) -> String {
        match self {
            Period::Week => "Last 7 days".into(),
            Period::Month => "This month".into(),
            Period::Year => "This year".into(),
            Period::All => "All time".into(),
            Period::YearOf(y) => y.to_string(),
        }
    }

    /// Whether a moment at local `l` is in the period, as seen at local `now`.
    pub fn contains(self, l: &Local, now: &Local) -> bool {
        match self {
            Period::Week => l.days <= now.days && l.days > now.days - 7,
            Period::Month => l.year == now.year && l.month == now.month,
            Period::Year => l.year == now.year,
            Period::All => true,
            Period::YearOf(y) => l.year == y,
        }
    }
}

/// A song, artist or album in a top list.
#[derive(Clone, Debug, PartialEq)]
pub struct Ranked {
    pub key: String,
    pub title: String,
    /// The artist (songs, albums), or how many songs were heard (artists).
    pub sub: String,
    /// Cover link (an artist takes their most heard song's), and Apple's colour for it.
    pub art: Option<String>,
    pub bg: Option<String>,
    pub secs: f64,
    pub plays: u32,
    /// The song's id (songs only), to play it.
    pub id: Option<String>,
}

/// What the Stats page, the recap and `uzu stats` show for one period.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub period: Period,
    pub secs: f64,
    pub plays: u32,
    pub songs: Vec<Ranked>,
    pub artists: Vec<Ranked>,
    pub albums: Vec<Ranked>,
    /// Seconds per local hour of the day.
    pub clock: [f64; 24],
    /// Months of the chart, oldest first: (year, month, seconds). The 12 months up to now, or a
    /// recap year's January to December.
    pub months: Vec<(i32, u32, f64)>,
    /// Days with at least [`DAY_SECS`] of listening in the period.
    pub days: u32,
    /// The longest run of such days inside the period.
    pub longest: u32,
    /// The run going on now (ending today, or yesterday if nothing yet today), over the whole history.
    pub current: u32,
    /// The longest run in the whole history.
    pub record: u32,
    /// Different songs and artists heard in the period.
    pub distinct_songs: u32,
    pub distinct_artists: u32,
}

/// Seconds of listening that make a day count for streaks.
pub const DAY_SECS: f64 = 60.0;

/// How many entries each top list keeps.
pub const TOP: usize = 50;

#[derive(Default)]
struct Acc {
    secs: f64,
    plays: u32,
    /// Index of the newest record (its texts are the ones shown).
    last: usize,
    /// Index of the newest record with a cover (its cover is the one shown): a play of a file
    /// without one, or of a Subsonic song without `coverArt`, doesn't blank the tile.
    pic: Option<usize>,
    /// For artists: songs heard, and the most heard song's (has a cover, secs, record index);
    /// a song with a cover goes before one without.
    songs: u32,
    best: (bool, f64, usize),
}

impl Acc {
    /// The record whose cover stands for this entry.
    fn cover(&self) -> usize {
        self.pic.unwrap_or(self.last)
    }
}

fn fold_key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// `tz`, asked once per hour of Unix time (the offset is the same within one): a year of
/// history is tens of thousands of segments, and the system's `localtime` is not free.
fn hourly(tz: &dyn Fn(i64) -> Local) -> impl FnMut(i64) -> Local + '_ {
    let mut offsets: HashMap<i64, i64> = HashMap::new();
    move |t| {
        let hour = t.div_euclid(3600);
        let off = *offsets.entry(hour).or_insert_with(|| tz(hour * 3600).offset);
        at_offset(t, off)
    }
}

/// Sums `records` for `period` as seen at `now` (Unix seconds), in time zone `tz`.
pub fn summarize(records: &[Record], period: Period, now: i64, tz: &dyn Fn(i64) -> Local) -> Summary {
    let today = tz(now);
    let mut local_of = hourly(tz);
    let mut sum = Summary {
        period,
        secs: 0.0,
        plays: 0,
        songs: Vec::new(),
        artists: Vec::new(),
        albums: Vec::new(),
        clock: [0.0; 24],
        months: Vec::new(),
        days: 0,
        longest: 0,
        current: 0,
        record: 0,
        distinct_songs: 0,
        distinct_artists: 0,
    };
    let mut songs: HashMap<&str, Acc> = HashMap::new();
    let mut artists: HashMap<String, Acc> = HashMap::new();
    let mut artist_songs: HashMap<String, std::collections::HashSet<&str>> = HashMap::new();
    let mut albums: HashMap<(String, String), Acc> = HashMap::new();
    let mut all_days: HashMap<i64, f64> = HashMap::new();
    let mut period_days: HashMap<i64, f64> = HashMap::new();
    let mut month_secs: HashMap<(i32, u32), f64> = HashMap::new();
    for (i, r) in records.iter().enumerate() {
        let l = local_of(r.t);
        *all_days.entry(l.days).or_default() += r.s;
        *month_secs.entry((l.year, l.month)).or_default() += r.s;
        if !period.contains(&l, &today) {
            continue;
        }
        sum.secs += r.s;
        sum.plays += u32::from(r.p);
        sum.clock[l.hour.min(23) as usize] += r.s;
        *period_days.entry(l.days).or_default() += r.s;
        let add = |a: &mut Acc| {
            a.secs += r.s;
            a.plays += u32::from(r.p);
            a.last = i;
            if r.art.is_some() {
                a.pic = Some(i);
            }
        };
        let s = songs.entry(r.song_key()).or_default();
        add(s);
        if !r.ar.trim().is_empty() {
            let k = fold_key(&r.ar);
            artist_songs.entry(k.clone()).or_default().insert(r.song_key());
            add(artists.entry(k).or_default());
        }
        if !r.al.trim().is_empty() {
            add(albums.entry((fold_key(&r.al), fold_key(&r.ar))).or_default());
        }
    }
    // An artist's tile: the cover of their most heard song in the period (with a cover).
    for (k, a) in artists.iter_mut() {
        let set = &artist_songs[k];
        a.songs = set.len() as u32;
        for key in set {
            let s = &songs[key];
            let cand = (s.pic.is_some(), s.secs, s.cover());
            if (cand.0, cand.1) > (a.best.0, a.best.1) {
                a.best = cand;
            }
        }
    }
    sum.distinct_songs = songs.len() as u32;
    sum.distinct_artists = artists.len() as u32;
    let rank = |mut v: Vec<Ranked>| {
        v.sort_by(|a, b| b.secs.total_cmp(&a.secs).then(b.plays.cmp(&a.plays)).then_with(|| a.title.cmp(&b.title)));
        v.truncate(TOP);
        v
    };
    sum.songs = rank(
        songs
            .iter()
            .map(|(k, a)| {
                let (r, c) = (&records[a.last], &records[a.cover()]);
                Ranked { key: (*k).to_string(), title: r.ti.clone(), sub: r.ar.clone(), art: c.art.clone(), bg: c.bg.clone(), secs: a.secs, plays: a.plays, id: Some(r.id.clone()) }
            })
            .collect(),
    );
    sum.artists = rank(
        artists
            .iter()
            .map(|(k, a)| {
                let (r, cover) = (&records[a.last], &records[a.best.2]);
                let sub = if a.songs == 1 { "1 song".to_string() } else { format!("{} songs", a.songs) };
                Ranked { key: k.clone(), title: r.ar.clone(), sub, art: cover.art.clone(), bg: cover.bg.clone(), secs: a.secs, plays: a.plays, id: None }
            })
            .collect(),
    );
    sum.albums = rank(
        albums
            .iter()
            .map(|((al, ar), a)| {
                let (r, c) = (&records[a.last], &records[a.cover()]);
                Ranked { key: format!("{al}\u{1}{ar}"), title: r.al.clone(), sub: r.ar.clone(), art: c.art.clone(), bg: c.bg.clone(), secs: a.secs, plays: a.plays, id: None }
            })
            .collect(),
    );
    // Months: a recap year's twelve, else the twelve up to this one.
    let (mut y, mut m) = match period {
        Period::YearOf(y) => (y, 1),
        _ => {
            let (mut y, mut m) = (today.year, today.month as i32 - 11);
            if m < 1 {
                m += 12;
                y -= 1;
            }
            (y, m as u32)
        }
    };
    for _ in 0..12 {
        sum.months.push((y, m, month_secs.get(&(y, m)).copied().unwrap_or(0.0)));
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    let counted = |d: &HashMap<i64, f64>| {
        let mut v: Vec<i64> = d.iter().filter(|(_, s)| **s >= DAY_SECS).map(|(k, _)| *k).collect();
        v.sort_unstable();
        v
    };
    let pdays = counted(&period_days);
    sum.days = pdays.len() as u32;
    sum.longest = longest_run(&pdays);
    let adays = counted(&all_days);
    sum.record = longest_run(&adays);
    sum.current = current_run(&adays, today.days);
    sum
}

/// The longest run of consecutive days in sorted `days`.
fn longest_run(days: &[i64]) -> u32 {
    let (mut best, mut run) = (0u32, 0u32);
    for (i, d) in days.iter().enumerate() {
        run = if i > 0 && days[i - 1] + 1 == *d { run + 1 } else { 1 };
        best = best.max(run);
    }
    best
}

/// The run of consecutive days ending today, or yesterday when today has none yet.
fn current_run(days: &[i64], today: i64) -> u32 {
    let mut end = match days.last() {
        Some(&d) if d == today || d == today - 1 => d,
        _ => return 0,
    };
    let mut run = 0;
    for d in days.iter().rev() {
        if *d == end {
            run += 1;
            end -= 1;
        } else {
            break;
        }
    }
    run
}

/// The years a recap can be shown for: past years with a play, and this one from December 1.
pub fn recap_years(records: &[Record], now: i64, tz: &dyn Fn(i64) -> Local) -> Vec<i32> {
    let today = tz(now);
    let mut local_of = hourly(tz);
    let mut years: Vec<i32> = records.iter().filter(|r| r.p > 0).map(|r| local_of(r.t).year).collect();
    years.sort_unstable();
    years.dedup();
    years.retain(|y| *y < today.year || (*y == today.year && today.month == 12));
    years
}

// ---------------------------------------------------------------- text

/// "38 h 12 min", "12 min", "under a minute".
pub fn fmt_hm(secs: f64) -> String {
    let m = (secs / 60.0).floor() as u64;
    match m {
        0 if secs > 0.0 => "under a minute".into(),
        0 => "0 min".into(),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

/// "1 play", "12 plays".
pub fn fmt_plays(n: u32) -> String {
    if n == 1 { "1 play".into() } else { format!("{} plays", group(n)) }
}

/// "1 day", "12 days".
pub fn fmt_days(n: u32) -> String {
    if n == 1 { "1 day".into() } else { format!("{n} days") }
}

/// 1204 → "1,204".
pub fn group(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "in November", "in the last 7 days", "in 2026", "in all"…: what the headline's time covers.
pub fn period_phrase(period: Period, now: &Local) -> String {
    match period {
        Period::Week => "in the last 7 days".into(),
        Period::Month => format!("in {}", MONTHS[(now.month.clamp(1, 12) - 1) as usize]),
        Period::Year => format!("in {}", now.year),
        Period::All => "since you started".into(),
        Period::YearOf(y) => format!("in {y}"),
    }
}

/// `uzu stats`: the summary as text, `n` entries per list.
pub fn report(sum: &Summary, now: &Local, n: usize) -> String {
    use std::fmt::Write as _;
    let mut o = String::new();
    let _ = writeln!(o, "Listening, {}", sum.period.title().to_lowercase());
    if sum.secs <= 0.0 {
        let _ = writeln!(o, "  Nothing yet. Uzumaki counts the time songs actually play, from this version on.");
        return o;
    }
    let _ = writeln!(o, "  {} {}, {}", fmt_hm(sum.secs), period_phrase(sum.period, now), fmt_plays(sum.plays));
    let _ = writeln!(o, "  Streak: {} (record {})", fmt_days(sum.current), fmt_days(sum.record));
    let list = |o: &mut String, head: &str, v: &[Ranked], sub: bool| {
        if v.is_empty() {
            return;
        }
        let _ = writeln!(o, "\n{head}");
        for (i, r) in v.iter().take(n).enumerate() {
            let name = if sub && !r.sub.is_empty() { format!("{} \u{2014} {}", r.title, r.sub) } else { r.title.clone() };
            let _ = writeln!(o, "  {:>2}. {:<52} {:>14}  {}", i + 1, clip(&name, 52), fmt_hm(r.secs), fmt_plays(r.plays));
        }
    };
    list(&mut o, "Top songs", &sum.songs, true);
    list(&mut o, "Top artists", &sum.artists, false);
    list(&mut o, "Top albums", &sum.albums, true);
    let peak = sum.clock.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(h, _)| h);
    let _ = writeln!(o, "\nMost listening around {peak:02}:00");
    o
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).chain(std::iter::once('\u{2026}')).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(t: i64) -> Local {
        at_offset(t, 0)
    }

    /// 2026-11-30 12:00 UTC.
    const NOW: i64 = 1_796_040_000;

    fn rec(t: i64, s: f64, p: u8, id: &str, ar: &str, al: &str) -> Record {
        Record { v: 1, t, s, p, src: "apple".into(), id: id.into(), cid: None, ti: format!("Song {id}"), ar: ar.into(), al: al.into(), dur: 200.0, art: None, bg: None }
    }

    #[test]
    fn civil_dates_round_trip() {
        for d in [-1, 0, 59, 365, 10_957, 20_422, 20_787] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y as i64, m as i64, dd as i64), d);
        }
        let l = utc(NOW);
        assert_eq!((l.year, l.month, l.day, l.hour), (2026, 11, 30, 12));
        // An hour east of UTC, 23:30 UTC on the 30th is already December 1.
        let l = at_offset(NOW + 11 * 3600 + 1800, 3600);
        assert_eq!((l.year, l.month, l.day, l.hour), (2026, 12, 1, 0));
    }

    #[test]
    fn the_play_threshold_is_30_s_or_half_a_short_song() {
        assert_eq!(play_threshold(240.0), 30.0);
        assert_eq!(play_threshold(40.0), 20.0);
        assert_eq!(play_threshold(0.0), 30.0);
    }

    #[test]
    fn lines_are_compact_and_read_back() {
        let r = rec(NOW, 184.25, 1, "1440857781", "A", "B");
        let l = r.line();
        assert!(l.ends_with('\n'));
        assert!(!l.contains("cid") && !l.contains("art"), "{l}");
        let mut out = Vec::new();
        assert_eq!(parse_into(l.as_bytes(), &mut out), 0);
        assert_eq!(out[0].s, 184.3);
        assert_eq!(out[0].p, 1);
    }

    #[test]
    fn bad_lines_are_skipped_and_the_rest_kept() {
        let good = rec(NOW, 10.0, 0, "a", "A", "B").line();
        let newer = good.replace("\"v\":1", "\"v\":9");
        let text = format!("{good}{{\"t\":1,\"s\":\n{newer}not json\n\n{good}{}", &good[..good.len() / 2]);
        let mut out = Vec::new();
        assert_eq!(parse_into(text.as_bytes(), &mut out), 4);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn appends_go_to_their_month_and_mend_a_cut_line() {
        let dir = std::env::temp_dir().join(format!("uzu-listening-test-{}", std::process::id()));
        let _ = clear(&dir);
        // Late on 31 October and early on 1 November (UTC): two files.
        let oct = days_from_civil(2026, 10, 31) * 86_400 + 23 * 3600 + 59 * 60;
        let nov = oct + 120;
        append(&dir, &[rec(oct, 50.0, 1, "a", "A", "X"), rec(nov, 70.0, 1, "b", "A", "X")], &utc).unwrap();
        assert!(dir.join("2026-10.jsonl").is_file() && dir.join("2026-11.jsonl").is_file());
        // A crash cut the last line short: the next append starts a new line.
        let f = dir.join("2026-11.jsonl");
        let mut text = std::fs::read_to_string(&f).unwrap();
        text.truncate(text.len() - 8);
        std::fs::write(&f, &text).unwrap();
        append(&dir, &[rec(nov + 300, 30.0, 0, "c", "B", "Y")], &utc).unwrap();
        std::fs::write(dir.join("notes.txt"), "not a month").unwrap();
        let (got, bad) = read(&dir);
        assert_eq!(bad, 1);
        assert_eq!(got.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        clear(&dir).unwrap();
        assert!(!dir.exists());
        assert_eq!(read(&dir), (Vec::new(), 0));
    }

    #[test]
    fn summaries_add_time_and_plays_by_period() {
        let day = 86_400;
        let rs = vec![
            rec(NOW - 3600, 200.0, 1, "s1", "Alpha", "First"),
            rec(NOW - 7200, 200.0, 1, "s1", "Alpha", "First"),
            rec(NOW - 2 * day, 100.0, 1, "s2", "Beta", "Second"),
            rec(NOW - 2 * day + 600, 20.0, 0, "s3", "alpha ", "Third"),
            // Earlier this year, and last year.
            rec(NOW - 60 * day, 500.0, 1, "s2", "Beta", "Second"),
            rec(NOW - 400 * day, 900.0, 1, "s4", "Gamma", "Old"),
        ];
        let m = summarize(&rs, Period::Month, NOW, &utc);
        assert_eq!((m.secs, m.plays), (520.0, 3));
        assert_eq!(m.songs[0].key, "s1");
        assert_eq!((m.songs[0].secs, m.songs[0].plays), (400.0, 2));
        // "Alpha" and "alpha " are one artist, with two songs.
        assert_eq!(m.artists[0].title.to_lowercase().trim(), "alpha");
        assert_eq!((m.artists[0].secs, m.artists[0].sub.as_str()), (420.0, "2 songs"));
        assert_eq!(m.clock[11] + m.clock[10], 400.0);
        let w = summarize(&rs, Period::Week, NOW, &utc);
        assert_eq!(w.secs, 520.0);
        let y = summarize(&rs, Period::Year, NOW, &utc);
        assert_eq!(y.secs, 1020.0);
        assert_eq!(y.songs[0].key, "s2");
        let a = summarize(&rs, Period::All, NOW, &utc);
        assert_eq!(a.secs, 1920.0);
        assert_eq!(a.months.len(), 12);
        assert_eq!(a.months.last().map(|m| (m.0, m.1, m.2)), Some((2026, 11, 520.0)));
        let past = summarize(&rs, Period::YearOf(2025), NOW, &utc);
        assert_eq!(past.secs, 900.0);
        assert_eq!(past.months[0], (2025, 1, 0.0));
    }

    #[test]
    fn streaks_count_days_with_a_minute_of_listening() {
        let day = 86_400;
        let mut rs = Vec::new();
        // A 4-day run long ago, then the last 3 days but not today; a day with 30 s doesn't count.
        for d in [40, 39, 38, 37, 3, 2, 1] {
            rs.push(rec(NOW - d * day, 90.0, 1, "s", "A", "B"));
        }
        rs.push(rec(NOW - 5 * day, 30.0, 0, "s", "A", "B"));
        let s = summarize(&rs, Period::All, NOW, &utc);
        assert_eq!((s.current, s.record, s.longest, s.days), (3, 4, 4, 7));
        // Today counts too; two days ago alone is a broken streak.
        rs.push(rec(NOW, 90.0, 1, "s", "A", "B"));
        assert_eq!(summarize(&rs, Period::All, NOW, &utc).current, 4);
        assert_eq!(summarize(&[rec(NOW - 2 * day, 90.0, 1, "s", "A", "B")], Period::All, NOW, &utc).current, 0);
    }

    #[test]
    fn hours_and_days_follow_the_time_zone() {
        // India, UTC+5:30: 12:00 UTC is 17:30 there; 20:00 UTC is already the next day.
        let ist = |t: i64| at_offset(t, 19_800);
        let rs = vec![rec(NOW, 100.0, 1, "a", "A", "B"), rec(NOW + 8 * 3600, 100.0, 1, "a", "A", "B")];
        let s = summarize(&rs, Period::All, NOW, &ist);
        assert_eq!((s.clock[17], s.clock[1]), (100.0, 100.0));
        assert_eq!(s.days, 2);
        // A month boundary in local time: 31 Oct 20:00 UTC is 1 Nov 01:30 there.
        let oct31 = days_from_civil(2026, 10, 31) * 86_400 + 20 * 3600;
        assert_eq!(file_name(oct31, &ist), "2026-11.jsonl");
        assert_eq!(file_name(oct31, &utc), "2026-10.jsonl");
    }

    #[test]
    fn a_big_history_sums_quickly() {
        let rs: Vec<Record> = (0..40_000).map(|i| rec(NOW - i * 900, 200.0, 1, &format!("s{}", i % 500), &format!("A{}", i % 60), "B")).collect();
        let t = std::time::Instant::now();
        let s = summarize(&rs, Period::All, NOW, &local);
        assert_eq!(s.plays, 40_000);
        assert!(t.elapsed().as_millis() < 2_000, "{:?}", t.elapsed());
    }

    /// A play of `src` with its cover (`None`: a file without one, a Subsonic song without
    /// `coverArt`).
    #[allow(clippy::too_many_arguments)]
    fn src_rec(t: i64, s: f64, src: &str, id: &str, ti: &str, ar: &str, al: &str, art: Option<&str>) -> Record {
        let cid = (src == "apple").then(|| format!("c{id}"));
        Record { src: src.into(), cid, ti: ti.into(), art: art.map(Into::into), ..rec(t, s, 1, id, ar, al) }
    }

    #[test]
    fn every_source_counts_alike_in_the_sums_the_rankings_and_the_recap() {
        const APPLE_ART: &str = "https://is1-ssl.mzstatic.com/image/thumb/x/{w}x{h}bb.jpg";
        const FILE_ART: &str = "file:///home/u/.cache/uzumaki/local_art/0a1b.jpg";
        const NAVI_ART: &str = "subsonic-art:al-al1_x@{w}";
        let d = 86_400;
        // December 2026 (the recap of this year is open); oldest first, as in the log.
        let now = NOW + 2 * d;
        let rs = vec![
            src_rec(NOW - 9 * d, 200.0, "apple", "i.A1", "Apple Song", "Apple Artist", "Apple Album", Some(APPLE_ART)),
            src_rec(NOW - 8 * d, 200.0, "local", "file:///m/Lo/Disc/01.flac", "File Song", "Local Artist", "Local Album", Some(FILE_ART)),
            src_rec(NOW - 7 * d, 200.0, "subsonic", "subsonic:s1", "Navi Song", "Navi Artist", "Navi Album", Some(NAVI_ART)),
            src_rec(NOW - 6 * d, 200.0, "subsonic", "subsonic:s1", "Navi Song", "Navi Artist", "Navi Album", Some(NAVI_ART)),
            src_rec(NOW - 5 * d, 200.0, "local", "file:///m/Lo/Disc/01.flac", "File Song", "Local Artist", "Local Album", Some(FILE_ART)),
            src_rec(NOW - 4 * d, 200.0, "subsonic", "subsonic:s1", "Navi Song", "Navi Artist", "Navi Album", Some(NAVI_ART)),
            // The newest plays of the local album and of the Subsonic artist have no cover: the
            // tiles keep the one they had.
            src_rec(NOW - 3 * d, 100.0, "local", "file:///m/Lo/Disc/02.flac", "Bare Song", "Local Artist", "Local Album", None),
            src_rec(NOW - 2 * d, 100.0, "subsonic", "subsonic:s9", "Bare Navi", "Navi Artist", "Other Navi", None),
        ];
        for period in [Period::YearOf(2026), Period::Year, Period::All] {
            let sum = summarize(&rs, period, now, &utc);
            assert_eq!(sum.plays, 8, "{period:?}");
            assert_eq!(sum.secs, 1400.0);
            assert_eq!((sum.distinct_songs, sum.distinct_artists), (5, 3));
            let songs: Vec<_> = sum.songs.iter().map(|r| (r.title.as_str(), r.sub.as_str(), r.plays, r.art.as_deref(), r.id.as_deref())).collect();
            assert_eq!(
                songs,
                [
                    ("Navi Song", "Navi Artist", 3, Some(NAVI_ART), Some("subsonic:s1")),
                    ("File Song", "Local Artist", 2, Some(FILE_ART), Some("file:///m/Lo/Disc/01.flac")),
                    ("Apple Song", "Apple Artist", 1, Some(APPLE_ART), Some("i.A1")),
                    ("Bare Navi", "Navi Artist", 1, None, Some("subsonic:s9")),
                    ("Bare Song", "Local Artist", 1, None, Some("file:///m/Lo/Disc/02.flac")),
                ]
            );
            assert_eq!(sum.songs[2].key, "ci.A1", "Apple songs by catalog id; the others by their own id");
            let artists: Vec<_> = sum.artists.iter().map(|r| (r.title.as_str(), r.sub.as_str(), r.plays, r.art.as_deref())).collect();
            assert_eq!(
                artists,
                [
                    ("Navi Artist", "2 songs", 4, Some(NAVI_ART)),
                    ("Local Artist", "2 songs", 3, Some(FILE_ART)),
                    ("Apple Artist", "1 song", 1, Some(APPLE_ART)),
                ]
            );
            let albums: Vec<_> = sum.albums.iter().map(|r| (r.title.as_str(), r.sub.as_str(), r.plays, r.art.as_deref())).collect();
            assert_eq!(
                albums,
                [
                    ("Navi Album", "Navi Artist", 3, Some(NAVI_ART)),
                    ("Local Album", "Local Artist", 3, Some(FILE_ART)),
                    ("Apple Album", "Apple Artist", 1, Some(APPLE_ART)),
                    ("Other Navi", "Navi Artist", 1, None),
                ]
            );
        }
        assert_eq!(recap_years(&rs, now, &utc), [2026]);
        // Only Subsonic or only files: a recap all the same.
        for src in ["local", "subsonic"] {
            let only: Vec<Record> = rs.iter().filter(|r| r.src == src).cloned().collect();
            assert_eq!(recap_years(&only, now, &utc), [2026], "{src}");
            assert!(!summarize(&only, Period::YearOf(2026), now, &utc).albums.is_empty(), "{src}");
        }
    }

    #[test]
    fn recaps_open_for_past_years_and_this_one_in_december() {
        let rs = vec![rec(NOW - 400 * 86_400, 60.0, 1, "a", "A", "B"), rec(NOW, 60.0, 1, "a", "A", "B")];
        assert_eq!(recap_years(&rs, NOW, &utc), [2025]);
        assert_eq!(recap_years(&rs, NOW + 86_400, &utc), [2025, 2026]);
    }

    #[test]
    fn text_formats() {
        assert_eq!(fmt_hm(38.0 * 3600.0 + 12.0 * 60.0 + 30.0), "38 h 12 min");
        assert_eq!(fmt_hm(59.0), "under a minute");
        assert_eq!(fmt_hm(0.0), "0 min");
        assert_eq!(group(1_204_000), "1,204,000");
        assert_eq!(fmt_plays(1), "1 play");
        assert_eq!(Period::parse("2025"), Some(Period::YearOf(2025)));
        assert_eq!(Period::parse("week"), Some(Period::Week));
        let s = summarize(&[rec(NOW, 2300.0, 1, "a", "A", "B")], Period::Month, NOW, &utc);
        let t = report(&s, &utc(NOW), 5);
        assert!(t.contains("38 min in November, 1 play"), "{t}");
        assert!(t.contains("Top songs") && t.contains("Song a \u{2014} A"), "{t}");
    }
}
