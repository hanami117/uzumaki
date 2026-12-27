use super::*;
use parley::fontique::{Blob, Collection, CollectionOptions};
use parley::{FontContext, FontFamily, FontFamilyName, Layout, LayoutContext, PositionedLayoutItem};
use skrifa::MetadataProvider;
use std::sync::Arc;

fn maps(data: &[u8], ch: char) -> bool {
    skrifa::FontRef::new(data).unwrap().charmap().map(ch).is_some_and(|g| g.to_u32() != 0)
}

/// Cutting Inter to Cyrillic: Cyrillic letters stay, Latin ones go, the family name stays.
#[test]
fn a_cut_font_keeps_only_its_blocks() {
    let mut data = INTER[0].to_vec();
    assert!(maps(&data, 'A') && maps(&data, 'Ж'));
    let kept = cut_cmap(&mut data, &[(0x0400, 0x04FF)]).unwrap();
    assert!(kept > 100, "{kept}");
    assert!(maps(&data, 'Ж') && maps(&data, 'я'));
    assert!(!maps(&data, 'A') && !maps(&data, ' ') && !maps(&data, '—'));
    assert_eq!(family_names(&data).unwrap(), ["Inter"]);
    // The same glyphs as before the cut.
    let before = skrifa::FontRef::new(INTER[0]).unwrap().charmap().map('Ж');
    assert_eq!(skrifa::FontRef::new(&data).unwrap().charmap().map('Ж'), before);
}

/// A cut that can't fit in the old table's space fails and changes nothing.
#[test]
fn a_cut_that_doesnt_fit_leaves_the_font_alone() {
    let mut data = INTER[0].to_vec();
    match cut_cmap(&mut data, &[(0, 0x10FFFF)]) {
        Ok(kept) => assert!(kept > 2000 && maps(&data, 'A') && maps(&data, 'Ж')),
        Err(_) => assert_eq!(data, INTER[0]),
    }
    let mut empty = INTER[0].to_vec();
    assert_eq!(cut_cmap(&mut empty, &[(0xA000, 0xA4CF)]).unwrap(), 0, "Inter has no Yi");
}

#[test]
fn the_family_list_puts_inter_then_symbols_then_the_added_fonts() {
    let added = ["Noto Sans Yi".to_string(), "Apple Symbols".to_string(), "Kefa III".to_string()];
    let list = family_list(&[".SF NS", "Apple Symbols"], added.iter());
    assert_eq!(list, r#"Inter, ".SF NS", "Apple Symbols", "Noto Sans Yi", "Kefa III""#);
    let parsed: Vec<_> = FontFamilyName::parse_css_list(&list).flatten().collect();
    assert_eq!(parsed.len(), 5);
    assert_eq!(parsed[1], FontFamilyName::named(".SF NS"));
}

#[test]
fn candidates_follow_the_wanted_order() {
    let files: Vec<(String, PathBuf)> = [
        "NotoSansYi-Bold.ttf", "NotoSansYi-Regular.ttf", "notosansarmenian-regular.otf", "NotoSansTamilUI-Regular.ttf",
        "NotoSansTamil-Regular.ttf", "NotoSansTamil.txt",
    ]
    .iter()
    .filter_map(|n| Some((file_key(n)?, PathBuf::from(format!("/f/{n}")))))
    .collect();
    assert_eq!(files.len(), 5, "not a font: {files:?}");
    if cfg!(any(target_os = "macos", windows)) {
        let p = |n: &str| PathBuf::from(format!("/f/{n}"));
        assert_eq!(candidates(&files, &["Missing.ttf", "notosansyi-regular.TTF", "NotoSansTamil-Regular.ttf"]), [p("NotoSansYi-Regular.ttf"), p("NotoSansTamil-Regular.ttf")]);
        assert!(candidates(&files, &["notosansyi"]).is_empty(), "exact names only");
    } else {
        let p = |n: &str| PathBuf::from(format!("/f/{n}"));
        assert_eq!(candidates(&files, &["missing", "notosansyi"]), [p("NotoSansYi-Regular.ttf")]);
        assert_eq!(candidates(&files, &["notosanstamil", "notosansarmenian"]), [p("NotoSansTamil-Regular.ttf"), p("notosansarmenian-regular.otf")]);
    }
}

/// Text shaped as Rune shapes it: the app's fonts in a collection without system fonts, and
/// the family list. (glyph ids, the font data of each glyph's run).
fn shape(fonts: &[&'static [u8]], list: &str, text: &str) -> Vec<(u32, *const u8)> {
    let mut fcx = FontContext { collection: Collection::new(CollectionOptions { shared: false, system_fonts: false }), source_cache: Default::default() };
    for data in fonts {
        fcx.collection.register_fonts(Blob::new(Arc::new(*data)), None);
    }
    let families: Vec<FontFamilyName<'_>> = FontFamilyName::parse_css_list(list).flatten().collect();
    let mut lcx: LayoutContext<[u8; 4]> = LayoutContext::new();
    let mut b = lcx.ranged_builder(&mut fcx, text, 1.0, true);
    b.push_default(FontFamily::from(families.as_slice()));
    let mut layout: Layout<[u8; 4]> = b.build(text);
    layout.break_all_lines(None);
    let mut out = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                let font = run.run().font().data.data().as_ptr();
                out.extend(run.glyphs().map(|g| (g.id, font)));
            }
        }
    }
    out
}

/// Samples of the scripts `fonts.rs` covers (the bug report's artist first).
const SAMPLES: &[(&str, &str)] = &[
    ("Yi", "ꉈꀧ꒒꒒ꁄꍈꍈꀧ꒦ꉈ ꉣꅔꎡꅔꁕꁄ"),
    ("Armenian", "Հայերեն"),
    ("Georgian", "ქართული"),
    ("Ethiopic", "አማርኛ"),
    ("Gurmukhi", "ਪੰਜਾਬੀ"),
    ("Gujarati", "ગુજરાતી"),
    ("Oriya", "ଓଡ଼ିଆ"),
    ("Tamil", "தமிழ்"),
    ("Telugu", "తెలుగు"),
    ("Kannada", "ಕನ್ನಡ"),
    ("Malayalam", "മലയാളം"),
    ("Sinhala", "සිංහල"),
    ("Lao", "ລາວ"),
    ("Tibetan", "བོད"),
    ("Myanmar", "မြန်မာ"),
    ("Khmer", "ខ្មែរ"),
    ("Mongolian", "ᠮᠣᠩᠭᠣᠯ"),
    ("Cherokee", "ᏣᎳᎩ"),
    ("Canadian Syllabics", "ᐃᓄᒃᑎᑐᑦ"),
    ("Tifinagh", "ⵜⴰⵎⴰⵣⵉⵖⵜ"),
    ("Thaana", "ދިވެހި"),
    ("N'Ko", "ߒߞߏ"),
];

/// With the fonts this system has: each added script shapes with no missing glyph (Inter alone
/// draws them all as .notdef), Latin stays on Inter, and text in other scripts (CJK
/// punctuation, Hindi's danda, symbols) never lands on an added font, though Noto Sans Yi and
/// Noto Sans Mongolian have 「」、。 and the Indic fonts the danda.
#[test]
fn added_fonts_draw_their_scripts_and_nothing_else() {
    let added = find_and_load(SCRIPTS);
    if added.is_empty() {
        eprintln!("no font for other scripts on this system: skipped");
        return;
    }
    let mut fonts: Vec<&'static [u8]> = INTER.to_vec();
    fonts.extend(added.iter().map(|a| a.data));
    let list = family_list(&[], added.iter().flat_map(|a| a.families.iter()));
    let ours: Vec<*const u8> = added.iter().map(|a| a.data.as_ptr()).collect();
    let inter = INTER.map(<[u8]>::as_ptr);
    for (script, text) in SAMPLES {
        let glyphs = shape(&fonts, &list, text);
        let inter_only = shape(&INTER, "Inter", text);
        assert!(inter_only.iter().any(|g| g.0 == 0), "{script}: Inter alone already draws it");
        if !added.iter().any(|a| a.scripts.contains(script)) {
            eprintln!("{script}: no font on this system");
            continue;
        }
        let missing = glyphs.iter().filter(|g| g.0 == 0).count();
        assert_eq!(missing, 0, "{script} {text}: {missing} missing glyphs of {}", glyphs.len());
        assert!(glyphs.iter().any(|g| ours.contains(&g.1)), "{script}: drawn by an added font");
    }
    for text in ["Sheena Ringo & Daiki Tsuneta", "Земфира — Μάνος", "椎名林檎 「丸の内」、。・ＡＢＣ", "हिन्दी गाना।", "♪ ★ → ✓"] {
        for (id, font) in shape(&fonts, &list, text) {
            assert!(!ours.contains(&font), "{text}: glyph {id} from an added font");
            if text.is_ascii() {
                assert!(inter.contains(&font) && id != 0, "{text}: Latin stays on Inter");
            }
        }
    }
}

/// The bug report's line, as the player bar draws it: with the app's fonts every glyph exists.
#[cfg(target_os = "macos")]
#[test]
fn the_reported_artist_renders_on_macos() {
    let fonts = load();
    assert!(fonts.added.iter().any(|a| a.scripts.contains(&"Yi")), "macOS ships Noto Sans Yi");
    let text = "ꉈꀧ꒒꒒ꁄꍈꍈꀧ꒦ꉈ ꉣꅔꎡꅔꁕꁄ, Sheena Ringo & Daiki Tsuneta \u{2014} 百薬の長";
    let glyphs = shape(fonts.fonts, fonts.families.0, text);
    let yi: Vec<_> = glyphs.iter().take(17).collect();
    assert!(yi.iter().all(|g| g.0 != 0), "{yi:?}");
    assert!(fonts.families.0.starts_with("Inter, \"System Font\""));
    assert_eq!(&fonts.fonts[..3], &INTER[..]);
}

/// Finding and cutting the fonts stays cheap: files are mapped, only their cmaps touched.
#[test]
fn loading_is_quick() {
    // The quickest of three: the first one also waits for the disk, which took a shared Windows
    // machine on GitHub 605 ms once and 2.2 s another time.
    let took = [(); 3].map(|()| {
        let fonts = load();
        log(&fonts);
        fonts.took
    });
    let limit = if std::env::var_os("CI").is_some() { 2000 } else { 500 };
    assert!(took.iter().min().unwrap().as_millis() < limit, "{took:?}");
}

/// A cmap too tight to cut in place: the copy has the cut table appended and its record moved;
/// the original bytes stay as they were.
#[test]
fn a_copied_cut_appends_the_new_cmap() {
    let (data, kept) = cut_cmap_copy(INTER[0], &[(0x0400, 0x04FF)]).unwrap();
    assert!(kept > 100 && data.len() > INTER[0].len());
    assert_eq!(&data[..12], &INTER[0][..12], "same table directory header");
    assert!(maps(&data, 'Ж') && !maps(&data, 'A'));
    assert_eq!(family_names(&data).unwrap(), ["Inter"]);
    assert!(maps(INTER[0], 'A'), "the source is untouched");
}

/// A collection: every face gets the cut table, in place or appended.
#[cfg(target_os = "macos")]
#[test]
fn a_collection_is_cut_in_every_face() {
    let path = Path::new("/System/Library/Fonts/NotoSansArmenian.ttc");
    let Ok(source) = std::fs::read(path) else { return };
    let faces = |data: &[u8]| skrifa::raw::FileRef::new(data).unwrap().fonts().flatten().count();
    assert!(faces(&source) > 1);
    let (copied, _) = cut_cmap_copy(&source, ARMENIAN).unwrap();
    let mut in_place = source.clone();
    cut_cmap(&mut in_place, ARMENIAN).unwrap();
    for data in [&copied, &in_place] {
        for font in skrifa::raw::FileRef::new(data).unwrap().fonts().flatten() {
            let map = font.charmap();
            assert!(map.map('Ա').is_some() && map.map('A').is_none() && map.map(',').is_none());
        }
        assert_eq!(faces(data), faces(&source));
    }
}
