# Spike 4: passthrough mux (video + audio + metadata + chapters + subtitles)

Code: `crates/mica-media/src/mux.rs` (`Mux::join`, `parse_vtt`, `write_srt`), drivers `crates/mica-media/examples/spike4.rs` (mux) and `spike4_verify.rs` (AVAsset metadata read, no playback). Run on an M4 Mac, macOS 27 (Darwin 27.3), 2026-12-06. Nothing was played or decoded: outputs were checked with `ffprobe`, `strings`/raw atom reads and `AVAsset` property reads only.

## Method

`AVAssetReader` (passthrough, `outputSettings = nil`) on each source file, `AVAssetWriter` passthrough inputs, samples fed in presentation-time order so the writer never buffers one side. Chapter and subtitle samples are fed through the same loop. No `AVAssetExportSession` (it cannot add a chapter track or tx3g). Inputs from `yt-dlp`: BBB (aqz-KE-bpKQ, 10.6 min) itag 299 (H.264 1080p60) + 140 (AAC); "Sprite Fright: production notes" (-ZUouFi2DaI, 60 min) itag 137 (H.264 1080p25) + 140; BBB itag 401 (AV1 4K) and itag 628 (VP9 4K in MP4, HLS variant).

## Results by feature

| Feature | `.mp4` | `.m4v` | `.mov` (comparison) | `.m4a` (audio only) |
| --- | --- | --- | --- | --- |
| Passthrough H.264 + AAC | works | works | works | AAC works |
| Title, artist, description, date, URL comment | works (iTunes `ilst` atoms `©nam ©ART ©des ©day ©cmt`, plus a 3GPP `udta` copy: `titl perf dscp`) | works (`ilst` only) | works (`ilst`) | works (`ilst`) |
| Artwork JPEG | works (`covr`; ffprobe shows an attached picture; also `thmb` in `udta`) | works (`covr`) | works (`covr`) | works (`covr`) |
| Chapters | works | works | works | works |
| Subtitles as `tx3g` | works (`mov_text`, ffmpeg extracts them to SRT) | works | works | not applicable |

- **Chapters work in `.mp4`** (the plan said unverified; it is verified at the file level). Recipe: an `AVAssetWriterInput` of media type `.text` with a **tx3g format description** (hand-built big-endian sample description through `CMTextFormatDescriptionCreateFromBigEndianTextDescriptionData`, media type `kCMMediaType_Text`), `setMarksOutputTrackAsEnabled(false)`, and `addTrackAssociation(withTrackOfInput:type: AVTrackAssociationTypeChapterList)` from the first video or audio input. `canAddTrackAssociation` returns true for MPEG4, Apple M4V, M4A and QuickTime. Sample payload is a 2-byte big-endian length plus UTF-8. ffprobe reads 5 chapters with titles and correct start times in all four containers; `AVAsset.chapterMetadataGroups...` returns the same 5 titles. So **no need for `.m4v` just for chapters**.
- Failed variants: a hand-built QuickTime `text` description is rejected at creation (-12714), and a bare `CMFormatDescriptionCreate(text, 'text')` fails at `finishWriting` with -12712 "Media format - invalid parameter".
- **Subtitles:** a `tx3g` track (media type `sbtl`, `setExtendedLanguageTag("eng")`, one empty sample per gap) is accepted for `.mp4`. ffprobe reports `mov_text` and the cue timings are correct. Sidecar `.srt` written alongside (`write_srt`). WebVTT is parsed by `parse_vtt` (tags stripped, unit-tested); YouTube's rolling auto-captions need de-duplication, which is not done here.
- **Creation date:** the `©day` tag carries the video's date. `mvhd` creation time is the time of writing; setting it was not tried (open item).
- ffprobe does not print `©des` as a tag (it reads `desc` only), but AVAsset reads it, and the atom is in the file. Players differ here; the `dscp` copy in `.mp4` helps QuickTime.

## Timing and memory

Measured with `/usr/bin/time -l` on the driver process ("peak memory footprint"), output on the internal SSD.

| Case | Wall time | Peak footprint | Output |
| --- | --- | --- | --- |
| 1 h 1080p25 H.264 (800 MB) + AAC (58 MB), full metadata + artwork + chapters + subtitles | 2.0 s (2.02, 2.08) | 24.4 MB | 858 MB |
| Same, no chapters or subtitles | 2.0 s | 23.9 MB | |
| Baseline process (audio-only 10 min join, footprint of the harness itself) | 0.1 s | 6.5 MB | |
| 10 min 1080p60 + AAC | 0.7 s | n/a | |

Extra RAM over the baseline is about 18 MB for the 1 h join. **Pass** (gate: under 10 s, under 40 MB extra). The footprint includes the harness itself and AVFoundation's own reader and writer; it is flat with duration because samples stream.

## 4K

- **AV1 4K (itag 401, `av01`, 3840x2160, 679 MB) into `.mp4`: works.** 1.1 s, 36.6 MB peak. Packet count equals the source (38,074), `av01` kept, chapters and artwork present, `AVAsset.isPlayable == true` and `isReadable == true` on this M4. **Playback of the result was not tested** (instruction not to decode video), so whether AV1 plays on a Mac without an AV1 hardware decoder (M1 and M2) is unverified. The app must check `AVAsset.isPlayable` at run time (and `VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)`) before offering 4K.
- **VP9 4K in MP4 (itag 628, `vp09`): the writer accepts it** (2.2 s, 49.9 MB peak, packets and chapters intact), **but `AVAsset.isPlayable == false`**, so the file would not play in AVPlayer or QuickTime on this Mac. Do not offer VP9. Plain `.webm` VP9 (itag 315 and lower) cannot even be opened: AVURLAsset reports `isReadable == false`, no tracks.
- Conclusion for plan §8: show 4K only for AV1 and only when `isPlayable` is true on the user's Mac; otherwise "up to 1080p".

## Quirks found (each needed handling in `mux.rs`)

1. **Marker sample buffers.** The reader emits buffers with zero samples (edit-list markers). The last one has a bogus timestamp at twice the duration; passing it to the writer doubled the video track duration (1269 s in a 634 s file). Fix: skip buffers with `num_samples() == 0`.
2. **DASH fragmented sources report a doubled `AVAsset.duration`** (video-only file: 1269 s for 634 s). Total duration for chapters and `endSessionAtSourceTime` is taken from the audio asset instead. Audio duration is 47 ms shorter than the raw AAC stream because AVFoundation accounts for encoder priming; that is correct for playback.
3. **Feeding the chapter and subtitle inputs up front deadlocks** (`isReadyForMoreMediaData` stays false until the other inputs are fed). They are fed in the same time-ordered loop as the media.
4. Sample timestamps are `CMTime` in a 4-byte-aligned packed struct: copy the fields before formatting.

## Fallbacks and open items

- QuickTime, IINA, VLC and Finder display of chapters, subtitles and artwork **not verified** (no playback allowed during this run). ffprobe and AVAsset see everything.
- Sidecar `.srt` still written always (done). Sidecar `.chapters.txt` fallback is not needed for AVFoundation consumers; it stays optional for players that ignore text-track chapters.
- Creation date in `mvhd` (see above) and subtitle de-duplication for rolling auto-captions are not done.
- Crash and cancel safety (delete partial output, `cancelWriting`) not done; `Mux::join` removes an existing output first and returns an error on any writer or reader failure.
- Need to run once on an Intel or M1 Mac to learn whether AV1 `isPlayable` is false there.
