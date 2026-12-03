#!/bin/sh
# Writes a tiny test library for a local Subsonic server (Navidrome): sine tones with tags and
# covers, no real music. Usage: make-library.sh <music dir>
set -eu
out=${1:?usage: make-library.sh <music dir>}
command -v ffmpeg >/dev/null || { echo "needs ffmpeg" >&2; exit 1; }
mkdir -p "$out"
ff() { ffmpeg -nostdin -hide_banner -loglevel error -y "$@"; }

# cover <file> <lavfi source>
cover() { ff -f lavfi -i "$2" -frames:v 1 "$1"; }

# tone <file> <freq> <secs> <title> <artist> <album> <track> <year> [extra ffmpeg args...]
tone() {
  f=$1 hz=$2 secs=$3 title=$4 artist=$5 album=$6 track=$7 year=$8; shift 8
  ff -f lavfi -i "sine=frequency=$hz:duration=$secs:sample_rate=44100" -ac 2 "$@" \
    -metadata title="$title" -metadata artist="$artist" -metadata album_artist="$artist" \
    -metadata album="$album" -metadata track="$track" -metadata date="$year" -metadata genre="Test Tones" "$f"
}

d="$out/Coral Sines/First Light"; mkdir -p "$d"
cover "$d/cover.jpg" "mandelbrot=size=600x600:end_pts=1:rate=1"
tone "$d/01 Dawn.flac"   440 32 "Dawn"   "Coral Sines" "First Light" 1 2024
tone "$d/02 Morning.flac" 494 28 "Morning" "Coral Sines" "First Light" 2 2024
tone "$d/03 Noon.flac"   523 36 "Noon"   "Coral Sines" "First Light" 3 2024

d="$out/Coral Sines/Second Wave"; mkdir -p "$d"
cover "$d/cover.png" "gradients=size=600x600:c0=0xff7a8a:c1=0x1a1a2e:nb_colors=2:duration=1:rate=1"
tone "$d/01 Swell.mp3" 330 30 "Swell" "Coral Sines" "Second Wave" 1 2025 -c:a libmp3lame -b:a 192k
tone "$d/02 Undertow.mp3" 349 40 "Undertow" "Coral Sines" "Second Wave" 2 2025 -c:a libmp3lame -b:a 320k
tone "$d/03 Ebb.m4a" 392 26 "Ebb" "Coral Sines" "Second Wave" 3 2025 -c:a aac -b:a 256k

d="$out/Test Pattern/Square One"; mkdir -p "$d"
cover "$d/folder.jpg" "testsrc2=size=500x500:duration=1:rate=1"
tone "$d/01 Grid.ogg" 262 30 "Grid" "Test Pattern" "Square One" 1 2023 -c:a vorbis -strict -2 -q:a 5
tone "$d/02 Opus Tone.opus" 294 30 "Opus Tone" "Test Pattern" "Square One" 2 2023 -c:a libopus -b:a 128k
tone "$d/03 Long Hum.flac" 196 240 "Long Hum" "Test Pattern" "Square One" 3 2023
echo "library in $out"
