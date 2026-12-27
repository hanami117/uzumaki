// Preload for the music.apple.com window. It runs in an isolated world, so it
// injects pageBridge() into the page's own JS world (where window.MusicKit lives)
// and relays messages: main -> page (commands) and page -> main (replies, events).
'use strict';

const { contextBridge, ipcRenderer, webFrame } = require('electron');

// Page -> main. Only this one function is visible to the page.
contextBridge.exposeInMainWorld('__cadenceNative', {
  emit: (msg) => ipcRenderer.send('cadence:out', msg),
});

// Main -> page. The page bridge always resolves to {ok, result} or {ok: false, error}.
ipcRenderer.on('cadence:cmd', async (_e, msg) => {
  let reply;
  try {
    reply = await webFrame.executeJavaScript(
      `window.__cadence ? window.__cadence.handle(${JSON.stringify(msg)}) : {ok: false, error: 'page bridge not loaded'}`,
    );
  } catch (err) {
    reply = { ok: false, error: String(err?.message ?? err) };
  }
  ipcRenderer.send('cadence:out', { id: msg.id ?? null, ...reply });
});

// The network came back (Wi-Fi joined, wake from sleep): the app asks again for what failed.
window.addEventListener('online', () => ipcRenderer.send('cadence:out', { event: 'online' }));

webFrame.executeJavaScript(`(${uploadCorsHook})(window);`);
webFrame.executeJavaScript(`(${pageBridge})();`);

// ---- Uploaded songs (iCloud Music Library) and the AirPlay/Chromecast tap. MusicKit plays a song
// uploaded to the library as a plain file from *.blobstore.apple.com, in its own <audio>, instead of
// its same-origin MSE stream. Loaded without CORS, that cross-origin file taints the element and
// Web Audio gets zeros, so a speaker would play silence (live test 2026-11-21, "Malo tebya").
// This runs in the page's world before MusicKit: an <audio> whose src is such a file gets
// crossorigin=use-credentials first (same cookies as before), and main adds the CORS headers the
// server doesn't send (onHeadersReceived). If that load fails anyway, the element loads it once more
// the old way, at the same place, and MusicKit never sees the error (the song plays here as before,
// and the tap reports the taint). Self-contained (`w` is the window) for bridge/airplay.test.js.
// ---- uploadCorsHook:begin
function uploadCorsHook(w) {
  if (w.__uzumakiUploadCors) return;
  w.__uzumakiUploadCors = true;
  const UPLOAD = /^https:\/\/[^/]*\.blobstore\.apple\.com\//i;
  const Media = w.HTMLMediaElement;
  const desc = Object.getOwnPropertyDescriptor(Media.prototype, 'src');
  const setAttribute = w.Element.prototype.setAttribute;
  const asked = new WeakSet(); // loading in CORS mode because of us
  const gaveUp = new WeakSet(); // CORS failed once on this element: never again
  const log = (message) => {
    try {
      w.__cadenceNative?.emit({ event: 'log', message: `upload audio: ${message}` });
    } catch {}
  };
  const prepare = (el, url) => {
    if (!UPLOAD.test(String(url)) || gaveUp.has(el) || el.hasAttribute('crossorigin')) return;
    setAttribute.call(el, 'crossorigin', 'use-credentials');
    asked.add(el);
  };
  Object.defineProperty(Media.prototype, 'src', {
    ...desc,
    set(v) {
      prepare(this, v);
      desc.set.call(this, v);
    },
  });
  w.Element.prototype.setAttribute = function (name, value) {
    if (this instanceof Media && String(name).toLowerCase() === 'src') prepare(this, value);
    return setAttribute.call(this, name, value);
  };
  // Capture phase on the window: runs before the element's own listeners (MusicKit's).
  w.addEventListener('error', (e) => {
    const el = e.target;
    if (!(el instanceof Media) || !asked.has(el)) return;
    e.stopImmediatePropagation();
    asked.delete(el);
    gaveUp.add(el);
    const src = el.currentSrc || el.src;
    const at = el.currentTime || 0;
    log(`loading it in CORS mode failed (media error ${el.error?.code ?? '?'}); loading it as before (a speaker gets silence for it)`);
    el.removeAttribute('crossorigin');
    desc.set.call(el, src);
    if (at) el.currentTime = at;
    el.play?.()?.catch?.(() => {});
  }, true);
}
// ---- uploadCorsHook:end

// ---- the sign-in window's CSS layer (bridge/signin.js)
// While the window shows for `signIn`, main sends the CSS and the sign-in hosts. This marks
// music.apple.com's own elements around Apple's sign-in frame (the dialog's box and its
// ancestors), so the CSS can fade the rest of the page into our background. It never touches the
// frame or anything inside the dialog, reads nothing from them and sends nothing back. Fails open:
// no frame, or no dialog box around it, and nothing is marked. This preload runs in the main frame
// only. To remove the layer, delete this block and SIGN_IN_CSS in signin.js.
let signin = null; // { style, observer, hosts, queued }
ipcRenderer.on('cadence:signin-css', (_e, msg) => {
  try {
    if (msg && msg.on) signinOn(String(msg.css || ''), Array.isArray(msg.hosts) ? msg.hosts.map(String) : []);
    else signinOff();
  } catch {
    signinOff();
  }
});

function signinOn(css, hosts) {
  signinOff();
  const style = document.createElement('style');
  style.id = 'uzumaki-signin';
  style.textContent = css;
  (document.head || document.documentElement).appendChild(style);
  const observer = new MutationObserver(() => signinQueue());
  observer.observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
  signin = { style, observer, hosts, queued: false };
  signinMark();
}

function signinOff() {
  if (!signin) return;
  signin.observer.disconnect();
  signin.style.remove();
  signin = null;
  signinUnmark();
}

// Page changes come in bursts: look once per frame at most.
function signinQueue() {
  if (!signin || signin.queued) return;
  signin.queued = true;
  requestAnimationFrame(() => {
    if (!signin) return;
    signin.queued = false;
    signinMark();
  });
}

function signinUnmark() {
  document.documentElement.removeAttribute('data-uzu-signin');
  for (const el of document.querySelectorAll('[data-uzu-path], [data-uzu-dialog]')) {
    el.removeAttribute('data-uzu-path');
    el.removeAttribute('data-uzu-dialog');
  }
}

function signinMark() {
  const hosts = signin ? signin.hosts : [];
  let frame = null;
  for (const f of document.querySelectorAll('iframe')) {
    let host = '';
    try {
      host = new URL(f.src, location.href).hostname;
    } catch {}
    if (hosts.some((h) => host === h || host.endsWith('.' + h))) {
      frame = f;
      break;
    }
  }
  const box = frame && frame.parentElement && frame.parentElement.closest('dialog, [role="dialog"], [aria-modal="true"]');
  if (!box || box === document.body || box === document.documentElement) return signinUnmark();
  if (box.hasAttribute('data-uzu-dialog') && document.documentElement.hasAttribute('data-uzu-signin')) return;
  signinUnmark();
  box.setAttribute('data-uzu-dialog', '');
  for (let p = box.parentElement; p; p = p.parentElement) p.setAttribute('data-uzu-path', '');
  document.documentElement.setAttribute('data-uzu-signin', '');
}

// ---- AirPlay capture (bridge/airplay.js). Nothing here runs until main sends 'uzumaki:airplay'
// with `capture: true`, which it does only while the app sends audio to an AirPlay speaker.
// Graph (built once per document, at the first capture):
//   each <audio> -> MediaElementSource -> input -> local gain -> speakers
//                                           input -> AudioWorklet (s16le chunks to main) -> gain 0 -> speakers
// From createMediaElementSource on, the element's sound goes only through this graph (Chromium
// can't undo that), so the first two nodes stay; the tap branch (input -> worklet) is connected
// only while capturing. The local gain is the local output: 0 while the app's socket takes the
// audio. MusicKit's volume (saved by MusicKit) is never touched. The audio stays in memory: chunks
// go to main, which forwards them to the app's socket or drops them.
//
// `createTap` is self-contained (everything it touches comes in `io`) so bridge/airplay.test.js can
// run it against a fake Web Audio and DOM; keep it free of outside names. Messages are applied one
// at a time, in order: main sends two in a row when a cast starts (capture on, then local output
// muted once the socket connects), and the graph is built asynchronously (the worklet module
// loads), so a second message must wait for the first instead of using a half-built graph.
// The tap reports `ready` (to main, which tells the app) only when the tap branch is connected,
// the context runs and every <audio> in the document is tapped: until then the app shows
// "Connecting" (the element would still be playing on this computer).
// ---- createTap:begin
function createTap(io) {
  let tap = null; // { ctx, input, local, quiet, node, path, elements: WeakSet, count, linked, failed, lastEl, lastSource, stops }
  let queue = Promise.resolve();
  let want = null;
  let reported = null;

  async function build(msg) {
    const ctx = io.newContext();
    const input = ctx.createGain();
    const local = ctx.createGain();
    input.connect(local).connect(ctx.destination);
    const quiet = ctx.createGain();
    quiet.gain.value = 0; // keeps the tap pulled by the graph without making a sound
    quiet.connect(ctx.destination);
    const t = { ctx, input, local, quiet, node: null, path: 'starting', elements: new WeakSet(), count: 0, linked: false, failed: null, lastEl: null, lastSource: '', stops: [] };
    const send = (buf) => {
      if (t.linked) io.send(buf);
    };
    try {
      await io.loadWorklet(ctx, String(msg.source));
      const node = io.newWorklet(ctx);
      node.port.onmessage = (e) => send(e.data);
      t.node = node;
      t.path = 'AudioWorklet';
    } catch (err) {
      // The page's CSP may refuse a blob: worklet module: fall back to a ScriptProcessor (main thread).
      const sp = ctx.createScriptProcessor(4096, 2, 2);
      sp.onaudioprocess = (e) => {
        const l = e.inputBuffer.getChannelData(0);
        const r = e.inputBuffer.numberOfChannels > 1 ? e.inputBuffer.getChannelData(1) : l;
        const out = new Int16Array(l.length * 2);
        for (let i = 0; i < l.length; i++) {
          out[i * 2] = Math.max(-32768, Math.min(32767, Math.round(l[i] * 32767)));
          out[i * 2 + 1] = Math.max(-32768, Math.min(32767, Math.round(r[i] * 32767)));
        }
        send(out.buffer);
      };
      t.node = sp;
      t.path = 'ScriptProcessor';
      io.note(`AudioWorklet failed (${err?.message ?? err}); using a ScriptProcessor`);
    }
    if (typeof ctx.addEventListener === 'function') ctx.addEventListener('statechange', () => report());
    ctx.resume?.()?.catch?.(() => {});
    io.note(`graph ready: ${t.path}, context ${ctx.sampleRate} Hz, ${ctx.state}`);
    return t;
  }

  const label = (el) => `<audio${el.id ? ' id=' + el.id : ''}>`;

  // The element that sounds: a tapped one that is not paused (MusicKit keeps its old <audio>, paused,
  // when it switches players, e.g. to an uploaded song's), else the page's player.
  function playing() {
    for (const el of io.elements()) if (tap.elements.has(el) && !el.paused) return el;
    return io.player() || tap.lastEl;
  }

  // An https: file from another origin without CORS: Chromium hands Web Audio zeros for it.
  function tainted(el) {
    const src = el.currentSrc || el.src || '';
    if (!/^https?:/.test(src) || el.crossOrigin) return null;
    try {
      const u = new URL(src);
      return u.origin === io.origin() ? null : u.host;
    } catch {
      return null;
    }
  }

  // MusicKit creates its <audio> when it first plays (or primes a restored song), and may replace
  // it later: every element not tapped yet is tapped, at once when it is added (`io.watch`) and on
  // a timer as a fallback. A tapped element stays tapped across src changes.
  function scan() {
    if (!tap || !tap.linked) return;
    for (const el of io.elements()) {
      if (tap.elements.has(el)) continue;
      // Test switch (UZUMAKI_AIRPLAY_PREVIEW_CORS=1): signed-out previews are plain https files from
      // another host, which taint the tap (zeros). Their CDN allows CORS, so asking for it makes them
      // measurable; it applies from the element's next load. Full songs are a same-origin blob: stream.
      if (want?.previewCors && !el.crossOrigin) el.crossOrigin = 'anonymous';
      try {
        tap.ctx.createMediaElementSource(el).connect(tap.input);
        tap.elements.add(el);
        tap.count++;
        if (tap.failed?.el === el) tap.failed = null;
        io.note(`tapped ${label(el)} (${tap.count} so far)`);
      } catch (err) {
        const why = `could not tap ${label(el)}: ${err?.message ?? err}`;
        if (tap.failed?.why !== why) io.note(why);
        tap.failed = { el, why };
      }
    }
    tap.lastEl = playing();
    if (tap.ctx.state !== 'running') tap.ctx.resume?.()?.catch?.(() => {});
    report();
  }

  function untapped() {
    if (!tap) return 0;
    let n = 0;
    for (const el of io.elements()) if (!tap.elements.has(el)) n++;
    return n;
  }

  // `ready`: the speaker gets what MusicKit plays. Sent to main on every change.
  function report() {
    const capture = !!want?.capture;
    let st;
    if (!capture || !tap) st = { ready: false, error: null };
    else if (!tap.linked) st = { ready: false, error: tap.linkError || 'tap not connected' };
    else if (tap.ctx.state !== 'running') st = { ready: false, error: `audio context ${tap.ctx.state}` };
    else if (untapped() > 0) st = { ready: false, error: tap.failed?.why || 'an <audio> is not tapped yet' };
    else st = { ready: true, error: null };
    st.elements = tap ? tap.count : 0;
    const key = `${st.ready}|${st.error}|${st.elements}`;
    if (key === reported) return;
    reported = key;
    io.status(st);
  }

  // What the element plays from, for the log: a blob: URL is MusicKit's MSE stream (full songs,
  // Widevine when mediaKeys is set); an https: file from another host (previews) taints the tap
  // unless the element asked for CORS, and Chromium then hands Web Audio zeros. Host only, no path.
  function meter() {
    const el = (tap.lastEl = playing());
    let source = 'none';
    if (el) {
      const src = el.currentSrc || el.src || '';
      let where = src ? src.split(':')[0] : 'empty';
      try {
        if (/^https?:/.test(src)) where = new URL(src).host;
      } catch {}
      source = `${where}, crossOrigin ${el.crossOrigin ?? 'unset'}, mediaKeys ${el.mediaKeys ? 'yes' : 'no'}, ` +
        `${el.paused ? 'paused' : 'playing'}, muted ${el.muted}`;
    }
    if (source !== tap.lastSource) {
      tap.lastSource = source;
      io.note(`element source: ${source}`);
    }
    // Said once per file: the app tells the user why the speaker is silent for this song.
    const host = el && !el.paused ? tainted(el) : null;
    const key = host && (el.currentSrc || el.src);
    if (key && key !== tap.lastTainted) {
      io.note(`the playing file comes from ${host} without CORS: the tap gets silence for it`);
      io.tainted(host);
    }
    if (el && !el.paused) tap.lastTainted = key || null; // a pause and play of the same file says nothing new
    io.meter({
      ctxState: tap.ctx.state, elements: tap.count, path: tap.path,
      elementVolume: el ? Number(el.volume).toFixed(2) : 'none',
    });
  }

  // The local output (gain) comes back gently: a cast that ends must not cut in mid-wave, and when
  // the player steps back to where the listener was (`resumeAt`), it stays muted until the element
  // is there (or LAND_MAX_MS), so the old position is never heard. Muting is quick (20 ms).
  const FADE_S = 0.12;
  const LAND_POLL_MS = 50;
  const LAND_MAX_MS = 1500;
  const LAND_SLACK_S = 0.35;
  let fadeGen = 0;
  let stopLand = null;

  function fadeIn() {
    const g = tap.local.gain;
    const t = tap.ctx.currentTime;
    g.cancelScheduledValues(t);
    g.setValueAtTime(g.value, t);
    g.linearRampToValueAtTime(1, t + FADE_S);
    tap.localOn = true;
  }

  function setLocal(muted, at) {
    const gen = ++fadeGen;
    stopLand?.();
    stopLand = null;
    if (muted) {
      tap.localOn = false;
      tap.local.gain.cancelScheduledValues(tap.ctx.currentTime);
      tap.local.gain.setTargetAtTime(0, tap.ctx.currentTime, 0.02);
      return;
    }
    if (tap.localOn) return;
    if (typeof at !== 'number') return fadeIn();
    const began = Date.now();
    const check = () => {
      if (gen !== fadeGen) return;
      const el = playing();
      const there = el && !el.seeking && Math.abs((el.currentTime || 0) - at) < LAND_SLACK_S;
      const late = Date.now() - began >= LAND_MAX_MS;
      if (!there && !late) return;
      stopLand?.();
      stopLand = null;
      io.note(there ? `back at ${at.toFixed(2)} s after ${Date.now() - began} ms: fading in` : `the player didn't get to ${at.toFixed(2)} s in ${LAND_MAX_MS} ms: fading in anyway`);
      fadeIn();
    };
    stopLand = io.every(check, LAND_POLL_MS);
    check();
  }

  async function apply(msg) {
    if (!msg) return;
    want = msg;
    const capture = !!msg.capture;
    if (!tap) {
      if (!capture) return report(); // never cast in this document: nothing to undo
      tap = await build(msg);
    }
    if (capture && !tap.linked) {
      try {
        tap.input.connect(tap.node).connect(tap.quiet);
        tap.linked = true;
        tap.linkError = null;
        // New <audio> elements: tapped as soon as they are added, and looked for twice a second.
        tap.stops = [io.watch(scan), io.every(scan, 500), io.every(meter, 1000)];
        io.note('capturing');
      } catch (err) {
        tap.linkError = `could not connect the tap: ${err?.message ?? err}`;
        io.note(tap.linkError);
      }
    } else if (!capture && tap.linked) {
      tap.stops.forEach((stop) => stop());
      tap.stops = [];
      tap.linked = false;
      try {
        tap.input.disconnect(tap.node);
        tap.node.disconnect();
      } catch (err) {
        io.note(`could not disconnect the tap: ${err?.message ?? err}`);
      }
      io.note('capture off (tap disconnected)');
    }
    const muted = capture && tap.linked && !!msg.localMuted;
    if (tap.localOn === undefined) tap.localOn = true; // a new graph starts at full gain
    setLocal(muted, capture ? null : msg.resumeAt);
    if (capture) scan();
    report();
  }

  return {
    // Messages from main, applied in order (each waits for the one before it).
    set(msg) {
      queue = queue.then(() => apply(msg)).catch((err) => io.note(`setup failed: ${err?.message ?? err}`));
      return queue;
    },
    get state() {
      return tap && { linked: tap.linked, count: tap.count, path: tap.path, ctxState: tap.ctx.state };
    },
  };
}
// ---- createTap:end

const airplayTap = createTap({
  newContext: () => new AudioContext({ sampleRate: 44100, latencyHint: 'playback' }),
  loadWorklet: async (ctx, source) => {
    const url = URL.createObjectURL(new Blob([source], { type: 'application/javascript' }));
    try {
      await ctx.audioWorklet.addModule(url);
    } finally {
      URL.revokeObjectURL(url);
    }
  },
  newWorklet: (ctx) => new AudioWorkletNode(ctx, 'uzumaki-tap', {
    numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [2],
    channelCount: 2, channelCountMode: 'explicit', channelInterpretation: 'speakers',
  }),
  elements: () => document.querySelectorAll('audio'),
  origin: () => location.origin,
  tainted: (host) => ipcRenderer.send('uzumaki:airplay-status', { tainted: host }),
  player: () => document.getElementById('apple-music-player') || document.querySelector('audio'),
  watch: (fn) => {
    const hasAudio = (n) => n.nodeType === 1 && (n.nodeName === 'AUDIO' || (n.querySelector && n.querySelector('audio')));
    const mo = new MutationObserver((records) => {
      if (records.some((r) => [...r.addedNodes].some(hasAudio))) fn();
    });
    mo.observe(document.documentElement || document, { childList: true, subtree: true });
    return () => mo.disconnect();
  },
  every: (fn, ms) => {
    const id = setInterval(fn, ms);
    return () => clearInterval(id);
  },
  send: (buf) => ipcRenderer.send('uzumaki:pcm', new Uint8Array(buf)),
  note: (note) => ipcRenderer.send('uzumaki:airplay-status', { note }),
  status: (st) => ipcRenderer.send('uzumaki:airplay-status', { capture: st }),
  meter: (st) => ipcRenderer.send('uzumaki:airplay-status', st),
});
ipcRenderer.on('uzumaki:airplay', (_e, msg) => airplayTap.set(msg));

// ---------------------------------------------------------------------------
// Everything below runs in the page's main world (stringified and injected).
function pageBridge() {
  if (window.__cadence) return;
  const emit = (msg) => window.__cadenceNative.emit(msg);
  // Timeline marks for the bridge's song-start log (main decides whether to keep them; never forwarded to the app).
  const mark = (text, at = Date.now()) => emit({ event: 'trace', at, text: String(text).slice(0, 120) });
  let mk = null;

  // Long tasks on the page's main thread explain stalls (a hung play() often is one).
  try {
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) {
        if (e.duration >= 200) mark(`page busy ${Math.round(e.duration)} ms`, Math.round(performance.timeOrigin + e.startTime));
      }
    }).observe({ type: 'longtask', buffered: true });
  } catch {}

  const stateName = (s) => {
    const states = (window.MusicKit && MusicKit.PlaybackStates) || {};
    for (const k of Object.keys(states)) if (states[k] === s && isNaN(Number(k))) return k;
    return String(s);
  };

  const artwork = (url, size = 600) => (url ? url.replace('{w}', size).replace('{h}', size).replace('{f}', 'jpg') : null);

  let lastLyricsMapping = null;
  const itemInfo = (it) => {
    if (!it) return null;
    const a = it.attributes || {};
    const catalogId = a.playParams?.catalogId ?? it.playParams?.catalogId ?? (String(it.id).startsWith('i.') ? null : it.id);
    const mapping = `${it.id} -> ${catalogId ?? 'none'} (hasLyrics ${a.hasLyrics ?? 'unknown'})`;
    if (mapping !== lastLyricsMapping) {
      lastLyricsMapping = mapping;
      emit({ event: 'log', message: `lyrics mapping ${mapping}` });
    }
    return {
      id: it.id,
      title: it.title ?? a.name ?? null,
      artist: it.artistName ?? a.artistName ?? null,
      album: it.albumName ?? a.albumName ?? null,
      duration: a.durationInMillis != null ? a.durationInMillis / 1000 : null,
      artwork: a.artwork?.url ?? it.artworkURL ?? null, // template: the app picks the size
      artworkBg: a.artwork?.bgColor ?? null, // hex, catalog items only (Now Playing tint)
      catalogId,
      hasLyrics: a.hasLyrics ?? null,
      explicit: a.contentRating === 'explicit' || it.isExplicitItem === true, // the E badge
      albumId: (/\/album\/[^/]+\/(\d+)/.exec(a.url || '') || [])[1] ?? null, // Go to Album
    };
  };

  const songInfo = (s) => ({
    id: s.id,
    title: s.attributes?.name ?? null,
    artist: s.attributes?.artistName ?? null,
    album: s.attributes?.albumName ?? null,
    duration: s.attributes?.durationInMillis != null ? s.attributes.durationInMillis / 1000 : null,
  });

  // Apple Music API through the page's MusicKit (uses its developer + user tokens).
  // `body` makes it a write (POST unless `method` says otherwise), e.g. adding to a playlist.
  // Writes use fetch with the page's own tokens, as Apple's web app does.
  const apiMusic = async (path, params = {}, method, body) => {
    path = path.replace('{{storefrontId}}', mk.storefrontId);
    if (body === undefined && !method) {
      const res = await mk.api.music(path, params);
      // MusicKit hands Apple's error bodies back as data. Apple says 404 for lyrics both when a song
      // has none and when the request went without the user's token, so log which (never the token).
      const err = res?.data?.errors?.[0];
      if (err) {
        // Ids blanked (catalog numbers and library ids like p.…), so the log holds no account data.
        const where = path.split('?')[0].replace(/\/(\d+|[a-z]\.(?!playlistsroot\b)[\w-]+)(?=\/|$)/g, '/…');
        // Apple's Retry-After (seconds), beside the error body, for the app's page retries.
        let retryAfter = null;
        try {
          retryAfter = res?.response?.headers?.get?.('retry-after') ?? null;
        } catch {}
        if (retryAfter && !Array.isArray(res.data)) res.data.retryAfter = retryAfter;
        emit({ event: 'log', message: `api ${where} -> ${err.status} ${err.code ?? ''}${retryAfter ? ` (retry after ${retryAfter})` : ''} (authorized ${!!mk.isAuthorized}, user token ${mk.musicUserToken ? 'yes' : 'no'})` });
      }
      return res?.data ?? null;
    }
    const res = await fetch('https://amp-api.music.apple.com' + path, {
      method: method || 'POST',
      headers: {
        Authorization: `Bearer ${mk.developerToken}`,
        'Music-User-Token': mk.musicUserToken,
        'Content-Type': 'application/json',
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const text = await res.text();
    return text ? JSON.parse(text) : null;
  };

  // MusicKit's `currentPlaybackTime` is whole seconds, too coarse for synced lyrics. The <audio>
  // element MusicKit plays through has the exact time; use it while it agrees with MusicKit (the
  // same song, the same timeline), else fall back. The first pick is logged once, to check it.
  let mediaEl = null;
  let timeSourceLogged = false;
  const playbackTime = () => {
    const coarse = mk?.currentPlaybackTime ?? 0;
    if (!mediaEl || !mediaEl.isConnected) {
      mediaEl = document.getElementById('apple-music-player') || document.querySelector('audio');
    }
    const fine = mediaEl && mediaEl.readyState > 0 ? mediaEl.currentTime : NaN;
    const ok = Number.isFinite(fine) && Math.abs(fine - coarse) < 1.5;
    if (!timeSourceLogged && coarse > 2) {
      timeSourceLogged = true;
      emit({ event: 'log', message: `time source: ${ok ? 'audio element' : 'MusicKit'} (MusicKit ${coarse}, element ${fine})` });
    }
    return ok ? fine : coarse;
  };

  // ---- restrictions:start (tested on its own: restricted.test.js)
  // Whether the account has content restrictions on: MusicKit's `restrictedEnabled`, which its
  // queue goes by when it drops explicit songs. Not `isRestricted`: that is the sign-in status,
  // set from the answer stored by the last session and never taken back when the account's
  // current setting (read a moment after the page loads) turns out to allow explicit songs.
  // Only a hint: Apple's own Screen Time restriction may not show here, and then the player's
  // CONTENT_RESTRICTED error is what tells (see `state::restricted`).
  const restrictedFlag = (m) => {
    try {
      return m.restrictedEnabled === true;
    } catch {
      return false;
    }
  };

  // Sends the flag now and whenever it changes. MusicKit has no event for that, so it is also
  // looked at every 2 seconds. Returns the check, for moments that are known to matter.
  const watchRestricted = (m, send, every) => {
    let sent = null;
    const check = () => {
      const value = restrictedFlag(m);
      if (value === sent) return;
      sent = value;
      send({ event: 'restricted', value });
    };
    check();
    every(check, 2000);
    return check;
  };
  // ---- restrictions:end

  const status = () => ({
    authorized: !!mk.isAuthorized,
    restricted: restrictedFlag(mk),
    storefront: mk.storefrontId ?? null,
    state: stateName(mk.playbackState),
    nowPlaying: itemInfo(mk.nowPlayingItem),
    current: playbackTime(),
    duration: mk.currentPlaybackDuration ?? 0,
    queueLength: mk.queue?.length ?? 0,
    volume: mk.volume ?? null,
    bitrate: mk.bitrate ?? null,
    bitrates: window.MusicKit && MusicKit.PlaybackBitrate ? { ...MusicKit.PlaybackBitrate } : null,
  });

  // ---- queue
  // A click queues only the clicked song (as fast as a single `play <id>`); the rest of the
  // list waits here and is handed to MusicKit a batch at a time when playback gets near the end
  // of what MusicKit has, or on Next. So MusicKit is idle while the user browses and clicks, and
  // a click never waits behind a long append. Queue changes (mk.setQueue, appends) run one at a
  // time; the newest request wins (older ones are skipped if they haven't started). play() is
  // NOT part of that chain: MusicKit's play() can hang for many seconds, and the newest click
  // must never wait for an older song to start, so it calls mk.setQueue while that play() is
  // still pending (and the older call returns `superseded`).
  let queueGen = 0; // bumps on every setQueue; older work checks it and stops
  let chain = Promise.resolve();
  let pending = []; // songs after the end of MusicKit's queue, in play order (see `queued`)
  let loop = null; // repeat all: the next lap in the order the app shows it, refilled into `pending` when it runs out
  // queueGen when setUpcoming last replaced `pending`. A Play Next / Add to Queue sent while
  // mk.setQueue is still working is newer than the list setQueue arrived with, so it must win.
  let upcomingGen = -1;
  let topping = null; // in-flight top-up
  let timeEveryMs = 1000; // time event interval (`timeRate`)
  let repeatOne = false; // see `setRepeat`
  let looping = false; // a repeat-one jump back is in flight
  // One song at a time, ~30 s before the current one ends: then at most one song is already
  // fixed in MusicKit's queue, so a new upcoming order (shuffle) applies from the next song.
  const BATCH = 1;

  // ---- container:start (tested on its own: container.test.js)
  // The album or playlist a song is played from goes to MusicKit with it, as its `container`:
  // MusicKit reports it to Apple with each play, and without it Recently Played shows only the
  // songs, not the album (issue #6). It is kept per song, because songs added by hand and AutoPlay's
  // (`loose`, their ids) play in between and aren't from it.
  const queued = (ids, { container, loose } = {}) => {
    const out = new Set((loose || []).map(String));
    return (ids || []).map(String).map((id) => ({ id, container: container && !out.has(id) ? container : null }));
  };
  // One song as options for mk.setQueue or mk.playLater.
  const songOptions = ({ id, container }) => (container ? { songs: [id], container } : { songs: [id] });
  // A library album as the catalog album its songs are from, for a MusicKit item; null when there is
  // nothing to change. Apple lists both kinds in Recently Played, as two entries for one album when it
  // gets both, and leaves library albums out of the list it gives by default (the one Home shows). Its
  // own history has the catalog album wherever there is one. That album's id is in the song's address;
  // a song without one (an upload) keeps the library album.
  const catalogAlbum = ({ container, attributes }) => {
    if (container?.type !== 'library-albums') return null;
    const id = /^https:\/\/music\.apple\.com\/[^?#]*\/album\/(?:[^/?#]+\/)?(\d+)(?:[?#]|$)/.exec(attributes?.url ?? '')?.[1];
    return id ? { ...container, id, type: 'albums' } : null;
  };
  // ---- container:end

  // After every mk.setQueue and mk.playLater: MusicKit has loaded the songs by then, so this asks
  // Apple nothing, and they haven't started yet.
  function nameCatalogAlbums() {
    try {
      for (const item of mk.queue?.items ?? []) {
        const album = catalogAlbum(item);
        if (album) item.container = album;
      }
    } catch (e) {
      emit({ event: 'log', message: `catalog album: ${e?.message ?? e}` });
    }
  }

  // Never let one stuck MusicKit call wedge the chain.
  const timeout = (promise, ms, what) =>
    Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(`${what} timed out`)), ms))]);

  const serial = (fn) => {
    const run = chain.then(fn);
    chain = run.catch(() => {});
    return run;
  };

  // Items left in MusicKit's queue after the current one.
  const ahead = () => {
    const len = mk.queue?.length ?? 0;
    const pos = mk.nowPlayingItemIndex ?? mk.queue?.position ?? 0;
    return Math.max(0, len - 1 - pos);
  };

  function topUp() {
    if (pending.length === 0 && loop && loop.length > 0) pending = loop.slice();
    if (topping || pending.length === 0) return topping;
    const gen = queueGen;
    const batch = pending.splice(0, BATCH);
    topping = serial(async () => {
      if (gen !== queueGen) return;
      for (const song of batch) await timeout(mk.playLater(songOptions(song)), 15000, 'append');
      nameCatalogAlbums();
    })
      .catch((e) => {
        if (gen === queueGen) emit({ event: 'error', message: `couldn't queue some songs: ${e?.message ?? e}` });
      })
      .finally(() => {
        topping = null;
      });
    return topping;
  }

  async function startQueue(args, gen, arrived) {
    const { songIds, station, startPlaying = true, startTime, id } = args;
    // A resumed song starts this far in (seconds). MusicKit's own `startTime` option may do it;
    // if not, `seekToResume` seeks once playback runs.
    const at = Number(startTime) > 0 ? Number(startTime) : null;
    resumeAt = at;
    // Only the queue change is serial; see "queue" above.
    const q = await serial(async () => {
      if (gen !== queueGen) {
        mark(`#${id} superseded`);
        return null;
      }
      const t0 = performance.now();
      const waitMs = Math.round(t0 - arrived);
      mark(`#${id} setQueue start (waited ${waitMs} ms)`);
      const opts = {};
      let rest = [];
      if (Array.isArray(songIds) && songIds.length > 0) {
        const [first, ...after] = queued(songIds, args);
        Object.assign(opts, songOptions(first));
        rest = after;
      } else if (station) opts.station = String(station);
      else throw new Error('setQueue needs songIds or station');
      if (at !== null) opts.startTime = at;

      forgetStartTimes();
      await timeout(mk.setQueue(opts), 15000, 'setQueue');
      nameCatalogAlbums();
      if (gen !== queueGen) {
        mark(`#${id} superseded`);
        return null;
      }
      if (upcomingGen !== gen) pending = rest;
      const queuedMs = Math.round(performance.now() - t0);
      mark(`#${id} setQueue done (${queuedMs} ms)`);
      return { t0, waitMs, queuedMs };
    });
    // A newer click may have arrived while the chain handed back.
    if (!q || gen !== queueGen) return { superseded: true };
    if (startPlaying) {
      mark(`#${id} play() start`);
      try {
        await timeout(mk.play(), 15000, 'play');
        mark(`#${id} play() resolved (${Math.round(performance.now() - q.t0 - q.queuedMs)} ms)`);
        if (gen !== queueGen) return { superseded: true }; // finished late, after a newer click took over
        await seekToResume();
      } catch (e) {
        if (gen !== queueGen) {
          mark(`#${id} superseded`);
          return { superseded: true }; // the user already replaced this click: no error for it
        }
        mark(`#${id} play() failed: ${e?.message ?? e}`);
        throw e;
      }
    }
    return {
      queueLength: (mk.queue?.length ?? 0) + pending.length,
      waitMs: q.waitMs,
      queuedMs: q.queuedMs,
      playMs: Math.round(performance.now() - q.t0),
    };
  }

  // Seconds a resumed song should start at, until playback runs there (see `startQueue`).
  let resumeAt = null;

  // MusicKit keeps setQueue's `startTime` in a map by song id (`playOptions`, shared by the
  // instance) and drops it only when that song starts playing. A resumed song held paused
  // (`startPlaying: false`) and then replaced by another click kept it, so playing that song
  // later, from any list, started at the old position. Each setQueue is a new queue: whatever
  // the map holds then is stale.
  function forgetStartTimes() {
    try {
      const opts = mk?._mediaItemPlayback?.playOptions;
      if (opts && typeof opts.clear === 'function' && opts.size > 0) {
        mark(`forgot ${opts.size} stale start time(s)`);
        opts.clear();
      }
    } catch {}
  }

  // The account's storefront, once the app has asked Apple (`setStorefront`). The page keeps its
  // URL's ("us") otherwise; see applyStorefront in signin.js. Applied again before playback starts,
  // since music.apple.com sets preview-only again on its own after a sign-in.
  let accountStorefront = null;
  const ensureStorefront = () => {
    if (!accountStorefront || !mk?.isAuthorized || typeof window.__uzumakiApplyStorefront !== 'function') return;
    try {
      const r = window.__uzumakiApplyStorefront(mk, accountStorefront);
      if (r.before !== r.storefront) emit({ event: 'log', message: `storefront ${r.before} -> ${r.storefront} again` });
    } catch {}
  };
  async function seekToResume() {
    const at = resumeAt;
    resumeAt = null;
    if (at === null) return;
    if (Math.abs(playbackTime() - at) > 2) {
      try {
        await timeout(mk.seekToTime(at), 5000, 'seek');
      } catch (e) {
        emit({ event: 'log', message: `resume seek: ${e?.message ?? e}` });
      }
    }
  }

  const commands = {
    status: async () => status(),
    // `at`: a resumed song held paused (setQueue with startPlaying false) starts there.
    play: async ({ at } = {}) => {
      ensureStorefront();
      if (Number(at) >= 0 && at !== undefined && at !== null) resumeAt = Number(at) > 0 ? Number(at) : null;
      await mk.play();
      await seekToResume();
    },
    pause: async () => mk.pause(),
    next: async () => {
      if (ahead() === 0 && (pending.length > 0 || loop)) await topUp();
      return mk.skipToNextItem();
    },
    previous: async () => mk.skipToPreviousItem(),
    seek: async ({ time }) => mk.seekToTime(Number(time)),
    volume: async ({ value }) => {
      mk.volume = Math.max(0, Math.min(1, Number(value)));
    },
    // What plays after what MusicKit already has (the app owns the order: shuffle, play next,
    // add to queue). `loop`: the whole cycle for repeat all, or null. Returns how many songs are
    // already fixed in MusicKit's queue ahead of the current one (0 or 1).
    setUpcoming: async (args) => {
      const { songIds, loop: cycle } = args;
      pending = queued(songIds, args);
      upcomingGen = queueGen;
      loop = Array.isArray(cycle) && cycle.length > 0 ? queued(cycle, args) : null;
      return { ahead: ahead() };
    },
    // Sends the current song, state and time again as events. After a failed start the app's
    // idea of what plays is wrong, and MusicKit (still on the old queue) reports no change.
    announce: async () => {
      emit({ event: 'nowPlaying', item: itemInfo(mk.nowPlayingItem) });
      emit({ event: 'playbackState', state: stateName(mk.playbackState) });
      emit({ event: 'time', current: playbackTime(), duration: mk.currentPlaybackDuration ?? 0 });
      return null;
    },
    // 'off' | 'one' | 'all'. Repeat one is MusicKit's; repeat all is `loop` above.
    // Repeat one is done here, not with MusicKit's repeatMode: at a track's end MusicKit briefly
    // switched to the next queued song before repeating. We queue nothing next and jump back to
    // the start just before the end, so the song loops without touching another track.
    setRepeat: async ({ mode }) => {
      mk.repeatMode = 0;
      repeatOne = mode === 'one';
      if (mode !== 'all') loop = null;
      return null;
    },
    // Opens Apple's sign-in, as the page's Sign In button does. Doesn't wait for it (the user may
    // take minutes); the `auth` event reports the result.
    authorize: async () => {
      if (!mk.isAuthorized) {
        mk.authorize().catch((err) => emit({ event: 'log', message: `authorize: ${err?.message ?? err}` }));
      }
      return { authorized: !!mk.isAuthorized };
    },
    // Sign out (the main process then clears cookies and reloads). Stops playback first and
    // drops the lazy queue so nothing starts again under the old account.
    unauthorize: async () => {
      queueGen++;
      pending = [];
      loop = null;
      repeatOne = false;
      try {
        await mk.stop();
      } catch {}
      accountStorefront = null;
      await mk.unauthorize();
      return { authorized: !!mk.isAuthorized };
    },
    // The account's storefront (the app asked /v1/me/storefront): catalog calls and playback use it.
    setStorefront: async ({ storefront }) => {
      if (typeof window.__uzumakiApplyStorefront !== 'function') throw new Error('storefront setter not injected');
      const r = window.__uzumakiApplyStorefront(mk, storefront);
      accountStorefront = r.storefront;
      return r;
    },
    // 256 (best, default) or 64 (data saver).
    setBitrate: async ({ kbps }) => {
      mk.bitrate = Number(kbps) === 64 ? (MusicKit.PlaybackBitrate?.STANDARD ?? 64) : (MusicKit.PlaybackBitrate?.HIGH ?? 256);
      return { bitrate: mk.bitrate };
    },
    // Time events per second (1 normally; ~4 while synced lyrics are on screen).
    timeRate: async ({ hz }) => {
      timeEveryMs = 1000 / Math.max(1, Math.min(10, Number(hz) || 1));
      return null;
    },
    // songIds: the clicked song first, then what should follow it (see "queue" above).
    setQueue: (args) => {
      const arrived = performance.now();
      ensureStorefront();
      const gen = ++queueGen;
      pending = [];
      if (args.loop !== undefined) loop = Array.isArray(args.loop) && args.loop.length ? queued(args.loop, args) : null;
      return startQueue(args, gen, arrived);
    },
    search: async ({ term, limit = 10 }) => {
      const data = await apiMusic('/v1/catalog/{{storefrontId}}/search', { term, types: 'songs', limit });
      return { songs: (data?.results?.songs?.data ?? []).map(songInfo) };
    },
    // Raw passthrough for anything else (library, playlists, lyrics, ...).
    api: async ({ path, params, method, body }) => apiMusic(path, params, method, body),
  };

  // Debug helper that works before MusicKit exists: can this page get a Widevine key system?
  const widevine = async () => {
    try {
      await navigator.requestMediaKeySystemAccess('com.widevine.alpha', [
        { audioCapabilities: [{ contentType: 'audio/mp4; codecs="mp4a.40.2"' }] },
      ]);
      return { available: true };
    } catch (e) {
      return { available: false, error: String(e?.message ?? e) };
    }
  };

  window.__cadence = {
    async handle(msg) {
      try {
        if (msg.cmd === 'widevine') return { ok: true, result: await widevine() };
        if (!mk) return { ok: false, error: 'MusicKit not ready yet' };
        const fn = commands[msg.cmd];
        if (!fn) return { ok: false, error: `unknown command: ${msg.cmd}` };
        const result = await fn(msg);
        // Round-trip through JSON so the result can cross the world boundary.
        return { ok: true, result: result === undefined ? null : JSON.parse(JSON.stringify(result)) };
      } catch (e) {
        return { ok: false, error: String(e?.message ?? e) };
      }
    },
  };

  // MusicKit's own AutoPlay would put Apple's suggestions into its queue, where the lazy queue's
  // top-up expects the list's next song (`ahead()` would count them). The app runs AutoPlay itself
  // (app/src/state/autoplay.rs) and hands its songs over like any other. music.apple.com turns
  // MusicKit's on from its saved preference (`music-app-pref:autoplay-…`), so it goes off again
  // whenever it changes. Off is MusicKit's default.
  function keepOwnAutoplayOff(inst) {
    const off = () => {
      try {
        if (inst.autoplayEnabled === true) {
          inst.autoplayEnabled = false;
          mark("MusicKit's own autoplay turned off (the app runs AutoPlay)");
        }
      } catch {}
    };
    off();
    try {
      inst.addEventListener('autoplayEnabledDidChange', off);
    } catch {}
  }

  function attach(inst) {
    mk = inst;
    keepOwnAutoplayOff(inst);
    // Best quality Apple streams to the web player (AAC 256 kbps). MusicKit may otherwise drop to
    // 64 kbps on its own when it guesses the network is slow. `setBitrate` changes it.
    try {
      inst.bitrate = MusicKit.PlaybackBitrate?.HIGH ?? 256;
    } catch {}
    let lastSecond = -1;
    mark(`MusicKit found: authorized=${!!inst.isAuthorized}, state=${stateName(inst.playbackState)}, queue=${inst.queue?.length ?? 0}, nowPlaying=${inst.nowPlayingItem?.id ?? 'none'}`);
    // Every MusicKit event except the high-frequency ones, by name. Payloads are never logged
    // (userTokenDidChange carries the user token): only the few fields below.
    const names = Object.values((window.MusicKit && MusicKit.Events) || {}).filter((n) => typeof n === 'string');
    for (const name of names.length ? names : [
      'playbackStateDidChange', 'nowPlayingItemWillChange', 'nowPlayingItemDidChange', 'mediaItemStateDidChange',
      'mediaCanPlay', 'queueItemsDidChange', 'queuePositionDidChange', 'authorizationStatusDidChange',
      'mediaPlaybackError', 'playbackBitrateDidChange',
    ]) {
      if (/time|progress|duration|timedMetadata|volume/i.test(name)) continue;
      inst.addEventListener(name, (e) => {
        let detail = '';
        if (/token/i.test(name)) detail = '';
        else if (name === 'playbackStateDidChange') detail = ` ${stateName(inst.playbackState)}`;
        else if (/^nowPlaying/.test(name) || name === 'mediaItemStateDidChange') {
          detail = ` ${inst.nowPlayingItem?.id ?? 'none'}`;
          if (name === 'mediaItemStateDidChange' && typeof e?.state === 'number') detail += ` state=${e.state}`;
        }
        mark('mk ' + name + detail);
      });
    }
    inst.addEventListener('playbackStateDidChange', () => {
      const state = stateName(inst.playbackState);
      if (repeatOne && (state === 'ended' || state === 'completed')) {
        Promise.resolve(inst.seekToTime(0)).then(() => inst.play()).catch(() => {});
        return;
      }
      emit({ event: 'playbackState', state });
    });
    inst.addEventListener('nowPlayingItemDidChange', () =>
      emit({ event: 'nowPlaying', item: itemInfo(inst.nowPlayingItem) }),
    );
    let lastTimeEmit = 0;
    inst.addEventListener('playbackTimeDidChange', () => {
      const t = playbackTime();
      const left = (inst.currentPlaybackDuration ?? 0) - t;
      if (repeatOne) {
        // Time ticks come ~4×/s, so 0.6 s before the end is always caught.
        if (left > 0 && left < 0.6 && !looping) {
          looping = true;
          Promise.resolve(inst.seekToTime(0)).finally(() => {
            looping = false;
          });
        }
      } else if ((pending.length > 0 || loop) && left > 0 && left < 30 && ahead() === 0) topUp();
      const now = performance.now();
      // 1/s normally, faster for synced lyrics. The slack keeps every ~250 ms tick at 4/s.
      if (now - lastTimeEmit < timeEveryMs - 40) return;
      lastTimeEmit = now;
      emit({ event: 'time', current: t, duration: inst.currentPlaybackDuration ?? 0 });
    });
    inst.addEventListener('playbackVolumeDidChange', () => emit({ event: 'volume', value: inst.volume }));
    // The page's storefront (`storefrontId`, its URL's until `setStorefront`). Not the account's:
    // the app asks Apple for that (/v1/me/storefront) and sends `setStorefront`.
    let storefrontSent = inst.storefrontId ?? null;
    inst.addEventListener('authorizationStatusDidChange', () => {
      storefrontSent = inst.storefrontId ?? null;
      emit({ event: 'auth', authorized: !!inst.isAuthorized, storefront: storefrontSent });
    });
    const storefrontChanged = () => {
      const id = inst.storefrontId ?? null;
      if (!id || id === storefrontSent) return;
      storefrontSent = id;
      emit({ event: 'storefront', id });
    };
    for (const name of ['storefrontIdDidChange', 'storefrontCountryCodeDidChange']) {
      try {
        inst.addEventListener(name, storefrontChanged);
      } catch {}
    }
    inst.addEventListener('mediaPlaybackError', (e) =>
      emit({ event: 'error', message: `playback error: ${e?.message ?? e?.name ?? e?.errorCode ?? 'unknown'}` }),
    );
    emit({
      event: 'ready',
      authorized: !!inst.isAuthorized,
      storefront: inst.storefrontId ?? null,
      volume: inst.volume ?? null,
    });
    // After `ready`; and with every change of playback, so a song that plays (or is refused) is
    // never judged by an old answer.
    inst.addEventListener('playbackStateDidChange', watchRestricted(inst, emit, setInterval));
  }

  // music.apple.com configures MusicKit itself; wait for its instance.
  const timer = setInterval(() => {
    let inst = null;
    try {
      inst = window.MusicKit && MusicKit.getInstance();
    } catch {}
    if (inst) {
      clearInterval(timer);
      attach(inst);
    }
  }, 250);
}
