(async () => {
  // Sync mode: set by Mica before this script runs, never by a page. Carries the ids of
  // the newest saved history, the newest saved time and whether any history was saved.
  const SYNC = (typeof window.__micaSync === 'object' && window.__micaSync) || null;
  const known = new Set((SYNC && Array.isArray(SYNC.known)) ? SYNC.known : []);
  const post = (obj) => {
    try {
      window.webkit.messageHandlers.micaGoogleImport.postMessage(JSON.stringify(obj));
    } catch (_) {}
  };
  try {
    const host = (window.location.hostname || '').toLowerCase();
    if (host !== 'www.youtube.com' && host !== 'm.youtube.com') {
      post({ error: 'Open YouTube home first, then click Import.' });
      return;
    }

    const getCookie = (name) => {
      const m = document.cookie.match(new RegExp('(?:^|;\\s*)' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '=([^;]*)'));
      return m ? decodeURIComponent(m[1]) : null;
    };

    const sapisid = getCookie('SAPISID') || getCookie('__Secure-3PAPISID') || getCookie('__Secure-1PAPISID');
    if (!sapisid) {
      if (SYNC) { post({ signed_out: true }); return; }
      post({ error: 'Sign in to Google on YouTube first, then click Import.' });
      return;
    }

    const sha1Hex = async (text) => {
      const buf = new TextEncoder().encode(text);
      const digest = await crypto.subtle.digest('SHA-1', buf);
      return Array.from(new Uint8Array(digest)).map((b) => b.toString(16).padStart(2, '0')).join('');
    };

    const makeAuth = async () => {
      const ts = Math.floor(Date.now() / 1000);
      const hash = await sha1Hex(ts + ' ' + sapisid + ' https://www.youtube.com');
      return 'SAPISIDHASH ' + ts + '_' + hash;
    };

    let ytcfg = window.ytcfg;
    let context = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CONTEXT') : null;
    let apiKey = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_API_KEY') : null;
    let clientName = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CLIENT_NAME') : null;
    let clientVersion = ytcfg && typeof ytcfg.get === 'function' ? ytcfg.get('INNERTUBE_CLIENT_VERSION') : null;

    if (!context || !apiKey) {
      const res = await fetch('https://www.youtube.com/', { credentials: 'include' });
      const html = await res.text();
      if (!apiKey) {
        const km = html.match(/"INNERTUBE_API_KEY":"([^"]+)"/);
        if (km) apiKey = km[1];
      }
      if (!context) {
        const cm = html.match(/"INNERTUBE_CONTEXT":(\{.*?\}),"INNERTUBE_/);
        if (cm) {
          try { context = JSON.parse(cm[1]); } catch (_) {}
        }
      }
      if (!clientVersion && context && context.client && context.client.clientVersion) {
        clientVersion = context.client.clientVersion;
      }
    }

    if (!context || !apiKey) {
      post({ error: 'Open YouTube home first, then click Import.' });
      return;
    }

    context = JSON.parse(JSON.stringify(context));
    context.client = Object.assign({}, context.client, { hl: 'en' });
    const auth = await makeAuth();
    const browse = async (body) => {
      const url = 'https://www.youtube.com/youtubei/v1/browse?prettyPrint=false&key=' + encodeURIComponent(apiKey);
      const headers = {
        'Content-Type': 'application/json',
        'Authorization': auth,
        'X-Origin': 'https://www.youtube.com',
        'X-Goog-AuthUser': '0',
        'X-YouTube-Client-Name': String(clientName || '1'),
        'X-YouTube-Client-Version': String(clientVersion || (context.client && context.client.clientVersion) || '2.20250101.00.00'),
      };
      const res = await fetch(url, {
        method: 'POST',
        credentials: 'include',
        headers,
        body: JSON.stringify(Object.assign({ context }, body)),
      });
      if (!res.ok) {
        const err = new Error('YouTube returned HTTP ' + res.status);
        if (res.status === 401 || res.status === 403) err.signedOut = true;
        throw err;
      }
      return res.json();
    };

    const textOf = (node) => {
      if (!node) return '';
      if (typeof node === 'string') return node;
      if (typeof node.simpleText === 'string') return node.simpleText;
      if (Array.isArray(node.runs)) return node.runs.map((r) => (r && r.text) || '').join('');
      return '';
    };

    const parseDuration = (str) => {
      if (!str || typeof str !== 'string') return null;
      const parts = str.trim().split(':').map((p) => Number(p));
      if (!parts.length || parts.some((n) => !Number.isFinite(n) || n < 0)) return null;
      return parts.reduce((acc, n) => acc * 60 + n, 0);
    };

    const walk = (root, visit) => {
      const stack = [root];
      while (stack.length) {
        const cur = stack.pop();
        if (!cur || typeof cur !== 'object') continue;
        visit(cur);
        if (Array.isArray(cur)) {
          for (let i = cur.length - 1; i >= 0; i--) stack.push(cur[i]);
        } else {
          const vals = Object.values(cur);
          for (let i = vals.length - 1; i >= 0; i--) stack.push(vals[i]);
        }
      }
    };

    const nextContinuation = (data) => {
      let token = null;
      walk(data, (o) => {
        if (token) return;
        const c = o.continuationItemRenderer;
        if (c && c.continuationEndpoint && c.continuationEndpoint.continuationCommand && typeof c.continuationEndpoint.continuationCommand.token === 'string') {
          token = c.continuationEndpoint.continuationCommand.token;
        }
      });
      return token;
    };

    const bestThumb = (thumbs) => {
      if (!thumbs || !Array.isArray(thumbs.thumbnails) || !thumbs.thumbnails.length) return '';
      const last = thumbs.thumbnails[thumbs.thumbnails.length - 1];
      let url = (last && last.url) || '';
      if (url.startsWith('//')) url = 'https:' + url;
      return url;
    };

    const channelInfoFromVideo = (v) => {
      let channel_id = '';
      let channel_title = '';
      const owner = v.ownerText || v.longBylineText || v.shortBylineText;
      if (owner) {
        channel_title = textOf(owner);
        const run = Array.isArray(owner.runs) ? owner.runs[0] : null;
        const browseEp = run && run.navigationEndpoint && run.navigationEndpoint.browseEndpoint;
        if (browseEp && typeof browseEp.browseId === 'string') {
          channel_id = browseEp.browseId;
        }
      }
      return { channel_id, channel_title };
    };

    // YouTube's newer layout: a lockup whose channel link and duration sit in nested parts.
    const videoFromLockup = (l) => {
      if (!l || typeof l.contentId !== 'string' || !/^[A-Za-z0-9_-]{11}$/.test(l.contentId)) return null;
      if (l.contentType && l.contentType !== 'LOCKUP_CONTENT_TYPE_VIDEO') return null;
      const meta = l.metadata && l.metadata.lockupMetadataViewModel;
      const title = meta && meta.title && meta.title.content;
      if (!title) return null;
      let channel_id = '';
      let channel_title = '';
      let duration_s = null;
      walk(meta, (o) => {
        if (channel_id || !o.text || !Array.isArray(o.text.commandRuns)) return;
        for (const run of o.text.commandRuns) {
          const be = run && run.onTap && run.onTap.innertubeCommand && run.onTap.innertubeCommand.browseEndpoint;
          if (be && typeof be.browseId === 'string' && be.browseId.startsWith('UC')) {
            channel_id = be.browseId;
            channel_title = o.text.content || '';
            return;
          }
        }
      });
      // In history the channel is often plain text, not a link: then it is the first part
      // of the first metadata row.
      if (!channel_title) {
        const rows = meta && meta.metadata && meta.metadata.contentMetadataViewModel
          && meta.metadata.contentMetadataViewModel.metadataRows;
        const part = Array.isArray(rows) && rows[0] && Array.isArray(rows[0].metadataParts) && rows[0].metadataParts[0];
        const text = part && part.text && part.text.content;
        if (typeof text === 'string' && text.trim() && !/\b(views?|watching|ago)\b/i.test(text)) {
          channel_title = text.trim();
        }
      }
      walk(l.contentImage, (o) => {
        if (duration_s === null && o.thumbnailBadgeViewModel && typeof o.thumbnailBadgeViewModel.text === 'string') {
          duration_s = parseDuration(o.thumbnailBadgeViewModel.text);
        }
      });
      let avatar_url = '';
      walk(meta && meta.image, (o) => {
        if (avatar_url || !o.avatarViewModel) return;
        const src = o.avatarViewModel.image && o.avatarViewModel.image.sources;
        if (Array.isArray(src) && src.length) avatar_url = src[src.length - 1].url || '';
      });
      return { id: l.contentId, title, channel_id, channel_title, duration_s, is_short: false, avatar_url };
    };

    const videoFromShort = (o) => {
      const r = o.reelItemRenderer;
      if (r && typeof r.videoId === 'string') {
        const title = textOf(r.headline) || textOf(r.accessibility && r.accessibility.accessibilityData && r.accessibility.accessibilityData.label);
        return title ? { id: r.videoId, title, channel_id: '', channel_title: '', duration_s: null, is_short: true } : null;
      }
      const s = o.shortsLockupViewModel;
      const ep = s && s.onTap && s.onTap.innertubeCommand && s.onTap.innertubeCommand.reelWatchEndpoint;
      if (ep && typeof ep.videoId === 'string') {
        const pm = s.overlayMetadata && s.overlayMetadata.primaryText;
        const title = (pm && pm.content) || s.accessibilityText || '';
        return title ? { id: ep.videoId, title, channel_id: '', channel_title: '', duration_s: null, is_short: true } : null;
      }
      return null;
    };

    // Any video item in a browse response, old layout, new layout or Short.
    const videoFromAny = (o) => {
      const v = o.videoRenderer || o.playlistVideoRenderer || o.compactVideoRenderer;
      if (v) return videoFromRenderer(v);
      if (o.lockupViewModel) return videoFromLockup(o.lockupViewModel);
      return videoFromShort(o);
    };

    const videoFromRenderer = (v) => {
      if (!v || typeof v.videoId !== 'string' || !v.videoId) return null;
      const title = textOf(v.title);
      if (!title) return null;
      const { channel_id, channel_title } = channelInfoFromVideo(v);
      const durText = textOf(v.lengthText);
      const durSec = v.lengthSeconds ? Number(v.lengthSeconds) : parseDuration(durText);
      return {
        id: v.videoId,
        title,
        channel_id,
        channel_title,
        duration_s: Number.isFinite(durSec) ? durSec : null,
        is_short: false,
        avatar_url: bestThumb(
          v.channelThumbnailSupportedRenderers
            && v.channelThumbnailSupportedRenderers.channelThumbnailWithLinkRenderer
            && v.channelThumbnailSupportedRenderers.channelThumbnailWithLinkRenderer.thumbnail,
        ),
      };
    };

    const channels = [];
    const seenChannels = new Set();
    const collectChannels = (data) => {
      walk(data, (o) => {
        const r = o.channelRenderer || o.gridChannelRenderer || o.compactChannelRenderer;
        if (!r || typeof r.channelId !== 'string' || !r.channelId) return;
        if (seenChannels.has(r.channelId)) return;
        seenChannels.add(r.channelId);
        let handle = '';
        const nav = r.navigationEndpoint && r.navigationEndpoint.browseEndpoint;
        if (nav && typeof nav.canonicalBaseUrl === 'string') {
          handle = nav.canonicalBaseUrl.replace(/^\//, '');
        }
        channels.push({
          id: r.channelId,
          title: textOf(r.title),
          handle,
          avatar_url: bestThumb(r.thumbnail),
        });
      });
    };

    const collectVideos = (data, out, seen) => {
      walk(data, (o) => {
        const item = videoFromAny(o);
        if (!item || seen.has(item.id)) return;
        seen.add(item.id);
        out.push(item);
      });
    };

    // History sections are headed "Today", "Yesterday", "Monday", "Dec 12" or "Dec 12, 2024".
    const DAY = 86400000;
    const startOfToday = () => { const d = new Date(); d.setHours(0, 0, 0, 0); return d.getTime(); };
    const dayOf = (label) => {
      const t = (label || '').trim();
      if (!t) return null;
      const today = startOfToday();
      if (/^today$/i.test(t)) return today;
      if (/^yesterday$/i.test(t)) return today - DAY;
      const wd = ['sunday', 'monday', 'tuesday', 'wednesday', 'thursday', 'friday', 'saturday'].indexOf(t.toLowerCase());
      if (wd >= 0) {
        const back = ((new Date(today).getDay() - wd) + 7) % 7 || 7;
        return today - back * DAY;
      }
      const year = new Date(today).getFullYear();
      let ms = Date.parse(/\d{4}/.test(t) ? t : t + ', ' + year);
      if (!Number.isFinite(ms)) return null;
      if (ms > today + DAY) ms = Date.parse(t + ', ' + (year - 1));
      return Number.isFinite(ms) ? ms : null;
    };
    const sectionTitle = (sec) => {
      const h = sec && sec.header;
      if (!h) return '';
      return textOf(h.itemSectionHeaderRenderer && h.itemSectionHeaderRenderer.title)
        || (h.sectionHeaderViewModel && h.sectionHeaderViewModel.headline && h.sectionHeaderViewModel.headline.content)
        || '';
    };

    const fetchPages = async (browseId, maxPages, onPage) => {
      let data = await browse({ browseId });
      if (onPage(data) === false) return;
      let cont = nextContinuation(data);
      for (let page = 1; page < maxPages && cont; page++) {
        data = await browse({ continuation: cont });
        if (onPage(data) === false) return;
        cont = nextContinuation(data);
      }
    };
    const progress = (text, more) => post(Object.assign({ progress: text }, more || {}));

    const history = [];
    const seenHistory = new Set();
    const watch_later = [];
    const seenWatchLater = new Set();
    const home_videos = [];
    const seenHome = new Set();
    const home_topics = [];
    const seenTopics = new Set();

    let anyOk = false;
    let firstError = null;
    let signedOut = false;
    let signInSeen = false;
    let seenTotal = 0;
    const run = async (fn) => {
      try {
        await fn();
        anyOk = true;
      } catch (e) {
        if (e && e.signedOut) signedOut = true;
        if (!firstError) firstError = e;
      }
    };
    const noteSignIn = (data) => {
      walk(data, (o) => { if (o.signInEndpoint || o.signInPromoRenderer) signInSeen = true; });
    };

    // Everything but history is read alongside it: history pages can only come one after
    // another (each names the next), so it sets the pace. Each part is saved as soon as it
    // is read (`batch`), so Home works within seconds and the rest of the history keeps
    // coming in the background.
    // Sync: YouTube's own home feed for this account, fresh each time, and the personal
    // topic chips above it, each filled by the request YouTube makes when the chip is
    // clicked. The response says whether it was signed in (`logged_in`); a signed-out
    // answer is generic content, so it is refused, never stored as personal.
    const homeOnly = !!(SYNC && SYNC.home_only);
    let loggedIn = null;
    const noteLogin = (data) => {
      const sets = data && data.responseContext && data.responseContext.serviceTrackingParams;
      if (!Array.isArray(sets)) return;
      for (const s of sets) {
        for (const p of (s && s.params) || []) {
          if (p && p.key === 'logged_in') loggedIn = String(p.value) === '1';
        }
      }
    };
    const readLive = async () => {
      const live = [];
      const seen = new Set();
      let data = await browse({ browseId: 'FEwhat_to_watch' });
      noteLogin(data);
      noteSignIn(data);
      const chipTokens = [];
      walk(data, (o) => {
        const c = o.chipCloudChipRenderer;
        const tok = c && c.navigationEndpoint && c.navigationEndpoint.continuationCommand
          && c.navigationEndpoint.continuationCommand.token;
        const label = c ? textOf(c.text).trim() : '';
        if (label && typeof tok === 'string' && chipTokens.length < 8) chipTokens.push({ label, tok });
      });
      collectVideos(data, live, seen);
      let cont = nextContinuation(data);
      for (let page = 1; page < 4 && cont; page++) {
        data = await browse({ continuation: cont });
        collectVideos(data, live, seen);
        cont = nextContinuation(data);
      }
      const chips = [];
      for (const { label, tok } of chipTokens) {
        let cd;
        try { cd = await browse({ continuation: tok }); } catch (e) {
          if (e && e.signedOut) throw e;
          continue;
        }
        noteLogin(cd);
        const vids = [];
        collectVideos(cd, vids, new Set());
        const keep = vids.filter((v) => !v.is_short);
        if (keep.length) chips.push({ label, videos: keep });
      }
      if (loggedIn === false || (loggedIn === null && signInSeen)) {
        signedOut = true;
        post({ log: 'live home feed came back signed out (logged_in=' + loggedIn + ', sign-in prompt=' + signInSeen + ')' });
        return;
      }
      const videos = live.filter((v) => !v.is_short);
      post({ batch: true, live_home: videos, live_chips: chips });
      post({ log: 'live home feed: logged_in=' + loggedIn + ', ' + videos.length + ' videos, ' + chips.length + ' chips' });
    };

    const others = Promise.all([
      homeOnly ? null : run(() => fetchPages('FEchannels', 40, (data) => { noteSignIn(data); collectChannels(data); })),
      SYNC ? run(readLive) : run(() => fetchPages('FEwhat_to_watch', 4, (data) => {
        collectVideos(data, home_videos, seenHome);
        walk(data, (o) => {
          const chip = o.chipCloudChipRenderer;
          if (!chip) return;
          const label = textOf(chip.text).trim();
          if (label && !seenTopics.has(label)) {
            seenTopics.add(label);
            home_topics.push(label);
          }
        });
      })),
      homeOnly ? null : run(() => fetchPages('VLWL', 50, (data) => collectVideos(data, watch_later, seenWatchLater))),
    ]).then(() => {
      post({ batch: true, announce: true, channels, watch_later, home_videos, home_topics });
      progress('Reading your history…', { subs: channels.length, recs: home_videos.length, wl: watch_later.length });
    });
    let sent = 0;
    // History, newest first, up to Mica's import limit. Each video gets its
    // section's day, spaced a minute apart so the order inside a day is kept.
    let day = null;
    let inDay = 0;
    let lastTs = Date.now();
    const seenAt = new Set();
    // Sync reads only what is new: it stops at the first page that holds nothing new,
    // and leaves out videos Mica already has, so a re-read never makes a second copy.
    const oldestWanted = SYNC && SYNC.newest_ms ? new Date(SYNC.newest_ms).setHours(0, 0, 0, 0) : null;
    if (!homeOnly) await run(() => fetchPages('FEhistory', 2000, (data) => {
      noteSignIn(data);
      let fresh = 0;
      walk(data, (o) => {
        if (o.itemSectionRenderer) {
          const d = dayOf(sectionTitle(o.itemSectionRenderer));
          if (d !== null && d !== day) { day = d; inDay = 0; }
          return;
        }
        const v = videoFromAny(o);
        if (!v) return;
        seenTotal++;
        if (SYNC && (known.has(v.id) || (oldestWanted !== null && day !== null && day < oldestWanted))) return;
        fresh++;
        let ts = day !== null ? day + Math.max(0, DAY - 60000 * (++inDay)) : lastTs - 60000;
        if (ts > lastTs) ts = lastTs - 1000;
        lastTs = ts;
        const key = v.id + '@' + Math.floor(ts / DAY);
        if (seenAt.has(key)) return;
        seenAt.add(key);
        history.push({
          video_id: v.id,
          title: v.title,
          channel_id: v.channel_id,
          channel_title: v.channel_title,
          watched_at_ms: ts,
          is_short: v.is_short,
        });
      });
      progress('Reading your history… ' + history.length.toLocaleString('en') + ' videos', {
        read: history.length,
        back: new Date(lastTs).toLocaleDateString('en', { month: 'long', year: 'numeric' }),
      });
      if (history.length - sent >= 400) {
        post({ batch: true, history: history.slice(sent) });
        sent = history.length;
      }
      if (SYNC && fresh === 0) return false;
      return history.length < 200000;
    }));
    await others;

    if (SYNC) {
      // Signed out: YouTube refused, or showed its sign-in prompt, or a history that had
      // entries came back with none.
      if (signedOut || (!homeOnly && seenTotal === 0 && (signInSeen || SYNC.had_history))) {
        post({ signed_out: true });
        return;
      }
    }
    if (!anyOk) {
      post({ error: String((firstError && firstError.message) || 'Failed to read YouTube data.') });
      return;
    }

    post({
      batch: true,
      last: true,
      history: history.slice(sent),
      summary: 'Your YouTube history is in Mica: ' + history.length.toLocaleString('en') + ' videos, '
        + channels.length.toLocaleString('en') + ' channels, ' + watch_later.length.toLocaleString('en') + ' in Watch later.',
    });
  } catch (err) {
    post({ error: String((err && err.message) || err || 'Import failed.') });
  }
})();
