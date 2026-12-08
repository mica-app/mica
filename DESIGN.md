# Mica design system

Derived on 2026-12-06 from the approved prototype (`design/mica.html`, published at https://claude.ai/artifact/Wb1xhiSBxceXUVCmDbEH1i), the welcome film (`design/welcome.html`) and the icon set (`design/icons/`). The native app must match these. When the prototype and this file disagree, fix whichever is wrong and update the other in the same change.

## 1. Principles

1. **Familiar first.** The layout follows YouTube's conventions so nobody has to learn Mica: top search, left sidebar in YouTube's order, a 3-across grid, a Shorts row after the first three rows, a watch page with Up next on the right.
2. **Identity through colour, logo and icons, never layout.** Cinema colours, the Reel-less mark, Mica's own icon set. Never YouTube red, its logo, or a play-button mark.
3. **Nothing permanent that isn't used daily.** Extra features live in menus, the ⌘K bar, context menus, hover affordances and Settings. They appear only when relevant (the Continue row shows only when something is half-watched).
4. **Every action three ways.** A visible control or menu, a keyboard shortcut, and a menu-bar entry (macOS HIG).
5. **Light by design.** No decoration that costs memory or GPU while idle: no ambient glow, no hover video previews, no blur layers behind content.

## 2. Colour

Six built-in palettes: three themes, each in dark and light. Cinema dark is the default. Tokens are named by role, never by hue.

| Token | Role | Cinema dark | Cinema light | Paper light | Paper dark | Classic light | Classic dark |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `bg` | Window and sidebar ground | #111417 | #F6F7F9 | #F6F7F4 | #141615 | #FFFFFF | #1C1C1E |
| `ink` | Primary text, active chip fill | #E9ECEE | #111417 | #1E2220 | #E8EBE7 | #1D1D1F | #F5F5F7 |
| `mute` | Secondary text, meta, icons at rest | #9AA3AA | #5A636A | #5F6662 | #9AA19C | #6E6E73 | #A1A1A6 |
| `line` | Hairline dividers, input borders | #252A2F | #DCE0E5 | #DDE2DB | #2A2E2B | #E5E5EA | #38383A |
| `soft` | Chips, pills, description box, settings groups | #1E2226 | #E9ECEF | #E9ECE7 | #202421 | #F2F2F4 | #2C2C2E |
| `hov` | Hover fill, toggle track off | #262B30 | #E1E5E9 | #E1E5DF | #272B28 | #EAEAED | #343436 |

**Accent** (chosen separately; default per theme in bold):

| Name | `acc` | `on-acc` (text on accent) | Default for |
| --- | --- | --- | --- |
| Amber | #E8A33D | #111417 | **Cinema** |
| Highlighter | #D7F25B | #1E2220 | **Paper** |
| Blue | #0A84FF | #111417 | **Classic Mac** |
| Teal | #1F9E8F | #111417 | |
| Green | #3FA34D | #111417 | |
| Yellow | #F2C230 | #16181A | |

Text and glyphs on an accent fill use `on-acc`, at least 4.5 : 1. Blue, Teal and Green use the dark `#111417`, because white on them measured 3.2–3.7 : 1 (review E-5, 2026-12-08).

Accent is used only for: progress bars, toggles that are on, the selected accent ring, chapter timestamps, new-video dots, the memory meter fill, primary buttons in the welcome film, focus rings and text selection. Subscribe buttons use `ink` on `bg`, like YouTube's black/white button.

**Settings pane tiles** (white glyph on the fill, each at least 4.5 : 1; fills darkened from the prototype for E-5):

| Pane | Fill | Pane | Fill |
| --- | --- | --- | --- |
| General (graphite) | #6B7680 | Privacy (teal) | #1A8276 |
| Playback (blue) | #0072E5 | Appearance (gold) | #8D721B |
| Downloads (green) | #33843E | Shortcuts (slate) | #5E6E8A |
| Add-ons (amber) | #A26813 | Advanced (dark grey) | #4A525C |

**Fixed colours** (same in every theme, because they sit on video): duration and time badges `rgba(10,12,14,.82)` with `#F4F5F3` text; player controls `#F4F5F3`; player scrim `linear-gradient(transparent, rgba(5,7,8,.85))`; sponsor segment on the scrubber `#2FBF71`.

**Banned everywhere:** red (YouTube's mark), pink, rose, blush, magenta, salmon, peach, purple, indigo, including tints. Placeholder thumbnail palettes in the prototype follow the same rule.

**Contrast:** body and meta text ≥ 4.5 : 1 on `bg` and `soft` in all six palettes, and `on-acc` and tile glyphs ≥ 4.5 : 1 on their fills. `design/tokens.json` holds these values; the app build fails if a pair falls short, and `cargo xtask gate contrast` also checks that this file and the tokens agree.

## 3. Type

- **Face:** Inter variable with the optical-size axis (`opsz` 14–32). Alternatives in Settings: the system font, and Atkinson Hyperlegible for low vision. No monospace anywhere.
- **Weights:** 400 and 600 only.
- **Case:** sentence case everywhere. No all-caps labels, no eyebrows above headings.
- **Base size:** 14 px, scaled by the user's text-size setting (12–18 px, or the system size).

| Style | Size / line height | Weight | Tracking | Used for |
| --- | --- | --- | --- | --- |
| Display | 34 / 1.1 | 600 | -0.03em | Channel name |
| Title 1 | 28 / 1.2 | 600 | -0.02em | Playlist and Watch later title |
| Title 2 | 24 / 1.25 | 600 | -0.02em | Page headings (History, Downloads, Settings panes) |
| Title 3 | 20 / 1.3 | 600 | -0.02em | Video title on watch page, section headings (Continue watching, Shorts, comments) |
| Headline | 18 / 1.35 | 600 | -0.01em | Search result titles, day headings |
| Body strong | 14 / 1.35 | 600 | -0.01em | Card titles (2 lines max), nav items when active |
| Body | 14 / 1.5 | 400 | -0.005em | Descriptions, comments, nav items |
| Meta | 12.5–13 / 1.4 | 400 | 0 | Channel, views, age |
| Caption | 12 / 1.4 | 400 or 600 | 0 | Badges, settings descriptions, timestamps |

Numbers that change or align (durations, sizes, counts) use tabular figures.

## 4. Space, size and shape

- **Spacing scale (px):** 4, 6, 8, 10, 12, 16, 20, 24, 32, 40, 48. Grid gaps: 16 horizontal, 40 vertical between card rows.
- **Layout:** top bar 56; sidebar 240 (collapsed rail 72); content padding 24; watch page Up next column 400; Settings nav 220 + content max 720; History side panel 320.
- **Radii:** cards and player 12; Shorts and banners 16; chips and inputs 8; nav items and settings groups 10–12; pills and Subscribe 18 (fully round); badges 5; avatars round.
- **Click targets:** at least 24 × 24, and 40 × 40 for icon buttons in the top bar and player.
- **Icons:** one drawn set, 24-unit grid, 1.6 stroke, round caps and joins, rendered at 20 px (18 px inside pills). In the native app use SF Symbols where an equivalent exists, matching weight.

## 5. Components

| Component | Spec |
| --- | --- |
| Top bar | Hamburger, Reel-less mark + "Mica" (18/600), centred search field (pill, 40 tall, max 620 wide, search button joined on the right), right-side icon buttons (Downloads, Customize). |
| Sidebar | Sections in YouTube's order: Home, Shorts, Subscriptions (new-video dot) · You (History, Playlists, Watch later with total time, Downloads with count) · Subscriptions list (avatar, name, accent dot for new videos, "Show N more") · Explore · Settings, Help · footer with the privacy line and the live memory meter. Active item: `soft` fill + 600 weight. Collapsed rail keeps Home, Shorts, Subscriptions, History, Playlists, Watch later, Downloads. |
| Chip bar | Sticky under the top bar; chips 32 tall, `soft` fill, active chip `ink` fill with `bg` text; horizontal scroll, never wraps. |
| Video card | 16:9 thumbnail (radius 12, radius eases to 8 on hover), duration badge bottom-right, red-free progress bar (accent) on watched videos, Watch later "+" top-right on hover (also key Q); below: 36 px avatar, title (2 lines), channel, "views · age", ⋮ menu on hover. |
| Continue row | Shown only when half-watched videos exist: 4 smaller cards with "N min left" badge bottom-left and progress bar. Right-click → Remove. |
| Shorts row | Header with Shorts icon and "Show fewer Shorts" (✕) at the right; 5 vertical 9:16 cards, title and views. Hidden entirely when "Show fewer Shorts" is on. |
| Video menu | Rounded 12 popover on `soft`: Add to queue, Save to Watch later, Download, Copy link, Not interested, Hide this channel. |
| Player | Radius 12; bottom scrim with scrubber (4 px track; buffered in translucent white, played in accent, sponsor segments in green) and controls (play, next, volume, time, current chapter, captions, settings, PiP, theatre, full screen). Hovering the scrubber shows a preview frame and "time · chapter". Sponsor skip toast bottom-right with Undo in accent. |
| Watch page | Player, title (Title 3), channel row (avatar, name, subscribers, Subscribe), action pills (Save, Download, Audio only, Transcript, Share), description box on `soft` with chapter cards, comments with sort; Up next list on the right (168 px thumbnails). Theatre mode: full-width 21:9 player, sidebar and Up next hidden. |
| Shorts player | Vertical 9:16 video (radius 16) with channel, Subscribe and title over a scrim; action column (like, dislike, comments, share, save) in 48 px round buttons; previous/next arrows in 52 px round buttons. |
| Settings window | A separate window like System Settings (900 × 660, remembers its size, ⌘,). Sidebar on `soft` with a search field at the top that filters every setting across panes, then 8 panes each with a coloured 24 px icon tile (General graphite, Playback blue, Downloads green, Add-ons amber, Privacy teal, Appearance gold, Shortcuts slate, Advanced dark grey); the selected pane is filled with the accent. Content: pane title (20/600), then grouped `soft` cards with hairline separators; each row has a title, a one-line description and one control on the right (toggle, select, button or shortcut keys). Search results are grouped under their pane names. |
| Toggle | 40 × 24 track; off `hov`, on accent; knob `ink` off, `on-acc` on; 0.2 s slide. |
| Buttons | Primary: `ink` fill, `bg` text, fully round. Secondary: `soft` fill. Accent fill only in the welcome film and Customize. |
| Watch side panel | Tabs above the right column: Up next, Queue (with total length), Transcript (search box, matches highlighted in accent, click a line to jump, Download .srt), Chapters (thumbnail per chapter, current one filled). |
| Player menu | Dark popover above the gear (always dark, it sits on video): Quality, Captions, Audio track, Speed slider 0.25–2× (to 4× when the video allows), Volume boost (downloaded videos only), Sleep timer, Loop (whole video or A–B), Save this frame, Step one frame, Audio only toggle, Stats showing Mica's own memory (the system video decoder is separate). Scrolls inside the player if it doesn't fit. |
| Audio-only state | Player area shows square artwork, title, "Audio only · using about 25 MB" and a static waveform in accent. |
| Download dialog | Modal: MP4 video or M4A audio, quality list with file sizes (4K "if available"), what to embed (title and thumbnail, chapters, subtitles), save location, Cancel and Download. |
| Command bar (⌘K) | Centred near the top: one input, then groups Videos, Channels, Actions; each action shows its shortcut. |
| Focus mode | A one-line bar ("Focus mode … Turn off") at the top of the page; hides Up next, comments, Shorts, chips and suggestions; Home shows Subscriptions only. |
| Blocked screen | Inside the player: warning icon, "YouTube wants to check this connection", one plain paragraph, Try another way (primary), Retry in 30 s, Open in browser. |
| Customize drawer | 360 px from the right: theme, appearance, accent, app icon (6), videos per row, spacing, what cards show, Home sections, sidebar editor with drag handles, focus mode, add-ons, text size, font, links to shortcuts and the feature index. |
| Shortcut sheet (?) | Modal, two columns of action and keys. |
| Feature index | "Everything in Mica": counts per group, then every feature with a "Show me" link that opens the exact place it lives. |
| Empty and error states | One line saying what goes here or what happened, one button to fix it. Never a blank screen, never an error code alone. |

## 6. Motion

- Durations 150–350 ms, exponential ease-out (`cubic-bezier(.2,.8,.2,1)`).
- Allowed: drawer slide, toggle knob, thumbnail corner easing on hover, toast in/out, theatre transition.
- The welcome film is the one authored cinematic moment (see `design/welcome.html`): light through layered translucent sheets, generated ambient music, five tour scenes.
- Reduce Motion: no animation, no autoplay audio; the welcome film becomes stills with captions.

## 7. App icon

- Default: **Reel-less**, an aperture of six translucent sheets around an amber light, on a graphite squircle. Masters: `design/icons/mica-reel-less.svg` (1024 px).
- Alternatives offered in Settings → Appearance: Sheet, Frame, Flake, Paper, Mono; six accent variants; macOS default, dark and tinted appearances.
- The Dock icon changes at runtime; the Finder icon stays the default (changing the bundle would break its signature and Sparkle updates).
- The top-bar mark is the same Reel-less artwork at 30 px.

## 8. Accessibility

WCAG 2.2 AA. Every control has a label and role; video cards read as "title, channel, length, watched N%"; focus rings in accent, 2 px, 2 px offset; text scales to 200% without clipping; Reduce Motion and Reduce Transparency respected; colour never the only signal (sponsor segments also named in the chapter tooltip).

## 9. Files

- `design/mica.html`: the clickable prototype, source of truth for layout and states.
- `design/welcome.html`: first-launch film and setup.
- `design/icons.html`, `design/icons/*.svg`: icon set.
- `design/screens/*.png`: 37 reference screenshots at 1440 × 900.
- `design/tokens.json`: these tokens as data. `crates/mica-app/build.rs` turns them into Rust constants and checks contrast and banned colours; `cargo xtask gate contrast` checks they match this file.
