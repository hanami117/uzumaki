//! Screen 3: type a query, run it on a worker, and play, queue or add the results. In vinyl mode
//! the results are albums, shown as on the Albums screen: the albums on the left, the selected
//! one's songs on the right.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use uzumaki_ctl::{Kind, PickAction, Request, SongInfo};

use super::app::Out;
use super::browse::{self, Browse, Focus};
use super::jobs::{Hits, Job, Jobs};
use super::sort::{self, Sort};
use super::table::{self, Mark, Row, Table, coral, dim};
use crate::fmt::{plural, truncate};

#[derive(PartialEq, Eq)]
pub enum State {
    /// No search yet.
    Idle,
    Searching,
    Done,
    Failed(String),
}

pub struct Search {
    /// The query that was run.
    pub query: String,
    /// What is being typed.
    pub input: String,
    pub typing: bool,
    pub results: Vec<SongInfo>,
    /// The albums found, when `albums`: the last answer was those and not songs.
    pub found: Browse,
    pub albums: bool,
    pub state: State,
    /// Vinyl mode went on or off since: what was found is for the other mode.
    stale: bool,
    /// Number of the newest search sent; older answers are dropped.
    seq: u64,
    /// Index into `results` (the result's own number minus one, however they are sorted).
    pub cursor: usize,
    pub offset: usize,
    pub body: usize,
    pub sort: Option<Sort>,
}

impl Search {
    pub fn new() -> Self {
        Search { query: String::new(), input: String::new(), typing: false, results: Vec::new(), found: Browse::new(Kind::Album), albums: false, state: State::Idle, stale: false, seq: 0, cursor: 0, offset: 0, body: 10, sort: None }
    }

    /// Called when the screen opens: with nothing to show, go straight to typing.
    pub fn opened(&mut self, jobs: &mut dyn Jobs) {
        if self.results.is_empty() && self.state == State::Idle {
            self.typing = true;
        }
        if self.stale {
            self.again(jobs);
        }
    }

    /// Vinyl mode went on or off: the same words find something else now (asked when the screen
    /// shows).
    pub fn mode_changed(&mut self) {
        self.stale = self.state != State::Idle;
    }

    /// Runs the last query again.
    pub fn again(&mut self, jobs: &mut dyn Jobs) {
        if !self.query.is_empty() {
            self.run(self.query.clone(), jobs);
        }
    }

    /// The album list has the keys (its panes, its songs).
    pub fn shows_albums(&self) -> bool {
        self.albums && !self.typing && !self.found.items().is_empty()
    }

    pub fn title(&self) -> String {
        match self.state {
            State::Idle => "Search".to_string(),
            State::Done if self.albums => self.found.title_of(format!("Search: {} ({})", self.query, plural(self.found.items().len(), "album"))),
            State::Done => {
                let sort = self.sort.map(|s| format!(" · {}", s.describe())).unwrap_or_default();
                format!("Search: {} ({}){sort}", self.query, plural(self.results.len(), "result"))
            }
            _ => format!("Search: {}", self.query),
        }
    }

    /// An answer from the worker. Returns true when it was for the newest search and was taken.
    pub fn done(&mut self, seq: u64, result: Result<Hits, String>, now: Instant) -> bool {
        if seq != self.seq {
            return false;
        }
        self.state = State::Done;
        match result {
            Ok(Hits::Songs(songs)) => self.results = songs,
            Ok(Hits::Albums(albums)) => {
                self.albums = true;
                self.found.set_items(albums, now);
            }
            Err(e) => self.state = State::Failed(e),
        }
        self.cursor = self.order().first().copied().unwrap_or(0);
        self.offset = 0;
        true
    }

    /// The ids found, for `uzu play <n>`.
    pub fn ids(&self) -> Vec<String> {
        if self.albums { self.found.items().iter().map(|c| c.id.clone()).collect() } else { self.results.iter().map(|s| s.id.clone()).collect() }
    }

    /// Indices of the results in the order shown.
    pub fn order(&self) -> Vec<usize> {
        sort::order_songs(&self.results, self.sort)
    }

    /// Sorts the results; the cursor stays on its result.
    pub fn set_sort(&mut self, sort: Option<Sort>) {
        self.sort = sort;
        self.fit();
    }

    fn fit(&mut self) {
        let pos = self.order().iter().position(|&i| i == self.cursor).unwrap_or(0);
        self.offset = table::scroll_to(self.offset, pos, self.body, self.results.len());
    }

    pub fn resize(&mut self, body: usize) {
        self.body = body.max(1);
        self.fit();
        self.found.resize(body);
    }

    fn move_by(&mut self, delta: isize) {
        let order = self.order();
        if order.is_empty() {
            return;
        }
        let pos = order.iter().position(|&i| i == self.cursor).unwrap_or(0) as isize;
        self.cursor = order[(pos + delta).clamp(0, order.len() as isize - 1) as usize];
        self.fit();
    }

    pub fn scroll(&mut self, delta: isize, now: Instant) {
        if self.shows_albums() { self.found.scroll(delta, now) } else { self.move_by(delta) }
    }

    fn submit(&mut self, jobs: &mut dyn Jobs) {
        self.typing = false;
        let query = self.input.trim().to_string();
        if !query.is_empty() {
            self.run(query, jobs);
        }
    }

    fn run(&mut self, query: String, jobs: &mut dyn Jobs) {
        self.stale = false;
        self.albums = false;
        self.found.forget();
        self.found.focus = Focus::Left;
        self.seq += 1;
        self.query = query.clone();
        self.state = State::Searching;
        self.results.clear();
        self.cursor = 0;
        self.offset = 0;
        jobs.submit(Job::Search { seq: self.seq, query });
    }

    /// Every key goes to the input while typing.
    pub fn typing_key(&mut self, key: KeyEvent, jobs: &mut dyn Jobs) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.typing = false,
            KeyCode::Enter => self.submit(jobs),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char('u') if ctrl => self.input.clear(),
            KeyCode::Char(_) if ctrl => {}
            KeyCode::Char(c) => self.input.push(c),
            _ => {}
        }
    }

    pub fn key(&mut self, code: KeyCode, jobs: &mut dyn Jobs, now: Instant) -> Out {
        if self.shows_albums() && code != KeyCode::Char('/') {
            if code == KeyCode::Char('R') {
                self.again(jobs);
                return Out::None;
            }
            return self.found.key(code, now);
        }
        let page = self.body.saturating_sub(1).max(1) as isize;
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX / 2),
            KeyCode::Char('/') => {
                self.typing = true;
                self.input.clear();
            }
            KeyCode::Enter => return self.pick(PickAction::Play, "Playing"),
            KeyCode::Char('a') => return self.pick(PickAction::Add, "Added"),
            KeyCode::Char('N') => return self.pick(PickAction::Next, "Playing next"),
            KeyCode::Esc => return Out::Back,
            _ => {}
        }
        Out::None
    }

    fn pick(&self, action: PickAction, said: &str) -> Out {
        match self.results.get(self.cursor) {
            // By id: the app finds this result among its recent searches, so another client's
            // search in between doesn't change what plays.
            Some(song) => Out::Request(Request::Pick { indices: vec![self.cursor], action, ids: vec![song.id.clone()] }, Some(format!("{said}: {}", song.title))),
            None => Out::None,
        }
    }
}

/// `area`: the input line, then the song table, or the albums. `vinyl`: albums are looked for.
pub fn draw(f: &mut Frame, area: Rect, s: &Search, playing: Option<&str>, vinyl: bool) {
    if area.height == 0 {
        return;
    }
    let input = if s.typing {
        Line::from(vec![Span::styled("> ", coral()), Span::raw(format!("{}▏", s.input))])
    } else {
        Line::styled("Press / to type a new query", dim())
    };
    f.render_widget(Paragraph::new(input), Rect { height: 1, ..area });
    let below = Rect { y: area.y + 1, height: area.height - 1, ..area };
    if s.albums && !s.found.items().is_empty() {
        return browse::draw(f, below, &s.found, playing);
    }
    let order = s.order();
    let rows: Vec<Row> = order.iter().map(|&i| Row { number: Some(i + 1), song: &s.results[i], playing: playing == Some(s.results[i].id.as_str()), kind: table::RowKind::Song }).collect();
    let empty = match &s.state {
        State::Idle if vinyl => "Type an album or an artist and press Enter".to_string(),
        State::Idle => "Type a query and press Enter".to_string(),
        State::Searching => "Searching…".to_string(),
        State::Failed(e) => format!("Search failed: {e}"),
        State::Done if s.albums => format!("No albums found for '{}'", s.query),
        State::Done => format!("No songs found for '{}'", s.query),
    };
    if vinyl && rows.is_empty() {
        // Without the songs' column heads: albums are looked for.
        f.render_widget(Paragraph::new(Line::styled(truncate(&empty, below.width as usize), dim())), below);
        return;
    }
    let selected = order.iter().position(|&i| i == s.cursor).map(|p| (p, Mark::Focus));
    table::draw(f, below, &Table { rows: &rows, offset: s.offset, selected, num_w: s.results.len().to_string().len().max(1), empty: &empty, glyph: "▶" });
}
