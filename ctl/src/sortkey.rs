//! Sort keys for names (artists, albums, songs, playlists) in the order Apple Music lists them:
//!
//! - case and Latin accents don't count ("Édith Piaf" sorts with "edith");
//! - a leading English article is skipped ("The Weeknd" sorts under W). The Music app keeps
//!   these prefixes per UI language (`SortPrefixes.loctable`); Uzumaki's UI is English, so only
//!   "The", "A" and "An" go, as in Apple Music in English;
//! - leading punctuation and symbols are skipped ("$uicideboy$" sorts under U);
//! - names that start with a letter come first, then everything else (digits, other scripts,
//!   symbols only), as Apple's "#" group comes last ("21 Savage" after "ZZ Top");
//! - numbers compare by value ("Track 2" before "Track 10").
//!
//! [`key`] builds a string that compares in that order with plain `Ord`, so callers compute it
//! once per list and sort by it (`sort_by_cached_key`, or a cached key vector).

/// Lower-case, with Latin accents removed and ligatures spelled out ("Æ" is "ae", "ß" is "ss").
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let base = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
            'ď' | 'đ' | 'ð' => 'd',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
            'ĥ' | 'ħ' => 'h',
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
            'ĵ' => 'j',
            'ķ' => 'k',
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
            'ŕ' | 'ŗ' | 'ř' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
            'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'ŵ' => 'w',
            'ý' | 'ÿ' | 'ŷ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            'æ' => {
                out.push_str("ae");
                continue;
            }
            'œ' => {
                out.push_str("oe");
                continue;
            }
            'ß' => {
                out.push_str("ss");
                continue;
            }
            'þ' => {
                out.push_str("th");
                continue;
            }
            // Curly quotes as straight ones, so "Don’t" and "Don't" are the same name.
            '‘' | '’' | 'ʼ' => '\'',
            c => c,
        };
        out.push(base);
    }
    out
}

/// The English articles Apple Music skips at the start of a name.
const ARTICLES: [&str; 3] = ["the ", "an ", "a "];

/// `f` (folded) from its first letter or digit; all of it when it has none.
fn from_first_alnum(f: &str) -> &str {
    f.find(char::is_alphanumeric).map_or(f, |i| &f[i..])
}

/// The folded name as it sorts: leading symbols and one leading article dropped. Empty for an
/// empty name.
fn core(f: &str) -> &str {
    let mut rest = from_first_alnum(f);
    for a in ARTICLES {
        // Only a whole word followed by more name: "A" and "The The" keep what makes the name.
        if let Some(after) = rest.strip_prefix(a) {
            let after = from_first_alnum(after);
            if after.chars().next().is_some_and(char::is_alphanumeric) {
                rest = after;
            }
            break;
        }
    }
    rest
}

/// Whether a name sorts in the letters (A to Z) or in Apple's trailing "#" group.
fn lettered(core: &str) -> bool {
    core.chars().next().is_some_and(|c| c.is_ascii_lowercase())
}

/// The sort key of a name: names compare in Apple Music's order when their keys compare with
/// `Ord`. Empty for an empty (or blank) name, so callers can put those last.
pub fn key(name: &str) -> String {
    let f = fold(name.trim());
    if f.is_empty() {
        return String::new();
    }
    let c = core(&f);
    let mut out = String::with_capacity(f.len() * 2 + 2);
    // Letters first, then the "#" group.
    out.push(if lettered(c) { '1' } else { '2' });
    // Numbers by value: each run of digits as its length (one char) then the digits without
    // leading zeros, so a longer number is a bigger one.
    let mut chars = c.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_digit() {
            let mut run = String::from(ch);
            while let Some(d) = chars.next_if(char::is_ascii_digit) {
                run.push(d);
            }
            let digits = run.trim_start_matches('0');
            let digits = if digits.is_empty() { "0" } else { digits };
            // Lengths from '1' up: below the letters, so "4 non blondes" before "4am" too.
            out.push(char::from_u32(0x30 + digits.len().min(0x2f) as u32).unwrap_or('_'));
            out.push_str(digits);
        } else {
            out.push(ch);
        }
    }
    // Ties ("The Weeknd" and "Weeknd") fall back to the whole folded name; names that differ
    // only in case or accents tie, so a stable sort keeps their order.
    out.push('\0');
    out.push_str(&f);
    out
}

/// The letter a name is listed under in an A-Z index: 'A' to 'Z', or '#' (digits, other scripts,
/// symbols only), the last group.
pub fn bucket(name: &str) -> char {
    let f = fold(name.trim());
    match core(&f).chars().next() {
        Some(c) if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// The A-Z index in Apple's order: '#' last.
pub const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ#";

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut v: Vec<&str> = names.to_vec();
        v.sort_by_cached_key(|n| key(n));
        v.into_iter().map(String::from).collect()
    }

    #[test]
    fn apple_music_order_on_real_names() {
        let names = [
            "21 Savage",
            "$uicideboy$",
            "The Weeknd",
            "A$AP Rocky",
            "Édith Piaf",
            "eminem",
            "ZZ Top",
            "Weezer",
            "The Beatles",
            "Aaliyah",
            "2Pac",
            "a-ha",
            "Ed Sheeran",
            "billie eilish",
            "Bad Bunny",
            "宇多田ヒカル",
            "!!!",
            "50 Cent",
            "The 1975",
            "A Tribe Called Quest",
            "Arctic Monkeys",
        ];
        assert_eq!(
            sorted(&names),
            [
                // Under A: "A$AP" and "a-ha" by their own letters, "A Tribe…" under T.
                "A$AP Rocky",
                "a-ha",
                "Aaliyah",
                "Arctic Monkeys",
                "Bad Bunny",
                "The Beatles",
                "billie eilish",
                "Ed Sheeran",
                "Édith Piaf",
                "eminem",
                "A Tribe Called Quest",
                "$uicideboy$",
                "The Weeknd",
                "Weezer",
                "ZZ Top",
                // The "#" group, last: symbols only, numbers by value, then other scripts.
                "!!!",
                "2Pac",
                "21 Savage",
                "50 Cent",
                "The 1975",
                "宇多田ヒカル",
            ]
        );
    }

    #[test]
    fn buckets_follow_the_same_rules() {
        assert_eq!(bucket("The Weeknd"), 'W');
        assert_eq!(bucket("$uicideboy$"), 'U');
        assert_eq!(bucket("21 Savage"), '#');
        assert_eq!(bucket("A$AP Rocky"), 'A');
        assert_eq!(bucket("Édith Piaf"), 'E');
        assert_eq!(bucket("lowercase name"), 'L');
        assert_eq!(bucket("An Horse"), 'H');
        assert_eq!(bucket("宇多田ヒカル"), '#');
        assert_eq!(bucket(""), '#');
        assert_eq!(LETTERS.chars().last(), Some('#'));
    }

    #[test]
    fn articles_only_as_whole_leading_words() {
        // A name that is only an article, or an article and symbols, keeps it.
        assert_eq!(bucket("The The"), 'T');
        assert_eq!(bucket("A"), 'A');
        assert_eq!(bucket("Theory of a Deadman"), 'T');
        assert_eq!(bucket("Another Level"), 'A');
        assert_eq!(bucket("Abba"), 'A');
        // Only English: Apple Music in English sorts "Les Négresses Vertes" under L.
        assert_eq!(bucket("Les Négresses Vertes"), 'L');
        assert_eq!(bucket("Die Antwoord"), 'D');
        // One article only.
        assert_eq!(bucket("The A Team"), 'A');
    }

    #[test]
    fn case_accents_and_numbers() {
        assert!(key("beyoncé") < key("Bjork"));
        assert!(key("Track 2") < key("Track 10"));
        assert!(key("Track 9") < key("Track 09b"));
        assert!(key("Vol. 007") > key("Vol. 6"));
        assert!(key("Mötley Crüe") < key("Muse"));
        assert_eq!(key("Don't"), key("Don’t"));
        assert_eq!(fold("Æon Straße Œuvre"), "aeon strasse oeuvre");
        assert_eq!(key(""), "");
        assert_eq!(key("   "), "");
    }

    #[test]
    fn ties_are_stable_and_total() {
        // Same core, different full names: a fixed order. Only case or accents apart: a tie.
        assert!(key("The Weeknd") != key("Weeknd"));
        assert_eq!(key("weeknd"), key("Weeknd"));
        assert_eq!(key("Beyoncé"), key("BEYONCE"));
        assert!(key("Weeknd") < key("Weezer"));
        assert!(key("The Weeknd") < key("Weezer"));
    }
}
