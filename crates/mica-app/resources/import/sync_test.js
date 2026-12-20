// Runs extract.js in sync mode against fixture pages: node sync_test.js <extract.js>
const fs = require('fs');
const vm = require('vm');
const assert = require('assert');

const src = fs.readFileSync(process.argv[2], 'utf8');
const vid = (n) => String(n).padStart(11, 'v');
const video = (n) => ({ videoRenderer: { videoId: vid(n), title: { simpleText: 'Video ' + n }, lengthText: { simpleText: '1:00' },
  ownerText: { runs: [{ text: 'Chan', navigationEndpoint: { browseEndpoint: { browseId: 'UC' + 'c'.repeat(22) } } }] } } });
const page = (ids, next, label) => ({ contents: [{ itemSectionRenderer: {
  header: { itemSectionHeaderRenderer: { title: { simpleText: label || 'Today' } } }, contents: ids.map(video) } },
  ...(next ? [{ continuationItemRenderer: { continuationEndpoint: { continuationCommand: { token: next } } } }] : [])] });

async function run(sync, pages, cookie = 'SAPISID=abc') {
  const posts = [];
  const requested = [];
  const win = {
    location: { hostname: 'www.youtube.com' },
    __micaSync: sync,
    ytcfg: { get: (k) => ({ INNERTUBE_CONTEXT: { client: { clientVersion: '2.0' } }, INNERTUBE_API_KEY: 'k' }[k]) },
    webkit: { messageHandlers: { micaGoogleImport: { postMessage: (s) => posts.push(JSON.parse(s)) } } },
  };
  const ctx = vm.createContext({ window: win, document: { cookie }, crypto, TextEncoder, Date, JSON, Math, Set, Promise, Number, Array, Object, String, RegExp, Error,
    encodeURIComponent, decodeURIComponent,
    fetch: async (_u, o) => {
      const b = JSON.parse(o.body);
      requested.push(b.browseId || b.continuation);
      const r = pages[b.browseId || b.continuation];
      return r && r.status ? { ok: false, status: r.status } : { ok: true, json: async () => r || {} };
    } });
  await vm.runInContext(src, ctx);
  return { posts, requested };
}

(async () => {
  // Stops at the first page with nothing new and never sends a known video.
  const pages = { FEhistory: page([1, 2, 3], 'c2'), c2: page([3, 4], 'c3'), c3: page([4, 5], 'c4'), c4: page([9]) };
  let r = await run({ known: [vid(3), vid(4), vid(5)], newest_ms: Date.now(), had_history: true }, pages);
  const sent = r.posts.flatMap((p) => (p.history || []).map((h) => h.video_id));
  assert.deepStrictEqual(sent.sort(), [vid(1), vid(2)]);
  assert.ok(!r.requested.includes('c4'), 'paged past a page with nothing new');
  assert.ok(r.posts.some((p) => p.last));

  // Nothing new at all: stops after the first page, still ends with `last`.
  r = await run({ known: [vid(1), vid(2), vid(3)], had_history: true }, { FEhistory: page([1, 2, 3], 'c2') });
  assert.ok(!r.requested.includes('c2'));
  assert.ok(r.posts.some((p) => p.last) && !r.posts.some((p) => p.signed_out));

  // Signed out: no cookie, HTTP 401, or an empty history that had entries.
  r = await run({ known: [] }, {}, '');
  assert.deepStrictEqual(r.posts, [{ signed_out: true }]);
  r = await run({ known: [] }, { FEhistory: { status: 401 } });
  assert.ok(r.posts.some((p) => p.signed_out));
  r = await run({ known: [], had_history: true }, { FEhistory: {} });
  assert.ok(r.posts.some((p) => p.signed_out));
  r = await run({ known: [], had_history: false }, { FEhistory: {} });
  assert.ok(!r.posts.some((p) => p.signed_out), 'a new account with no history is not signed out');

  // Live home feed: videos, personal chips filled from the chip's own continuation.
  const chip = (label, tok) => ({ chipCloudChipRenderer: { text: { simpleText: label }, ...(tok ? { navigationEndpoint: { continuationCommand: { token: tok } } } : {}) } });
  const home = (login) => ({ responseContext: { serviceTrackingParams: [{ service: 'GFEEDBACK', params: [{ key: 'logged_in', value: login }] }] },
    contents: [chip('All'), chip('Minecraft', 'chipA'), ...[21, 22, 23, 24].map(video),
      { continuationItemRenderer: { continuationEndpoint: { continuationCommand: { token: 'h2' } } } }] });
  const livePages = { FEwhat_to_watch: home('1'), h2: { contents: [25, 26].map(video) }, chipA: { contents: [31, 32, 33].map(video) } };
  r = await run({ known: [], home_only: true }, livePages);
  const live = r.posts.find((p) => p.live_home);
  assert.strictEqual(live.live_home.length, 6);
  assert.deepStrictEqual(live.live_chips.map((c) => [c.label, c.videos.length]), [['Minecraft', 3]]);
  assert.ok(!r.requested.includes('FEhistory') && !r.requested.includes('FEchannels'), 'home-only reads only the feed');
  assert.ok(r.posts.some((p) => p.log && p.log.includes('logged_in=true')));
  // Shorts in the feed or a chip never reach Home; a chip whose request fails is skipped.
  const short = (n) => ({ reelItemRenderer: { videoId: vid(n), headline: { simpleText: 'Short ' + n } } });
  r = await run({ known: [], home_only: true }, { ...livePages, h2: { contents: [short(41), video(25)] },
    chipA: { contents: [short(42), video(31)] } });
  const noShorts = r.posts.find((p) => p.live_home);
  assert.ok(![...noShorts.live_home, ...noShorts.live_chips.flatMap((c) => c.videos)].some((v) => v.is_short));
  r = await run({ known: [], home_only: true }, { ...livePages, chipA: { status: 500 } });
  const skipped = r.posts.find((p) => p.live_home);
  assert.strictEqual(skipped.live_home.length, 6);
  assert.strictEqual(skipped.live_chips.length, 0);
  r = await run({ known: [], home_only: true }, { ...livePages, FEwhat_to_watch: home('0') });
  assert.ok(r.posts.some((p) => p.signed_out) && !r.posts.some((p) => p.live_home), 'a signed-out feed is refused');

  // Import mode (no sync object) still reads everything.
  r = await run(undefined, pages);
  assert.strictEqual(r.posts.flatMap((p) => p.history || []).length, 6);
  console.log('sync fixtures ok');
})().catch((e) => { console.error(e); process.exit(1); });
