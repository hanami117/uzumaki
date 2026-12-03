# A local Subsonic server for development

Uzumaki's Subsonic source is developed against a local [Navidrome](https://www.navidrome.org) in Docker, with a
tiny generated library (sine tones with tags and covers, no real music). The server listens on 127.0.0.1 only.

```sh
dev=~/uzumaki-subsonic-dev                       # any folder outside the repo
tools/subsonic-dev/make-library.sh "$dev/music"  # needs ffmpeg
mkdir -p "$dev/data"
docker run -d --name uzumaki-subsonic-dev --restart unless-stopped -p 127.0.0.1:4633:4533 \
  -e ND_SCANNER_SCHEDULE='@every 1m' -e ND_ENABLEINSIGHTSCOLLECTOR=false -e ND_AGENTS= \
  -e ND_LASTFM_ENABLED=false -e ND_DEEZER_ENABLED=false -e ND_LISTENBRAINZ_ENABLED=false \
  -e ND_DEVAUTOCREATEADMINPASSWORD=<a throwaway password> \
  -v "$dev/data:/data" -v "$dev/music:/music:ro" deluan/navidrome:0.65.0
```

(`compose.yml` here does the same with `docker compose up -d`.) The first start makes the admin user `admin`. Add a
normal user in the web UI at http://127.0.0.1:4633 (or through Navidrome's `/api/user`), then in Uzumaki:
Settings → Subsonic → address `http://127.0.0.1:4633`, that user and password → Test connection → Save.

The library covers FLAC, MP3 (192 and 320 kbps), AAC in M4A, Ogg Vorbis, Opus (which Uzumaki asks the server to
convert) and a four-minute FLAC for seeking.

The player's live test runs every song of the server in each quality, with no audio device:

```sh
UZUMAKI_SUBSONIC_TEST_URL=http://127.0.0.1:4633 UZUMAKI_SUBSONIC_TEST_USER=<user> \
UZUMAKI_SUBSONIC_TEST_PASSWORD=<password> cargo test -p uzumaki live_subsonic -- --ignored --nocapture
```

The normal tests use a fake server in `app/src/subsonic/fake.rs` instead (127.0.0.1, no network).
