// node --test bridge/   (no Electron, no network)
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

// The page's code runs stringified in music.apple.com, so the tested part is cut out of it.
const preload = fs.readFileSync(path.join(__dirname, 'preload.js'), 'utf8');
const source = /\/\/ ---- container:start[^\n]*\n([\s\S]*?)\/\/ ---- container:end/.exec(preload)[1];
const page = vm.runInNewContext(`${source}; ({ queued, songOptions, catalogAlbum })`);
// Objects made in the other context have other prototypes: compared as the JSON they are.
const options = (ids, args) => JSON.parse(JSON.stringify(page.queued(ids, args).map(page.songOptions)));

const album = { id: '1440857781', type: 'albums' };

test("an album's songs carry the album (issue #6)", () => {
  assert.deepEqual(options(['1', '2'], { container: album, loose: [] }), [
    { songs: ['1'], container: album },
    { songs: ['2'], container: album },
  ]);
});

test('songs added by hand and AutoPlay songs in between are not credited to it', () => {
  assert.deepEqual(options(['1', '9', '2'], { container: album, loose: ['9'] }), [
    { songs: ['1'], container: album },
    { songs: ['9'] },
    { songs: ['2'], container: album },
  ]);
});

test('without an album or playlist nothing is sent but the song', () => {
  assert.deepEqual(options([1, 2], {}), [{ songs: ['1'] }, { songs: ['2'] }]);
  assert.deepEqual(options(['1']), [{ songs: ['1'] }]);
  assert.deepEqual(options(undefined, { container: album }), []);
});

test('a library album is reported as the catalog album its songs are from', () => {
  const of = (container, url) => JSON.parse(JSON.stringify(page.catalogAlbum({ container, attributes: { url } })));
  const mine = { id: 'l.abc', type: 'library-albums', name: 'song' };
  const catalog = { id: '1234567890', type: 'albums', name: 'song' };
  assert.deepEqual(of(mine, 'https://music.apple.com/us/album/an-album/1234567890?i=1234567891'), catalog);
  assert.deepEqual(of(mine, 'https://music.apple.com/us/album/1234567890?i=1234567891'), catalog);
  // An upload has no address, and nothing else is touched.
  assert.equal(of(mine, undefined), null);
  assert.equal(of(mine, 'https://music.apple.com/us/song/x/1234567891'), null);
  assert.equal(of(album, 'https://music.apple.com/us/album/other/5?i=6'), null);
  assert.equal(of({ id: 'p.mine', type: 'library-playlists' }, 'https://music.apple.com/us/album/other/5?i=6'), null);
  assert.equal(page.catalogAlbum({}), null);
});
