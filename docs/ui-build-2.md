# UI build 2: the new frame, instant loading, nothing wasted

Status: the owner approved this look for building on 2026-12-16 ("Yes, build it"). Challenged on 2026-12-16 by a reviewer who did not write it: 12 problems, 4 of them blocking. All are settled below and the blocking ones were confirmed closed. **APPROVED for building, 2026-12-16.**

The design is `docs/design/ui-build-2.html` (a clickable page). Where this text and the page disagree on looks, the page wins; on behaviour, this text wins.

## What the owner asked for (2026-12-16)

1. Easy to navigate, attractive, negligible memory, and a reason to come back, in that order.
2. The look: the TV-style layout (large Home picture, sideways rows, slim floating bar, full-width video) in black stone, dark glass and white. No colour except the videos.
3. Skeletons instead of blank screens, everywhere something loads.
4. Transitions that are smooth: no grain, no banding, no stutter.
5. Nothing is rendered, decoded or fetched for things nobody can see.
6. The link between Mica and YouTube is secure and carries nothing private about the user.
7. A simple prediction model decides what to keep ready: often used stays quick to reach, rarely used is frozen.
8. Upscaling and interpolation cost nothing until they are used.
9. Settings and every feature are easy to find.
10. Every optimisation found earlier is in the product.
11. Process: the plan is finished before building, reviewers come in blind, and lessons feed the next step.

## Done means

| # | Check | Target |
|---|---|---|
| 1 | Every place and setting reachable | 2 actions or fewer from Home (click or key), tested from a list |
| 2 | Blank screens | none: content or a skeleton in the first frame after any navigation |
| 3 | Return visit to Home, Subscriptions, Library | content from disk on screen in under 100 ms, network refresh in place after |
| 4 | Cold start to Home content (second launch on) | under 500 ms |
| 5 | Transitions | 120 ms to 260 ms; no frame over 16.7 ms on the main thread, measured with signposts over 20 navigations |
| 6 | Cards with views | visible ones plus one screen-width each side, never more |
| 7 | Pictures decoded | visible cards only, at display size; none for a hidden window |
| 8 | Memory | idle 50 MB or less with the large Home picture; playing 130 / 180; leaving a video 55 MB or less in 10 s |
| 9 | Private data in requests | none, per the audit's request table |
| 10 | Upscaling and interpolation switched off | no code path loaded, 0 bytes, proved by a symbol and footprint check |

Memory is checked after each part lands, not at the end. A part that goes over its budget is fixed before the next one merges.

## Design decisions

### Frame
- Floating bar on the left: Home, Shorts, Subscriptions, Library, Search, and Settings below a line. Always labelled, never moves, hides only while a video plays untouched.
- Search is the existing ⌘K bar. The top bar, its separate search field, suggestion list and the long sidebar go away, with their code.
- Library holds Carry on, Watch later, History and Playlists as tabs. No Downloads tab or button until downloads work.
- Back appears only where the bar is not enough (a video, a channel, a list, search results). It docks directly above the bar, same width and glass, 10 px apart; the bar's own items never move. ⌘[ and Esc always work.
- Routes, command ids and shortcuts keep their names, so saved shortcuts and old exports still work. Only where things are shown changes; see "What stays, what goes".
- The bar stays reachable by keyboard and VoiceOver while it is hidden during a video; focusing it shows it.

### Material
- Stone is a new built-in theme and the default: ground #0B0B0B, text #F5F5F5, secondary #BCBCBC, selected white with black text. Every view still takes its colours from `pal()`, so the existing themes, light mode, Follow the Mac, accents, text size, thumbnail corners, density and own background pictures all keep working. Nothing in the new frame hard-codes a colour. The first launch of this version switches to Stone once; the old choice is one click away in Appearance.
- `DESIGN.md`, `design/tokens.json` and `build.rs` get the Stone tokens, and the contrast gate covers them.
- The rock is a new `BackgroundKind` in the existing `background.rs`, which already owns the one layer under the content. No second layer, no `stone.rs`. The picture (`.shared/new-look/stone-dark.png`, made by `docs/design/stone.py`, our own work) is darkened in floating point before it is rounded to 8 bits, so it does not band. Budget 2 MB: try a one-channel IOSurface first, because Core Animation may expand grey to four channels (9 MB); if it does, use a smaller picture. With Plain black it is not loaded at all.
- Glass is drawn, not live blur: a dark translucent fill, a light top edge and a hairline. The page the owner approved used live blur on the bar, Back and the corner player. The bar floats over moving cards, so the substitute is a fill of #181818 at 90 %, the light edge and a soft shadow; compare it side by side with the page before settling it. The ⌘K bar keeps the blur it has, since it is only there while open. No `NSVisualEffectView` or `NSGlassEffectView` in the frame: live blur costs memory and redraws on every scroll.
- The large picture melts into the stone in two steps (owner, 2026-12-16): first it darkens to #0B0B0B, then it turns transparent, so bright letters fade with everything else and the rock never shows through a bright area. Smoothstep curves, across: transparent to solid 4 to 46 %, darkening gone by 74 %; down: darkening from 40 %, transparent from 66 to 100 %. The exact stops are in the design page (`.hero .bg`). The title never sits on a visible part of the picture. All four gradients are fixed and never animate.
- A large picture never appears in slices: the small version shows at once and the sharp one fades in when it is fully decoded.

### Home
- One large picture for the video to carry on with, small ones to switch, then rows: new since last time (ends in "You're all caught up"), "How long have you got?", Shorts, then topics.
- Rows are sections of the one existing `NSCollectionView`, using `NSCollectionViewCompositionalLayout` with sideways-scrolling sections and header views. AppKit then recycles the cards and VoiceOver can reach every item. Only if a 30 minute trial shows it cannot hit the smoothness or memory target does `rows.rs` become our own recycled pool, which must then expose off-screen items to VoiceOver itself.
- Topics (Music, Gaming, News and the rest) are rows on Home; their headings open the topic page.
- The large picture replaces about four small ones on screen. Start at 960 x 540 (2 MB); go to 1280 x 720 (3.6 MB) only if the measured budget allows. One at a time; the previous one is released when the fade ends.

### Look
Asked for by the owner on 2026-12-16; they love these, so keep the surfaces and colours as on the design page.
- Settings > Look: 8 dark surfaces (black rock, night dunes, cracked ice, moon, black marble, slate, mica, night sea), 6 light ones (chalk, salt dunes, snow craters, white marble, frost, paper), plain black and plain white, and a picture of one's own. Every choice is a tile with a small picture of Mica on it, and applies at once with a cross-fade. A light surface turns the whole app light.
- Colour on any surface: none, ocean, teal, forest, olive, gold, copper, steel. The surface stays one grey channel used as a mask between the colour's ground and its highlight, so colour costs no extra memory. Ground, the picture's fade and the glass follow the colour.
- Strength slider, videos per row. Own pictures are scaled to the screen, softened by a third, and get light or dark text by their brightness, changeable.
- Only the chosen surface is in memory; the tiles use small pictures that load when the page opens. Generators: `.shared/new-look/grounds.py` and `lights.py`, our own work. Watch the 15 MB size limit: lossy greyscale, about 100 KB each.

### Search

**The search bar works like YouTube's first (owner, 2026-12-16):** click, type in place, Return shows YouTube results; recent searches and suggestions drop down under it. No commands or settings in it. Cmd-K stays a separate command panel. This replaces the Home bar opening the Cmd-K panel.
- A glass search bar sits at the top of Home and opens the search bar in place. It finds videos and channels and offers to add a category. The bar's Search item stays.
- Library tabs, Subscriptions, channels and category pages have the same bar in the same place; there it filters what is on the page as you type (title and channel), with a clear button and a plain line when nothing matches. ⌘F goes to it.

### Shortcuts
- YouTube's keys work whatever was clicked last, and in the small player too: Space or K, J, L, arrows, M, F, T, I, C, < and >, 0 to 9, Home, End, comma and full stop for one frame, Shift N, Shift P, /, Esc. ? shows the list. Never while typing. Space on a button reached with the keyboard presses that button; after a mouse click it always plays or pauses. A short label over the player confirms each key. Custom keys from Settings win.

### Refresh
- A Refresh button docks under the bar on Home, Shorts, Subscriptions, categories and channels, and ⌘R does the same. Rows swap in place and the large picture moves on.

### Categories on Home
Asked for by the owner on 2026-12-16.
- A "Find a category for Home" field under the large picture, with a few suggestions beside it. Typing "football" adds a Football row to Home and scrolls to it; a category that is already there is shown, never doubled. The search bar offers the same ("Add Football to Home").
- Every category row has a refresh button that swaps in other videos in place, without repeats until they run out; a row the person made also has a remove button with Undo. The heading opens the full page.
- Settings lists the rows of Home first: add, turn off, drag into order (and move with buttons for keyboard and VoiceOver), remove. At most 20.
- A category is a YouTube search for its name, sent like any search, without history or an identifier. It loads only when its row comes near the screen, keeps its list in the page store, and refresh uses the rest of the answer before asking YouTube again. Names are kept on the Mac, included in the export, and locked with "Suggestions on Home".
- Up next has the same refresh button; autoplay follows the list on screen.

### Watching
Changed by the owner on 2026-12-16 after trying the page: the video was too big, the bar covered part of it, and Up next was out of sight while reading comments.
- The video sits right of the bar, never under it, sized so its title and the first comments show below it. The timeline and buttons sit in a strip under the picture, so nothing covers the video; they lie over it and fade only in full screen. The bar stays. Up next titles stop at two lines.
- A column on the right holds Up next, with Chapters as its second tab. It stays in view while the page scrolls and scrolls by itself. When the video has scrolled out of view, a small live version sits on top of the column (the same player moved, never a second one); a click goes back up.
- Title in full, then channel, Subscribe, Watch later and Copy link. No Download button until downloads work.
- Leaving a playing video keeps it in the corner player; leaving a paused one frees the player.
- The corner player works like YouTube's (owner, 2026-12-16): the picture fills the top; pointing at it shows open the video page, close, back 10 seconds, play, next and the time; a line under it can be clicked to seek; title and channel below. Drag it to any corner, pull its inner corner to resize, press I to switch between it and the video page. Corner and size are remembered.
- Every vertical scroll area shows its scroll bar when the pointer nears the right edge, not only while scrolling, and it can be dragged.

### Lock in
Asked for by the owner on 2026-12-16: lock chosen features, or the whole app, as they prefer.
- First card in Settings, and a "Lock in" command in the search bar. Choose any of: Shorts, Suggestions on Home, Up next and autoplay, Comments, the whole app. Choose how long: 25 minutes, 1 hour, 3 hours, until tomorrow, until I unlock it. Choose how to unlock early: wait a minute, or Touch ID or the Mac password (LocalAuthentication; Mica never sees either).
- What is locked is not loaded, not only hidden, so a lock also saves memory and data. It covers every way in: bar, search bar, shortcuts, links and menus. Locking the whole app stops playback.
- It holds after quitting and reopening, and ends by itself at the set time even if the clock is changed backwards. If Touch ID and password are both unavailable, waiting always works, so nobody is locked out for good.
- It is for focus, not secrecy: it does not encrypt anything, and the text must not suggest it does.

### Motion
- Only `opacity` and `transform` animate, on Core Animation's own thread. No animated blur, shadow, mask, gradient or layout.
- Two speeds only: 140 ms for pointing and pressing, 260 ms for anything that changes, one curve (0.22, 1, 0.36, 1), one entrance (fade with 8 px). Nothing picks its own.
- Settings panes are never rebuilt. A dragged row follows the pointer, the others make way, and the order is written on drop.
- A change within a page touches only what changes (owner, 2026-12-16: picking a length flashed the whole page). Cards that stay keep their view and picture and slide, new ones fade in, nothing else is laid out or reloaded, and quick clicks retarget instead of queueing. This holds for lengths, Library tabs, channel filters, Watch later and settings.
- The background never changes with the video, so there is nothing to cross-fade and nothing to band.
- A picture fades in over 120 ms only after it is fully decoded, so nothing pops or shows half-drawn.
- No decode, SQLite, JSON or layout of hidden views on the main thread. Reduce Motion replaces every slide with a cut, and a test checks it. The launch animation keeps its setting; content loads underneath it and start time is measured to content ready.

### What is kept ready (prediction)
- `mica-core/src/predict.rs`, a plain struct with no dependencies: each thing the user opens (a place, a channel, a topic, a playlist) has a score that rises on use and halves every 7 days, plus a count of "after X they open Y". Score = own score + share of visits that went from here to there. No network, no identifiers, a few KB.
- Three states: **ready** (in memory: the current screen, plus the item list and scroll position of the one before it, no views and no pictures), **stored** (our own small item lists on disk, not YouTube's raw pages, so reading one back costs almost nothing), **frozen** (the same, compressed with the system's libcompression, first to be deleted). Moving between them is by score, checked when idle.
- With prediction off, stored pages go by age alone: 7 days, newest 40.
- It never downloads ahead. It decides what stays quick to open and what is frozen or deleted. That keeps "nothing fetched that nobody can see" true with no exception.
- It learns nothing in a private session or while history is paused, is cleared with history, and can be turned off in Settings > Privacy. Off means no prediction data on disk.

### The YouTube link
Audit of 2026-12-16 (code only, no traffic capture). What already holds: TLS checked everywhere, every request and redirect limited to listed hosts, no cookies, no account, no system details, locale or time zone (fixed values are sent), YouTube's visitor id kept in memory only and gone when Mica quits, data folder readable by the owner only. YouTube necessarily sees the internet address and which videos, channels and searches are requested.

To fix, all in part A unless noted:

| Leak | Checked | Fix |
|---|---|---|
| DeArrow thumbnails send the full id of every card shown to a third party, though titles use a hash prefix | yes | Titles only. Thumbnails become a separate switch, off, whose text says it sends video ids |
| SponsorBlock is on from the first launch, against PRODUCT.md principle 3 (opt-in and explained); it sends a short hash prefix per video | yes | Off until answered: the intro asks once, in one plain line. People who already have Mica keep it: a one-time step writes `true` where the intro is done and the key is absent, before the default flips. Tested |
| A private session still writes add-on answers (with the video id) and error-log rows (with the video id) | yes | No `cache_put` and no `video_id` in `log_error` while private or paused. One helper, `may_remember()`, decides for every writer: history, progress, searches, Shorts, page store, picture store, prediction, add-on answers, error log. Clear history clears the page store, picture store and prediction too; none of them is ever exported. Instant return (target 3) applies when remembering is allowed |
| Private session survives a restart, so it can stay on or be forgotten | reported | `private_session` is reset to off at launch |
| AVPlayer fetches variant playlists itself, outside the allowlist | structure yes, exploit not shown | Part C: filter variant playlists through the loader that already serves the master. Segments go straight to googlevideo.com |
| CoreMedia may keep cookies or a disk cache | not known | Part C: check the app's container after playing, then clear or turn off |
| Image and text clients connect before refusing a wrong redirect host | reported | Give each client its own redirect list |
| Hosts allowed with no code using them (github.com, githubusercontent.com, returnyoutubedislikeapi.com) | yes | Remove; Sparkle brings its own when it lands |

- RSS requests go out without the visitor id, so reading the feed does not tie the whole subscription list to one viewing session.
- The visitor id is never written to disk. Remove the unused `set_visitor_data`, with the tests that call it, so nobody wires it up.
- A test lists every field Mica may send, per host, and fails when a request carries anything else. After the build, one real traffic capture on test data confirms it.

### Upscaling and interpolation
- Not built yet. When they are, they live behind one type created only when the switch is on and a video is playing, and dropped with the player. Nothing from MetalFX or VideoToolbox processing is linked at launch.

### What the blind review changed (2026-12-16)
The reviewer had no background. Claims marked checked were confirmed in the code by the orchestrator.

| Finding | Checked | Decision | Part |
|---|---|---|---|
| Subscriptions are shown two channels at a time, alternating, never by date | yes | Real feed: each channel's public RSS file, at most 4 at once, merged by publish time into the existing `video` and `feed_item` tables, which nothing fills today. Home's "new since last time" and the Subscriptions count come from `feed_item.seen` | A |
| Every Back and every place change asks YouTube again | yes | Show stored content first, refresh in place. Keep the rows and scroll offset of the one screen before | A, D |
| Home's sources load one after the other; loading five at once broke the idle limit (2 to 3 MB left behind per page parse) | yes | Do not load in parallel. RSS parses are small and stored pages need no parse | A |
| Closing the window quits and stops the music | yes | Closing hides the window while something plays and quits when nothing does, or when Background play is off. The Dock icon brings it back. Menu-bar control stays a separate item | C |
| The search page never shows channels; only the ⌘K search does | yes | Channels row on top of results; `Feed.channels` is already parsed | D |
| "Watched", "New to you" and "Mixes" search YouTube for those words; Downloads only says it comes later | yes | Remove the chips. Nothing visible may be a stand-in: Downloads, Trending and the dimmed search filters are hidden until they work | D |
| Subscriptions chosen in the first-run intro are never imported | yes | Import the saved path on first Home load, report the result, then clear the key | A |
| Every failure blames the connection | yes | Separate lines for offline, YouTube changed, and too slow; log the kind; "Open in browser" on every video error | D |
| A panic in a callback ends the app | yes | The abort stays (unwinding through AppKit is undefined), and parser panics on background tasks become a normal load error | A |
| The next Short's player is built ahead | suspected | Measure; keep only if it costs under 10 MB | C |
| `reloadData()` on every append | yes | Insert the new items only | B, D |

## Order of work

| Wave | Part | Owns these files |
|---|---|---|
| 0 | `gate ram` and the baseline | done |
| 1 | **A. Data and privacy:** RSS feed by date (small hand-written reader, no new dependency), page store, `predict.rs`, intro import and SponsorBlock question, parser panics become load errors, private session, redirect lists, unused hosts out, request-field test, setting keys | mica-core, mica-store, mica-yt except `hls.rs` and `extractor.rs`; `data.rs`, `sponsor.rs`, `dearrow.rs`, `startup.rs`, `intro.rs`, `welcome.html`, `settings.rs`, `spec.rs` |
| 1 | **B. Home's parts:** Stone theme and rock, fonts, picture sizes and picture store, large picture, rows, skeletons for every kind of screen; a test-hooks screen that shows them together | `background.rs`, `theme.rs`, `themes.rs`, `fonts.rs`, `images.rs`, `ui/thumbs.rs`, `ui/shelf.rs`, `ui/skeleton.rs`, new `hero.rs` and `rows.rs`, `DESIGN.md`, `tokens.json`, `build.rs`, contrast gate |
| 1 | **C. Player:** memory after a video first, then full-width watch page, corner player, close keeps playing, resolution follows size, timers, hidden window | `playback.rs`, `watch.rs`, `player.rs`, `system.rs`, `shorts.rs`, `hls.rs`, `extractor.rs`, `pages.rs` (meter timer), `xtask bundle` |
| 2 | **D. The frame:** bar, Home, Library, search results with channels, routes, transitions with timing marks, error lines, resize, old shell removed | `ui/mod.rs`, `pages.rs`, `menus.rs`, `commands.rs`, `customize.rs` |
| 3 | **E. Settings and reach:** tidy Settings, the list of every place and feature with how to reach it, tested | `settings/`, `spec.rs` |
| 4 | Memory three times, smoothness, traffic capture, blind review by someone new who uses every screen, fixes, delivery | all |

`ui/mod.rs` in wave 1, named functions only: **A** `load_home`, `load_home_from`, `more_home`, `on_more`, `on_videos`, `load_channel`, the `log_error` call, the private checks. **B** one line to open its test screen. **C** `last_window_closed`, a new reopen handler, the corner player's host in `relayout`. `main.rs`: `mod` lines, plus C's memory-pressure handler. A owns `more_home` and `on_more`; B's rows take item lists and never fetch.

Two small commits go first, within about 15 minutes of starting, so nobody waits later: **A1** publishes `may_remember()` in mica-core (B's picture store calls it). **B1** adds the Stone theme and background values, makes them the default and adds the switch-once step; these lines of `settings.rs`, `spec.rs` and `startup.rs` are B's. Both merge at once and the others rebase. After that, parts merge in the order they are READY.

Counting: B adds test-hooks counters for live card views and decoded picture bytes (targets 6 and 7). D adds timing marks around navigation (target 5). Target 10 is checked with `nm` and `otool -L` in wave 4; there is no upscaling code today, so it only proves nothing crept in.

### What stays, what goes

| Today | In the new frame |
|---|---|
| Home, Shorts, Subscriptions | Bar |
| History, Watch later, Playlists | Tabs in Library; their commands open that tab |
| Music, Gaming, News, Sports, Live | Rows on Home, each opens its page |
| Trending | Gone from view: it was only a search for "trending" |
| Downloads | Hidden until it works |
| Help, keyboard shortcuts | Help menu as now, and a row in Settings |
| Home chips | Replaced by rows and "How long have you got?" |
| Open on: Watch later | Opens Library on Watch later |
| Sidebar order, pins, rail settings | Rows leave Settings; stored values are ignored, and old exports still import |
| Themes, light mode, accents, text size, density, corners, own background | Stay, in Appearance |
| Customize drawer | Stays, minus the sidebar options |

## Optimisations that must be present

Audit of 2026-12-16, code only, nothing measured again. Gains marked est. were estimates when written down.

| Missing today | Gain on record | Goes in |
|---|---|---|
| First cards stored on disk and painted at launch | 350 to 800 ms (est.) | A |
| Pictures kept on disk (7 days, 300 MB at most, cleared with one button), so Back downloads nothing | none recorded | B |
| Channel, watch and comment pages parsed as a stream, as Home and search already are | idle 41 to 33 MB when Home got its pruned parse | A |
| Shorts row: decode only the cards in view (today all 12, at full size) | about 5 MB idle | B |
| Grid pictures fetched at 1280 x 720 for nearly every card | none recorded | B |
| Font: static 400 and 600 files cut with fonttools in place of the variable font, and fonts reused between labels | 3.3 MB of font data today | B |
| `MallocSpaceEfficient=1` (must be in the bundle's `LSEnvironment`, set by `xtask bundle`; the gate starts the program directly, so it must set it too), and a fresh player item, for the memory left after a video (88.6 MB against 55) | unknown, try first | C |
| Video resolution follows the player's size as it changes, corner player and PiP included; bitrate limit to match | 30 to 50 MB in small players (est.) | C |
| While the window is hidden or covered, detach the player from its layer so no picture is decoded, and lower the bitrate; reattach within 1 s | 1080p about 85 to 20 MB (owner's estimate) | C, last |
| Timers that stop when paused or hidden (0.5 s playback, 5 s memory meter) | 30 to 90 wakeups a minute (est.) | C, D |
| Layout on resize at most once per frame | none recorded | D |
| Shrink buffer and caches when the Mac runs short of memory | none recorded | C |
| `cargo xtask gate ram` | enforces the limits | done, a350be3 |

Not doing: keeping YouTube's visitor id on disk (an old follow-up; the privacy audit overrules it). Later, each on its own: AV1 for 60 fps, native intro, download muxer savings, system SQLite.
Tried before and not to be repeated: longer buffers, 16-bit pictures, decoding Home at 2x or 1.5x, autorelease pools around decoding, releasing memory every 5 s while playing (still in the code: remove it).

## Risks

- RSS has no video lengths. "How long have you got?" needs them, so lengths come from pages already loaded, and videos without a known length are left out of that row, never guessed.

- Baseline from `cargo xtask gate ram` on cda0f6f (2026-12-16, one run, measure profile with test hooks, 1440x900): idle 55.4 MB, playing 114.6 MB, 10 s after leaving a video 88.6 MB. Idle and after-video are already over their limits before anything is added; the older readings (49 and 63 to 69) came from other builds or methods. Repeat it three times and once on a release build before drawing conclusions from small differences.
- The large Home picture and the stone against a 50 MB idle limit that today's app already misses. Room has to come from the list below: the Shorts row (about 5 MB) and the font (about 3 MB) first. B measures it alone, before D builds on it. Fallback: 960 x 540.
- `ui/mod.rs` is 2,643 lines and everything passes through it. D replaces the shell instead of adding to it, and leaves it smaller.
- Cached pages can show a removed video. Refresh in place and drop it quietly.

## Smoothness is measured, not assumed

- Frame times come from a display-link counter in test builds while scripted input scrolls Home down, scrolls a row sideways, opens and leaves a video, and changes place 20 times. Pass: no frame over 16.7 ms at 60 Hz in 99 % of frames, none over 50 ms, reported with the slowest action named.
- Run it on battery and on power, with an empty and a full picture store, and once while a video plays.
- A part that stutters is fixed before its build goes to the owner. Until this has run, nobody says "smooth".

## Dates

Owner, 2026-12-16: 1.0 this week, not 19 January. Target: 1.0 on Sunday 20 December 2026, if the gates pass.

| Day | Goal |
|---|---|
| Wed 16 | Beta: new look, video page, keys, corner player, previews |
| Thu 17 | Look, search bars, Lock in, categories in Settings, memory and smoothness at their limits |
| Fri 18 | Downloads, automatic updates, live streams, 4K where the Mac decodes it |
| Sat 19 | Native welcome screens, sharper picture, smoother motion and the sound booster, smaller items, accessibility; feature freeze in the evening |
| Sun 20 | Long runs, update test from one build to the next, traffic capture, blind review, fixes, 1.0 |

Order of cutting if a day slips: transcripts and translation, viewing stats, live chat. The owner asked again on 2026-12-16 for sharper picture, smoother motion and a sound booster, so they are no longer first to go.

Owner, 2026-12-16 evening, from using the beta:

- Click on the picture plays or pauses, double click is full screen, with the round play or pause sign. The speaker shows one to three bars with the volume.
- Opening a video shows a skeleton of the video page at once, and the change from page to video is one smooth movement.
- Suggestions and Home follow what the person watches, worked out on this Mac only, with a switch in Settings to turn it off (and nothing kept when it is off).
- An option in Settings to change the layout from Mica's to one that people coming from YouTube know: side list, grid of cards, search at the top. Layout only: no YouTube name, logo or red. After 1.0's must-haves.

Sound booster (owner, 2026-12-16): louder than 100 % on streamed videos too. The technical plan limits it to downloaded files, because an AVPlayer audio mix does not work on HLS. A spike checks other routes first. Off by default, costs nothing until used, with a limiter so it does not distort. Never cut: memory limits, privacy, no known crash, working updates.

### First on 17 December (owner)

- **Intro: approved by the owner on 17 December** ("love that u can proceed with the building"). Source in `design/intro`: a 23 second film with its own score, the real app in six places, every picture our own, then the choices (look, sponsor parts, suggestions, subscriptions) and Start. Every launch: one band of light uncovers Home. "Like selling someone a car" was about the selling; no cars.
- **Profiles (owner, 16 December):** two or more people in one app. Each has their own history, suggestions, searches, subscriptions, playlists, Home rows and look; nothing of one is ever visible to or used for another. App-wide settings (shortcuts, window, updates) stay shared. Simplest safe shape: one database and one picture folder per profile, so nothing can leak through a forgotten filter; a profile button in the bar; a lock per profile with the existing Lock in code. Existing data becomes the first profile. Needs its own security review.
- **Spacing everywhere (owner: "i cant have inconsistent spacing in any part of the app"):** a test step measures the visible gaps between neighbours on every page in both sizes and lists those off the scale (4, 8, 14, 20, 28); fix them all, with named constants. Started with the category headings.
- **Watching itself:** stable volume between videos, sound booster and a bass setting (both need another way than AVPlayer's own, see the spike), 1440p and 4K where the Mac decodes them, sharper picture, smoother motion, HDR where a video has it, and captions that can be sized and moved.
- **Cinema (owner, 16 and 17 December):** no seat choice: "all these seats and stuff dont matter people always want the best view". Always the best seat. Playing in Cinema fades everything but the film to black in about two seconds, hides controls and pointer, fills the display and crops bars that are part of the video; a short dark moment and a soft swell at the start; no suggestions or notices, the next video waits, lights come up slowly at the end. No glow. Sound, on any device: voices fixed to the screen, the rest wide around the person, bass that small speakers can carry, a little room. Mica has to play the sound itself for that, in time with the picture. First a before and after clip for the owner; without a clear yes it does not ship.
- **Lag:** the owner felt it on the evening of the 16th, partly while builds ran at full speed. Measure with nothing else running, then fix: launch 80 to 100 ms, opening a video 35 to 45 ms, Home lists 20 to 50 ms.
- Check on the owner's Mac: three-finger swipe in full screen video, scrolling over a row, unlocking with Touch ID.

- Done on the 16th: search suggestions are on by default, words only, YouTube's own list. Still to do: the welcome screens and Settings > Privacy say that typed letters go to YouTube, with the switch to turn it off. Never in a private session.
- Right-click on a category on Home or in Settings: Always keep on Home, Mark as favourite (moves to the top and gets more videos), Never show, Remove category.
- Hiding Shorts: the switch moves to Settings > Home, removes Shorts from every row at once, and a second switch removes Shorts from the bar.

### Installed on 17 December, 10:31

In the app: the first-run film, light sweep at launch, category menu, Shorts switches, even spacing, profiles, full screen faults, Cinema, captions that can be sized and moved, even volume, 1440p and 2160p on request, shorter blocks when a video opens. Memory 39.5 / 103.3 / 52.9 MB.

Installed 2bbcece at 11:14 (owner's reports): every player key works wherever the focus is (text under the video counted as a text box), G is Cinema, C captions, T theatre, Z fills the screen or shows the whole picture (filled by default), Auto never falls under 480 lines unless the network stalls three times, 6 s kept ready once playback is steady.
- **Spaces (owner, 17 December), being built.** Open videos, a stack with a swap screen, was shown as a demo and rejected: "it makes it more hard to use in general and overcomplicates things". Instead: "its just like opening a new tab of yt in the app". A space is a page with its history, scroll, search and paused video; the profile is shared. Cmd-T new, Ctrl-Tab swap, Cmd-W close, Cmd-Shift-T reopen, Cmd-click opens one in the background. One player only, never two videos at once. One space: just a + by the traffic lights. Two or more: a slim row of pills along the top. Hidden spaces are data only.

Open after that build:
- Launch still blocks 70 to 190 ms. Splitting it in turns (d305099) stopped the search from opening and was reverted; find out why before trying again. Clicking a card blocks 21 to 35 ms, Home lists 14 to 25 ms.
- Captions are probably missing in Picture in Picture. HDR is not offered (it needs its own display path).
- 2160p holds about 530 MB while it plays; the menu says it uses more memory.
- Cinema sound: version 3 approved by the owner on 17 December ("Yes, build it"). Mica fetches the film's separate AAC rendition a few seconds ahead, applies the effect before it is due, and plays it with AVSampleBufferAudioRenderer on the picture's clock while AVPlayer is muted. Only in Cinema; any failure falls back to the ordinary sound. Versions 1 and 2 were rejected: crackle, and too little difference.
- The search bar on Home scrolls away with the page; YouTube's stays. Ask the owner.
- To be tried by the owner: real full screen and Cinema, three-finger swipe, scrolling over a row, Touch ID, dragging captions, the quality menu.

### Full screen, 16 December

The owner found the search bar covered, small pictures blank and Up next gone in full screen; fixed the same night. Every build is tried in both sizes from now on (`full` and `window` in MICA_TEST_STEPS). Still to fix, from reading the code: moving a video that is in its own full screen to the corner leaves it stuck; Cmd-K and / open behind it; faded controls still take clicks and the pointer stays; the menu item uses the key window; 1080 limit stays after full screen; Up next touches the top edge. Real full screen has to be tried on a Mac whose screen is free.

### Review 1, 16 December: using Mica like YouTube

Before 1.0, in this order. Tonight: volume, mute and speed carry over; keys of the small player stay out of browsing; unavailable videos; description opens, with links and timestamps; results pages can be searched again; pasted YouTube links open; more results load on scrolling; no blank page while a video loads; slow navigation. Next: removing single videos from Watch later and History, playlists, right-click menus, comment replies and sorting, share and save, live streams, Up next in narrow windows. Then: retry of failed pictures and after the internet returns, and messages that name features Mica does not have (downloads while offline, age-restricted "in 1.1").

## What we learn goes here

Dated, one line each, and the next brief includes them.

- 2026-12-16: the blind reviewer's best findings were about what the app does, not how it looks. Every later review is also asked to use it as a new user.
- 2026-12-16: builders checked only what they built, so the owner found basic faults by using the beta. A reviewer who uses the app as a YouTube viewer runs before every build the owner gets.
- 2026-12-16: private session had gaps because every writer checks for itself. New code that stores anything goes through the one shared check.
- 2026-12-16: one reviewer suggestion (load sources in parallel) would have undone a measured memory fix. Check each suggestion against earlier measurements before accepting it.
