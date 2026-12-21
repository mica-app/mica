# Mica Looks

These files are the online Looks store. Mica reads `index.json` and the Look files from
`https://raw.githubusercontent.com/mica-app/mica/main/themes/` when someone opens
**Looks…** (View menu, ⌘K, or Settings > Look). A Look is data only: colours, a background
(a built-in texture, a gradient, or a picture hosted next to the file), and a few choices
from what Mica already has. No code, no links.

Mica's own Looks (Stone and its surfaces, Cinema, Paper and Classic, the gallery themes and
the first eight Looks in this folder) are built into the app and work offline. The rest are
installed from the store with one click, and the pictures are then kept on the Mac, per
profile, so they work offline too.

## Submit a Look

1. Copy an existing file, for example `harbor.json`, to `themes/<id>.json`. The id is
   lowercase letters, digits and single hyphens, 32 characters at most.
2. Edit the colours and the background (see below).
3. Add a line for it to `index.json` (see "The index"). Keep the description to one short
   sentence. Its name must differ from every Look already in Mica.
4. Run `cargo test -p mica-core themestore looks` and, on a Mac,
   `cargo test -p mica-app themestore`, then open a pull request.

CI runs the same tests on every pull request, so a file that fails never reaches the store.

## The file

```json
{
  "id": "pine-mist",
  "name": "Pine mist",
  "author": "Your name",
  "version": 1,
  "accent": "green",
  "image": "pine-mist.jpg",
  "dim": 60,
  "blur": "off",
  "mode": "light",
  "light": { "bg": "#F4F7F8", "ink": "#16252B", "mute": "#51626A", "line": "#D5DEE2", "soft": "#E7EDEF", "hov": "#DDE6E9" },
  "dark":  { "bg": "#101A1E", "ink": "#E3EEF1", "mute": "#9DB1B8", "line": "#25353B", "soft": "#1A272C", "hov": "#223238" }
}
```

- Only these keys are allowed. `accent`, the background, `dim`, `blur` and `mode` are optional.
- `accent` is one of `amber`, `highlighter`, `blue`, `teal`, `green`, `yellow`.
- One background at most:
  - `"background"`: a built-in texture, one of `grain`, `blend`, `dots`, `slate`, `grid`,
    `lines`, `linen`, `stars`.
  - `"gradient"`: three `#RRGGBB` stops, for example `["#243249", "#1E3541", "#1A4046"]`.
  - `"image"`: `<id>.jpg`, `<id>.png` or `<id>.webp` in this folder (see "Pictures").
- `dim` (0 to 80) fades the background toward black (dark) or white (light). `blur` (`off`,
  `light`, `strong`) softens a picture. `mode` (`dark` or `light`) makes the Look always
  dark or light; leave it out if the Look works both ways.
- Colours are `#RRGGBB`. The tokens are the same ones as `design/tokens.json`: `bg` is the
  page, `soft` the cards and fields, `hov` the hover fill, `line` the borders, `ink` the
  text and `mute` the secondary text.
- Text must be readable: `ink` and `mute` on `bg` and `soft` (and `ink` on `hov`) need a
  contrast ratio of at least 4.5:1, in both light and dark. For a gradient, `ink` and `mute`
  need 4.5:1 on every stop.
- No red, pink, rose, magenta, salmon, peach, purple or indigo (AGENTS.md rule 5). Greys and
  near-black or near-white tints are fine.
- A file is at most 64 KB. `name` and `author` are short plain text without links.

Updating a Look: change it, raise `version` and keep the id.

## Pictures

- JPEG, PNG or WebP, at most 1.5 MB and 3200 px on the long side (1920 x 1200 is plenty).
- Next to it, `thumbs/<id>.jpg`: a JPEG of 480 x 300, at most 48 KB. The store draws its
  cards from this file and never loads the full picture.
- Over the picture text must stay readable. Mica measures the picture when it installs the
  Look and raises the softening if needed; the tests require your own `dim` to be enough
  (the 98th percentile of the picture's brightness, faded toward black, must keep `ink` at
  4.5:1 and `mute` at 3:1; for a light Look the 2nd percentile toward white). Panels sit over
  the picture at 72 % opacity as well.
- At most 2 % of the pixels may be in the banned hues, so sunsets with pink or purple skies
  do not pass.
- Only pictures you may redistribute in this public GPL repository: CC0 or public domain, or
  your own. Not Unsplash, Pexels or other "free but restricted" pictures, no logos, no
  readable text, no people's faces. Record every picture in `CREDITS.md`: source page,
  author, licence and what you changed.

## The index

`index.json` has one object per Look: `id`, `name`, `author`, `file` (`<id>.json`),
`description`, `tags` (up to 4, short lowercase words), `style`, `accent`, `preview` (your
dark `bg`, dark `ink`, light `bg` and light `ink`, in that order), and, copied from the Look
file, `background`, `gradient`, `mode`, and for a picture `image`, `thumb`
(`thumbs/<id>.jpg`) and `dim`. `style` is one of `calm`, `nature`, `dark`, `contrast`,
`warm`, `cool`, `retro`, `city`, `seasonal`, `cinema`, `paper`, `gradient`.
