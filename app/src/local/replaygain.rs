//! ReplayGain values from a file's tags, read when the player opens it (the scan index doesn't
//! keep them, so no rescan is needed and an edited tag counts at the next play).
//!
//! lofty maps every container's spelling to the same keys: ID3v2 `TXXX:REPLAYGAIN_*` (any case),
//! Vorbis comments (FLAC, Ogg), MP4 freeform `----:com.apple.iTunes:replaygain_*`, APE. Opus's
//! `R128_TRACK_GAIN`/`R128_ALBUM_GAIN` are Q7.8 dB against −23 LUFS; ReplayGain's reference is
//! −18 LUFS, so they count 5 dB more. (rodio's decoder keeps symphonia's metadata to itself,
//! and lofty already reads every tag the scan shows.)

use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;

use super::dsp::RgTags;

/// The file's ReplayGain values; none when it has no tags (or can't be read).
pub fn read(path: &Path) -> RgTags {
    let Ok(file) = lofty::read_from_path(path) else { return RgTags::default() };
    let find = |key: ItemKey| file.tags().iter().find_map(|t| t.get_string(key.clone()).map(str::to_owned));
    let mut tags = RgTags {
        track_gain: find(ItemKey::ReplayGainTrackGain).as_deref().and_then(parse_db),
        track_peak: find(ItemKey::ReplayGainTrackPeak).as_deref().and_then(parse_peak),
        album_gain: find(ItemKey::ReplayGainAlbumGain).as_deref().and_then(parse_db),
        album_peak: find(ItemKey::ReplayGainAlbumPeak).as_deref().and_then(parse_peak),
    };
    if tags.track_gain.is_none() {
        tags.track_gain = find(ItemKey::R128TrackGain).as_deref().and_then(parse_r128);
    }
    if tags.album_gain.is_none() {
        tags.album_gain = find(ItemKey::R128AlbumGain).as_deref().and_then(parse_r128);
    }
    tags
}

/// "-6.48 dB", "+1.2dB", "-3" → dB. Values beyond ±51 dB are junk.
pub fn parse_db(s: &str) -> Option<f32> {
    let t = s.trim();
    let t = t.strip_suffix("dB").or_else(|| t.strip_suffix("db")).or_else(|| t.strip_suffix("DB")).unwrap_or(t).trim();
    let v: f32 = t.trim_start_matches('+').replace(',', ".").parse().ok()?;
    (v.is_finite() && v.abs() <= 51.0).then_some(v)
}

/// "0.988312" → linear peak (0 < p ≤ 10).
pub fn parse_peak(s: &str) -> Option<f32> {
    let v: f32 = s.trim().replace(',', ".").parse().ok()?;
    (v.is_finite() && v > 0.0 && v <= 10.0).then_some(v)
}

/// Opus R128 gain (Q7.8 dB against −23 LUFS) → ReplayGain dB (against −18 LUFS).
pub fn parse_r128(s: &str) -> Option<f32> {
    let q: i32 = s.trim().parse().ok()?;
    let v = q as f32 / 256.0 + 5.0;
    (v.abs() <= 51.0).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::tag::{Tag, TagExt, TagType};

    #[test]
    fn values_parse_in_their_usual_spellings() {
        assert_eq!(parse_db("-6.48 dB"), Some(-6.48));
        assert_eq!(parse_db("+1.20 dB"), Some(1.2));
        assert_eq!(parse_db("-3"), Some(-3.0));
        assert_eq!(parse_db("-7,5 dB"), Some(-7.5));
        assert_eq!(parse_db("loud"), None);
        assert_eq!(parse_db("-900 dB"), None);
        assert_eq!(parse_peak("0.988312"), Some(0.988312));
        assert_eq!(parse_peak("0"), None);
        // -1280/256 = -5 dB against -23 LUFS = 0 dB against -18.
        assert_eq!(parse_r128("-1280"), Some(0.0));
        assert_eq!(parse_r128("256"), Some(6.0));
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("uzumaki-rg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A minimal FLAC (STREAMINFO only, no audio frames) that lofty can tag.
    fn flac() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x80, 0, 0, 34]);
        v.extend(4096u16.to_be_bytes());
        v.extend(4096u16.to_be_bytes());
        v.extend([0u8; 6]);
        let packed: u64 = (44100u64 << 44) | (1u64 << 41) | (15u64 << 36);
        v.extend(packed.to_be_bytes());
        v.extend([0u8; 16]);
        v
    }

    #[test]
    fn reads_vorbis_comments_from_a_flac() {
        let d = tmp("flac");
        let p = d.join("a.flac");
        std::fs::write(&p, flac()).unwrap();
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-7.25 dB".into());
        tag.insert_text(ItemKey::ReplayGainTrackPeak, "0.95".into());
        tag.insert_text(ItemKey::ReplayGainAlbumGain, "-6.00 dB".into());
        tag.insert_text(ItemKey::ReplayGainAlbumPeak, "0.99".into());
        tag.save_to_path(&p, WriteOptions::default()).unwrap();
        let rg = read(&p);
        assert_eq!(rg, RgTags { track_gain: Some(-7.25), track_peak: Some(0.95), album_gain: Some(-6.0), album_peak: Some(0.99) });
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_r128_when_there_is_no_replaygain() {
        let d = tmp("r128");
        let p = d.join("a.flac");
        std::fs::write(&p, flac()).unwrap();
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::R128TrackGain, "-512".into());
        tag.save_to_path(&p, WriteOptions::default()).unwrap();
        assert_eq!(read(&p).track_gain, Some(3.0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn untagged_or_missing_files_have_none() {
        let d = tmp("none");
        let p = d.join("a.flac");
        std::fs::write(&p, flac()).unwrap();
        assert_eq!(read(&p), RgTags::default());
        assert_eq!(read(&d.join("missing.mp3")), RgTags::default());
        let _ = std::fs::remove_dir_all(&d);
    }
}
