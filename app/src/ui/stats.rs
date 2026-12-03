//! The Stats page: what you listened to, by the time songs actually played (`state/listening.rs`
//! keeps the history; its sums are cached per change, period and day, so a frame here only lays
//! out what they hold). The headline month, the streak and plays, a period's top songs, artists
//! and albums, the listening clock and the month-by-month bars; the recap's button when a year
//! has one (`ui/recap.rs`).

use rune::{Cursor, El, ScrollSpec, col, el, row, text};
use uzumaki_ctl::listening::{self as log, Period, Ranked, Summary};

use super::PAGE_PX;
use super::widgets::{Size, art, avatar, chip, heading, muted};
use crate::models::Artwork;
use crate::state::State;
use crate::theme::*;

/// The periods the chips offer, in order.
const PERIODS: [(Period, &str); 4] =
    [(Period::Week, "Last 7 days"), (Period::Month, "This month"), (Period::Year, "This year"), (Period::All, "All time")];

/// Entries per top list on the page.
const LIST: usize = 10;

const BIG: rune::TextStyle = rune::TextStyle::new(34.0, 600.0).tracking(-0.8);

pub fn artwork(r: &Ranked) -> Option<Artwork> {
    r.art.as_ref().map(|t| Artwork { template: t.clone(), bg: r.bg.clone() })
}

fn card() -> El {
    col().radius(14.0).fill(PAL.field).border(1.0, PAL.field_border).padding(18.0)
}

fn section_title(t: impl Into<String>) -> El {
    text(t.into()).font(H2).color(PAL.text).mb(10.0)
}

/// A headline tile: a big number and what it is.
fn tile(key: &'static str, big: String, small: String) -> El {
    card().key(key).grow(1.0).min_w(210.0).gap(4.0)
        .child(text(big).font(BIG).color(PAL.text).truncate())
        .child(text(small).font(SMALL13).color(PAL.dim).wrap())
}

pub fn page(s: &State, avail: f32) -> El {
    let l = &s.listening;
    let period = s.ui.stats_period;
    let now = log::local(l.now());
    let month = l.summary(Period::Month);
    let sum = if period == Period::Month { month.clone() } else { l.summary(period) };

    let mut head = row().w_full().gap(16.0).center_y().mb(4.0).child(heading("Stats").grow(1.0));
    for y in l.recap_years().into_iter().rev().take(3) {
        head = head.child(recap_button(y));
    }
    let mut body = col().w_full().px(PAGE_PX).pt(28.0).pb(48.0)
        .child(head)
        .child(muted("Time songs actually played. Kept on this computer only.").mb(18.0));

    if !s.settings.listening_log {
        body = body.child(
            row().key("stats/paused").w_full().px(16.0).py(10.0).mb(14.0).gap(12.0).center_y().radius(10.0).fill(PAL.chip)
                .child(text("Listening history is paused. Nothing new is counted.").font(BODY14).color(PAL.text2).grow(1.0).min_w(0.0).wrap())
                .child(super::widgets::small_button("stats/resume", "Resume").on_press(|s: &mut State| s.set_listening_log(true))),
        );
    }
    if l.loaded && l.records.is_empty() {
        return page_frame(body.child(empty()));
    }

    let streak = if month.current > 0 {
        format!("daily streak \u{b7} record {}", log::fmt_days(month.record))
    } else {
        format!("no streak going \u{b7} record {}", log::fmt_days(month.record))
    };
    let tiles = row().w_full().gap(14.0).flex_wrap().mb(22.0)
        .child(tile("stats/month", log::fmt_hm(month.secs), log::period_phrase(Period::Month, &now)))
        .child(tile("stats/streak", log::fmt_days(month.current), streak))
        .child(tile("stats/plays", log::group(month.plays), format!("plays {}", log::period_phrase(Period::Month, &now))));
    body = body.child(tiles);

    let mut chips = row().gap(8.0).flex_wrap().mb(8.0);
    for (p, label) in PERIODS {
        chips = chips.child(chip(format!("stats/period/{label}"), label, p == period).on_press(move |s: &mut State| s.ui.stats_period = p));
    }
    body = body.child(chips);
    body = body.child(
        text(if sum.secs > 0.0 {
            format!(
                "{} {} \u{b7} {} \u{b7} {} songs \u{b7} {} artists",
                log::fmt_hm(sum.secs),
                log::period_phrase(period, &now),
                log::fmt_plays(sum.plays),
                log::group(sum.distinct_songs),
                log::group(sum.distinct_artists)
            )
        } else {
            format!("Nothing {} yet.", log::period_phrase(period, &now))
        })
        .key("stats/period-line").font(SMALL13).color(PAL.dim).mb(18.0),
    );

    let wide = avail >= 820.0;
    let songs = col().grow(1.0).min_w(0.0).child(section_title("Top songs")).children(top_rows(s, &sum.songs, false));
    let artists = col().grow(1.0).min_w(0.0).child(section_title("Top artists")).children(top_rows(s, &sum.artists, true));
    body = body.child(if wide { row().w_full().gap(32.0).items_start() } else { col().w_full().gap(20.0) }.child(songs).child(artists).mb(22.0));

    if !sum.albums.is_empty() {
        body = body.child(section_title("Top albums")).child(albums(s, &sum.albums, avail).mb(22.0));
    }

    let clock = card().grow(1.0).min_w(0.0)
        .child(section_title("Listening clock"))
        .child(text(peak_line(&sum)).font(SMALL13).color(PAL.dim).mb(14.0))
        .child(clock_chart(&sum.clock, 120.0));
    let months = card().grow(1.0).min_w(0.0)
        .child(section_title("Month by month"))
        .child(text(months_line(&sum)).font(SMALL13).color(PAL.dim).mb(14.0))
        .child(months_chart(&sum, now.year, now.month, 120.0));
    body = body.child(if wide { row().w_full().gap(16.0).items_stretch() } else { col().w_full().gap(16.0) }.child(clock).child(months));

    page_frame(body)
}

fn page_frame(body: El) -> El {
    super::widgets::scroll_bar(col().key("stats").grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec { stick_bottom: false }).child(body))
}

fn empty() -> El {
    card().key("stats/empty").w_full().gap(8.0).max_w(640.0)
        .child(text("Nothing here yet").font(H2).color(PAL.text))
        .child(
            text("Songs you play from now on show up here: the time they actually played, not the time they sat paused or the parts you skipped. Apple Music and local files, on this computer and on AirPlay or Chromecast speakers.")
                .font(BODY14).color(PAL.text2).wrap(),
        )
        .child(text("The history stays on this computer. Settings \u{2192} Advanced pauses or clears it.").font(SMALL13).color(PAL.dim).wrap().mt(4.0))
}

fn recap_button(year: i32) -> El {
    let label = format!("Your {year}");
    row().key(format!("stats/recap/{year}")).role("button").label(label.clone()).focusable(true).h(36.0).px(16.0).gap(8.0).center()
        .radius(18.0).fill(PAL.accent).hover(rune::Color::WHITE.alpha(0.12)).press(rune::Color::BLACK.alpha(0.12)).cursor(Cursor::Pointer)
        .child(text("\u{2726}").font(rune::TextStyle::new(13.0, 600.0)).color(PAL.ink))
        .child(text(label).font(rune::TextStyle::new(14.0, 600.0)).color(PAL.ink))
        .on_press(move |s: &mut State| super::recap::open(s, year))
}

/// Rank, cover, name, and time and plays on the right.
fn top_rows(s: &State, list: &[Ranked], artists: bool) -> Vec<El> {
    if list.is_empty() {
        return vec![text("Nothing yet.").font(BODY14).color(PAL.dim).py(8.0)];
    }
    list.iter().take(LIST).enumerate().map(|(i, r)| top_row(s, i, r, artists)).collect()
}

fn top_row(s: &State, i: usize, r: &Ranked, artist: bool) -> El {
    let cover = match (artist, artwork(r)) {
        (true, None) => avatar(&r.title, 40.0),
        (true, Some(a)) => art(s, Some(&a), &r.title, Size::Fixed(40.0), 20.0, 0.0),
        (false, a) => art(s, a.as_ref(), &r.title, Size::Fixed(40.0), 6.0, 14.0),
    };
    let first = i == 0;
    row().key(format!("{}/{i}", if artist { "a" } else { "s" })).w_full().h(56.0).px(8.0).mx(-8.0).gap(12.0).center_y().radius(8.0)
        .hover(crate::theme::ov(0.04))
        .child(
            text(format!("{}", i + 1)).font(rune::TextStyle::new(13.0, 600.0).features("'tnum' 1")).color(if first { PAL.accent } else { PAL.dim })
                .w(20.0),
        )
        .child(cover)
        .child(
            col().grow(1.0).min_w(0.0).gap(2.0)
                .child(text(r.title.clone()).font(TRACK_TITLE).color(PAL.text).truncate())
                .child(text(r.sub.clone()).font(SMALL13).color(PAL.dim).truncate()),
        )
        .child(
            col().items_end().gap(2.0)
                .child(text(log::fmt_hm(r.secs)).font(SMALL12).color(PAL.text2))
                .child(text(log::fmt_plays(r.plays)).font(SMALL12).color(PAL.dim)),
        )
}

/// Album covers, one row of tiles about 140 points wide.
fn albums(s: &State, list: &[Ranked], avail: f32) -> El {
    let n = ((avail + 16.0) / 156.0).ceil().clamp(2.0, 10.0) as usize;
    let w = (avail - 16.0 * (n as f32 - 1.0)) / n as f32;
    let mut grid = col().w_full().gap(18.0);
    for chunk in list.chunks(n).take(1) {
        let mut r = row().w_full().gap(16.0);
        for a in chunk {
            r = r.child(
                col().w(w).gap(6.0)
                    .child(art(s, artwork(a).as_ref(), &a.title, Size::Fill, 8.0, w * 0.2))
                    .child(text(a.title.clone()).font(CARD_TITLE).color(PAL.text).truncate())
                    .child(text(format!("{} \u{b7} {}", a.sub, log::fmt_hm(a.secs))).font(SMALL13).color(PAL.dim).truncate()),
            );
        }
        grid = grid.child(r);
    }
    grid
}

fn peak_line(sum: &Summary) -> String {
    let total: f64 = sum.clock.iter().sum();
    if total <= 0.0 {
        return "When you listen, by the hour.".into();
    }
    let (h, _) = sum.clock.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap_or((0, &0.0));
    format!("Most of it around {h:02}:00")
}

fn months_line(sum: &Summary) -> String {
    match sum.months.iter().max_by(|a, b| a.2.total_cmp(&b.2)) {
        Some(&(y, m, secs)) if secs > 0.0 => format!("Most in {} {y}: {}", log::MONTHS[(m - 1) as usize], log::fmt_hm(secs)),
        _ => "The last twelve months.".into(),
    }
}

/// Bars of `values` scaled to the largest, `h` points tall; `labels` under some of them; the
/// `hot` bar in full coral, the others softer. Each bar says its value on hover.
pub fn bars(key: &str, values: &[f64], labels: &[(usize, String)], tips: &[String], hot: Option<usize>, h: f32, color: rune::Color) -> El {
    let max = values.iter().copied().fold(0.0, f64::max);
    let mut chart = row().key(format!("{key}/bars")).w_full().h(h).gap(3.0).items_end();
    for (i, v) in values.iter().enumerate() {
        let frac = if max > 0.0 { (*v / max) as f32 } else { 0.0 };
        let bar = el().grow(1.0).h((h * frac).max(3.0)).radius(3.0)
            .fill(if Some(i) == hot { color } else if *v > 0.0 { color.alpha(0.45) } else { crate::theme::ov(0.08) });
        let bar = match tips.get(i) {
            Some(t) => bar.help(t.clone()),
            None => bar,
        };
        chart = chart.child(bar);
    }
    let mut under = row().w_full().gap(3.0).mt(6.0);
    for i in 0..values.len() {
        let label = labels.iter().find(|(k, _)| *k == i).map(|(_, l)| l.clone()).unwrap_or_default();
        under = under.child(el().grow(1.0).child(text(label).font(SMALL12).color(PAL.dim)));
    }
    col().w_full().child(chart).child(under)
}

pub fn clock_chart(clock: &[f64; 24], h: f32) -> El {
    let hot = clock.iter().enumerate().filter(|(_, v)| **v > 0.0).max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i);
    let labels: Vec<(usize, String)> = [0, 6, 12, 18].iter().map(|&h| (h, format!("{h:02}"))).collect();
    let tips: Vec<String> = clock.iter().enumerate().map(|(h, v)| format!("{h:02}:00 \u{2013} {}", log::fmt_hm(*v))).collect();
    bars("clock", clock, &labels, &tips, hot, h, PAL.accent)
}

fn months_chart(sum: &Summary, year: i32, month: u32, h: f32) -> El {
    let values: Vec<f64> = sum.months.iter().map(|m| m.2).collect();
    let labels: Vec<(usize, String)> = sum.months.iter().enumerate().map(|(i, m)| (i, log::month_short(m.1)[..1].to_string())).collect();
    let tips: Vec<String> = sum.months.iter().map(|m| format!("{} {}: {}", log::month_short(m.1), m.0, log::fmt_hm(m.2))).collect();
    let hot = sum.months.iter().position(|m| m.0 == year && m.1 == month);
    bars("months", &values, &labels, &tips, hot, h, PAL.accent)
}
