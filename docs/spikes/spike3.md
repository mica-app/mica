# Spike 3: own Innertube client and JS strategy

Run on 2026-12-06 from one residential IP, yt-dlp 2026.11.23 as the reference. Code is in
`crates/mica-yt`; recorded responses are in `fixtures/yt/` (signatures, client IP and visitor
data scrubbed). Reproduce with
`cargo run -p mica-yt --example probe -- --check <video id>...`.

## Client definitions (from yt-dlp 2026.11.23, `yt_dlp/extractor/youtube/_base.py`)

| Key | clientName / version | X-YouTube-Client-Name | User agent | Source lines |
| --- | --- | --- | --- | --- |
| `visionos` | `VISIONOS` 1.02, deviceMake Apple, deviceModel `RealityDevice17,1`, osName visionOS, osVersion `26.5.23O471` | 101 | `Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) ... Version/26.0 Safari/605.1.15` | 313-326 |
| `android_vr` | `ANDROID_VR` 1.65.10, Oculus Quest 3, androidSdkVersion 32, Android 12L | 28 | `com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip` | 231-247 |
| `web_safari` | `WEB` 2.20260708.00.00 | 1 | Safari 15.5 macOS UA with `,gzip(gfe)` | 111-122 |
| `tv` | `TVHTML5` 7.20260707.07.00 | 7 | Cobalt UA | 361-372 |
| `tv_samsung` | `TVHTML5` 5.20260707, Samsung `UKS9800`, Tizen 2.4.0 | 7 | Tizen TV Safari UA | 384-398 |

Defaults in yt-dlp: `_DEFAULT_CLIENTS = ('tv_samsung', 'visionos')`, jsless default is `visionos`
(`_video.py` l.144-146). Request shape: `POST https://www.youtube.com/youtubei/v1/player?prettyPrint=false`,
no API key, headers `X-YouTube-Client-Name`, `X-YouTube-Client-Version`, `Origin`, `X-Goog-Visitor-Id`,
`User-Agent` (`_base.py` l.865-880, 997-1010); body `videoId`, `contentCheckOk`, `racyCheckOk`,
`playbackContext.contentPlaybackContext.html5Preference = HTML5_PREF_WANTS` (`_video.py` l.2699-2723).
yt-dlp also notes android_vr and visionos cannot play "made for kids" videos (l.3157) and that
android_vr has had format 403 waves (comment above l.231).

**Visitor data is mandatory.** Without `context.client.visitorData` and `X-Goog-Visitor-Id`, every
client answers `LOGIN_REQUIRED` "Sign in to confirm you're not a bot". yt-dlp takes it from the watch
page ytcfg. Mica does not need the page: the first (failed) response's `responseContext.visitorData`
(percent-encoded, decode it) works when sent on a retry. This costs one extra request per session
and no HTML fetch. Verified for visionos and android_vr.

## Route results (single runs, 2026-12-06)

| Route | Result |
| --- | --- |
| `visionos` HLS | Works: 18/18 playable canary videos give an HLS master, filtered master has avc1 variants, media playlist and first segment fetched (HTTP 200) for every one. 1080p60 avc1 present when the video has it. |
| `android_vr` | Player request works for all 18 playable videos. 15 give DASH formats with direct `url`s (avc1 up to 1080p+, AAC itag 140, init/index ranges present); Range fetch of video, `sidx` and audio returned 206 for all (three first answered 302 and were fine with redirects followed). The 3 live streams return an HLS manifest URL. No HLS exists for VOD, so this route needs synthesis, which is **not implemented** (`hls::synthesize` returns `Unimplemented`). |
| `web_safari`, `tv`, `tv_samsung` | Do not work unauthenticated: `UNPLAYABLE` "The page needs to be reloaded." with the minimal context, and the same with the full ytcfg context taken from the watch / `/tv` page. I did not go further (signatureTimestamp from the player JS, PO tokens). yt-dlp says web_safari HLS needs a logged-in or trusted session since 2026.07. Kept in the client table, left out of the default chain. |
| `web` (search only) | `/youtubei/v1/search` works with plain `WEB` 2.20260708.00.00 plus visitor data and returns `videoRenderer` items. visionos and android_vr search responses contain no `videoRenderer` items. |

## Canary (27 ids: 18 playable, 5 kids or age-gated, 4 private, removed, nonexistent or upcoming)

visionos (HLS, filtered, first segment 200) and android_vr (DASH formats present, Range 206):

| Kind | Video id | visionos | android_vr |
| --- | --- | --- | --- |
| Music video | dQw4w9WgXcQ, kJQP7kiw5Fk, 9bZkp7q19f0, ZICJOhAjgi4 | pass | pass (data), synth stub |
| Oldest video (240p) | jNQXAC9IVRw | pass | pass (data) |
| 4K60 | aqz-KE-bpKQ | pass, 1080p60 avc1 | pass (data) |
| 60fps gaming | BK0eRjol1bU, EM9RSiW8tOs | pass | pass (data) |
| Lectures | 9vM4p9NN0Ts, jGwO_UgTS7I, WUvTyaaNkzM | pass | pass (data) |
| Shorts | W_MQQNrSAKo, XtgiqdDWb_w | pass | pass (data) |
| Live streams | rFZHOHl-L8A, GotlA1KKWoo, KQhNZQ_Uag8 | pass (live HLS) | pass (live HLS) |
| Trailer, multi-audio-language | 5fHXyqQOKL8, uGpuVWrhIzE (78 variants, 62 after filter) | pass | pass (data) |
| Made for kids | sf5njJbR71Q, 03VAIrkmrD0 | `ClientUnavailable` | `ClientUnavailable` |
| Age restricted | HtVdAasjOgU, Tq92D6wQ1mg, SZJvDhaSDnc | `AgeRestricted` | same |

Playback in AVPlayer was not tested here (spike 1's job); "pass" means URLs are fetchable.
Kids videos fail on both routes: yt-dlp falls back to `web_embedded` (needs a JS runtime) or
`ios_producer`; I did not test either. This is a known gap and an open bug against §6.

Error fixtures (`fixtures/yt/playability_*.json`, real responses):

| YtError | Recorded from | Fixture |
| --- | --- | --- |
| `BotCheck` | any video without visitor data | `playability_botcheck.json` |
| `AgeRestricted` | HtVdAasjOgU ("Sign in to confirm your age") | `playability_age.json` |
| `Private` | yZIXLfi8CZQ (`LOGIN_REQUIRED` "Please sign in"; this is also what a generic sign-in wall would look like, so private vs other sign-in is a heuristic) | `playability_private.json` |
| `Removed` | 6SJNVb0GnPI (policy removal), Q39EVAstoRM ("This video is unavailable") | `playability_removed.json`, `playability_unavailable.json` |
| `ClientUnavailable` | sf5njJbR71Q (kids, "This video is not available") | `playability_kids_client_unavailable.json` |
| `ClientRejected` | web_safari without full context | `playability_client_rejected.json` |
| `LiveUpcoming` | WjpCS-a6ar0 (scheduled live event) | `playability_live_upcoming.json` |

**Could not record:** `MembersOnly`, `GeoBlocked`, `Premiere`, `RateLimited` (HTTP 429), `Offline`,
`Timeout`, `StreamForbidden`. I searched for a members-only and a premiere video and found none.
`MembersOnly`, `GeoBlocked` and `Premiere` are covered by a unit test on synthetic strings taken
from yt-dlp's handling, marked as not recorded. 429 and network errors are plain status/transport
mappings with no fixture. Taxonomy variants `NoPlayableFormat` (SABR-only or empty streamingData)
and `PlayerJs` are not exercised by any real response; `PlayerJs` is not defined because no JS runs.

## Is deobfuscation or JavaScript needed?

**No, not for the routes that work.** In every visionos and android_vr response checked:
- adaptive format URLs are plain `url` fields, no `signatureCipher`;
- no `n` query parameter and no `pot` parameter on the URLs (the HLS master variants are path
  signed, no `n`);
- no player JS download, no `signatureTimestamp`, no BotGuard/PO token.

So QuickJS is unnecessary for playback today. I did not build or measure rquickjs; the 16 MB peak
measurement from §14 is moot unless a JS route returns (web_embedded for kids/age-gated videos,
or PO-token generation). Recommendation: do not ship rquickjs in 1.0; keep the rules-file hook for it.

## Risks

- Everything depends on two client identities YouTube can disable (android_vr already had a
  403 wave in 2026-08 per yt-dlp's comment). Daily canary plus signed rules (client table is
  `Deserialize`, so rules can swap versions/UAs) is the mitigation; visionos is the single point
  for playback.
- HLS URLs embed the client IP and expire (expiresInSeconds 21540 seen); cache TTL per §6 is right.
- Visitor data is per session; reuse one `Innertube` (it stores it) and do not share across IPs.
- No rate limiting yet in this crate (bucket logic belongs to mica-core).
- `hls::synthesize` and the sidx parser are not written. Only needed if visionos breaks.
- Tools: clippy and rustfmt were not installed; I added them with `rustup component add`.

## Not done

- `synthesize` (stub with TODO and requirements in `hls.rs`).
- rquickjs measurement (not needed).
- CodeRabbit review (`cr review`, AGENTS.md rule 7) not run: the CodeRabbit MCP needs auth and
  the `cr` CLI was not checked here.
