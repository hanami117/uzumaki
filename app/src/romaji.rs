//! Approximate romaji for Japanese lyrics Apple has no pronunciation for: kana → Hepburn, from a
//! small table, no dictionary. Only lines written in kana alone are converted (a kanji's reading
//! needs a dictionary); they stay as they are, as do lyrics in other languages. Words are not
//! split (kana has no spaces), particles read as written (は "ha", へ "he"; を "o"), and a long
//! vowel mark doubles the vowel ("rāmen" → "raamen"). The views mark the result as approximate.

use crate::lyrics::{Line, Lyrics, Origin, Word};

/// Fills `Line::roman` for the kana-only lines of Japanese lyrics without Apple's
/// pronunciation, keeping word timing (each word gets the romaji of its own kana). Sets
/// `Lyrics::roman` to `Approx` when a line was converted. Lyrics with Apple's pronunciation, or in
/// another language, are left alone.
pub fn fill(l: &mut Lyrics) {
    if l.roman.is_some() || l.lang_key() != "ja" {
        return;
    }
    let mut any = false;
    for line in &mut l.lines {
        any |= fill_line(line);
    }
    if any {
        l.roman = Some(Origin::Approx);
    }
}

fn fill_line(line: &mut Line) -> bool {
    if line.roman.is_some() {
        return false;
    }
    // Words concatenate to the line (`Line::words`), so convert them as one run of characters
    // (a small っ at the end of one word doubles the consonant starting the next) and cut the
    // output back at the word edges.
    let (chars, edges): (Vec<char>, Vec<usize>) = if line.words.is_empty() {
        (line.text.chars().collect(), Vec::new())
    } else {
        let mut chars = Vec::new();
        let mut edges = Vec::new();
        for w in &line.words {
            chars.extend(w.text.chars());
            edges.push(chars.len());
        }
        (chars, edges)
    };
    let Some(out) = convert(&chars) else { return false };
    let tidy = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ");
    if edges.is_empty() {
        line.roman = Some(tidy(out.concat()));
        return true;
    }
    let mut from = 0;
    let mut words = Vec::with_capacity(line.words.len());
    for (w, &to) in line.words.iter().zip(&edges) {
        let text = out[from..to].concat();
        // Keep the word's trailing space, as `Word::text` does.
        let trail = text.ends_with(char::is_whitespace);
        let mut t = tidy(text);
        if trail && !t.is_empty() {
            t.push(' ');
        }
        words.push(Word { start: w.start, end: w.end, text: t });
        from = to;
    }
    if let Some(w) = words.last_mut() {
        w.text = w.text.trim_end().to_string();
    }
    line.roman = Some(tidy(words.iter().map(|w| w.text.as_str()).collect()));
    line.roman_words = words;
    true
}

/// Romaji of one line, as the text emitted for each input character (a digraph's second kana
/// emits nothing). None unless the line is kana (with punctuation, spaces, Latin letters and
/// digits) and has at least one kana.
pub fn convert(chars: &[char]) -> Option<Vec<String>> {
    let kana: Vec<Option<char>> = chars.iter().map(|&c| to_hiragana(c)).collect();
    if !kana.iter().any(Option::is_some) {
        return None;
    }
    let mut out: Vec<String> = vec![String::new(); chars.len()];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let Some(h) = kana[i] else {
            out[i] = other(c)?;
            i += 1;
            continue;
        };
        match h {
            'っ' => {
                // Doubles the consonant that follows: っか → kka, っち → tchi.
                let next = syllable(&kana, i + 1).map(|(s, _)| s);
                out[i] = match next.as_deref().and_then(|s| s.chars().next()) {
                    Some(_) if next.as_deref().is_some_and(|s| s.starts_with("ch")) => "t".into(),
                    Some(f) if !"aiueon".contains(f) => f.to_string(),
                    _ => String::new(),
                };
                i += 1;
            }
            'ん' => {
                let next = syllable(&kana, i + 1).map(|(s, _)| s);
                out[i] = match next.as_deref().and_then(|s| s.chars().next()) {
                    Some(f) if "aiueoy".contains(f) => "n'".into(),
                    _ => "n".into(),
                };
                i += 1;
            }
            'ー' => {
                // The long vowel mark repeats the vowel before it.
                let prev = out[..i].iter().rev().flat_map(|s| s.chars().rev()).next();
                out[i] = prev.filter(|p| "aiueo".contains(*p)).map(String::from).unwrap_or_default();
                i += 1;
            }
            _ => {
                let (s, n) = syllable(&kana, i)?;
                out[i] = s;
                i += n;
            }
        }
    }
    Some(out)
}

/// The kana at `i` as one syllable (with a small kana after it), and how many characters it took.
fn syllable(kana: &[Option<char>], i: usize) -> Option<(String, usize)> {
    let h = (*kana.get(i)?)?;
    if matches!(h, 'っ' | 'ん' | 'ー') {
        return Some((if h == 'ん' { "n" } else { "" }.into(), 1));
    }
    let base = single(h)?;
    let small = kana.get(i + 1).copied().flatten();
    if let Some(s) = small {
        // きゃ kya, しゃ sha, ちゃ cha, じゃ ja.
        if let Some(y) = match s { 'ゃ' => Some("a"), 'ゅ' => Some("u"), 'ょ' => Some("o"), _ => None } {
            let head = match base {
                "shi" => Some("sh"),
                "chi" => Some("ch"),
                "ji" => Some("j"),
                b if b.len() == 2 && b.ends_with('i') => Some(&b[..1]),
                _ => None,
            };
            if let Some(head) = head {
                let mid = if matches!(head, "sh" | "ch" | "j") { "" } else { "y" };
                return Some((format!("{head}{mid}{y}"), 2));
            }
        }
        // ファ fa, ティ ti, ディ di, ウィ wi, シェ she, チェ che, ジェ je, ヴァ va, トゥ tu, イェ ye.
        if let Some(v) = match s { 'ぁ' => Some('a'), 'ぃ' => Some('i'), 'ぅ' => Some('u'), 'ぇ' => Some('e'), 'ぉ' => Some('o'), _ => None } {
            let head = match base {
                "u" => Some("w"),
                "i" => Some("y"),
                "te" | "to" => Some("t"),
                "de" | "do" => Some("d"),
                "fu" => Some("f"),
                "vu" => Some("v"),
                "tsu" => Some("ts"),
                "shi" => Some("sh"),
                "chi" => Some("ch"),
                "ji" => Some("j"),
                "ku" => Some("kw"),
                "gu" => Some("gw"),
                _ => None,
            };
            if let Some(head) = head {
                return Some((format!("{head}{v}"), 2));
            }
        }
    }
    Some((base.into(), 1))
}

/// Katakana → hiragana (ヴ → ゔ); hiragana and the long vowel mark as they are; None for anything else.
fn to_hiragana(c: char) -> Option<char> {
    match c as u32 {
        0x3041..=0x3096 => Some(c),
        0x30A1..=0x30F6 => char::from_u32(c as u32 - 0x60),
        0x30FC => Some('ー'),
        _ => None,
    }
}

/// A character that isn't kana: kept (Latin letters, digits, spaces), translated (Japanese
/// punctuation), or None (kanji and anything else, which make the line unconvertible).
fn other(c: char) -> Option<String> {
    Some(match c {
        c if c.is_ascii() => c.to_string(),
        c if c.is_whitespace() => " ".into(),
        '、' | '，' => ", ".into(),
        '。' | '．' => ". ".into(),
        '・' => " ".into(),
        '「' | '」' | '『' | '』' => "\"".into(),
        '〜' | '～' => "~".into(),
        '…' | '‥' => "…".into(),
        '♪' | '♡' | '♥' | '☆' | '★' => c.to_string(),
        // Full-width ASCII: ！ → !, Ａ → A.
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0)?.to_string(),
        _ => return None,
    })
}

/// One hiragana in Hepburn.
fn single(h: char) -> Option<&'static str> {
    const ROWS: &[(char, &str)] = &[
        ('あ', "a"), ('い', "i"), ('う', "u"), ('え', "e"), ('お', "o"),
        ('ぁ', "a"), ('ぃ', "i"), ('ぅ', "u"), ('ぇ', "e"), ('ぉ', "o"),
        ('か', "ka"), ('き', "ki"), ('く', "ku"), ('け', "ke"), ('こ', "ko"),
        ('が', "ga"), ('ぎ', "gi"), ('ぐ', "gu"), ('げ', "ge"), ('ご', "go"),
        ('さ', "sa"), ('し', "shi"), ('す', "su"), ('せ', "se"), ('そ', "so"),
        ('ざ', "za"), ('じ', "ji"), ('ず', "zu"), ('ぜ', "ze"), ('ぞ', "zo"),
        ('た', "ta"), ('ち', "chi"), ('つ', "tsu"), ('て', "te"), ('と', "to"),
        ('だ', "da"), ('ぢ', "ji"), ('づ', "zu"), ('で', "de"), ('ど', "do"),
        ('な', "na"), ('に', "ni"), ('ぬ', "nu"), ('ね', "ne"), ('の', "no"),
        ('は', "ha"), ('ひ', "hi"), ('ふ', "fu"), ('へ', "he"), ('ほ', "ho"),
        ('ば', "ba"), ('び', "bi"), ('ぶ', "bu"), ('べ', "be"), ('ぼ', "bo"),
        ('ぱ', "pa"), ('ぴ', "pi"), ('ぷ', "pu"), ('ぺ', "pe"), ('ぽ', "po"),
        ('ま', "ma"), ('み', "mi"), ('む', "mu"), ('め', "me"), ('も', "mo"),
        ('や', "ya"), ('ゆ', "yu"), ('よ', "yo"), ('ゃ', "ya"), ('ゅ', "yu"), ('ょ', "yo"),
        ('ら', "ra"), ('り', "ri"), ('る', "ru"), ('れ', "re"), ('ろ', "ro"),
        ('わ', "wa"), ('ゎ', "wa"), ('ゐ', "i"), ('ゑ', "e"), ('を', "o"), ('ん', "n"),
        ('ゔ', "vu"), ('ゕ', "ka"), ('ゖ', "ke"),
    ];
    ROWS.iter().find(|(k, _)| *k == h).map(|(_, r)| *r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> Option<String> {
        let chars: Vec<char> = s.chars().collect();
        convert(&chars).map(|o| o.concat().split_whitespace().collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn hepburn_basics() {
        assert_eq!(r("さくら").as_deref(), Some("sakura"));
        assert_eq!(r("しんじつ").as_deref(), Some("shinjitsu"));
        assert_eq!(r("ふじ").as_deref(), Some("fuji"));
        assert_eq!(r("きょう").as_deref(), Some("kyou"));
        assert_eq!(r("しゃしん").as_deref(), Some("shashin"));
        assert_eq!(r("ちゃんと").as_deref(), Some("chanto"));
        assert_eq!(r("じゅう").as_deref(), Some("juu"));
        assert_eq!(r("りょこう").as_deref(), Some("ryokou"));
        assert_eq!(r("を").as_deref(), Some("o"));
    }

    #[test]
    fn small_tsu_n_and_long_vowels() {
        assert_eq!(r("きって").as_deref(), Some("kitte"));
        assert_eq!(r("まっちゃ").as_deref(), Some("matcha"));
        assert_eq!(r("ずっと").as_deref(), Some("zutto"));
        assert_eq!(r("きんえん").as_deref(), Some("kin'en"));
        assert_eq!(r("こんや").as_deref(), Some("kon'ya"));
        assert_eq!(r("さんぽ").as_deref(), Some("sanpo"));
        assert_eq!(r("ラーメン").as_deref(), Some("raamen"));
        assert_eq!(r("あっ").as_deref(), Some("a"), "a small tsu at the end adds nothing");
    }

    #[test]
    fn katakana_and_loanword_sounds() {
        assert_eq!(r("カタカナ").as_deref(), Some("katakana"));
        assert_eq!(r("パーティー").as_deref(), Some("paatii"));
        assert_eq!(r("ファイト").as_deref(), Some("faito"));
        assert_eq!(r("ディスコ").as_deref(), Some("disuko"));
        assert_eq!(r("ウェイ").as_deref(), Some("wei"));
        assert_eq!(r("シェア").as_deref(), Some("shea"));
        assert_eq!(r("ヴァイオリン").as_deref(), Some("vaiorin"));
    }

    #[test]
    fn punctuation_latin_and_spaces() {
        assert_eq!(r("ねえ、Baby　いこうよ！").as_deref(), Some("nee, Baby ikouyo!"));
        assert_eq!(r("「はい」").as_deref(), Some("\"hai\""));
        assert_eq!(r("ラララ ♪").as_deref(), Some("rarara ♪"));
    }

    #[test]
    fn kanji_or_no_kana_is_none() {
        assert_eq!(r("夜に駆ける"), None, "kanji needs a dictionary");
        assert_eq!(r("君の名は"), None);
        assert_eq!(r("Only English here"), None);
        assert_eq!(r("사랑해"), None);
        assert_eq!(r(""), None);
    }

    fn lyrics(lines: Vec<Line>, lang: &str) -> Lyrics {
        Lyrics { synced: true, lines, lang: Some(lang.into()), ..Lyrics::default() }
    }

    #[test]
    fn fill_converts_kana_lines_only_and_marks_approx() {
        let line = |t: &str| Line { text: t.into(), ..Line::default() };
        let mut l = lyrics(vec![line("さよなら"), line("夜に駆ける"), line("Hello"), line("ありがとう")], "ja");
        fill(&mut l);
        assert_eq!(l.roman, Some(Origin::Approx));
        let got: Vec<Option<&str>> = l.lines.iter().map(|x| x.roman.as_deref()).collect();
        assert_eq!(got, [Some("sayonara"), None, None, Some("arigatou")]);
    }

    #[test]
    fn fill_keeps_word_timing_across_a_small_tsu() {
        let w = |s: f64, t: &str| Word { start: s, end: s + 0.5, text: t.into() };
        let mut l = lyrics(
            vec![Line { text: "ずっと いっしょ".into(), words: vec![w(1.0, "ずっ"), w(1.5, "と "), w(2.0, "いっ"), w(2.5, "しょ")], ..Line::default() }],
            "ja",
        );
        fill(&mut l);
        let line = &l.lines[0];
        assert_eq!(line.roman.as_deref(), Some("zutto issho"));
        let words: Vec<(f64, &str)> = line.roman_words.iter().map(|w| (w.start, w.text.as_str())).collect();
        assert_eq!(words, [(1.0, "zut"), (1.5, "to "), (2.0, "is"), (2.5, "sho")]);
    }

    #[test]
    fn fill_leaves_apple_and_other_languages_alone() {
        let line = |t: &str| Line { text: t.into(), ..Line::default() };
        let mut ko = lyrics(vec![line("さよなら")], "ko");
        fill(&mut ko);
        assert_eq!(ko.lines[0].roman, None);
        let mut apple = lyrics(vec![line("さよなら"), Line { roman: Some("sayounara".into()), ..line("さようなら") }], "ja");
        apple.roman = Some(Origin::Apple);
        fill(&mut apple);
        assert_eq!(apple.lines[0].roman, None, "Apple's pronunciation is never mixed with ours");
    }
}
