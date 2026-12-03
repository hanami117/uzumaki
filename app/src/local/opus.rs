//! Ogg Opus for rodio: symphonia's Ogg demuxer (already in the build for Vorbis) hands its
//! packets to `opuscule`, a pure-Rust Opus decoder (no C library, no allocation while decoding;
//! the same crate Rune builds on macOS for its Ogg video sound). symphonia 0.5 has no Opus
//! decoder, and rodio's `Decoder` only knows symphonia's, so Opus files get this `Source`
//! instead: `.opus` files, Opus inside `.ogg`/`.oga`, and Subsonic originals.
//!
//! Timing follows RFC 7845: the stream's time is the granule position minus the header's
//! pre-skip; the end is trimmed to the last granule (symphonia's gapless trim); the header's
//! output gain is applied. A seek decodes from 80 ms before the time asked for (Opus needs that
//! much to converge) and drops the audio before it.
//!
//! Mono and stereo only (channel mapping 0 or 1 with 1–2 channels): surround Opus is rare for
//! music and is refused as "can't decode" (Subsonic then asks the server for a conversion).

use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;
use symphonia::core::codecs::CODEC_TYPE_OPUS;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::default::formats::OggReader;

/// Opus always decodes at 48 kHz.
const RATE: u32 = 48_000;
/// Decoding starts this many samples before a seek's target (RFC 7845 §4.6: 80 ms).
const PREROLL: u64 = 3_840;
/// The longest Opus packet: 120 ms at 48 kHz.
const MAX_FRAME: usize = 5_760;

/// True when `data` starts with an Ogg page holding an Opus header. Leaves `data` at its start.
pub fn sniff<R: Read + Seek>(data: &mut R) -> bool {
    let mut head = [0u8; 64];
    let mut n = 0;
    while n < head.len() {
        match data.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let rewound = data.seek(SeekFrom::Start(0)).is_ok();
    rewound && is_opus_head(&head[..n])
}

fn is_opus_head(b: &[u8]) -> bool {
    if b.len() < 27 || &b[..4] != b"OggS" {
        return false;
    }
    let at = 27 + b[26] as usize;
    b.get(at..at + 8) == Some(b"OpusHead")
}

/// An Ogg Opus stream as a rodio `Source` (f32, 48 kHz, its own channel count).
pub struct OpusSource {
    reader: OggReader,
    track: u32,
    decoder: opuscule::Decoder,
    channels: usize,
    pre_skip: u64,
    /// The header's output gain as a factor.
    gain: f32,
    /// Samples per channel from the first one played to the end (known for seekable streams).
    frames: Option<u64>,
    /// Stream time (granule units) of the first sample to play: the pre-skip, or a seek's target.
    from: u64,
    pcm: Vec<f32>,
    out: Vec<f32>,
    pos: usize,
    done: bool,
}

impl OpusSource {
    /// Opens `data` (an Ogg Opus stream, see `sniff`). `seekable`: the stream can seek, which
    /// also lets the demuxer read the last page for the length.
    pub fn new<R: Read + Seek + Send + Sync + 'static>(data: R, byte_len: Option<u64>, seekable: bool) -> Result<Self, String> {
        let source = Box::new(Media { inner: data, len: byte_len, seekable });
        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let opts = FormatOptions { enable_gapless: true, ..Default::default() };
        let reader = OggReader::try_new(mss, &opts).map_err(|e| e.to_string())?;
        let track = reader.tracks().iter().find(|t| t.codec_params.codec == CODEC_TYPE_OPUS).ok_or("no Opus track")?;
        let params = &track.codec_params;
        let head = params.extra_data.as_deref().ok_or("no Opus header")?;
        if head.len() < 19 {
            return Err("short Opus header".into());
        }
        let channels = head[9] as usize;
        let mapping = head[18];
        if !(1..=2).contains(&channels) || mapping > 1 {
            return Err(format!("Opus with {channels} channels (mapping {mapping}) isn't supported"));
        }
        let pre_skip = u64::from(u16::from_le_bytes([head[10], head[11]]));
        let gain_q8 = i16::from_le_bytes([head[16], head[17]]);
        let gain = 10f32.powf(f32::from(gain_q8) / 256.0 / 20.0);
        let frames = params.n_frames.map(|n| (params.start_ts + n).saturating_sub(pre_skip));
        let track = track.id;
        Ok(Self {
            reader,
            track,
            decoder: new_decoder(channels),
            channels,
            pre_skip,
            gain,
            frames,
            from: pre_skip,
            pcm: vec![0.0; MAX_FRAME * channels],
            out: Vec::with_capacity(MAX_FRAME * channels),
            pos: 0,
            done: false,
        })
    }

    /// Decodes packets until there is audio to play or the stream ends.
    fn refill(&mut self) -> bool {
        self.out.clear();
        self.pos = 0;
        while !self.done && self.out.is_empty() {
            let packet = match self.reader.next_packet() {
                Ok(p) => p,
                // The end of the file, or a stream that broke (Subsonic's `Health` says which).
                Err(_) => {
                    self.done = true;
                    break;
                }
            };
            if packet.track_id() != self.track {
                continue;
            }
            let n = match self.decoder.decode(Some(&packet.data), &mut self.pcm, false) {
                Ok(n) => n,
                // A damaged packet: skip it, as players do.
                Err(_) => continue,
            };
            let head = (packet.trim_start as usize).min(n);
            let tail = (packet.trim_end as usize).min(n - head);
            let first_ts = packet.ts;
            let keep = n - head - tail;
            // Drop what lies before `from` (the pre-skip, or the run-up to a seek).
            let drop = (self.from.saturating_sub(first_ts) as usize).min(keep);
            let c = self.channels;
            let g = self.gain;
            self.out.extend(self.pcm[(head + drop) * c..(head + keep) * c].iter().map(|s| s * g));
        }
        !self.out.is_empty()
    }
}

fn new_decoder(channels: usize) -> opuscule::Decoder {
    let layout = if channels == 1 { opuscule::Channels::Mono } else { opuscule::Channels::Stereo };
    opuscule::Decoder::new(opuscule::SampleRate::Hz48000, layout)
}

impl Iterator for OpusSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.out.len() && !self.refill() {
            return None;
        }
        let s = self.out[self.pos];
        self.pos += 1;
        Some(s)
    }
}

impl Source for OpusSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels as u16
    }

    fn sample_rate(&self) -> u32 {
        RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        self.frames.map(|f| Duration::from_secs_f64(f as f64 / f64::from(RATE)))
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let mut target = self.pre_skip + (pos.as_secs_f64() * f64::from(RATE)) as u64;
        if let Some(f) = self.frames {
            target = target.min(self.pre_skip + f);
        }
        let at = target.saturating_sub(PREROLL);
        self.reader
            .seek(SeekMode::Accurate, SeekTo::TimeStamp { ts: at, track_id: self.track })
            .map_err(|e| SeekError::Other(Box::new(e)))?;
        self.decoder = new_decoder(self.channels);
        self.from = target;
        self.out.clear();
        self.pos = 0;
        self.done = false;
        Ok(())
    }
}

/// A `Read + Seek` as symphonia's `MediaSource`, with the length and seekability given.
struct Media<R> {
    inner: R,
    len: Option<u64>,
    seekable: bool,
}

impl<R: Read> Read for Media<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Media<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for Media<R> {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// 3 s at 48 kHz stereo (the right channel at half the left's level): 1 s of 440 Hz, 1 s of
    /// silence, 1 s of 880 Hz. Made with ffmpeg's libopus at 24 kbps (see
    /// fixtures/audio/README.md).
    const TONE_GAP_TONE: &[u8] = include_bytes!("../../fixtures/audio/tone-gap-tone.opus");

    fn open() -> OpusSource {
        OpusSource::new(Cursor::new(TONE_GAP_TONE), Some(TONE_GAP_TONE.len() as u64), true).unwrap()
    }

    /// RMS of the left channel in 10 ms windows.
    fn envelope(samples: &[f32], channels: usize) -> Vec<f32> {
        samples
            .chunks(480 * channels)
            .map(|w| (w.iter().step_by(channels).map(|s| s * s).sum::<f32>() / (w.len() / channels).max(1) as f32).sqrt())
            .collect()
    }

    /// Index of the first 10 ms window at or after `from` whose level crosses `level` upwards.
    fn rise(env: &[f32], from: usize, level: f32) -> Option<usize> {
        (from..env.len()).find(|&i| env[i] >= level && (i == 0 || env[i - 1] < level))
    }

    #[test]
    fn sniffs_ogg_opus_only() {
        let mut c = Cursor::new(TONE_GAP_TONE);
        assert!(sniff(&mut c));
        assert_eq!(c.position(), 0, "rewound");
        assert!(!sniff(&mut Cursor::new(b"OggS\0\x02 not an opus page at all, really, no".to_vec())));
        assert!(!sniff(&mut Cursor::new(b"fLaC".to_vec())));
        assert!(!sniff(&mut Cursor::new(Vec::<u8>::new())));
    }

    #[test]
    fn decodes_the_whole_song_to_the_sample() {
        let s = open();
        assert_eq!((s.channels(), s.sample_rate()), (2, 48_000));
        assert_eq!(s.total_duration(), Some(Duration::from_secs(3)));
        let all: Vec<f32> = s.collect();
        // ffmpeg's own decode of the file is exactly 144 000 samples per channel.
        assert_eq!(all.len(), 144_000 * 2);
        let env = envelope(&all, 2);
        assert!(env[50] > 0.3 && env[50] < 0.4, "440 Hz at 0.5: {}", env[50]);
        assert!(env[150] < 0.01, "silence: {}", env[150]);
        assert!(env[250] > 0.3, "880 Hz: {}", env[250]);
        // The second tone starts at 2.00 s (window 200), give or take a window for the codec.
        let r = rise(&env, 120, 0.15).unwrap();
        assert!((199..=201).contains(&r), "{r}");
        // Right channel at half the left's level.
        let right: f32 = all.iter().skip(1).step_by(2).take(48_000).map(|s| s * s).sum::<f32>();
        let left: f32 = all.iter().step_by(2).take(48_000).map(|s| s * s).sum::<f32>();
        assert!(((right / left).sqrt() - 0.5).abs() < 0.05, "{}", (right / left).sqrt());
    }

    #[test]
    fn seeks_land_on_the_time_asked_for() {
        for at in [0.0, 0.5, 1.5, 1.95, 2.5] {
            let mut s = open();
            s.try_seek(Duration::from_secs_f64(at)).unwrap();
            let rest: Vec<f32> = s.by_ref().collect();
            let want = ((3.0 - at) * 48_000.0).round() as usize * 2;
            assert!(rest.len().abs_diff(want) <= 2, "at {at}: {} vs {want}", rest.len());
            if at < 2.0 {
                // The 880 Hz tone must start (2.0 - at) s into what plays.
                let env = envelope(&rest, 2);
                let start = (((1.0 - at).max(0.0)) * 100.0) as usize + 5;
                let r = rise(&env, start.min(env.len()), 0.15).unwrap();
                let expect = ((2.0 - at) * 100.0).round() as usize;
                assert!(r.abs_diff(expect) <= 1, "at {at}: rise at {r}, expected {expect}");
            }
        }
        // Seeking back after playing, and past the end.
        let mut s = open();
        let _: Vec<f32> = s.by_ref().take(48_000 * 2).collect();
        s.try_seek(Duration::from_secs(0)).unwrap();
        assert_eq!(s.by_ref().count(), 144_000 * 2);
        s.try_seek(Duration::from_secs(10)).unwrap();
        assert!(s.count() <= 2);
    }

    #[test]
    fn without_seeking_the_length_is_unknown_but_it_plays() {
        let s = OpusSource::new(Cursor::new(TONE_GAP_TONE), None, false).unwrap();
        assert_eq!(s.total_duration(), None);
        let n = s.count();
        assert!(n.abs_diff(144_000 * 2) <= 2 * 960, "{n}");
    }

    #[test]
    fn surround_and_garbage_are_refused() {
        assert!(OpusSource::new(Cursor::new(b"fLaC....".to_vec()), None, true).is_err());
        let mut six = TONE_GAP_TONE.to_vec();
        // OpusHead at 28: channel count at +9, mapping family at +18.
        six[28 + 9] = 6;
        six[28 + 18] = 1;
        assert!(OpusSource::new(Cursor::new(six), None, true).is_err());
    }
}
