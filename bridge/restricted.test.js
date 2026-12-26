// node --test bridge/   (no Electron, no network)
'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

// The page's code runs stringified in music.apple.com, so the tested part is cut out of it.
const preload = fs.readFileSync(path.join(__dirname, 'preload.js'), 'utf8');
const source = /\/\/ ---- restrictions:start[^\n]*\n([\s\S]*?)\/\/ ---- restrictions:end/.exec(preload)[1];
const { restrictedFlag, watchRestricted } = vm.runInNewContext(`${source}; ({ restrictedFlag, watchRestricted })`);

// MusicKit's own rules: turning the setting on also sets the sign-in status, turning it off doesn't.
const fakeMk = (stored) => ({
  isRestricted: stored,
  setting: stored,
  get restrictedEnabled() {
    return this.setting;
  },
  set restrictedEnabled(v) {
    this.setting = v;
    if (v) this.isRestricted = true;
  },
});

const watch = (mk) => {
  const sent = [];
  let tick;
  const check = watchRestricted(mk, (m) => sent.push(m.value), (fn, ms) => {
    assert.equal(ms, 2000);
    tick = fn;
  });
  return { sent, check, tick: () => tick() };
};

test("the last session's answer is taken back once MusicKit has read the account (issue #5)", () => {
  const mk = fakeMk(true);
  const w = watch(mk);
  assert.deepEqual(w.sent, [true]);
  mk.restrictedEnabled = false; // what me() does; no event tells
  assert.equal(mk.isRestricted, true, 'the status MusicKit leaves behind');
  w.tick();
  assert.deepEqual(w.sent, [true, false]);
});

test('sent once, then only on a change', () => {
  const mk = fakeMk(false);
  const w = watch(mk);
  w.tick();
  w.check();
  assert.deepEqual(w.sent, [false]);
  mk.restrictedEnabled = true;
  w.check(); // a playback state change is enough, without waiting for the timer
  w.tick();
  assert.deepEqual(w.sent, [false, true]);
});

test('unknown (signed out) or unreadable is not restricted', () => {
  assert.equal(restrictedFlag({ restrictedEnabled: undefined, isRestricted: true }), false);
  assert.equal(restrictedFlag({ get restrictedEnabled() { throw new Error('not configured'); } }), false);
});
