# 1440p, 2160p and HDR (17 December)

## What the streams carry

Checked with `cargo run -p mica-yt --example hires -- "<search words>" <n>` on the route Mica
uses (visionos HLS master). It prints video ids, never stream links. Eleven videos from the
searches "4K 60fps demo", "4K HDR", "8K HDR" and "Dolby Vision HDR demo" (five of them offered as 4K,
the rest as HDR):

| Video type | 1440p | 2160p | Codec above 1080p | VIDEO-RANGE above 1080p |
| --- | --- | --- | --- | --- |
| 4K SDR (3 videos) | yes | yes | VP9 (`vp09`) only | SDR |
| 4K with HDR (8 videos) | yes | yes | VP9 only | SDR and PQ (HDR10), one video HLG |
| Videos without 4K (2) | no | no | none | none |

- Every height above 1080 is VP9. No AV1, no HEVC, no H.264 above 1080p, on any video.
- 1080p and below come as H.264 (`avc1`) and also as VP9.
- HDR (PQ or HLG) exists only as 10-bit VP9 profile 2, next to an SDR VP9 of the same height.
- The audio is the same AAC rendition for every height.

## Decoding

The Playback builder found, and `hires.rs` relies on: AVPlayer refuses VP9 HLS until
`VTRegisterSupplementalVideoDecoderIfAvailable(kCMVideoCodecType_VP9)` has been called. After that,
`VTIsHardwareDecodeSupported(VP9)` is true on an M4 and 1080p, 1440p and 2160p VP9 play in
hardware. Mica registers only when the quality menu opens on a video that has the heights, or when
one of them is picked. Never at launch, never for Auto.

## What Mica does

- Quality menu: 2160p and 1440p appear only if the video's master has them as SDR VP9 and the check
  above is true. They say "Uses more memory". Auto and 1080p and below are unchanged (H.264).
- HDR is not offered. A PQ or HLG stream needs an HDR display path and tone mapping that Mica does
  not have; the SDR VP9 of the same height is used instead.
- Memory at 2160p and 1440p: see the readings in the commit message and report.
