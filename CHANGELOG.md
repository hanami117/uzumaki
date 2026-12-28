# Changelog

All notable changes to Uzumaki. Versions follow [semantic versioning](https://semver.org/); `packaging/release.sh`
takes each release's notes from its section here.

## [Unreleased]

## [0.6.2] - 2026-12-28

A widget for KDE Plasma, your library in Spotlight on the Mac, and on Linux no more busy processor while Uzumaki plays out of sight. You need an Apple Music subscription to stream; local files and your Subsonic server play without one.

### Added
- **A KDE Plasma widget** (`packaging/kde`). In the panel: the cover, the song, and Previous, Play and Next; scroll on
  it for the volume. Its popup has the seek bar, shuffle, repeat and the favourite star, Up Next (play a song or take
  it out), the lyrics following the song (with romaji and translation as set in Uzumaki), and your playlists, or your
  albums in vinyl mode. It hides while Uzumaki is closed. It isn't in the packages yet:
  [how to add it](https://github.com/hanami117/uzumaki#kde-plasma-widget).
- **Uzumaki on D-Bus** (Linux), for desktop widgets: `io.github.hanami117.uzumaki` takes the requests `uzu` sends and
  signals each change. Nothing leaves your session.
- **Your library in Spotlight** (macOS). Type an album, an artist or a playlist in Spotlight (⌘Space) and open it in
  Uzumaki, which starts if it isn't running. An album is found by its artist too. The list stays on your Mac and goes
  when you sign out; Settings → General → Find your library in Spotlight turns it off.
- **A search link** (macOS): `uzumaki://search?q=night%20drive` opens Uzumaki on those words, in your library, or on
  Apple Music when your library has nothing. Put `uzumaki://search?q={argument}` in your launcher (Raycast, Tinycast)
  as a quicklink to search from there. A link only shows the page; it can't play or change anything.

### Changed
- **Rune, which draws Uzumaki, is a month newer.** A song title in any script your system has a font for shows,
  where a few still came out as empty boxes.
- **The text cursor blinks at the rate your system uses.**

### Fixed
- **Linux: music playing out of sight no longer keeps a processor core busy.** On Wayland, with the window on another
  workspace or otherwise hidden from view, Uzumaki used a whole core for as long as the music played
  ([#7](https://github.com/hanami117/uzumaki/issues/7)).
- **A playlist picture that is a big file shows.** One over 8 MB, or a TIFF, stayed a plain tile, and Uzumaki
  downloaded it over and over for as long as the playlist was on screen.
- **Full-screen Now Playing always slides in and out.** While music played, it now and then just appeared or was gone.
- **The record keeps turning when you come back to Uzumaki from another desktop.** After switching desktops (Ctrl and an
  arrow key on a Mac), or uncovering the window, it stood still while the music played.
- **Windows: closing Uzumaki can't get stuck any more** when `uzu` connects to it at that very moment.

## [0.6.1] - 2026-12-27

Albums and playlists you play in Uzumaki now move to the top of Apple Music's Recently Played, and on Linux the System theme is dark only when your desktop asks for dark. You need an Apple Music subscription to stream; local files and your Subsonic server play without one.

### Added
- **The AppImage describes itself.** It carries AppStream metadata, so app catalogs can show what Uzumaki is, with
  screenshots of the app.

### Changed
- **Linux: the System theme is dark only when the desktop asks for dark.** On a desktop that states no preference, which
  is what GNOME does in its Light style, Uzumaki came up dark; it is light there now, and follows when you switch back
  from Dark. To keep it dark: Settings → Appearance → Theme → Dark.

### Fixed
- **Albums and playlists you play move to the top of Apple Music's Recently Played.** Apple was only told which songs
  played, not what they were played from, so the songs counted and the album stayed where it was. Songs you add with
  Play Next or Add to Queue, and AutoPlay's, aren't counted for the album they play in between
  ([#6](https://github.com/hanami117/uzumaki/issues/6)).

## [0.6.0] - 2026-12-26

Vinyl mode: whole albums only, played on a turntable. There is no skipping, seeking or shuffle; to play another song you move the arm, and at the end of a side you can turn the record over yourself. It is off until you switch it on, and the turntable is there as a style for full-screen Now Playing with every control too. Also, every playlist can be reached in "Add to Playlist" now. You need an Apple Music subscription to stream; local files and your Subsonic server play without one.

### Added
- **Vinyl, a second look for full-screen Now Playing.** An album played in its order is a record on a turntable,
  half out of its sleeve, with the lyrics beside it: it turns at 33⅓ rpm, slows down when you pause, and the needle
  moves inwards as the album plays. Each song is a band on the record as wide as the song is long (rest the pointer on
  one for its name), and albums longer than 25 minutes have sides: at the end of side A the arm lifts and the record is
  turned over, while the music plays on. The track list shows the sides as on the back of a sleeve. Playlists, shuffled
  lists and stations put each song on as a single. It fills the window, however large; with Reduce Motion the record
  stands still. Animated covers play on the sleeve and on the turning label. Only the look is different: the seek bar,
  Previous and Next, shuffle, repeat and AutoPlay are there as ever. Settings → Now Playing → Style → Vinyl; the record
  is black, or pressed in the cover's colour.
- **Vinyl mode: whole albums only, as on a record player.** Settings → Playback → Vinyl mode (off by default). An album
  starts at its first song and plays to its last: no skipping, seeking, shuffle, repeat, queue or AutoPlay, not with the
  keys, media keys, the tray or `uzu` either. Pause works, and the album's page has a Start Over button. The sidebar
  keeps Search, Recently Added, Artists and Albums (and your music folders' and Subsonic server's albums); search finds
  albums only, and singles aren't listed. An album you have only some songs of opens as Apple Music's whole album, and
  says how many of them are in your library; nothing is added to it, and it is one album to the sidebar's pins.
  Full-screen Now Playing is the turntable, and its arm is the one way to start elsewhere (below). The system's media controls (MPRIS, Control Center, the Windows overlay)
  and the tray grey out what it doesn't do. A switch at the bottom of the sidebar turns it on and off
  (right-click hides it); switched off, everything is back as it was: your shuffle and repeat, and Up Next too while
  the same song plays.
- **Move the arm by hand.** On the turntable in Now Playing, drag the arm as on a real one: lifted, the music stops while
  the record keeps turning; put down, it goes on from there. On the edge of the record the side starts over, and in the gap
  before a song that song starts; what is under the needle shows as you move. Put the arm on its rest and the record stops:
  press the record then to turn it over, also back to side A. In vinyl mode and with the Vinyl style.
- **Turn the record over yourself.** In vinyl mode, if you like: the music stops at the end of a side until you press
  Play, or the record in Now Playing, which says how much is on the other side (Settings → Playback).
- **Vinyl mode sounds like a record player.** A soft thump when the needle lands, the faint noise of the groove before the
  music and between songs, and the tick of the run-out groove at the end of a side: the needle goes round there for a few
  turns before the arm lifts. The music itself isn't changed, from Apple Music or from files. Settings → Playback →
  Record player sounds turns them off or sets their volume, and adds crackle under the music if you want it (off by
  default). They come from this computer only, not from AirPlay speakers or a Chromecast.
- **`uzu` knows vinyl mode.** `uzu vinyl [on|off]` switches it, `uzu flip` turns the record over at the end of its side,
  and `uzu status` and `uzu queue` say which side is on and list the album by side. `uzu search` finds albums then, and
  `uzu play <n>` plays one. The terminal player does all of this too: in vinyl mode it has the record, a search for
  albums, your albums and the lyrics, `V` switches the mode and `T` turns the record over. Status bars can show the side
  with `{side}`.
- **Vinyl mode in the welcome tour.** A first start now offers it, with a switch that is off until you turn it on, and
  a turntable that plays when you do.
- **What is new, after an update.** The first start of a version with something big to show opens two short cards about
  it, once: this time vinyl mode, and a turntable whose arm you can try. Skip or Esc closes them. Settings → Advanced →
  Welcome tour shows them again.

### Fixed
- **Every playlist can be reached in "Add to Playlist".** Opened low in the window, from the player bar for example,
  the list of playlists went on below the window's bottom edge, and scrolling didn't reach the last ones. It now stays
  inside the window, and shows more playlists at once.

## [0.5.1] - 2026-12-26

A small fix: explicit songs no longer stay dimmed, and are no longer passed over in albums and playlists, after you allow explicit content on music.apple.com (issue #5). Nothing else changed since 0.5.0. You need an Apple Music subscription to stream; local files and your Subsonic server play without one.

### Fixed
- **Explicit songs no longer stay dimmed after you allow them** (issue #5). After explicit content was allowed on
  music.apple.com and Uzumaki restarted, explicit songs played when you pressed them, but every one of them was still
  greyed out in lists, and albums and playlists passed them over instead of playing on. Uzumaki was going by an answer
  Apple's player had kept from before the change; it now takes the account's own answer as soon as Apple's player has
  it, a moment after the start, and an explicit song that plays settles the matter too. After changing the setting,
  restart Uzumaki, as before. An account that doesn't allow explicit songs works as before.

## [0.5.0] - 2026-12-09

A third source: your Subsonic server (Beta), beside Apple Music and your own files, and playlists that mix all three. Sync Library fetches your whole library again whenever you want, and playlists kept in folders, songs beyond the first 10,000 and lists cut short by a hiccup from Apple now show (issue #3). Opus files play as they are, Subsonic songs bring their lyrics, and local files and Subsonic songs sound clean at any speaker rate, on AirPlay and Chromecast too. You need an Apple Music subscription to stream; local files and your Subsonic server play without one.

### Added
- **Sync Library.** Fetches everything that comes from your Apple Music account again, now: songs, albums,
  artists, playlists, the album and playlist pages you have open, and the stars; and your Subsonic server's library
  if you use one (one action for every source). What shows stays on screen until the new copy has arrived, so
  nothing empties or flickers; the button says "Syncing…", then a message says "Library synced", or what couldn't
  be fetched (the earlier copy of that part is kept). Find it in the app menu on macOS (Sync Library, ⇧⌘R; Ctrl+Shift+R
  on Linux and Windows, changeable in Settings → Keyboard), the tray menu, a Sync button on the Library pages (as on
  the Subsonic pages, whose Sync button now syncs everything too), Settings → Account, and `uzu sync`.
- **Subsonic servers (Beta)** (Navidrome, gonic, Airsonic and other Subsonic or OpenSubsonic servers) as a third
  source, beside Apple Music and your own files, in either mode. Beta: it is tested on Navidrome and in Uzumaki's
  own tests, not yet on many servers, so Settings → Subsonic wears a Beta tag. Settings → Subsonic: the server's address, your user name
  and password, or an OpenSubsonic API key; "Test connection" says what answered (or what went wrong). The password
  or key is kept in the system keychain (Keychain on macOS, the Secret Service on Linux, Credential Manager on
  Windows), never in Uzumaki's settings, and only a salted token goes over the network. The sidebar's **Subsonic**
  page has the server's Albums, Artists, Songs and Playlists (albums and playlists open on the album page; artists
  show their albums and songs), songs from the server carry a small server mark, and Search has a Subsonic tab. The
  library is kept on disk, so it opens at once and browses offline; it is read again only when the server's library
  changed. Uzumaki checks every 5 minutes (new songs, playlists and stars), and the Sync button on the Subsonic
  pages checks at once. Songs stream as they play (no download first) into Uzumaki's own player, so they go in the same queue as
  everything else, with shuffle, repeat, media keys, Now Playing, Discord, AirPlay, Chromecast, the equalizer and
  crossfade. **Streaming quality:** Original (the file as it is, Opus included; the rare formats Uzumaki can't
  decode, such as WMA, are converted to MP3 by the server), High (MP3 320 kbps) or Data saver (MP3 128 kbps). A
  song starts after a fraction of a second of it has arrived, with a few megabytes read ahead (never the whole file in memory); seeking asks the
  server for that part of the file, or for the conversion from that time. A slow connection pauses the song (the
  clock waits with it) instead of stopping it; a dropped connection is picked up where it broke. A song missing on
  the server is skipped; a server that is down, or a password it no longer takes, stops playback with the reason
  instead of failing through the whole queue. The star sets the server's star, and plays are reported to the server
  ("scrobbled"), which you can turn off.
- **Playlists that mix all three sources.** Songs from your Subsonic server now go into playlists too (Add to
  Playlist, New Playlist, or drag them onto a playlist in the sidebar): into your Apple Music playlists, where they
  stay on this computer beside Apple's songs like your own files do (Apple Music never gets them), or into Uzumaki
  playlists, which keep Apple Music songs, files and Subsonic songs together on this computer. They play, shuffle,
  move up and down, leave the playlist and go to Play Next or Add to Queue like any song. A song the server re-numbers
  after a re-scan is found again by its title, artist, album and length.
- **Opus.** Opus files play as they are: local `.opus` files (and Opus inside `.ogg`/`.oga`, which didn't play
  before) are now found by the library scan, and Subsonic songs in Opus stream in Original quality instead of being
  converted to MP3 by the server (a 128 kbps Opus turned into MP3 lost quality twice). Decoded in-process by a small
  pure-Rust Opus decoder, sample-accurate against the reference decoder, with exact seeking, gapless ends and the
  file's own output gain. Mono and stereo; a surround Opus file on a Subsonic server is still converted.
- **Lyrics for Subsonic songs.** A song from your Subsonic server shows its lyrics in Now Playing and the side
  panel, synced when they are: the server's own (Navidrome reads a `.lrc` or `.txt` beside the song and the lyrics in
  its tags), else LRCLIB's when "Download lyrics from LRCLIB" is on. Lyrics from LRCLIB are kept on this computer;
  nothing is written on the server. A song without lyrics is asked again the next time it starts, so a `.lrc` you add
  on the server shows then.

### Fixed
- **Playlists and songs missing from the library** (issue #3):
  - **Playlists inside folders** now show. Uzumaki read only Apple's plain list of playlists; it now also walks your
    playlist folders, as music.apple.com does, and adds any playlist found there that the plain list left out.
  - **Libraries of more than 10,000 songs** load whole. The list stopped at 10,000, and as songs load oldest first,
    the newest songs were the ones missing. Uzumaki now loads up to Apple's own limit of 100,000.
  - **A hiccup from Apple no longer cuts a list short.** When Apple answered one page of a list with an error (busy,
    a server error), Uzumaki took it as the list's last page: the songs, albums or playlists after it were missing,
    and that shortened copy was saved as whole until something changed. Now the earlier copy stays and the list is
    asked again; the same for the songs of a long playlist.
  - **One failed page no longer stops a sync.** A page of a list that Apple answers with a passing error (a server
    error such as "HTTP 500 (50001)", "too many requests", or the network dropping) is asked again up to three times,
    waiting a little longer each time (as long as Apple asks, when it says), before Uzumaki gives up on that list:
    songs, albums, artists, playlists, playlist folders and the songs of a playlist. The app's log names the list and
    the page and Apple's code.
  - **Songs and albums added on another device show while Uzumaki stays open.** They were looked for only at
    startup; the lists are now checked again every 15 minutes (as playlists already were), when their page shows,
    and Artists follows new songs.
- **AppImage:** a link named `uzu` to the AppImage now runs `uzu` when AppImageLauncher is installed too. It
  used to start the app instead, because AppImageLauncher hides the name the AppImage was started under.
- **Songs that can't play say why, and the queue goes on.** In playlists, a song that can't play right now is greyed
  with the reason after its title: "File not found", "Server offline", "Not on your server", "Subsonic is off",
  "Apple Music is off" (an Uzumaki playlist's Apple songs in local only mode, which used to stop the queue) or
  "Not available" (an Apple song Apple Music couldn't play, now greyed in Uzumaki playlists too). Playing the list
  passes over them. When the Subsonic server goes down in the middle of a queue that still has Apple Music songs or
  files after it, playback skips to the next of those instead of stopping.
- **Stats and the yearly recap keep their covers** when the newest play of an album, a song or an artist's top song
  had none (a local file without a cover, a Subsonic song without one): the tile now shows the cover from an earlier
  play instead of initials, and an artist's tile prefers their most played song that has a cover. Plays from Apple
  Music, local files and Subsonic all count alike in the sums, the rankings and the recap (now covered by tests).
- **Local files and Subsonic songs sound clean when the speakers run at another rate than the file** (the
  usual case: most Macs and many PCs play at 48 kHz, most music is 44.1 kHz). The conversion was a plain straight
  line between samples, and it lost its place every 23 ms: treble came out rough and smeared, as if with a little
  reverb, next to the same file in another player. Uzumaki now converts with a proper filter (windowed sinc): in a
  test tone the unwanted products went from as loud as the tone itself to about −125 dB, far below hearing and on
  par with macOS's own converter. A file at the speakers' own rate is passed through untouched, bit for bit. Gapless
  playback, crossfades, seeking, speed and switching speakers work as before; the cost is about 0.1 % of one CPU
  core. **AirPlay and Chromecast** had the same kind of conversion for files and Subsonic songs that aren't at
  44.1 kHz (a 48 or 96 kHz file, or any file at a speed other than 1×): the copy sent to the speaker now goes through
  the same filter (a 15 kHz tone in a 48 kHz file had an unwanted tone at 11.1 kHz only 14 dB below it; now below
  −97 dB, the limit of the 16 bits the speaker gets). 44.1 kHz files at normal speed still go to the speaker bit for
  bit.

## [0.4.8] - 2026-12-03

Songs tables you set up yourself: choose the columns, sort by Album Artist, and scroll bars for long lists. Names now sort the way Apple Music sorts them. Intel Macs get a disk image of their own. You need an Apple Music subscription to stream; local files play without one.

### Added
- **Intel Macs.** Every release now has a disk image for Intel Macs too, `Uzumaki-<version>-x86_64.dmg` (always the
  newest: `Uzumaki-macOS-Intel.dmg`), built natively for x86_64 with the Intel build of the playback engine and
  the AirPlay helper. macOS 13 or later. The Apple silicon DMG keeps its names. Homebrew installs the right one for
  your Mac (`brew install --cask hanami117/uzumaki/uzumaki`), and the update notice on an Intel Mac offers the
  Intel DMG.
- **Choose the songs table's columns,** as in Apple Music: right-click (or Control-click) the column headers for a
  menu of the columns with checkmarks, and click one to show or hide it: Artist, Album Artist, Album, Track Number
  (new), Genre, Year and Time. Title always shows. The choice applies to every songs table (Library → Songs,
  playlists as Songs, Favourite Songs, Local Files, local artists and folders) and is remembered. By default the
  table shows what it showed in 0.4.7 (Title, Artist, Album, Genre, Year, Time). Hiding the column a list is
  sorted by puts that list back to its usual sort, and a message says so. In a narrow window the columns you chose
  still make room for the title, the least important first.
- **Sort songs by Album Artist.** The songs tables (Library → Songs, playlists as Songs, Local Files, a local
  artist's or folder's songs) have an **Album Artist** column: click its header to sort by it, again to reverse.
  Each album then stays whole, in track order, so compilations ("Various Artists") and songs with featured artists
  sit with their album. For local files it is the album artist tag; for Apple Music library songs it is the artist
  of the library album they are on (Apple doesn't send it with the song); without one it is the song's artist. The
  column is hidden by default, as in Apple Music: right-click the column headers to show it.
- **Scroll bars on long lists:** songs tables, album and artist lists, playlists, search, Home and Stats have a thin
  scroll bar at the right edge that shows while you scroll or when the pointer nears the edge (always, if your system
  is set to show scroll bars always). Drag its thumb to go anywhere at once, even in a list of 20,000 songs, or click
  above or below it to page.

### Changed
- **Names sort the way Apple Music sorts them,** in artists, albums and songs (and in `uzu`'s sort menu): a leading
  "The", "A" or "An" is skipped (The Weeknd under W), leading symbols are skipped ($uicideboy$ under U), names
  starting with a number come after Z with the other "#" names (21 Savage), accents and case don't count
  (Édith Piaf under E), and numbers compare by value (Track 2 before Track 10). The A–Z strip on Artists has "#" at
  the end. Uzumaki's interface is in English, so only English articles are skipped, as in Apple Music in English.

### Fixed
- Builds for Intel Macs from source could fail to start with "Library not loaded: @rpath/libswiftCoreMedia.dylib"
  (the build now targets macOS 11 or later on both kinds of Mac, so the Swift runtime comes from macOS).
- **Names in more scripts no longer show as empty boxes.** Song titles, artists and albums written in Yi (such as
  the duo of Sheena Ringo and Daiki Tsuneta), Armenian, Ethiopic (Amharic), Gurmukhi, Gujarati, Oriya, Tamil, Telugu,
  Kannada, Malayalam, Sinhala, Lao, Khmer, Myanmar, Tibetan, Mongolian, Cherokee, Canadian Syllabics, Tifinagh,
  Thaana and N'Ko now draw, in the player bar, Now Playing, Up Next, lists and search. Uzumaki uses the fonts your
  system already has for them (on Linux, the Noto fonts of those scripts); none is bundled. Japanese, Chinese,
  Korean, Cyrillic, Greek, Arabic, Hebrew, Thai, Hindi and emoji looked right before and look exactly the same.
- **Remove from Playlist could take every copy of a song.** In a playlist that holds a song more than once,
  removing one row could remove all of that song's rows on Apple Music when the page didn't show the whole playlist
  yet (its later songs still loading, a page that failed to load, past the first 1,000 songs, or a copy added on
  another device since). Uzumaki now reads the whole playlist from Apple Music before it changes anything, and
  removes exactly the selected rows; if Apple's playlist isn't the one on screen, nothing is removed and the page
  reloads. Afterwards it reads the playlist back, and if Apple Music did anything else the page reloads and says so.

## [0.4.7] - 2026-11-30

Listening stats with a yearly recap, romaji and translations for lyrics, and sound tools for the files on your computer: ReplayGain, an equalizer, gapless playback, crossfade and speed. You need an Apple Music subscription to stream; local files play without one.

### Added
- **Stats: how much you really listened.** A new Stats page (in the sidebar under Library, in local only mode too)
  counts the time songs actually play: pauses, skipped parts and seeks don't count, music on AirPlay and
  Chromecast speakers does. It shows this month's time ("13 h 19 min in November"), your daily streak and record,
  your plays, your top songs, artists and albums for the last 7 days, this month, this year or all time, a
  listening clock (when in the day you listen) and month by month. A song counts as a play after 30 seconds, or
  half of a shorter song. Counting starts with this version (the old History kept no times).
- **Your yearly recap.** From December 1, "Your 2026" (and every past year with plays) opens from the Stats page:
  slides with your total time, top artist, top five songs, top album, listening clock and longest streak, each on
  its cover's colour. ← and → move, Esc closes. **Save as image** writes a 1080 × 1350 picture of your year to
  your Pictures folder.
- **`uzu stats [week|month|year|all]`** prints the same numbers in the terminal (also `uzu stats 2025`); it reads
  the history directly, so Uzumaki doesn't need to run.
- **Settings → Advanced → Listening history:** pause the history, or clear it. It is kept on this computer only,
  one small file a month in `~/.local/share/uzumaki/listening/`, and never sent anywhere.
- **Romaji and translations for lyrics.** When Apple has a pronunciation for a song's lyrics (romaji for Japanese,
  romanised Korean and Chinese) or a translation, small controls appear over the lyrics in full-screen Now Playing
  and the side panel: **Original / Romaji / Both** (Both puts the romaji under each line, smaller, lighting up in
  time with the words) and **Translation** (under each line). The choice is remembered per language. Uzumaki asks
  for them in the same request as the lyrics, the way music.apple.com does, so nothing extra is fetched. Apple's
  machine-made ones are marked "auto-generated by Apple".
- **Approximate romaji for Japanese lyrics without Apple's,** made on your computer from the lines written in kana
  alone (lines with kanji stay as they are) and marked as approximate.
- **uzu:** on the Lyrics screen (and in solo), `m` switches as written / romaji / both and `t` turns the translation
  on or off; the app remembers the choice too.
- **Settings → Sound, for files on this computer** (Apple Music songs always play as Apple sends them):
  - **ReplayGain:** Off, Track or Album (album gain when an album plays in order, track gain otherwise), with a
    preamp (−12 to +12 dB) and Prevent clipping (never above the file's peak). Reads the tags of MP3 (ID3), FLAC and
    Ogg (Vorbis comments), M4A (iTunes freeform) and Opus R128 values. Off by default: tagged files usually play
    5–9 dB quieter than the Apple Music songs around them.
  - **A 10-band equalizer** (31 Hz to 16 kHz, ±12 dB) with presets (Flat, Bass boost, Treble, Vocal, Loudness, Rock,
    Electronic, Acoustic) and your own Custom bands. Boosts lower the whole song a little first, so it never clips.
    Off by default; `uzu eq [<preset>|on|off]` sets it from the terminal.
  - **Gapless playback** (on by default): the next file is opened ahead and follows without a pause, also between
    files of different formats.
  - **Crossfade** between consecutive files, up to 12 s (off by default).
  - **Speed** from 0.5× to 2×. The pitch moves with the speed, as on a turntable; the song's time and lyrics stay in
    step.
  - All of it also reaches AirPlay and Chromecast speakers.

## [0.4.6] - 2026-11-29

AirPlay stereo pairs, and the HomePods of an Apple TV's home theater, now play on every HomePod instead of only one, also together with another speaker such as a Bedroom HomePod. You need an Apple Music subscription to stream; local files play without one.

### Fixed
- **AirPlay: a stereo pair of HomePods plays on both HomePods.** Uzumaki sent the music to one HomePod of the pair
  only, so only that one played. A HomePod doesn't pass the music on to the other one of its pair, nor does an Apple
  TV to its HomePods: each must get it from the sender. Now a stereo pair, or the HomePods of an Apple TV's home
  theater, is one row in the AirPlay picker (named after the room, as before) and plays on each of its HomePods, in
  step on one clock. The Apple TV of a home theater gets no stream (it wouldn't play it)
  and no longer has a row of its own while its HomePods are there. Volume and taking the speaker out of a group act on
  the whole set. If one HomePod of a set drops out, the set stops as a whole (half a pair plays only one side) with
  one message. `uzu airplay <name>` also finds a set by the name of any of its HomePods.

## [0.4.5] - 2026-11-26

The macOS menu bar menu gets a volume slider and Shuffle, Repeat and AutoPlay, and the Linux and Windows tray menus now
match the Mac's (checkmarks, Repeat and Volume submenus; scrolling over the icon changes the volume on Linux). AirPlay
no longer crackles after a song change, and playing a song from History no longer stops playback after it. You need an Apple Music subscription to stream; local
files play without one.

### Added
- **macOS: a volume slider in the menu bar icon's menu**, like the Sound menu's, so the volume can change without
  opening the window. Above it is where the sound goes (This Mac, an AirPlay speaker or group, a Chromecast), and it
  moves what the window moves for that output: the AirPlay picker's volume (for several speakers, their master
  volume, keeping their balance), the Chromecast's own volume, or the app's volume on this Mac. It shows the current
  volume when the menu opens and follows changes made elsewhere (the window, `uzu vol`, media keys, the speakers)
  while it is open. A drag sends at most ten changes a second to a speaker. VoiceOver reads it as "Volume".
- **Shuffle, Repeat and AutoPlay in the tray menu.** On the Mac's menu bar menu, after Next: Shuffle and AutoPlay with a
  checkmark when on, and Repeat as a submenu (Off, All, One) with a checkmark on the current one, as in Apple Music's
  Controls menu. They do what the window's buttons and `uzu shuffle`, `uzu repeat` and `uzu autoplay` do, show the
  current state each time the menu opens, and follow changes while it is open. They are greyed while no song is loaded
  (the window's buttons aren't there either), and AutoPlay where the window has no ∞ button (local files only,
  stations).
- **Linux and Windows: the tray menu is now the macOS menu's.** The song on top, Play/Pause, Previous, Next, Shuffle
  and AutoPlay with real checkmarks, Repeat as a submenu (Off, All, One) with the current one marked, a Volume
  submenu, Show Uzumaki, Check for Updates and Quit. The Volume submenu says where the sound goes (this computer, an
  AirPlay speaker or group, a Chromecast) and its volume ("Volume: 40%"), with Volume Up and Volume Down (5% a step)
  and 0%, 25%, 50%, 75% and 100% with the nearest one marked; it moves what the window moves for that output, as the
  Mac's slider does. The menu shows the current state each time it opens. On Linux, scrolling over the tray icon
  also changes the volume (as with KDE's media players), and the menu follows changes while it is open. Linux now
  has its own StatusNotifierItem (through the ksni library) and Windows its own notification-area icon, instead of
  Rune's, whose menus had no checkmarks or submenus; the tray icon also follows Settings → Appearance → App icon at
  once now, instead of at the next start.

### Fixed
- **Playing a song from History no longer stops playback after it.** A History song from an earlier queue (in uzu,
  where every search pick is a queue of its own, that was nearly every History song) used to replace the queue with that
  one song: nothing came after it and Next did nothing. It now plays once, like Play Next, and what was coming (songs
  you queued, the rest of the list, AutoPlay) carries on after it; Previous goes back to the song it interrupted. Same
  in uzu's History and the app's History rows.
- **AirPlay: no more crackling on the speaker after you change song, seek or pause.** Each change left the AirPlay
  sender a moment without audio: it filled the gap with half a second of silence while the speaker was still playing,
  and the next song then started with too little queued on the speaker (or on a new timeline), which crackles. The
  sender now gets silence until it has taken the change, so the speaker keeps its usual buffer, and the change has a
  short fade: the old song fades out instead of stopping mid-wave, and the new song or position fades in.

## [0.4.4] - 2026-11-24

Own music files get lyrics from LRCLIB and names read from their file names when untagged, no more borrowed covers or
folder-name albums, and every song row shows the same initials tile when it has no cover. You need an Apple Music
subscription to stream; local files play without one.

### Fixed
- **A song without a cover shows the same initials tile everywhere, not a plain square.** Song rows (Songs, album and
  playlist tracks, Favourite Songs, search, mixed playlists), Up Next and the drag ghost now draw the player bar's tile:
  same colour, same letters, scaled to the row.
- **Local files: a song without an album no longer takes another song's cover or a made-up album called after the
  music folder.** A cover is the song's own embedded picture, else an image (`cover`/`folder`/`front`/`album`) in its
  folder (or the album folder above a `CD1`/`Disc 2` folder); songs only borrow each other's art when they share a
  real album (tagged, or read from `Artist/Album/` or the file name), never because they sit in the same folder.
  Otherwise the song shows the initials tile. A file directly in a music folder with no album has none (no "Music"
  album, not merged with other artists' songs): it is its own single in Albums. The index is read again once.
- **Local files: download junk is dropped from names read from a file name:** a YouTube id (`-D4y_acTR0MY`), a
  numeric id (`-286911839`) and labels like `(High Quality)`, `[HQ]`, `(Official Video)`, `(Lyrics)`.
  `Eruption - One Way Ticket 1978 (High Quality)-D4y_acTR0MY.mp3` is "One Way Ticket 1978" by Eruption.

### Added
- **Local files without tags are named from their file and folders.** `Artist - Title`, `04 - Title`, `04. Title`,
  `NN - Artist - Title`, `Artist - Album - 04 Title` and `Artist/Album/04 Title.flac` give the song its artist,
  title, album and track number, where the tag is missing (real tags always win; `_` reads as a space; brackets
  such as `(… Remix)` stay in the title). Before, such songs showed "Unknown Artist" and the file name. Nothing is
  written into your files; the index is read once again.
- **Lyrics for those songs from LRCLIB**, too: the name's artist and title are asked like tags are. A song with no
  artist anywhere is searched by title alone and only takes a result of the same length (within 2 s). When a title
  with brackets finds nothing, it is asked once more without them (`Song (X Remix)` → `Song`), and then only a
  result of the same length counts, so a remix doesn't get the original's lyrics unless the songs are equally
  long. Answers are kept per question, so a better title or artist is asked again.
- **Local files: lyrics from [LRCLIB](https://lrclib.net)** for songs that have none of their own (no `.lrc`,
  `.txt` or lyrics tag). Synced lyrics when LRCLIB has them, else plain ones; songs marked instrumental get none.
  They show in Now Playing, the side panel and uzu's lyrics screen with a small "Lyrics from LRCLIB". Each song is
  asked once: answers (and "not found", asked again after ten days) are kept in Uzumaki's cache. Sends the song's
  title, artist, album and length to lrclib.net; on by default, off in Settings → Local Files → Lyrics. Offline or
  when LRCLIB is busy nothing breaks: it waits (honouring LRCLIB's Retry-After) and asks again later.
- **Settings → Local Files → Lyrics:** "Save .lrc files next to the songs" (off by default; `.txt` for lyrics that
  aren't time-synced, never over an existing file) and "Download lyrics for all local songs", which asks LRCLIB
  about every song without lyrics, one at a time, with progress and Stop.

## [0.4.3] - 2026-11-24

More for your own music files (favourites, lyrics, better albums, playlist import and export), Chromecast plays local
files on the TV itself and is no longer Beta, and the system's media controls always show what the window shows. You
need an Apple Music subscription to stream; local files play without one.

### Added
- **Local files:** favourites. Star your own songs anywhere (song rows, menus, Now Playing), signed in or not.
  They are kept on this computer only (`local-favourites.json` beside `playlists.json`) and never sent to Apple.
  They show at the end of Apple's Favourite Songs, or on their own Favourite Songs page in local files only mode.
- **Local files:** lyrics. A `.lrc` beside the file (synced), the file's own lyrics tags (ID3 `SYLT`/`USLT`,
  Vorbis `LYRICS`, MP4), or a `.txt` beside it, in Now Playing, the side panel and uzu's lyrics screen.
- **Playlists:** export an Uzumaki playlist, the local Favourite Songs or the local songs of a mixed playlist as
  `.m3u8`, and import a `.m3u8` as a new Uzumaki playlist (right-click the + beside Playlists). Only files in your
  music folders are imported.

### Changed
- **Local files:** better albums. A compilation flag without an album artist makes the album "Various Artists";
  an album without album artist tags stays one album (by the artist most of its songs share, else Various
  Artists) instead of one per artist; track and disc numbers like `3/12` are read; a disc folder (`CD1`,
  `Disc 2`) takes the cover beside it in the album folder, and covers from any of a file's tags count. Your
  music folders are read once again after the update to pick these up.
- **Chromecast is no longer Beta** (still off by default: Settings → Speakers → Chromecast; macOS and Linux).
- **Chromecast: local files are played by the TV itself** when it can (MP3, AAC, FLAC up to 96 kHz/24-bit, Ogg,
  WAV): no delay behind the app, seeks are the TV's own, the file's own quality. Other files (ALAC, AIFF, …) and
  Apple Music still go as a live stream. Mixed queues switch between the two by themselves.
- **Chromecast: a song that follows on by itself shows its own title, artist and cover on the TV.** The TV first
  plays out the old song, then starts the new one from its first note, after a short pause.

### Fixed
- The system's media controls (media keys, the Linux panel's player widget, macOS Control Center, the Windows media
  overlay) now show exactly what the window shows: the new song while it loads (not the old one paused), a song
  resumed at startup, the stop after the last unavailable song, and on a Chromecast the position you hear. The tray's
  Play/Pause follows the same state.
- Pause pressed while a song is still loading now shows Paused instead of the loading spinner.
- Previous on a Chromecast counts the position you hear: 1 s into a song it goes back a song instead of restarting it.
- Local files follow the system's audio output: plugging in headphones or switching AirPods moves the song there
  where it was. When the output device goes away, the song moves to the default one, or pauses (the bar no longer
  stays on Playing at a frozen time); Play tries again.
- **uzu:** `uzu pause` and `uzu vol` (no value) no longer start Uzumaki just to find nothing playing.
- **Local files:** a music folder on a drive that isn't connected keeps its songs (and their places in your
  playlists) instead of dropping them; Settings → Local files says "Not connected".
- **Mixed playlists:** a song found unavailable shows greyed in the merged list at once.
- **Chromecast: a lost connection comes back.** TV switched off and on, Wi-Fi dropping or the computer waking from
  sleep: Uzumaki pauses where you stopped hearing the music, tries again for a minute and plays on. If the TV doesn't
  come back, the music waits, paused, on this computer at that spot.
- **Chromecast: back to this computer from where you were** (the picker, `uzu cast off`, or the TV taken by another
  app), not a couple of seconds further on, as AirPlay does.

## [0.4.2] - 2026-11-23

Fixes from a review of `uzu` and the app: the terminal player acts on the song you saw, settings and playlists files
survive a bad value or a read error, and playback recovers when the engine crashes. You need an Apple Music
subscription to stream; local files play without one.

### Fixed
- **uzu:** the Queue screen kept showing an old list when a filter (`/`) was on and another playlist started from
  the window. A queue from another source now clears the filter and says so. With this app version the screen also
  follows every queue change within half a second, instead of every 3 s.
- **uzu:** the Queue filter is also cleared when a new queue has the same name as the old one (two searches played
  from the window, two playlists with the same title).
- **uzu:** commands and keys that pick a song by its number now act on the song you saw, even if the list changed
  in between (a song ended, a song was added to the playlist, another `uzu` searched): `uzu del`/`jump`/`move`/`play
  <n>`, `uzu pick`, Enter, `d`, `J`/`K` in the TUI. If that song is gone, uzu says so instead of picking another one.
- **uzu:** Enter on an AutoPlay suggestion in the Queue screen plays it, instead of an "Up Next has N songs" error.
- **uzu:** `J`/`K` keep the selection on the moved song, so pressing `J` again moves the same song further.
- **uzu:** lists written to a pipe or a file (`uzu playlists | grep …`, `uzu queue -a > file`) keep whole titles
  instead of cutting them at 80 columns; the search hint and the "from the cache" note stay out of them.
- **uzu:** the Lyrics screen works again after Uzumaki was updated and restarted while `uzu` stayed open, and a reply
  `uzu` can't read says to update `uzu` instead of "lost the connection". `start_screen` in `uzu.toml` takes a number
  in quotes and says "1 to 5" for one out of range.
- A settings file with one value this version doesn't know (written by a newer Uzumaki, for example) no longer resets
  every setting and shows the onboarding again: only that value goes back to its default, and the original file is
  kept as `settings.json.bak`.
- A `playlists.json` that can't be read (permissions, a disk error) is no longer taken for a first run and replaced
  at the next change: the app says so and leaves the file alone.
- When the playback engine (Electron) crashes, the player no longer keeps saying Playing: the song pauses where it
  was, and the engine starts again by itself (a Restart button appears if it keeps crashing). A crashed Apple Music
  page now restarts the engine too, instead of leaving playback dead until the app was restarted.
- A local file deleted, renamed or on a drive that's gone while it waits in the queue is skipped, instead of
  stopping the queue. Greyed songs (missing files, unavailable songs) are passed over after a local file too.
- Previous on a song added with Play Next goes back to the song you heard before it.
- Library pages, Home and the browse pages that failed to load (offline at launch, after waking the computer) load
  again when you open them, come back to the window, or the network returns.
- Playlists edited on another device show their changes while the app keeps running (checked every 15 minutes), and
  local songs in them stay merged.
- Covers that failed to load while offline load again later instead of staying grey until a restart.
- Chromecast: `uzu status`, Discord and keyboard seeks follow the position you hear, like the window.
- macOS and Linux: two launches at the same moment no longer start two copies of the app.

## [0.4.1] - 2026-11-23

Mixed playlists (Apple Music songs and your own files together), AirPlay on Linux, and JPEG XL pictures. You need
an Apple Music subscription to stream; local files play without one.

### Added
- **Mixed playlists.** "Add to Playlist" now works on local files (the song menu, Local Files, several songs at
  once, or a drag onto a playlist). In your Apple Music playlists they are kept on this computer only, marked with
  a small icon: Apple Music can't hold your own files and nothing is sent to it. They keep their place next to the
  songs around them when the playlist changes on your iPhone or Mac. Remove from Playlist takes them out again, and
  Move Up / Move Down moves them. A file you moved or renamed is found again by its tags; one that is gone shows
  greyed as "File not found".
- **Uzumaki playlists:** New Playlist can make a playlist kept in Uzumaki on this computer ("This computer"), which
  holds Apple Music songs and local files together. It sits in the sidebar with its own icon; rename it, give it a
  picture, reorder its songs or delete it from its menu. It also works in local files only mode.
- Uzumaki playlists now also show on the All Playlists page, after your Apple Music ones, with the same small icon as
  in the sidebar ("On this computer") and the same card menu (play, edit for name and picture, pin, delete). That
  also works signed out and in local files only mode.
- `uzu playlist add-local <playlist> <file>`, and `uzu playlist` marks local songs ("local", or "missing").
- **AirPlay on Linux:** the AUR packages (`uzumaki` and `uzumaki-bin`), the AppImage and `install.sh` now include
  the AirPlay helper, so HomePods and other AirPlay speakers, one or several in sync, work as on macOS. Speakers
  are found with mDNS: a VPN kill switch or a firewall must let multicast to `224.0.0.251` (UDP 5353) through
  (see "AirPlay on Linux" in the README). When no speaker shows up after a few seconds, the AirPlay menu says so.
- **JPEG XL pictures.** Playlist pictures (New Playlist, Choose Picture…) and the Appearance background picture
  now accept `.jxl` files besides PNG and JPEG. A JPEG XL is converted like any other picture (an animated one gives
  its first frame), so nothing is stored as JPEG XL.

### Fixed
- **AirPlay and Chromecast:** songs you uploaded to your iCloud Music Library (not in Apple's catalog) were silent on
  the speaker. Their audio comes from another Apple server, and the browser engine hid it from Uzumaki; it is now
  read like the others. If that ever fails, the song still plays on this computer and a message says why the
  speaker is silent.
- **AirPlay:** going back to This Computer, the song goes on from where you were listening, instead of about a
  second further on (the speakers play a little behind the app; the app now steps back by their actual delay),
  and without a stutter: this computer stays silent until the player is there, then fades in.
- **Discord:** with "Hide when paused" off, a paused song's card showed a time that kept running past the song's
  length (Discord counts on its own under a card without a bar). The card now shows the bar held still at 0:00
  while paused (Discord can't show a bar stopped where you paused); playing again picks up from the right place.

## [0.4.0] - 2026-11-20

Reorganised Settings and, as a Beta, Chromecast. You need an Apple Music subscription.

### Added
- **Chromecast (Beta, off by default):** Settings → Speakers → Chromecast. Google TVs and Cast speakers on your
  network then show up in the speaker menu, with their volume; the player bar shows where the sound goes. The
  sound arrives a few seconds behind the app. macOS and Linux; not on Windows yet. `uzu cast` controls it too.

### Changed
- **Settings, reorganised:** 11 shorter pages instead of 7: General, Account, Playback, **Speakers**, Appearance,
  **Now Playing**, **Notifications** (song notifications and Discord), Local Files, Keyboard, **Advanced** (updates,
  the welcome tour, storage) and About. Rows that only matter when another switch is on hide until it is. Search
  finds the old names too. Nothing was removed and your settings stay as they are.

### Fixed
- **Discord:** with Title – Artist, the album no longer shows twice on your card.
- An install with a missing player (castLabs Electron) now says the install is incomplete, instead of naming a
  folder from the machine that built it.

## [0.3.1] - 2026-11-18

A small update for Discord. You need an Apple Music subscription.

### Added
- **Discord: choose what the status line shows** (Settings → General → Show in status, right below Show on
  Discord): Title – Artist (the default), Song title, Artist, or App name. With Title – Artist the album
  moves to the second line of your activity. The change applies right away.

## [0.3.0] - 2026-11-18

Uzumaki now runs on Windows. You need an Apple Music subscription.

### Added
- **Windows 10 and 11 (x64):** an installer for your account only (no administrator rights, a Start menu entry,
  `uzu` on your PATH, an uninstaller) and a zip. Apple Music plays with Widevine as on the other systems, and your own
  music files play too. Media keys and the Windows media overlay, song notifications, the tray icon, start at login,
  Discord and `uzu` (over a named pipe) all work. The update notice offers the new installer.
  Not on Windows: AirPlay and script hooks. The app is not code-signed yet: if SmartScreen stops it, click
  "More info", then "Run anyway".

## [0.2.4] - 2026-11-18

A new About page in Settings, and a quiet way to support the project. You need an Apple Music subscription.

### Added
- **Support Uzumaki** (Settings → About): a quiet heart, one line and a "Support on Ko-fi" button that
  opens https://ko-fi.com/hanami117 in your browser. No popups, no reminders. Also in Settings search ("donate", "ko-fi").

### Changed
- **Settings has its own About page** (last in the list, after Keyboard), moved out of General: the app icon, the
  version and build, the copyright, the licences (GPL-3.0-or-later; castLabs Electron, symphonia, rodio, Rune and the
  fonts keep their own; not affiliated with Apple), links to getuzumaki.app and the source code, and the Support card.
  Settings search finds it ("version", "licence", "github", "donate").

## [0.2.3] - 2026-11-17

Show what you play on Discord (off by default), and fixes for forced themes on macOS and the `uzu` Queue screen. You need an Apple Music subscription.

### Added
- **Show on Discord** (Settings → General, off by default): Discord Rich Presence like Spotify's. Your profile shows
  "Listening to Uzumaki" with the song, the artist, the cover, a progress bar that follows seeks and pauses, and an
  "Open in Apple Music" button. Choices: show artwork, show buttons, hide when paused (on by default), hide the song
  title. Local files show title and artist only. It talks to the Discord app on the same computer through its local
  socket (including Flatpak and Snap Discord on Linux; Discord in a browser has none): Uzumaki opens no connection of
  its own, runs no thread while the switch is off, retries every 30 seconds while Discord isn't running, and clears
  the card when you pause, stop, switch it off or quit. Needs a Discord application id: see
  [docs/DISCORD.md](docs/DISCORD.md) (until the project's own is set, `discord.client_id` in settings.json).

### Fixed
- **A forced Light or Dark theme now reaches macOS's own parts of the window:** with Theme set to Light while the
  Mac is Dark (or the reverse), the traffic lights, the file picker and other system dialogs, tooltips and the menu
  bar menus used to stay in the Mac's appearance. They follow the Theme setting now, from the first moment the window
  shows. Theme = System still follows the Mac, and the “System (Light/Dark)” label still shows the Mac's own appearance.
- **`uzu`: the Queue screen no longer ends up in the History.** The played songs are folded under one "⟲ History · n songs"
  row (Enter on it, or `h`, unfolds them; remappable as `history` in `[keys]`), and the cursor follows the playing song
  when the next one starts, instead of staying with the old song as it slid up the History (after about 50 Next presses
  the list sat on the oldest song with the playing song and Up Next far below the screen). Unfolding keeps the playing song
  where it is on the screen with H1 right above it (k and the wheel go back through the latest played songs).

## [0.2.2] - 2026-11-16

AirPlay to several speakers at once, a fix for busy speakers, and starting at login. You need an Apple Music subscription.

### Added
- **Start Uzumaki when I log in** (Settings → General): on Linux an entry in your desktop's autostart programs
  (`~/.config/autostart`, it runs the AppImage, the package or your own install); on macOS a login item, listed in
  System Settings → General → Login Items. The switch shows what the system has, also after a change made there.
- **Start in the background:** a start at login opens no window. The music, media keys and the tray or menu bar icon
  are ready; show the window from the icon or by opening Uzumaki again.
- **AirPlay to several speakers at once (macOS)**, in sync like Apple's multi-room: the AirPlay picker has a
  checkbox next to each speaker; tick several (a stereo pair counts as one) and they play together. This Mac is
  either alone or off. Each speaker has its own volume slider, and with several a master slider moves them all.
  If one speaker is busy, off or drops out, the others keep playing and a message says which one stopped. Seek,
  pause and skip apply to all. `uzu airplay Bedroom + Living Room` does the same from the terminal, and
  “Reconnect to last AirPlay device” brings back the whole group.

### Fixed
- **AirPlay to a speaker that is playing from another device** (an iPhone playing to a HomePod, say): Uzumaki now
  takes it over the way Apple devices do, trying again after a short pause (up to three tries in about four
  seconds) instead of failing on the first refusal. If it still refuses, the message says “… is busy with another
  device” rather than asking you to check that it is on and on the same network.

## [0.2.1] - 2026-11-15

A fix for accounts that refuse explicit songs, and a Ko-fi link. You need an Apple Music subscription.

### Added
- **Apple's "E" badge** on explicit songs in song rows, Up Next, Now Playing and the player bar.
- A **Ko-fi** support link on getuzumaki.app and in the README, and GitHub's Sponsor button on the repository. The app
  itself is unchanged by it.

### Fixed
- **Explicit songs on an account that refuses them:** the player's refusal (`CONTENT_RESTRICTED`) is now explained
  instead of leaving playback stuck. Uzumaki says why once, marks explicit songs as unplayable (dimmed, passed over)
  and plays on from the next song that can play (after five refusals in a row it stops with one message).
- **The explicit content setting that counts is the web player's:** the message tells you to allow explicit content
  on music.apple.com and restart, with an "Open music.apple.com" button; Settings → Account → Explicit content
  explains that a Screen Time change on an iPhone or Mac may not reach the web player (try another browser if it
  keeps refusing). Accounts of a child under 18 can't turn it on.

### Site
- New page "Apple Music on Linux", a real 404 page, titles, descriptions and social cards per page, JSON-LD on the
  home page, and no layout shift in the home page's hero.

## [0.2.0] - 2026-11-14

AutoPlay, animated album artwork, AirPlay on the Mac, and a configurable `uzu`. You need an Apple Music subscription.

### Added
- **AutoPlay (∞):** when the queue ends, similar songs keep playing, as in Apple Music. Up Next (the side panel and
  Now Playing) has an ∞ button and an "AutoPlay" section with the upcoming suggestions, which you can play or remove;
  Now Playing's transport row has the button after repeat. It also continues after an album or playlist ends.
  Settings → Playback → AutoPlay turns it off (on by default); `uzu autoplay [on|off|toggle]` and the A key in `uzu`
  do the same.
- **Create Station** in the song menu and in an artist's menu, like Apple Music's.
- **Animated artwork:** albums with a motion cover (Apple's square loop) play it on the album page and in Now
  Playing, which now also slides and fades with the animation. Settings → Appearance → **Animated artwork**:
  Always, Now Playing only, or Off (Off downloads no clips). It follows Reduce Motion, pauses while the window is
  hidden, and Clear Caches removes the clips. On Linux it plays through `ffmpeg`, which must be installed.
- **Share → Copy Link** on albums, songs, playlists, artists and stations ("Link copied"). On macOS Share also lists the
  system's sharing services (AirDrop, Mail, Messages, …); on Linux the menu has Copy Link alone.
- **`uzu.toml`:** an optional config file for the `uzu` command line: `[theme]` (palettes and every colour of the
  screens), `[keys]` (remap any action), `[format]` (`status_format` for `uzu status --line`, for a status bar) and
  `[layout]` / `[defaults]` (start screen and view, columns, starting sorts, notifications). A bad line is a warning,
  never an error. `uzu config` checks the file and `uzu config --default` prints a commented one; every key is in
  `docs/UZU-CONFIG.md`.
- **AirPlay on macOS:** an AirPlay button in the player bar and in Now Playing picks a speaker (HomePod, Apple TV,
  stereo pairs, other AirPlay receivers), with a volume slider and password or PIN pairing, and the sound moves back
  to the Mac if the speaker goes away. Settings → Playback can reconnect to the last speaker; `uzu airplay` lists and
  picks speakers. Not available on Linux yet: there the button, the setting and the command are hidden.
- Cmd/Ctrl+L and Cmd/Ctrl+U open lyrics and Up Next in Now Playing; the mouse wheel over any volume control moves it
  in whole percents.

### Changed
- **Now Playing in a narrow window:** the volume has its own row under the scrubber, and the lyrics, Words, AirPlay,
  AutoPlay and Up Next buttons sit evenly spaced on a row of their own. Wide windows keep one row. Words is a round icon
  button like the others.
- Play and Shuffle from a menu (sidebar row, card) load the playlist's songs first and then play, so they start
  faster and a library playlist no longer fails with "not found".
- Pinned albums, playlists and stations have the full menu of what they pin; Up Next shows the favourite star.
- The sidebar rail lists every playlist.

### Fixed
- A song played from 0 after the restored (resumed) one had been replaced, instead of continuing at the old position.
- Lyrics requests that failed are tried again, and "no lyrics" expires instead of sticking for good.
- A dropped sidebar pin glides home on one smooth movement, without a bump.
- Local files with no album tag show the song's initial on the cover tile instead of their folder's.
- Up Next rows use the dark colours on the Light theme.
- Linux: no AirPlay row or command that can't work.

## [0.1.1] - 2026-11-12

Linux packages, a fixed sign-in and store, and a few fixes. You need an Apple Music subscription.

### Added
- **Linux packages:** an AppImage for any x86_64 distribution with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+,
  Fedora 36+), and two AUR packages: `uzumaki` (builds from source) and `uzumaki-bin` (the AppImage's files,
  nothing to build). The AppImage carries update information for AppImageUpdate, and `./Uzumaki-x86_64.AppImage uzu …`
  runs the `uzu` command line. Inside the AppImage the playback engine runs without Chromium's sandbox (an AppImage
  can't carry the setuid helper it needs); the packages keep the sandbox.
- **Text fields show where you type:** a coral caret that blinks while the field has the keyboard, and a coral
  selection, in Search, Settings search, the Ctrl/Cmd+F filter and the playlist name fields. Before, on the Light
  theme neither was visible, so Ctrl/Cmd+A showed nothing.
- **A build number** beside the version, so a package can be rebuilt without code changes: About shows
  "Version 0.1.1 (1)", `uzumaki --version` "0.1.1 (build 1)". The update check compares version, then build.
- **An anonymous count of update checks.** The daily check now asks `updates.getuzumaki.app` and sends only the
  Uzumaki version, the OS, the processor type and how it was installed (AppImage, AUR, Homebrew, DMG, …), plus a flag
  on the first check of a week and of a month. The server keeps daily totals and nothing else: no IP address, no id,
  no cookies (see Privacy in the README; the server code is in `server/update`). Turning the check off in
  Settings → General sends nothing.
- **"Update required" warning:** a version known not to work with Apple Music any more shows a warning that can't
  be closed or skipped, with the download or the package manager's command. The app keeps running.

### Changed
- Package installs say how to update instead of offering a download: the AUR package "yay -Syu uzumaki", the
  Homebrew cask "brew update && brew upgrade --cask uzumaki", other packages "Update with your package manager".
- The update check runs once per UTC day, and a failed check is tried again an hour later instead of the next day.
- **The store is your Apple account's:** Uzumaki used the US store for every account (music.apple.com's default),
  so New, Radio, artist pages and search showed US content and some songs played only as previews. It now asks
  Apple for the account's store and switches to it; pages already loaded load again.

### Fixed
- Signing in didn't work once the sign-in window had been hidden before (for example, closed and opened again).
- Sign out now clears everything of the account: the library could come back after signing out (replies asked
  before it arrived later), and artists, Recently Added, Made for You, your station, pins, the resumed song and Apple
  songs in History stayed. Local files stay.
- Sidebar pins: a dropped pin settles smoothly into its place from where you let it go (it jumped back up first),
  and the other pins slide aside while you drag instead of jumping.
- AppImage: the App icon setting doesn't write desktop overrides that would point at a binary that isn't there.

## [0.1.0] - 2026-11-12

The first public release: a public beta for Linux and macOS. You need an Apple Music subscription. Uzumaki is not
affiliated with Apple.

### Apple Music
- Plays through Apple Music's own web player in a hidden castLabs Electron process (Widevine), at 256 kbps AAC, or
  64 kbps with Data saver. Lossless and Dolby Atmos are not available on the web.
- Guided sign-in in a small window, once. The library is kept on disk, so the app opens on it at once and works
  offline for browsing.
- Home, New, Radio, Made for You, Recently Added, Albums, Artists, Songs and Playlists, like Apple Music's sidebar,
  with pins, a collapsible rail and a narrow-window layout.
- Album, playlist and artist pages; the artist page has Apple's hero picture, Top Songs, Latest Release and sorted
  shelves with See All.
- Search in Apple Music and in your library as you type.
- Songs as a sortable table (title, artist, album, year, genre, time, date added) with columns that fit the width.
- Playlists: create, rename, add and remove songs, a picture of your own (shown in Uzumaki only); Add to Library;
  Favourites with stars.

### Playback
- Player bar (docked or floating), shuffle, repeat all and repeat one (seamless).
- Up Next with History, Play Next and Add to Queue, drag to reorder, smooth row motion.
- Full-screen Now Playing with synced lyrics, word by word where Apple has word timing.
- Resume where you left off: the last song, its position, Up Next and History come back paused at the next start
  (Settings → Playback, on by default). Nothing plays until you press Play.
- Multi-select with a right-click menu, drag and drop to playlists and the queue, Ctrl/Cmd+F to filter a list.

### Local files
- Music folders (FLAC, MP3, AAC/ALAC, Ogg Vorbis, WAV) played in-process, beside Apple Music or alone in Local
  files only mode (no Apple engine running).

### Desktop
- Linux: MPRIS media keys and panel widgets, tray icon, close to tray, desktop entry, song notifications.
- macOS: media keys and Control Center, menu bar icon and menus, Dock and Finder icon choice, `.app` bundle and DMG.
- Settings with search: themes (System, Light, Dark), app icon (Dark, Light, Coral, Follow theme), background
  pictures with effects (dither, ASCII, halftone, scanlines, blur), every keyboard shortcut remappable.
- Keyboard navigation throughout (Tab, arrows, Enter, Space).
- First-run onboarding with a shortcuts tour.
- `uzu`: an mpc-style command line and terminal player (queue, playlists, search, albums, lyrics, cover art) for a
  running Uzumaki; it starts the app hidden when needed.
- Script hooks on song and play-state changes.
- Update notice: once a day Uzumaki reads getuzumaki.app/latest.json (a plain request, nothing about you is sent)
  and says when a new version is out. Off switch in Settings → General. It never downloads anything itself.
  Check for Updates… in the macOS Uzumaki menu, the tray / menu bar icon and Settings → General (Check now) asks at
  once and always answers.
- Linux packages (AUR): the App icon choice writes user copies in `~/.local/share` and never touches `/usr`.

### Known limits
- macOS builds are signed ad hoc, not notarized: the first launch needs System Settings → Privacy & Security →
  Open Anyway.
- Music videos, concerts and radio shows on artist pages are not shown.

[0.2.0]: https://github.com/hanami117/uzumaki/releases/tag/v0.2.0
[0.1.1]: https://github.com/hanami117/uzumaki/releases/tag/v0.1.1
[0.1.0]: https://github.com/hanami117/uzumaki/releases/tag/v0.1.0
