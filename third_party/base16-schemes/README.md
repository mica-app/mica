# base16 colour schemes

Source: tinted-theming/schemes on GitHub (https://github.com/tinted-theming/schemes), MIT,
see LICENSE. Files from `base16/*.yaml` at commit 6f92e2d42f1ecff784a7a7b2e1dc9da00a97b8b6.

Only the schemes that pass Mica's filter are kept: 373 base16 schemes were checked and 294
pass (no red, pink, rose, magenta, salmon, peach, purple or indigo background, surface or
accent; text 4.5:1 and accent 3:1 on the background). `crates/mica-core/build.rs` reads
these files as data and generates the community themes; nothing here is run.
