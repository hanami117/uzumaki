//! Fonts for the scripts Rune has no fonts of its own for, kept to their own characters.
//!
//! Rune (rev 2c23e0a) builds its font collection with no system fonts: Inter (bundled), the
//! platform's symbol and emoji families, CJK fonts (Han, kana, Hangul, Bopomofo) and, on first
//! use, fonts for Hebrew, Arabic, Devanagari, Bengali and Thai. For any other script it asks the
//! system for a font (until 2c23e0a it didn't, and they drew as empty boxes): Yi (Apple's name for
//! Sheena Ringo & Daiki Tsuneta's duo is written in Yi syllables, `ꉈꀧ꒒꒒ꁄꍈꍈꀧ꒦ꉈ ꉣꅔꎡꅔꁕꁄ`),
//! Armenian, Ethiopic, the South Indian scripts, Khmer, Lao, Myanmar, Tibetan, Mongolian and more.
//! But the font it finds then serves every later text, whole, so after one Yi title the Japanese
//! ones take their 「」、。 from the Yi font. So the app adds fonts for those scripts itself, cut
//! down to them, and Rune has nothing left to ask for: `AppSpec::fonts` and the family lists.
//!
//! - **Inter stays first.** A non-empty `AppSpec::fonts` replaces Rune's built-in Inter, so the
//!   same three faces (Regular, Medium, SemiBold; byte for byte Rune's) come first in the list.
//! - **Nothing that renders today changes font.** A family list is tried before Rune's per-script
//!   fallbacks, cluster by cluster, first font that has the glyph. So each added font is loaded
//!   as a private copy-on-write map of the system file with its `cmap` cut down to its own
//!   script's blocks: Noto Sans Yi can't take 「」、。 from Hiragino, nor a Tamil font the Hindi
//!   danda. Rune's symbol families come before them in the list too (as Rune puts them after the
//!   app's own list), so symbols and emoji keep their fonts.
//! - **No font bundled for these scripts:** only installed fonts are used (macOS and Windows
//!   ship them; on Linux the distribution's Noto packages). Missing ones leave that script as it
//!   was. Fonts that share a family name with one Rune loads itself are never used (the family
//!   would merge and Rune's fallback could get the cut-down copy).

use std::path::{Path, PathBuf};

/// Inter as Rune bundles it (`crates/rune/assets`, the same files at 2c23e0a).
const INTER: [&[u8]; 3] = [
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
];

/// A script, its Unicode blocks, and the font files that draw it, most preferred first: file
/// names on macOS and Windows (in `DIRS`), lowercase name fragments without spaces, dots or
/// dashes on Linux (as Rune matches its own fallbacks).
struct Script {
    name: &'static str,
    blocks: &'static [(u32, u32)],
    files: &'static [&'static str],
}

const YI: &[(u32, u32)] = &[(0xA000, 0xA48F), (0xA490, 0xA4CF)];
const ARMENIAN: &[(u32, u32)] = &[(0x0530, 0x058F), (0xFB13, 0xFB17)];
#[cfg_attr(target_os = "macos", allow(dead_code))] // System Font draws it there
const GEORGIAN: &[(u32, u32)] = &[(0x10A0, 0x10FF), (0x1C90, 0x1CBF), (0x2D00, 0x2D2F)];
const ETHIOPIC: &[(u32, u32)] = &[(0x1200, 0x139F), (0x2D80, 0x2DDF), (0xAB00, 0xAB2F)];
const GURMUKHI: &[(u32, u32)] = &[(0x0A00, 0x0A7F)];
const GUJARATI: &[(u32, u32)] = &[(0x0A80, 0x0AFF)];
const ORIYA: &[(u32, u32)] = &[(0x0B00, 0x0B7F)];
const TAMIL: &[(u32, u32)] = &[(0x0B80, 0x0BFF), (0x11FC0, 0x11FFF)];
const TELUGU: &[(u32, u32)] = &[(0x0C00, 0x0C7F)];
const KANNADA: &[(u32, u32)] = &[(0x0C80, 0x0CFF)];
const MALAYALAM: &[(u32, u32)] = &[(0x0D00, 0x0D7F)];
const SINHALA: &[(u32, u32)] = &[(0x0D80, 0x0DFF)];
const LAO: &[(u32, u32)] = &[(0x0E80, 0x0EFF)];
const TIBETAN: &[(u32, u32)] = &[(0x0F00, 0x0FFF)];
const MYANMAR: &[(u32, u32)] = &[(0x1000, 0x109F), (0xA9E0, 0xA9FF), (0xAA60, 0xAA7F)];
const KHMER: &[(u32, u32)] = &[(0x1780, 0x17FF), (0x19E0, 0x19FF)];
const MONGOLIAN: &[(u32, u32)] = &[(0x1800, 0x18AF), (0x11660, 0x1167F)];
const CHEROKEE: &[(u32, u32)] = &[(0x13A0, 0x13FF), (0xAB70, 0xABBF)];
const SYLLABICS: &[(u32, u32)] = &[(0x1400, 0x167F), (0x18B0, 0x18FF)];
const TIFINAGH: &[(u32, u32)] = &[(0x2D30, 0x2D7F)];
const THAANA: &[(u32, u32)] = &[(0x0780, 0x07BF)];
const NKO: &[(u32, u32)] = &[(0x07C0, 0x07FF)];

// macOS: the fonts Core Text falls back to for each script (`CTFontCreateForString`), all
// shipped with the system. Georgian is left out: Rune's System Font draws it.
#[cfg(target_os = "macos")]
const DIRS: &[&str] = &["/System/Library/Fonts", "/System/Library/Fonts/Supplemental"];
#[cfg(target_os = "macos")]
const SCRIPTS: &[Script] = &[
    Script { name: "Yi", blocks: YI, files: &["NotoSansYi-Regular.ttf"] },
    Script { name: "Armenian", blocks: ARMENIAN, files: &["NotoSansArmenian.ttc"] },
    Script { name: "Ethiopic", blocks: ETHIOPIC, files: &["KefaIII.ttf", "Kefa.ttc"] },
    Script { name: "Gurmukhi", blocks: GURMUKHI, files: &["MuktaMahee.ttc", "Gurmukhi Sangam MN.ttc"] },
    Script { name: "Gujarati", blocks: GUJARATI, files: &["KohinoorGujarati.ttc", "Gujarati Sangam MN.ttc"] },
    Script { name: "Oriya", blocks: ORIYA, files: &["NotoSansOriya.ttc", "Oriya Sangam MN.ttc"] },
    Script { name: "Tamil", blocks: TAMIL, files: &["Tamil Sangam MN.ttc"] },
    Script { name: "Telugu", blocks: TELUGU, files: &["KohinoorTelugu.ttc", "Telugu Sangam MN.ttc"] },
    Script { name: "Kannada", blocks: KANNADA, files: &["NotoSansKannada.ttc", "Kannada Sangam MN.ttc"] },
    Script { name: "Malayalam", blocks: MALAYALAM, files: &["Malayalam Sangam MN.ttc"] },
    Script { name: "Sinhala", blocks: SINHALA, files: &["Sinhala Sangam MN.ttc"] },
    Script { name: "Lao", blocks: LAO, files: &["Lao Sangam MN.ttf"] },
    Script { name: "Tibetan", blocks: TIBETAN, files: &["Kailasa.ttc"] },
    Script { name: "Myanmar", blocks: MYANMAR, files: &["NotoSansMyanmar.ttc", "Myanmar Sangam MN.ttc"] },
    Script { name: "Khmer", blocks: KHMER, files: &["Khmer Sangam MN.ttf"] },
    Script { name: "Mongolian", blocks: MONGOLIAN, files: &["NotoSansMongolian-Regular.ttf"] },
    Script { name: "Cherokee", blocks: CHEROKEE, files: &["PlantagenetCherokee.ttf"] },
    Script { name: "Canadian Syllabics", blocks: SYLLABICS, files: &["EuphemiaCAS.ttc"] },
    Script { name: "Tifinagh", blocks: TIFINAGH, files: &["NotoSansTifinagh-Regular.otf"] },
    Script { name: "Thaana", blocks: THAANA, files: &["NotoSansThaana-Regular.ttf"] },
    Script { name: "N'Ko", blocks: NKO, files: &["NotoSansNKo-Regular.ttf"] },
];

// Windows: the fonts Windows 10 and 11 install. Nirmala UI, Leelawadee UI and Segoe UI are
// Rune's own Devanagari/Bengali, Thai and Hebrew/Arabic fallbacks there, so never these.
#[cfg(windows)]
const SCRIPTS: &[Script] = &[
    Script { name: "Yi", blocks: YI, files: &["msyi.ttf"] },
    Script { name: "Armenian", blocks: ARMENIAN, files: &["sylfaen.ttf"] },
    Script { name: "Georgian", blocks: GEORGIAN, files: &["sylfaen.ttf"] },
    Script { name: "Ethiopic", blocks: ETHIOPIC, files: &["ebrima.ttf"] },
    Script { name: "Tifinagh", blocks: TIFINAGH, files: &["ebrima.ttf"] },
    Script { name: "N'Ko", blocks: NKO, files: &["ebrima.ttf"] },
    Script { name: "Gurmukhi", blocks: GURMUKHI, files: &["raavi.ttf"] },
    Script { name: "Gujarati", blocks: GUJARATI, files: &["shruti.ttf"] },
    Script { name: "Oriya", blocks: ORIYA, files: &["kalinga.ttf"] },
    Script { name: "Tamil", blocks: TAMIL, files: &["latha.ttf"] },
    Script { name: "Telugu", blocks: TELUGU, files: &["gautami.ttf"] },
    Script { name: "Kannada", blocks: KANNADA, files: &["tunga.ttf"] },
    Script { name: "Malayalam", blocks: MALAYALAM, files: &["kartika.ttf"] },
    Script { name: "Sinhala", blocks: SINHALA, files: &["iskpota.ttf"] },
    Script { name: "Lao", blocks: LAO, files: &["LaoUI.ttf"] },
    Script { name: "Khmer", blocks: KHMER, files: &["KhmerUI.ttf"] },
    Script { name: "Tibetan", blocks: TIBETAN, files: &["himalaya.ttf"] },
    Script { name: "Myanmar", blocks: MYANMAR, files: &["mmrtext.ttf"] },
    Script { name: "Mongolian", blocks: MONGOLIAN, files: &["monbaiti.ttf"] },
    Script { name: "Cherokee", blocks: CHEROKEE, files: &["gadugi.ttf"] },
    Script { name: "Canadian Syllabics", blocks: SYLLABICS, files: &["gadugi.ttf"] },
    Script { name: "Thaana", blocks: THAANA, files: &["mvboli.ttf"] },
];

// Linux: Noto first (Arch's noto-fonts, Debian's fonts-noto-core), then the older free fonts.
// FreeSans and DejaVu are Rune's own fallbacks, so never these.
#[cfg(not(any(target_os = "macos", windows)))]
const DIRS: &[&str] = &[];
#[cfg(not(any(target_os = "macos", windows)))]
const SCRIPTS: &[Script] = &[
    Script { name: "Yi", blocks: YI, files: &["notosansyi"] },
    Script { name: "Armenian", blocks: ARMENIAN, files: &["notosansarmenian"] },
    Script { name: "Georgian", blocks: GEORGIAN, files: &["notosansgeorgian"] },
    Script { name: "Ethiopic", blocks: ETHIOPIC, files: &["notosansethiopic", "abyssinicasil"] },
    Script { name: "Gurmukhi", blocks: GURMUKHI, files: &["notosansgurmukhi", "lohitgurmukhi"] },
    Script { name: "Gujarati", blocks: GUJARATI, files: &["notosansgujarati", "lohitgujarati"] },
    Script { name: "Oriya", blocks: ORIYA, files: &["notosansoriya", "lohitodia", "lohitoriya"] },
    Script { name: "Tamil", blocks: TAMIL, files: &["notosanstamil", "lohittamil"] },
    Script { name: "Telugu", blocks: TELUGU, files: &["notosanstelugu", "lohittelugu"] },
    Script { name: "Kannada", blocks: KANNADA, files: &["notosanskannada", "lohitkannada"] },
    Script { name: "Malayalam", blocks: MALAYALAM, files: &["notosansmalayalam", "lohitmalayalam"] },
    Script { name: "Sinhala", blocks: SINHALA, files: &["notosanssinhala", "lklug"] },
    Script { name: "Lao", blocks: LAO, files: &["notosanslao", "phetsarath"] },
    Script { name: "Tibetan", blocks: TIBETAN, files: &["notoseriftibetan", "jomolhari"] },
    Script { name: "Myanmar", blocks: MYANMAR, files: &["notosansmyanmar", "padauk"] },
    Script { name: "Khmer", blocks: KHMER, files: &["notosanskhmer", "khmeros"] },
    Script { name: "Mongolian", blocks: MONGOLIAN, files: &["notosansmongolian"] },
    Script { name: "Cherokee", blocks: CHEROKEE, files: &["notosanscherokee"] },
    Script { name: "Canadian Syllabics", blocks: SYLLABICS, files: &["notosanscanadianaboriginal"] },
    Script { name: "Tifinagh", blocks: TIFINAGH, files: &["notosanstifinagh"] },
    Script { name: "Thaana", blocks: THAANA, files: &["notosansthaana"] },
    Script { name: "N'Ko", blocks: NKO, files: &["notosansnko"] },
];

/// Rune's symbol families (`rune-text`'s `SYMBOL_FAMILIES` at 2c23e0a), which it puts
/// after the app's family list. Listed again before the added fonts, so a symbol one of them
/// also has keeps the font it has today.
#[cfg(target_vendor = "apple")]
const SYMBOL_FAMILIES: &[&str] = &["System Font", ".SF NS", ".SF UI", "Apple Symbols", ".SF NS Symbols", "Menlo", "Apple Color Emoji"];
#[cfg(windows)]
const SYMBOL_FAMILIES: &[&str] = &["Segoe UI Symbol", "Segoe UI Emoji"];
#[cfg(not(any(target_vendor = "apple", windows)))]
const SYMBOL_FAMILIES: &[&str] = &["DejaVu Sans", "Noto Sans", "Noto Sans Symbols 2", "Noto Sans Symbols2", "Noto Sans Symbols", "DejaVu Sans Mono", "Noto Color Emoji"];

/// Families Rune loads itself on some platform (symbols, mono, CJK, its script fallbacks, math).
/// An added font in one of these would join Rune's family; never used.
const RUNE_FAMILIES: &[&str] = &[
    "Inter", "Segoe UI", "Nirmala UI", "Leelawadee UI", "Tahoma", "Arial", "Arial Hebrew", "Geeza Pro", "FreeSans",
    "DejaVu Sans", "Kohinoor Devanagari", "Kohinoor Bangla", "Thonburi", "Cambria Math",
];

/// One font file added for `scripts`, cut down to their blocks.
pub struct Added {
    #[allow(dead_code)] // tests and debugging
    pub path: PathBuf,
    pub scripts: Vec<&'static str>,
    pub families: Vec<String>,
    pub data: &'static [u8],
}

/// What `AppSpec` gets: the fonts (Inter, then the added ones) and the family list for both
/// slots. With nothing to add, Rune's defaults (`&[]`, Inter), exactly as before.
pub struct Fonts {
    pub fonts: &'static [&'static [u8]],
    pub families: (&'static str, &'static str),
    pub added: Vec<Added>,
    /// How long finding and loading them took.
    pub took: std::time::Duration,
}

/// Finds and loads the installed fonts for the scripts Rune can't draw. Once, before
/// `App::new`; a few milliseconds (files are mapped, not read).
pub fn load() -> Fonts {
    let start = std::time::Instant::now();
    let added = find_and_load(SCRIPTS);
    let took = start.elapsed();
    if added.is_empty() {
        return Fonts { fonts: &[], families: ("Inter", "Inter"), added, took };
    }
    let mut fonts: Vec<&'static [u8]> = INTER.to_vec();
    fonts.extend(added.iter().map(|a| a.data));
    let list: &'static str = Box::leak(family_list(SYMBOL_FAMILIES, added.iter().flat_map(|a| a.families.iter())).into_boxed_str());
    Fonts { fonts: Box::leak(fonts.into_boxed_slice()), families: (list, list), added, took }
}

/// One line for the log: which scripts got which font.
pub fn log(fonts: &Fonts) {
    let ms = fonts.took.as_secs_f64() * 1000.0;
    if fonts.added.is_empty() {
        eprintln!("fonts: no font added for other scripts ({ms:.1} ms)");
        return;
    }
    let list: Vec<String> = fonts.added.iter().map(|a| format!("{} ({})", a.scripts.join(", "), a.families.join(", "))).collect();
    eprintln!("fonts: added {} ({ms:.1} ms)", list.join("; "));
}

/// `Inter, <symbol families>, <added families>`, quoted for Rune's CSS list parser (`.SF NS`
/// isn't a CSS identifier).
fn family_list<'a>(symbols: &[&'a str], added: impl Iterator<Item = &'a String>) -> String {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = String::from("Inter");
    for name in symbols.iter().copied().chain(added.map(String::as_str)) {
        if !seen.contains(&name) && !name.contains(['"', '\\']) {
            seen.push(name);
            out.push_str(", \"");
            out.push_str(name);
            out.push('"');
        }
    }
    out
}

/// A file to load: the scripts it serves and their blocks.
type Wanted = (PathBuf, Vec<&'static str>, Vec<(u32, u32)>);

fn find_and_load(scripts: &[Script]) -> Vec<Added> {
    let files = font_files();
    // Each script's installed candidates, most preferred first. First every candidate is tried
    // cut in place (no memory but the cmap's pages); a script none of whose files allows that
    // then gets its first candidate copied with the cut cmap appended.
    let mut left: Vec<(&Script, Vec<PathBuf>)> = scripts.iter().map(|s| (s, candidates(&files, s.files))).collect();
    let mut out: Vec<Added> = Vec::new();
    for copy in [false, true] {
        let mut failed: Vec<PathBuf> = Vec::new();
        loop {
            // One file can serve several scripts (Windows' Sylfaen: Armenian and Georgian):
            // loaded once, cut to the union of their blocks.
            let mut wanted: Vec<Wanted> = Vec::new();
            for (script, paths) in &left {
                let Some(path) = paths.iter().find(|p| !failed.contains(p)) else { continue };
                match wanted.iter_mut().find(|(p, ..)| p == path) {
                    Some((_, names, blocks)) => {
                        names.push(script.name);
                        blocks.extend_from_slice(script.blocks);
                    }
                    None => wanted.push((path.clone(), vec![script.name], script.blocks.to_vec())),
                }
            }
            if wanted.is_empty() {
                break;
            }
            for (path, scripts, blocks) in wanted {
                match load_cut(&path, &blocks, copy) {
                    Ok((data, families)) => {
                        left.retain(|(s, _)| !scripts.contains(&s.name));
                        out.push(Added { path, scripts, families, data });
                    }
                    Err(e) => {
                        if copy {
                            eprintln!("fonts: {} not used ({e})", path.display());
                        }
                        failed.push(path);
                    }
                }
            }
        }
    }
    out
}

/// Font files on this system: ([`file_key`], path).
fn font_files() -> Vec<(String, PathBuf)> {
    #[cfg(windows)]
    let dirs: Vec<PathBuf> = vec![
        std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from).join("Fonts"),
    ];
    #[cfg(not(windows))]
    let dirs: Vec<PathBuf> = DIRS.iter().map(PathBuf::from).collect();
    #[cfg(not(any(target_os = "macos", windows)))]
    let dirs = linux_dirs(dirs);
    let mut out = Vec::new();
    let mut stack = dirs;
    let mut visited = 0;
    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > 4096 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            // macOS and Windows: the files are named exactly, at the top of their folders.
            if cfg!(not(any(target_os = "macos", windows))) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            } else if let Some(key) = path.file_name().and_then(|n| file_key(&n.to_string_lossy())) {
                out.push((key, path));
            }
        }
    }
    out
}

/// The XDG font folders, as Rune walks them for its own fallbacks.
#[cfg(not(any(target_os = "macos", windows)))]
fn linux_dirs(mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    dirs.extend(data_home.map(|d| d.join("fonts")));
    dirs.extend(home.map(|h| h.join(".fonts")));
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("fonts")));
    dirs
}

/// A font file's name as `candidates` matches it, or None for other files: lowercase; on Linux
/// also without spaces, dots, dashes and underscores (`NotoSansTamil-Regular.ttf` →
/// `notosanstamilregularttf`), as Rune matches its own fallbacks.
fn file_key(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    if ![".ttf", ".otf", ".ttc", ".otc"].iter().any(|e| lower.ends_with(e)) {
        return None;
    }
    Some(if cfg!(any(target_os = "macos", windows)) { lower } else { lower.replace([' ', '.', '-', '_'], "") })
}

/// The files of `wanted` among `files` (keyed by [`file_key`]), in `wanted`'s order. macOS and
/// Windows: exact names (any case). Linux: name fragments, each giving its best match: the
/// regular face, then the shortest name.
fn candidates(files: &[(String, PathBuf)], wanted: &[&str]) -> Vec<PathBuf> {
    let exact = cfg!(any(target_os = "macos", windows));
    let mut out: Vec<PathBuf> = Vec::new();
    for w in wanted {
        let found = if exact {
            files.iter().find(|(k, _)| k.eq_ignore_ascii_case(w)).map(|(_, p)| p)
        } else {
            files
                .iter()
                .filter(|(k, _)| k.contains(w))
                .min_by_key(|(k, _)| (!k.contains("regular"), k.len()))
                .map(|(_, p)| p)
        };
        if let Some(p) = found.filter(|p| !out.contains(p)) {
            out.push(p.clone());
        }
    }
    out
}

/// Largest font file copied to memory when its `cmap` can't be cut in place.
const MAX_COPY: usize = 8 << 20;

/// `path` with its `cmap` cut to `blocks`, leaked (the app keeps its fonts for its whole run),
/// and the families it holds. Mapped copy-on-write and cut in place (only the cmap's pages are
/// copied); with `copy`, a file whose cmap is too tight for that (Debian's Noto Sans Lao, say)
/// is read into memory with the new cmap appended.
fn load_cut(path: &Path, blocks: &[(u32, u32)], copy: bool) -> Result<(&'static [u8], Vec<String>), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // SAFETY: a private (copy-on-write) map; the system's font files don't change while the app
    // runs (Rune maps the same folders' files the same way).
    let mut map = unsafe { memmap2::MmapOptions::new().map_copy(&file) }.map_err(|e| e.to_string())?;
    let (cut, kept) = match cut_cmap(&mut map, blocks) {
        Ok(kept) => (Cut::Mapped(map), kept),
        Err(e) if !copy || map.len() > MAX_COPY => return Err(e),
        Err(_) => {
            let (data, kept) = cut_cmap_copy(&map, blocks)?;
            (Cut::Copied(data), kept)
        }
    };
    if kept == 0 {
        return Err("no glyph in its script's blocks".into());
    }
    let families = family_names(cut.bytes())?;
    if let Some(f) = families.iter().find(|f| RUNE_FAMILIES.iter().any(|r| r.eq_ignore_ascii_case(f))) {
        return Err(format!("family {f} is one Rune loads"));
    }
    let data: &'static [u8] = match cut {
        Cut::Mapped(map) => &Box::leak(Box::new(map.make_read_only().map_err(|e| e.to_string())?))[..],
        Cut::Copied(data) => Box::leak(data.into_boxed_slice()),
    };
    Ok((data, families))
}

enum Cut {
    Mapped(memmap2::MmapMut),
    Copied(Vec<u8>),
}

impl Cut {
    fn bytes(&self) -> &[u8] {
        match self {
            Cut::Mapped(m) => m,
            Cut::Copied(v) => v,
        }
    }
}

/// The family names of every face, as fontique names them (typographic family, else family).
fn family_names(data: &[u8]) -> Result<Vec<String>, String> {
    use skrifa::MetadataProvider;
    use skrifa::string::StringId;
    let file = skrifa::raw::FileRef::new(data).map_err(|e| e.to_string())?;
    let mut out: Vec<String> = Vec::new();
    for font in file.fonts().flatten() {
        let name = font
            .localized_strings(StringId::TYPOGRAPHIC_FAMILY_NAME)
            .english_or_first()
            .or_else(|| font.localized_strings(StringId::FAMILY_NAME).english_or_first())
            .map(|s| s.chars().collect::<String>());
        if let Some(name) = name.filter(|n| !n.is_empty() && !out.contains(n)) {
            out.push(name);
        }
    }
    if out.is_empty() { Err("no family name".into()) } else { Ok(out) }
}

/// The cmap of every face in `data` (a font or a collection), cut to `blocks`: (first char,
/// last char, first glyph) groups, one plan per table (the faces of a collection can share one).
fn cmap_plans(data: &[u8], blocks: &[(u32, u32)]) -> Result<Vec<CmapPlan>, String> {
    use skrifa::MetadataProvider;
    let mut plans: Vec<CmapPlan> = Vec::new();
    let file = skrifa::raw::FileRef::new(data).map_err(|e| e.to_string())?;
    for font in file.fonts() {
        let font = font.map_err(|e| e.to_string())?;
        let cmap = font.table_data(skrifa::raw::types::Tag::new(b"cmap")).ok_or("no cmap")?;
        let bytes = cmap.as_bytes();
        let offset = bytes.as_ptr() as usize - data.as_ptr() as usize;
        if plans.iter().any(|p| p.offset == offset) {
            continue;
        }
        let mut groups: Vec<(u32, u32, u32)> = Vec::new();
        let mut kept = 0;
        for (ch, glyph) in font.charmap().mappings() {
            let glyph = glyph.to_u32();
            if glyph == 0 || !blocks.iter().any(|&(lo, hi)| (lo..=hi).contains(&ch)) {
                continue;
            }
            kept += 1;
            match groups.last_mut() {
                Some((start, end, first)) if ch == *end + 1 && glyph == *first + (ch - *start) => *end = ch,
                _ => groups.push((ch, ch, glyph)),
            }
        }
        plans.push(CmapPlan { offset, len: bytes.len(), groups, kept });
    }
    Ok(plans)
}

/// Rewrites the `cmap` of every face in `data` in place, keeping only the characters in
/// `blocks`: one format 12 subtable (Unicode full repertoire), listed for both the Unicode and
/// Windows platforms, where the old table was. Returns how many characters stay mapped (the
/// largest face's). All or nothing: when a new table wouldn't fit in its old one's space,
/// `data` is left as it was.
pub fn cut_cmap(data: &mut [u8], blocks: &[(u32, u32)]) -> Result<usize, String> {
    let plans = cmap_plans(data, blocks)?;
    let tables: Vec<Vec<u8>> = plans.iter().map(|p| cmap_format12(&p.groups)).collect();
    if let Some((p, _)) = plans.iter().zip(&tables).find(|(p, t)| t.len() > p.len) {
        return Err(format!("{} cmap groups don't fit in {} bytes", p.groups.len(), p.len));
    }
    for (p, table) in plans.iter().zip(&tables) {
        let dst = &mut data[p.offset..p.offset + p.len];
        dst[..table.len()].copy_from_slice(table);
        dst[table.len()..].fill(0);
    }
    Ok(plans.iter().map(|p| p.kept).max().unwrap_or(0))
}

/// `data` with the cut cmaps appended at its end and every face's `cmap` record pointing to
/// its new table; the old tables stay, unused. For fonts whose cmap is too tight for
/// [`cut_cmap`].
pub fn cut_cmap_copy(data: &[u8], blocks: &[(u32, u32)]) -> Result<(Vec<u8>, usize), String> {
    let plans = cmap_plans(data, blocks)?;
    let mut out = data.to_vec();
    let mut moved: Vec<(u32, u32, u32)> = Vec::new(); // (old offset, new offset, new length)
    for p in &plans {
        out.resize(out.len().next_multiple_of(4), 0);
        let table = cmap_format12(&p.groups);
        let at = u32::try_from(out.len()).map_err(|_| "font too large")?;
        moved.push((p.offset as u32, at, table.len() as u32));
        out.extend_from_slice(&table);
    }
    for rec in cmap_records(&out)? {
        let old = u32::from_be_bytes(out[rec + 8..rec + 12].try_into().unwrap());
        let (_, at, len) = moved.iter().find(|m| m.0 == old).ok_or("cmap record with no table")?;
        out[rec + 8..rec + 12].copy_from_slice(&at.to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&len.to_be_bytes());
    }
    Ok((out, plans.iter().map(|p| p.kept).max().unwrap_or(0)))
}

/// Byte positions of every face's `cmap` table record (tag, checksum, offset, length) in a font
/// file or collection.
fn cmap_records(data: &[u8]) -> Result<Vec<usize>, String> {
    let be32 = |at: usize| data.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize).ok_or("truncated font");
    let be16 = |at: usize| data.get(at..at + 2).map(|b| u16::from_be_bytes(b.try_into().unwrap()) as usize).ok_or("truncated font");
    let dirs: Vec<usize> = if data.starts_with(b"ttcf") {
        (0..be32(8)?).map(|i| be32(12 + 4 * i)).collect::<Result<_, _>>()?
    } else {
        vec![0]
    };
    let mut out = Vec::new();
    for dir in dirs {
        for i in 0..be16(dir + 4)? {
            let rec = dir + 12 + 16 * i;
            if data.get(rec..rec + 4) == Some(b"cmap") {
                out.push(rec);
            }
        }
    }
    if out.is_empty() { Err("no cmap record".into()) } else { Ok(out) }
}

/// One `cmap` table to rewrite: where it is in the file, its length, the (first char, last
/// char, first glyph) groups it keeps, and how many characters that is.
struct CmapPlan {
    offset: usize,
    len: usize,
    groups: Vec<(u32, u32, u32)>,
    kept: usize,
}

/// A `cmap` table with one format 12 subtable of `groups` (first char, last char, first glyph),
/// under encoding records (0, 4) and (3, 10).
fn cmap_format12(groups: &[(u32, u32, u32)]) -> Vec<u8> {
    let sub_len = 16 + 12 * groups.len() as u32;
    let mut t = Vec::with_capacity(20 + sub_len as usize);
    t.extend_from_slice(&0u16.to_be_bytes()); // version
    t.extend_from_slice(&2u16.to_be_bytes()); // numTables
    for (platform, encoding) in [(0u16, 4u16), (3, 10)] {
        t.extend_from_slice(&platform.to_be_bytes());
        t.extend_from_slice(&encoding.to_be_bytes());
        t.extend_from_slice(&20u32.to_be_bytes()); // subtable offset
    }
    t.extend_from_slice(&12u16.to_be_bytes()); // format
    t.extend_from_slice(&0u16.to_be_bytes()); // reserved
    t.extend_from_slice(&sub_len.to_be_bytes());
    t.extend_from_slice(&0u32.to_be_bytes()); // language
    t.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for &(start, end, glyph) in groups {
        t.extend_from_slice(&start.to_be_bytes());
        t.extend_from_slice(&end.to_be_bytes());
        t.extend_from_slice(&glyph.to_be_bytes());
    }
    t
}

#[cfg(test)]
#[path = "fonts_tests.rs"]
mod tests;
