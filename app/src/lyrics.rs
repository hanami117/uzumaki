//! Synced lyrics from Apple's TTML (`/v1/catalog/{sf}/songs/{id}/lyrics` → `attributes.ttml`).
//!
//! With `extend=ttmlLocalizations` (`state::lyrics::LOCALIZED`) Apple's reply carries
//! `attributes.ttmlLocalizations` instead: the same TTML with the line keys (`<p itunes:key="L1">`)
//! and, under `<head><metadata><iTunesMetadata>`, a translation and a transliteration
//! (pronunciation, e.g. romaji) of each line, keyed back to it:
//!
//! ```text
//! <translations><translation type="replacement" xml:lang="en" automaticallyCreated="true">
//!   <text for="L1">Even if you're far away</text>…</translation></translations>
//! <transliterations><transliteration xml:lang="ja-Latn">
//!   <text for="L1"><span begin="1.0" end="1.4">to</span><span …>ku</span> …</text>…
//! ```
//!
//! A transliteration line is timed spans (syllables or words) or plain text. This reads them as
//! Apple's own web player does (its `amp-lyrics` component): the first translation and the first
//! transliteration, matched to the lines by key.

/// One word (or syllable group) with its own timing, from Apple's syllable lyrics.
/// `text` keeps the space that follows the word, so the words concatenate to `Line.text`
/// (up to whitespace normalisation).
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// One line of lyrics.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Line {
    /// Seconds from the start of the song (0 when not synced).
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Sung by the second voice (`ttm:agent="v2"`): Apple aligns these to the right.
    pub second_voice: bool,
    /// Per-word timing; empty for line-timed lyrics.
    pub words: Vec<Word>,
    /// How the line is pronounced in Latin letters (romaji, romanised Korean or Chinese): Apple's
    /// transliteration, or the local kana approximation (`romaji`). None when there is none or it
    /// reads the same as `text` (an English line in a Japanese song).
    pub roman: Option<String>,
    /// The pronunciation's own timing, when Apple times it (syllables); empty otherwise.
    pub roman_words: Vec<Word>,
    /// Apple's translation of the line.
    pub translation: Option<String>,
}

/// Which script the lyrics show in, when they have a pronunciation (Settings, per language).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RomanMode {
    /// The lyrics as written.
    #[default]
    Original,
    /// The pronunciation in their place (lines without one stay as written).
    Romaji,
    /// The pronunciation under each line, smaller and dimmer.
    Both,
}

impl RomanMode {
    pub const ALL: [RomanMode; 3] = [RomanMode::Original, RomanMode::Romaji, RomanMode::Both];

    pub fn label(self) -> &'static str {
        match self {
            RomanMode::Original => "Original",
            RomanMode::Romaji => "Romaji",
            RomanMode::Both => "Both",
        }
    }
}

/// What a view shows of one song's lyrics: the choice for their language, limited to what they
/// have (`Lyrics::show`). Copy and tiny, so it goes into memo keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Show {
    pub roman: RomanMode,
    pub translation: bool,
}

/// Where a pronunciation or translation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Apple's, made by people.
    Apple,
    /// Apple's, marked `automaticallyCreated` (Apple's web player shows a sparkles badge).
    AppleAuto,
    /// Made here from the kana, without a dictionary (`romaji::fill`): approximate.
    Approx,
}

impl Line {
    /// The line's big text: the pronunciation in Romaji mode (when it has one), else as written.
    pub fn main_text(&self, show: Show) -> &str {
        match (&self.roman, show.roman) {
            (Some(r), RomanMode::Romaji) => r,
            _ => &self.text,
        }
    }

    /// The timed words of `main_text` (empty: the line lights up whole).
    pub fn main_words(&self, show: Show) -> &[Word] {
        match (&self.roman, show.roman) {
            (Some(_), RomanMode::Romaji) => &self.roman_words,
            _ => &self.words,
        }
    }

    /// The pronunciation under the line (Both), with its timed syllables.
    pub fn sub_roman(&self, show: Show) -> Option<(&str, &[Word])> {
        match (&self.roman, show.roman) {
            (Some(r), RomanMode::Both) => Some((r, &self.roman_words)),
            _ => None,
        }
    }

    /// The translation under the line.
    pub fn sub_translation(&self, show: Show) -> Option<&str> {
        self.translation.as_deref().filter(|_| show.translation)
    }

    /// Every timed word drawn for the line, in order: `main_words`, then `sub_roman`'s. The
    /// views' fill lives follow this order.
    pub fn timed_words(&self, show: Show) -> impl Iterator<Item = &Word> {
        self.main_words(show).iter().chain(self.sub_roman(show).map_or(&[][..], |(_, w)| w))
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Lyrics {
    /// False when Apple has only plain text (`itunes:timing="None"`).
    pub synced: bool,
    pub lines: Vec<Line>,
    /// Shown under the lyrics when they came from elsewhere ("Lyrics from LRCLIB"); None for
    /// Apple's and a local file's own.
    pub credit: Option<&'static str>,
    /// The lyrics' language, lower case ("ja", "ko", "zh-hant"): Apple's `xml:lang`, else
    /// guessed from the script (`detect_lang`). None for Latin-script lyrics without a tag.
    pub lang: Option<String>,
    /// Some when at least one line has a pronunciation (`Line::roman`).
    pub roman: Option<Origin>,
    /// Some when at least one line has a translation, with its language ("en").
    pub translation: Option<(Origin, String)>,
}

impl Lyrics {
    /// The language the Romaji/Translation choice is remembered for: the primary subtag ("ja",
    /// "ko", "zh"), "other" when unknown.
    pub fn lang_key(&self) -> &str {
        self.lang.as_deref().map_or("other", |l| l.split(['-', '_']).next().unwrap_or(l))
    }

    /// `want` (the choice for this language) as far as these lyrics can show it.
    pub fn show(&self, want: Show) -> Show {
        Show {
            roman: if self.roman.is_some() { want.roman } else { RomanMode::Original },
            translation: want.translation && self.translation.is_some(),
        }
    }

    /// Sets `lang` from the text when Apple didn't say (local files, LRCLIB).
    pub fn detect_lang(&mut self) {
        if self.lang.is_none() {
            self.lang = detect_lang(self.lines.iter().map(|l| l.text.as_str()));
        }
    }

    /// Index of the line being sung at `t` seconds (the last line that started), if any.
    pub fn line_at(&self, t: f64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        self.lines.iter().rposition(|l| l.start <= t)
    }
}

/// Parses Apple's lyrics TTML. None when there are no lines.
pub fn parse_ttml(ttml: &str) -> Option<Lyrics> {
    let doc = roxmltree::Document::parse(ttml).ok()?;
    let attr = |n: roxmltree::Node<'_, '_>, name: &str| -> Option<String> {
        n.attributes().find(|a| a.name() == name).map(|a| a.value().to_string())
    };
    let root = doc.root_element();
    let timing = attr(root, "timing");
    let first_agent = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "agent")
        .and_then(|n| attr(n, "id"));

    let synced_hint = !timing.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("none"));
    let meta = root.descendants().find(|n| n.is_element() && n.tag_name().name() == "iTunesMetadata");
    let pick = |group: &str, one: &str| {
        let el = meta?.children().find(|n| n.is_element() && n.tag_name().name() == group)?
            .children().find(|n| n.is_element() && n.tag_name().name() == one)?;
        let by_key: std::collections::HashMap<String, roxmltree::Node<'_, '_>> = el
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "text")
            .filter_map(|n| Some((attr(n, "for")?, n)))
            .collect();
        let origin = if attr(el, "automaticallyCreated").as_deref() == Some("true") { Origin::AppleAuto } else { Origin::Apple };
        Some((by_key, origin, attr(el, "lang").unwrap_or_default()))
    };
    let translations = pick("translations", "translation");
    let transliterations = pick("transliterations", "transliteration");
    let mut lines = Vec::new();
    let mut any_timed = false;
    for p in root.descendants().filter(|n| n.is_element() && n.tag_name().name() == "p") {
        let mut text = String::new();
        collect_text(p, &mut text);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        let spans: Vec<_> = p.descendants().filter(|n| n.is_element() && n.tag_name().name() == "span").collect();
        let time = |n: roxmltree::Node<'_, '_>, k: &str| attr(n, k).and_then(|v| parse_time(&v));
        let start = time(p, "begin").or_else(|| spans.iter().find_map(|s| time(*s, "begin")));
        let end = time(p, "end").or_else(|| spans.iter().rev().find_map(|s| time(*s, "end")));
        any_timed |= start.is_some();
        let start = start.unwrap_or(0.0);
        let end = end.unwrap_or(start).max(start);
        let agent = attr(p, "agent")
            .or_else(|| p.parent().filter(|d| d.is_element()).and_then(|d| attr(d, "agent")));
        let second_voice = match (&agent, &first_agent) {
            (Some(a), Some(f)) => a != f,
            (Some(a), None) => a != "v1",
            _ => false,
        };
        let words = if synced_hint { parse_words(p) } else { Vec::new() };
        let key = attr(p, "key");
        let extra = |m| keyed(m, key.as_deref());
        let translation = extra(&translations).map(normalized).filter(|t| !t.is_empty() && !same_text(t, &text));
        let (roman, roman_words) = match extra(&transliterations) {
            Some(n) => {
                let r = normalized(n);
                if r.is_empty() || same_text(&r, &text) {
                    (None, Vec::new())
                } else {
                    (Some(r), if synced_hint { parse_words(n) } else { Vec::new() })
                }
            }
            None => (None, Vec::new()),
        };
        lines.push(Line { start, end, text, second_voice, words, roman, roman_words, translation });
    }
    if lines.is_empty() {
        return None;
    }
    let synced = match timing.as_deref() {
        Some(t) if t.eq_ignore_ascii_case("none") => false,
        Some(_) => true,
        None => any_timed,
    };
    if !synced {
        for l in &mut lines {
            l.start = 0.0;
            l.end = 0.0;
        }
    }
    let roman = transliterations.filter(|_| lines.iter().any(|l| l.roman.is_some())).map(|(_, o, _)| o);
    let translation = translations
        .filter(|_| lines.iter().any(|l| l.translation.is_some()))
        .map(|(_, o, lang)| (o, lang.to_ascii_lowercase()));
    let lang = attr(root, "lang").filter(|l| !l.is_empty()).map(|l| l.to_ascii_lowercase());
    let mut l = Lyrics { synced, lines, credit: None, lang, roman, translation };
    l.detect_lang();
    Some(l)
}

/// A translation or transliteration: its `<text for>` lines by key, origin, and language.
type Keyed<'a, 'i> = Option<(std::collections::HashMap<String, roxmltree::Node<'a, 'i>>, Origin, String)>;

fn keyed<'a, 'i>(m: &Keyed<'a, 'i>, key: Option<&str>) -> Option<roxmltree::Node<'a, 'i>> {
    m.as_ref().and_then(|(by_key, ..)| by_key.get(key?).copied())
}

/// The text of a node, whitespace collapsed.
fn normalized(n: roxmltree::Node<'_, '_>) -> String {
    let mut t = String::new();
    collect_text(n, &mut t);
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Same words, ignoring case and punctuation spacing: a "pronunciation" that only repeats the line.
fn same_text(a: &str, b: &str) -> bool {
    let k = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    k(a) == k(b)
}

/// The language of lyrics from their script: kana → "ja", hangul → "ko", Han only → "zh".
/// None when the lines are in none of these.
pub fn detect_lang<'a>(lines: impl Iterator<Item = &'a str>) -> Option<String> {
    let (mut kana, mut hangul, mut han) = (0usize, 0usize, 0usize);
    for c in lines.flat_map(str::chars) {
        match c as u32 {
            0x3041..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => kana += 1,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => hangul += 1,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => han += 1,
            _ => {}
        }
    }
    let lang = if kana > 0 && kana >= hangul {
        "ja"
    } else if hangul > 0 {
        "ko"
    } else if han > 0 {
        "zh"
    } else {
        return None;
    };
    Some(lang.into())
}

/// Timed `<span begin end>` words of a line, each keeping the whitespace after it. Empty unless
/// at least one span is timed. Nested spans (translation/transliteration) are skipped.
fn parse_words(p: roxmltree::Node<'_, '_>) -> Vec<Word> {
    let attr_t = |n: roxmltree::Node<'_, '_>, k: &str| {
        n.attributes().find(|a| a.name() == k).and_then(|a| parse_time(a.value()))
    };
    let mut words: Vec<Word> = Vec::new();
    let mut any = false;
    for c in p.children() {
        if c.is_text() {
            // Whitespace between spans belongs to the previous word.
            let t = c.text().unwrap_or("");
            if t.chars().next().is_some_and(char::is_whitespace) {
                if let Some(w) = words.last_mut() {
                    if !w.text.ends_with(' ') {
                        w.text.push(' ');
                    }
                }
            }
        } else if c.is_element() && c.tag_name().name() == "span" {
            let mut text = String::new();
            collect_text(c, &mut text);
            if text.trim().is_empty() {
                continue;
            }
            let lead = text.chars().next().is_some_and(char::is_whitespace);
            let trail = text.chars().last().is_some_and(char::is_whitespace);
            if lead {
                if let Some(w) = words.last_mut() {
                    if !w.text.ends_with(' ') {
                        w.text.push(' ');
                    }
                }
            }
            let (b, e) = (attr_t(c, "begin"), attr_t(c, "end"));
            any |= b.is_some();
            let start = b.unwrap_or_else(|| words.last().map_or(0.0, |w| w.end));
            let end = e.unwrap_or(start).max(start);
            let mut t = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if trail {
                t.push(' ');
            }
            words.push(Word { start, end, text: t });
        }
    }
    if let Some(w) = words.last_mut() {
        w.text = w.text.trim_end().to_string();
    }
    if any { words } else { Vec::new() }
}

/// Parses a `.lrc` file (the lyrics a local song keeps next to it): `[mm:ss.xx]text` lines, with
/// several stamps on one line allowed, `[offset:ms]` honoured, other `[tag:value]` lines and
/// enhanced word stamps (`<mm:ss.xx>`) skipped. Without any time stamp the text is plain
/// lyrics. None when there is no text. Each line ends where the next starts (the last one
/// lasts 5 s).
pub fn parse_lrc(text: &str) -> Option<Lyrics> {
    let text = text.trim_start_matches('\u{feff}');
    let mut offset = 0.0;
    let mut timed: Vec<(f64, String)> = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(inner) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let (tag, after) = inner;
            if let Some(t) = parse_time(tag).filter(|_| tag.contains(':') && tag.chars().next().is_some_and(|c| c.is_ascii_digit())) {
                stamps.push(t);
            } else if let Some(ms) = tag.strip_prefix("offset:") {
                offset = ms.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
                rest = after;
                continue;
            } else if stamps.is_empty() && tag.split_once(':').is_some_and(|(k, _)| k.chars().all(|c| c.is_ascii_alphabetic())) {
                // `[ar:Artist]`, `[ti:Title]`: not lyrics.
                rest = "";
                break;
            } else {
                break;
            }
            rest = after;
        }
        let mut line = String::new();
        let mut in_stamp = false;
        for c in rest.chars() {
            match c {
                '<' => in_stamp = true,
                '>' if in_stamp => in_stamp = false,
                _ if !in_stamp => line.push(c),
                _ => {}
            }
        }
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if stamps.is_empty() {
            if !line.is_empty() && !raw.trim().is_empty() && !raw.trim().starts_with('[') {
                plain.push(line);
            }
        } else {
            // A stamp with no text is a pause (it ends the line before it); keep it out of the list.
            for t in stamps {
                timed.push(((t + offset).max(0.0), line.clone()));
            }
        }
    }
    if timed.is_empty() {
        let lines: Vec<Line> = plain.into_iter().map(|text| Line { text, ..Line::default() }).collect();
        return (!lines.is_empty()).then(|| with_lang(Lyrics { synced: false, lines, ..Lyrics::default() }));
    }
    timed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut lines: Vec<Line> = Vec::new();
    for (i, (start, text)) in timed.iter().enumerate() {
        let end = timed.get(i + 1).map_or(start + 5.0, |n| n.0);
        if text.is_empty() {
            continue;
        }
        lines.push(Line { start: *start, end, text: text.clone(), ..Line::default() });
    }
    (!lines.is_empty()).then(|| with_lang(Lyrics { synced: true, lines, ..Lyrics::default() }))
}

fn with_lang(mut l: Lyrics) -> Lyrics {
    l.detect_lang();
    l
}

/// Text of `n` with `<br/>` as a space (XML entities are already decoded by the parser).
fn collect_text(n: roxmltree::Node<'_, '_>, out: &mut String) {
    for c in n.children() {
        if c.is_text() {
            out.push_str(c.text().unwrap_or(""));
        } else if c.is_element() {
            if c.tag_name().name() == "br" {
                out.push(' ');
            } else {
                collect_text(c, out);
            }
        }
    }
}

/// "21.769", "3:07.508", "1:02:03.5", "12.5s" -> seconds.
fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.strip_suffix('s').unwrap_or(s);
    let mut total = 0.0;
    for part in s.split(':') {
        let v: f64 = part.parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" itunes:timing="#;

    fn doc(timing: &str, body: &str) -> String {
        format!(r#"{HEAD}"{timing}"><head><metadata><ttm:agent type="person" xml:id="v1"/><ttm:agent type="person" xml:id="v2"/></metadata></head><body>{body}</body></tt>"#)
    }

    #[test]
    fn line_timing() {
        let l = parse_ttml(&doc("Line", r#"<div begin="1.5" end="9"><p begin="1.5" end="4.25" ttm:agent="v1">alpha beta</p><p begin="0:05.000" end="9" ttm:agent="v1">gamma</p></div>"#)).unwrap();
        assert!(l.synced);
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0], Line { start: 1.5, end: 4.25, text: "alpha beta".into(), ..Line::default() });
        assert_eq!(l.lines[1].start, 5.0);
    }

    #[test]
    fn word_timing_concatenates_spans() {
        let l = parse_ttml(&doc("Word", r#"<div><p begin="2" end="4"><span begin="2" end="3">la</span> <span begin="3" end="4">di</span><span begin="3" end="4">da</span></p></div>"#)).unwrap();
        assert_eq!(l.lines[0].text, "la dida");
        assert_eq!((l.lines[0].start, l.lines[0].end), (2.0, 4.0));
        let w = &l.lines[0].words;
        assert_eq!(w.len(), 3);
        assert_eq!((w[0].text.as_str(), w[0].start, w[0].end), ("la ", 2.0, 3.0));
        assert_eq!(w[1].text, "di");
        assert_eq!(w[2].text, "da");
        let joined: String = w.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(joined, l.lines[0].text);
    }

    #[test]
    fn line_timing_has_no_words() {
        let l = parse_ttml(&doc("Line", r#"<div><p begin="1" end="2">plain line</p></div>"#)).unwrap();
        assert!(l.lines[0].words.is_empty());
    }

    #[test]
    fn none_timing_is_plain() {
        let l = parse_ttml(&doc("None", "<div><p>one</p><p>two</p></div>")).unwrap();
        assert!(!l.synced);
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.line_at(100.0), None);
    }

    #[test]
    fn time_formats() {
        assert_eq!(parse_time("21.769"), Some(21.769));
        assert_eq!(parse_time("3:07.508"), Some(187.508));
        assert_eq!(parse_time("1:02:03.5"), Some(3723.5));
        assert_eq!(parse_time("12.5s"), Some(12.5));
        assert_eq!(parse_time("abc"), None);
    }

    #[test]
    fn entities_and_br() {
        let l = parse_ttml(&doc("Line", r#"<div><p begin="1" end="2">rock &amp; roll &#38; &#x41;&lt;&gt;&quot;&apos;<br/>next</p></div>"#)).unwrap();
        assert_eq!(l.lines[0].text, "rock & roll & A<>\"' next");
    }

    #[test]
    fn second_voice_from_p_or_div() {
        let l = parse_ttml(&doc("Line", r#"<div ttm:agent="v2"><p begin="1" end="2">a</p></div><div><p begin="3" end="4" ttm:agent="v2">b</p><p begin="5" end="6" ttm:agent="v1">c</p><p begin="7" end="8">d</p></div>"#)).unwrap();
        let v: Vec<bool> = l.lines.iter().map(|l| l.second_voice).collect();
        assert_eq!(v, [true, true, false, false]);
    }

    #[test]
    fn empty_and_garbage() {
        assert_eq!(parse_ttml(""), None);
        assert_eq!(parse_ttml("not xml <<"), None);
        assert_eq!(parse_ttml(&doc("Line", r#"<div><p begin="1" end="2">  </p></div>"#)), None);
    }

    #[test]
    fn line_at_picks_earlier_line() {
        let l = parse_ttml(&doc("Line", r#"<div><p begin="10" end="12">a</p><p begin="20" end="22">b</p></div>"#)).unwrap();
        assert_eq!(l.line_at(5.0), None);
        assert_eq!(l.line_at(10.0), Some(0));
        assert_eq!(l.line_at(15.0), Some(0));
        assert_eq!(l.line_at(25.0), Some(1));
    }
    /// `ttmlLocalizations` as Apple's web player reads it: keyed lines, a translation of plain
    /// text and a transliteration of timed syllables (or plain text), in `<iTunesMetadata>`.
    const LOCALIZED: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" itunes:timing="Word" xml:lang="ja"><head><metadata><ttm:agent type="person" xml:id="v1"/><iTunesMetadata xmlns="http://music.apple.com/lyric-ttml-internal"><translations><translation type="replacement" xml:lang="en" automaticallyCreated="true"><text for="L1">Even if you're far away</text><text for="L2">Hello</text></translation></translations><transliterations><transliteration xml:lang="ja-Latn"><text for="L1"><span begin="1.0" end="1.4">too</span><span begin="1.4" end="1.8">ku</span><span begin="1.8" end="2.2">te</span><span begin="2.2" end="2.6">mo</span> <span begin="2.6" end="3.0">ki</span><span begin="3.0" end="3.4">mi</span></text><text for="L2">Hello</text><text for="L3">yoru ni kakeru</text></transliteration></transliterations></iTunesMetadata></metadata></head><body><div><p begin="1.0" end="3.4" itunes:key="L1"><span begin="1.0" end="1.8">遠く</span><span begin="1.8" end="2.6">ても</span> <span begin="2.6" end="3.4">君</span></p><p begin="4" end="5" itunes:key="L2"><span begin="4" end="5">Hello</span></p><p begin="6" end="7" itunes:key="L3"><span begin="6" end="7">夜に駆ける</span></p><p begin="8" end="9"><span begin="8" end="9">鍵なし</span></p></div></body></tt>"#;

    #[test]
    fn localizations_are_keyed_to_their_lines() {
        let l = parse_ttml(LOCALIZED).unwrap();
        assert_eq!(l.lang.as_deref(), Some("ja"));
        assert_eq!(l.lang_key(), "ja");
        assert_eq!(l.roman, Some(Origin::Apple));
        assert_eq!(l.translation, Some((Origin::AppleAuto, "en".into())));
        let first = &l.lines[0];
        assert_eq!(first.text, "遠くても 君");
        assert_eq!(first.roman.as_deref(), Some("tookutemo kimi"));
        assert_eq!(first.translation.as_deref(), Some("Even if you're far away"));
        let syl: Vec<(f64, &str)> = first.roman_words.iter().map(|w| (w.start, w.text.as_str())).collect();
        assert_eq!(syl, [(1.0, "too"), (1.4, "ku"), (1.8, "te"), (2.2, "mo "), (2.6, "ki"), (3.0, "mi")]);
        assert_eq!(first.words.len(), 3, "the original keeps its own words");
        // A pronunciation or translation that only repeats the line is dropped.
        assert_eq!((l.lines[1].roman.as_deref(), l.lines[1].translation.as_deref()), (None, None));
        // Plain-text transliteration: no syllable timing.
        assert_eq!(l.lines[2].roman.as_deref(), Some("yoru ni kakeru"));
        assert!(l.lines[2].roman_words.is_empty());
        assert_eq!(l.lines[2].translation, None);
        // A line without a key gets nothing.
        assert_eq!((l.lines[3].roman.as_deref(), l.lines[3].translation.as_deref()), (None, None));
    }

    #[test]
    fn line_timed_transliteration_and_none_timing() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" itunes:timing="Line" xml:lang="ko-KR"><head><metadata><iTunesMetadata xmlns="http://music.apple.com/lyric-ttml-internal"><transliterations><transliteration xml:lang="ko-Latn"><text for="L1">saranghae</text></transliteration></transliterations></iTunesMetadata></metadata></head><body><div><p begin="1" end="2" itunes:key="L1">사랑해</p></div></body></tt>"#;
        let l = parse_ttml(ttml).unwrap();
        assert_eq!((l.lang_key(), l.lines[0].roman.as_deref()), ("ko", Some("saranghae")));
        assert_eq!(l.translation, None, "no translations element");
        let plain = parse_ttml(&ttml.replace(r#"itunes:timing="Line""#, r#"itunes:timing="None""#)).unwrap();
        assert!(!plain.synced && plain.lines[0].roman_words.is_empty());
        assert_eq!(plain.lines[0].roman.as_deref(), Some("saranghae"));
    }

    #[test]
    fn plain_ttml_has_no_extras_and_guesses_the_language() {
        let l = parse_ttml(&doc("Line", r#"<div><p begin="1" end="2">さよなら</p></div>"#)).unwrap();
        assert_eq!((l.roman, l.translation.clone(), l.lang_key()), (None, None, "ja"));
        assert_eq!(parse_ttml(&doc("Line", r#"<div><p begin="1" end="2">plain</p></div>"#)).unwrap().lang_key(), "other");
        assert_eq!(parse_lrc("[00:01.00]사랑해\n").unwrap().lang_key(), "ko");
        assert_eq!(parse_lrc("[00:01.00]我爱你\n").unwrap().lang_key(), "zh");
    }

    #[test]
    fn lrc_synced_with_stamps_tags_and_offset() {
        let l = parse_lrc("\u{feff}[ar:Someone]\n[ti:Song]\n[offset:500]\n[00:12.00]first line\n[00:05.50][01:00.25]  chorus <00:05.60>word  here\n[00:30.00]\n\n").unwrap();
        assert!(l.synced);
        let got: Vec<(f64, f64, &str)> = l.lines.iter().map(|x| (x.start, x.end, x.text.as_str())).collect();
        assert_eq!(got, [(6.0, 12.5, "chorus word here"), (12.5, 30.5, "first line"), (60.75, 65.75, "chorus word here")]);
        assert_eq!(l.line_at(13.0), Some(1));
    }

    #[test]
    fn lrc_without_stamps_is_plain_and_junk_is_none() {
        let l = parse_lrc("[ar:X]\nline one\n\nline two\n").unwrap();
        assert!(!l.synced);
        assert_eq!(l.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["line one", "line two"]);
        assert_eq!(parse_lrc(""), None);
        assert_eq!(parse_lrc("[ti:Only a tag]\n[00:01.00]\n"), None);
    }
}
