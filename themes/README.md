# Mica themes

These files are the online theme store. Mica reads `index.json` and the theme files from
`https://raw.githubusercontent.com/mica-app/mica/main/themes/` when someone opens
**Settings > Appearance > Browse themes…**. A theme is data only: colours and two optional
choices from what Mica already has. No code, no links, no pictures.

## Submit a theme

1. Copy an existing file, for example `harbor.json`, to `themes/<id>.json`. The id is
   lowercase letters, digits and single hyphens, 32 characters at most.
2. Edit the colours (see below).
3. Add a line for it to `index.json`. `file` must be `<id>.json`, and `preview` must be
   your dark `bg`, dark `ink`, light `bg` and light `ink`, in that order. Keep the
   description to one short sentence.
4. Run `cargo test -p mica-core themestore` and open a pull request.

CI runs the same test on every pull request, so a file that fails never reaches the store.

## The file

```json
{
  "id": "harbor",
  "name": "Harbor",
  "author": "Your name",
  "version": 1,
  "accent": "teal",
  "background": "grain",
  "light": { "bg": "#F4F7F8", "ink": "#16252B", "mute": "#51626A", "line": "#D5DEE2", "soft": "#E7EDEF", "hov": "#DDE6E9" },
  "dark":  { "bg": "#101A1E", "ink": "#E3EEF1", "mute": "#9DB1B8", "line": "#25353B", "soft": "#1A272C", "hov": "#223238" }
}
```

- Only these keys are allowed. `accent` and `background` are optional.
- `accent` is one of `amber`, `highlighter`, `blue`, `teal`, `green`, `yellow`.
- `background` is one of `grain`, `blend`, `dots`, `slate`, `grid`, `lines`, `linen`, `stars`.
- Colours are `#RRGGBB`. The tokens are the same ones as `design/tokens.json`: `bg` is the
  page, `soft` the cards and fields, `hov` the hover fill, `line` the borders, `ink` the
  text and `mute` the secondary text.
- Text must be readable: `ink` and `mute` on `bg` and `soft` (and `ink` on `hov`) need a
  contrast ratio of at least 4.5:1, in both light and dark.
- No red, pink, rose, magenta, salmon, peach, purple or indigo (AGENTS.md rule 5). Greys and
  near-black or near-white tints are fine.
- A file is at most 64 KB. `name` and `author` are short plain text without links.

Updating a theme: change the colours, raise `version` and keep the id.
