//! Spike 4: join a video-only and an audio-only file (passthrough, no re-encode) into one
//! `.mp4` / `.m4v` / `.m4a` with metadata, chapters and subtitles, using
//! `AVAssetReader` -> `AVAssetWriter`. See docs/spikes/spike4.md.

use std::ffi::c_void;
use std::fmt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::*;
use objc2_core_foundation::CFRetained;
use objc2_core_media::*;
use objc2_foundation::{NSArray, NSData, NSString, NSURL};

#[derive(Debug)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

fn err<T>(m: impl Into<String>) -> Result<T> {
    Err(Error(m.into()))
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    M4v,
    /// QuickTime movie (.mov), used only to compare chapter support.
    Mov,
}

#[derive(Clone, Debug)]
pub struct Meta {
    pub output: PathBuf,
    pub container: Container,
    pub title: String,
    pub artist: String,
    pub description: String,
    /// ISO 8601, e.g. 2008-10-10T00:00:00Z
    pub created: Option<String>,
    pub url: Option<String>,
    pub artwork_jpeg: Option<PathBuf>,
    pub chapters: Vec<Chapter>,
    pub subtitles: Vec<Cue>,
    /// ISO 639-2 language of the subtitle track, e.g. "eng".
    pub subtitle_lang: String,
}

pub struct Mux;

struct Pipe {
    reader: Option<Retained<AVAssetReader>>,
    output: Option<Retained<AVAssetReaderTrackOutput>>,
    queue: std::collections::VecDeque<CFRetained<CMSampleBuffer>>,
    input: Retained<AVAssetWriterInput>,
    pending: Option<Box<dyn std::ops::Deref<Target = CMSampleBuffer>>>,
    done: bool,
}

fn nsstr(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn pts(sb: &CMSampleBuffer) -> f64 {
    let t = unsafe { sb.presentation_time_stamp() };
    t.value as f64 / t.timescale.max(1) as f64
}

fn item(id: &AVMetadataIdentifier, value: &NSString) -> Retained<AVMetadataItem> {
    unsafe {
        let it = AVMutableMetadataItem::new();
        it.setIdentifier(Some(id));
        it.setValue(Some(AsRef::<AnyObject>::as_ref(value)));
        it.setExtendedLanguageTag(Some(&nsstr("und")));
        Retained::into_super(it)
    }
}

fn metadata_items(m: &Meta) -> Result<Retained<NSArray<AVMetadataItem>>> {
    let mut v: Vec<Retained<AVMetadataItem>> = Vec::new();
    unsafe {
        v.push(item(
            AVMetadataIdentifieriTunesMetadataSongName.unwrap(),
            &nsstr(&m.title),
        ));
        v.push(item(
            AVMetadataIdentifieriTunesMetadataArtist.unwrap(),
            &nsstr(&m.artist),
        ));
        v.push(item(
            AVMetadataIdentifieriTunesMetadataDescription.unwrap(),
            &nsstr(&m.description),
        ));
        if let Some(c) = &m.created {
            v.push(item(
                AVMetadataIdentifieriTunesMetadataReleaseDate.unwrap(),
                &nsstr(c),
            ));
        }
        if let Some(u) = &m.url {
            v.push(item(
                AVMetadataIdentifieriTunesMetadataUserComment.unwrap(),
                &nsstr(u),
            ));
        }
        if let Some(p) = &m.artwork_jpeg {
            let bytes = std::fs::read(p).map_err(|e| Error(format!("artwork: {e}")))?;
            let data = NSData::with_bytes(&bytes);
            let it = AVMutableMetadataItem::new();
            it.setIdentifier(Some(AVMetadataIdentifieriTunesMetadataCoverArt.unwrap()));
            it.setValue(Some(AsRef::<AnyObject>::as_ref(&*data)));
            it.setDataType(Some(&nsstr("com.apple.metadata.datatype.JPEG")));
            it.setExtendedLanguageTag(Some(&nsstr("und")));
            v.push(Retained::into_super(it));
        }
    }
    Ok(NSArray::from_retained_slice(&v))
}

fn block_buffer(bytes: &[u8]) -> Result<CFRetained<CMBlockBuffer>> {
    // Copy into a CF-owned block so the sample outlives `bytes`.
    let mut out: *mut CMBlockBuffer = std::ptr::null_mut();
    let st = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            bytes.len(),
            None,
            std::ptr::null(),
            0,
            bytes.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::new(&mut out).unwrap(),
        )
    };
    if st != 0 || out.is_null() {
        return err(format!("CMBlockBufferCreate {st}"));
    }
    let bb = unsafe { CFRetained::from_raw(NonNull::new(out).unwrap()) };
    let st = unsafe {
        CMBlockBuffer::replace_data_bytes(
            NonNull::new(bytes.as_ptr() as *mut c_void).unwrap(),
            &bb,
            0,
            bytes.len(),
        )
    };
    if st != 0 {
        return err(format!("CMBlockBufferReplaceDataBytes {st}"));
    }
    Ok(bb)
}

fn text_sample(
    fd: &CMFormatDescription,
    text: &str,
    start: f64,
    dur: f64,
) -> Result<CFRetained<CMSampleBuffer>> {
    // tx3g samples carry a 16-bit length: clamp to 65535 bytes on a char boundary.
    let mut cut = text.len().min(u16::MAX as usize);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let t = &text.as_bytes()[..cut];
    let mut payload = Vec::with_capacity(t.len() + 2);
    payload.extend_from_slice(&(t.len() as u16).to_be_bytes());
    payload.extend_from_slice(t);
    let bb = block_buffer(&payload)?;
    let ts = 1000;
    let timing = CMSampleTimingInfo {
        duration: unsafe { CMTime::new((dur * ts as f64).round() as i64, ts) },
        presentationTimeStamp: unsafe { CMTime::new((start * ts as f64).round() as i64, ts) },
        decodeTimeStamp: CMTime {
            value: 0,
            timescale: 0,
            flags: CMTimeFlags(0),
            epoch: 0,
        },
    };
    let size = payload.len();
    let mut out: *mut CMSampleBuffer = std::ptr::null_mut();
    let st = unsafe {
        CMSampleBuffer::create(
            None,
            Some(&bb),
            true,
            None,
            std::ptr::null_mut(),
            Some(fd),
            1,
            1,
            &timing,
            1,
            &size,
            NonNull::new(&mut out).unwrap(),
        )
    };
    if st != 0 || out.is_null() {
        return err(format!("CMSampleBufferCreate {st}"));
    }
    Ok(unsafe { CFRetained::from_raw(NonNull::new(out).unwrap()) })
}

/// Chapter track format: tx3g samples under media type 'text'. A hand-built QuickTime 'text'
/// description is rejected (-12714) and a bare 'text' description fails at finish (-12712).
fn chapter_fd() -> Result<CFRetained<CMFormatDescription>> {
    tx3g_fd(kCMMediaType_Text)
}

fn text_fd_from(d: &mut [u8], mt: CMMediaType) -> Result<CFRetained<CMFormatDescription>> {
    let mut out: *const CMFormatDescription = std::ptr::null();
    let st = unsafe {
        CMTextFormatDescriptionCreateFromBigEndianTextDescriptionData(
            None,
            NonNull::new(d.as_mut_ptr()).unwrap(),
            d.len(),
            None,
            mt,
            NonNull::new(&mut out as *mut *const CMFormatDescription as *mut _).unwrap(),
        )
    };
    if st != 0 || out.is_null() {
        return err(format!("text format description {st}"));
    }
    Ok(unsafe { CFRetained::from_raw(NonNull::new(out as *mut _).unwrap()) })
}

/// Big-endian tx3g sample description (3GPP TS 26.245), white 12 pt Helvetica.
fn tx3g_fd(mt: CMMediaType) -> Result<CFRetained<CMFormatDescription>> {
    let mut d: Vec<u8> = Vec::new();
    d.extend_from_slice(&[0, 0, 0, 0]); // size, patched below
    d.extend_from_slice(b"tx3g");
    d.extend_from_slice(&[0; 6]);
    d.extend_from_slice(&1u16.to_be_bytes()); // data ref index
    d.extend_from_slice(&0u32.to_be_bytes()); // display flags
    d.push(1); // horizontal justification: centre
    d.push(0xFF); // vertical justification: bottom (-1)
    d.extend_from_slice(&[0, 0, 0, 0]); // background rgba
    d.extend_from_slice(&[0; 8]); // default text box
    d.extend_from_slice(&0u16.to_be_bytes()); // style: start char
    d.extend_from_slice(&0u16.to_be_bytes()); // end char
    d.extend_from_slice(&1u16.to_be_bytes()); // font id
    d.push(0); // face
    d.push(18); // size
    d.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // white
    // font table box
    let name = b"Helvetica";
    let ftab_len = 8 + 2 + 2 + 1 + name.len();
    d.extend_from_slice(&(ftab_len as u32).to_be_bytes());
    d.extend_from_slice(b"ftab");
    d.extend_from_slice(&1u16.to_be_bytes());
    d.extend_from_slice(&1u16.to_be_bytes());
    d.push(name.len() as u8);
    d.extend_from_slice(name);
    let n = d.len() as u32;
    d[..4].copy_from_slice(&n.to_be_bytes());
    text_fd_from(&mut d, mt)
}

fn first_track(
    path: &Path,
    media: &AVMediaType,
) -> Result<(Retained<AVURLAsset>, Retained<AVAssetTrack>)> {
    unsafe {
        let url = NSURL::fileURLWithPath(&nsstr(path.to_str().ok_or(Error("path".into()))?));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let tracks = asset.tracksWithMediaType(media);
        match tracks.firstObject() {
            Some(t) => Ok((asset, t)),
            None => err(format!("no {media:?} track in {}", path.display())),
        }
    }
}

fn pipe(path: &Path, media: &AVMediaType, writer: &AVAssetWriter) -> Result<Pipe> {
    let (asset, track) = first_track(path, media)?;
    unsafe {
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset)
            .map_err(|e| Error(format!("reader: {}", e.localizedDescription())))?;
        let output =
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, None);
        reader.addOutput(&output);
        let hint = track.formatDescriptions().firstObject();
        let hint: Option<CFRetained<CMFormatDescription>> = hint.map(|o| {
            // formatDescriptions are CF objects bridged as id: take a CF retain of the same
            // object and let `o` release its own reference when it drops (no leak).
            let p = Retained::as_ptr(&o) as *mut CMFormatDescription;
            CFRetained::retain(NonNull::new(p).unwrap())
        });
        let input =
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                media,
                None,
                hint.as_deref(),
            );
        input.setExpectsMediaDataInRealTime(false);
        if !writer.canAddInput(&input) {
            return err(format!("writer rejects input for {}", path.display()));
        }
        writer.addInput(&input);
        if !reader.startReading() {
            return err(format!("startReading: {:?}", reader.error()));
        }
        Ok(Pipe {
            reader: Some(reader),
            output: Some(output),
            queue: Default::default(),
            input,
            pending: None,
            done: false,
        })
    }
}

impl Mux {
    /// Join `video` (optional: None = audio only, writes .m4a) and `audio` into `meta.output`.
    /// Writes to a temporary file next to `meta.output` and renames it into place only on
    /// success, so a failed join never leaves a half-written file or destroys an existing one.
    pub fn join(video: Option<&Path>, audio: &Path, meta: &Meta) -> Result<PathBuf> {
        let mut tmp_name = meta.output.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".mica-part");
        let tmp = meta.output.with_file_name(tmp_name);
        let _ = std::fs::remove_file(&tmp);
        let mut m = meta.clone();
        m.output = tmp.clone();
        match autoreleasepool(|_| Self::join_inner(video, audio, &m)) {
            Ok(_) => {
                std::fs::rename(&tmp, &meta.output).map_err(|e| Error(format!("rename: {e}")))?;
                Ok(meta.output.clone())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    fn join_inner(video: Option<&Path>, audio: &Path, meta: &Meta) -> Result<PathBuf> {
        unsafe {
            let ftype = match (video.is_some(), meta.container) {
                (false, _) => AVFileTypeAppleM4A,
                (true, Container::Mp4) => AVFileTypeMPEG4,
                (true, Container::M4v) => AVFileTypeAppleM4V,
                (true, Container::Mov) => AVFileTypeQuickTimeMovie,
            };
            let url = NSURL::fileURLWithPath(&nsstr(
                meta.output.to_str().ok_or(Error("out path".into()))?,
            ));
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, ftype.unwrap())
                .map_err(|e| Error(format!("writer: {}", e.localizedDescription())))?;
            writer.setMetadata(&*metadata_items(meta)?);

            let mut pipes: Vec<Pipe> = Vec::new();
            if let Some(v) = video {
                pipes.push(pipe(v, AVMediaTypeVideo.unwrap(), &writer)?);
            }
            pipes.push(pipe(audio, AVMediaTypeAudio.unwrap(), &writer)?);

            // Chapter track (QuickTime text track + chapter-list association to the first track).
            let mut aux: Vec<(
                Retained<AVAssetWriterInput>,
                Vec<CFRetained<CMSampleBuffer>>,
            )> = Vec::new();
            let total = {
                // audio duration: fragmented DASH video reports a doubled asset duration
                let r = pipes
                    .last()
                    .and_then(|p| p.reader.as_ref())
                    .unwrap()
                    .asset()
                    .duration();
                r.value as f64 / r.timescale.max(1) as f64
            };
            if !meta.chapters.is_empty() {
                let fd = chapter_fd()?;
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                    AVMediaTypeText.unwrap(),
                    None,
                    Some(&fd),
                );
                input.setMarksOutputTrackAsEnabled(false);
                if !writer.canAddInput(&input) {
                    return err("writer rejects chapter text track");
                }
                writer.addInput(&input);
                let owner = &pipes[0].input;
                if !owner.canAddTrackAssociationWithTrackOfInput_type(
                    &input,
                    AVTrackAssociationTypeChapterList,
                ) {
                    return err("container rejects chapter-list track association");
                }
                owner.addTrackAssociationWithTrackOfInput_type(
                    &input,
                    AVTrackAssociationTypeChapterList,
                );
                let mut chapters: Vec<&Chapter> = meta
                    .chapters
                    .iter()
                    .filter(|c| c.start >= 0.0 && c.start < total)
                    .collect();
                chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
                chapters.dedup_by(|b, a| (b.start - a.start).abs() < 0.001);
                let mut samples = Vec::new();
                for (i, c) in chapters.iter().enumerate() {
                    let end = chapters.get(i + 1).map_or(total, |n| n.start);
                    samples.push(text_sample(
                        &fd,
                        &c.title,
                        c.start,
                        (end - c.start).max(0.001),
                    )?);
                }
                aux.push((input, samples));
            }
            if !meta.subtitles.is_empty() {
                let fd = tx3g_fd(kCMMediaType_Subtitle)?;
                let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                    AVMediaTypeSubtitle.unwrap(),
                    None,
                    Some(&fd),
                );
                input.setExtendedLanguageTag(Some(&nsstr(&meta.subtitle_lang)));
                if !writer.canAddInput(&input) {
                    return err("writer rejects tx3g subtitle track");
                }
                writer.addInput(&input);
                let mut samples = Vec::new();
                // Samples must be in time order without overlap: YouTube's rolling captions
                // overlap, so each cue starts no earlier than the previous one ended.
                let mut cues = meta.subtitles.clone();
                cues.sort_by(|a, b| a.start.total_cmp(&b.start));
                let mut t = 0.0;
                for c in &cues {
                    let start = c.start.max(t);
                    let end = c.end.min(total);
                    if end - start < 0.001 {
                        continue;
                    }
                    if start > t {
                        samples.push(text_sample(&fd, "", t, start - t)?);
                    }
                    samples.push(text_sample(&fd, &c.text, start, end - start)?);
                    t = end;
                }
                aux.push((input, samples));
            }

            if !writer.startWriting() {
                return err(format!("startWriting: {:?}", writer.error()));
            }
            writer.startSessionAtSourceTime(CMTime::new(0, 1000));

            for (input, samples) in aux {
                pipes.push(Pipe {
                    reader: None,
                    output: None,
                    queue: samples.into(),
                    input,
                    pending: None,
                    done: false,
                });
            }

            // Interleave by presentation time so the writer never has to buffer one side.
            while pipes.iter().any(|p| !p.done) {
                let mut best: Option<(usize, f64)> = None;
                for (i, p) in pipes.iter_mut().enumerate() {
                    if p.done {
                        continue;
                    }
                    if p.pending.is_none() {
                        let next: Option<Box<dyn std::ops::Deref<Target = CMSampleBuffer>>> =
                            if let Some(s) = p.queue.pop_front() {
                                Some(Box::new(s))
                            } else {
                                p.output
                                    .as_ref()
                                    .and_then(|o| {
                                        loop {
                                            match o.copyNextSampleBuffer() {
                                                // marker buffers (no samples) carry edit-list info and a bogus end time
                                                Some(s) if s.num_samples() == 0 => continue,
                                                r => break r,
                                            }
                                        }
                                    })
                                    .map(|s| Box::new(s) as _)
                            };
                        match next {
                            Some(s) => p.pending = Some(s),
                            None => {
                                p.input.markAsFinished();
                                p.done = true;
                                continue;
                            }
                        }
                    }
                    if !p.input.isReadyForMoreMediaData() {
                        continue;
                    }
                    let t = pts(p.pending.as_ref().unwrap());
                    if best.is_none_or(|(_, bt)| t < bt) {
                        best = Some((i, t));
                    }
                }
                match best {
                    Some((i, _)) => {
                        let s = pipes[i].pending.take().unwrap();
                        if !pipes[i].input.appendSampleBuffer(&s) {
                            return err(format!("append: {:?}", writer.error()));
                        }
                    }
                    None => std::thread::sleep(Duration::from_micros(500)),
                }
            }

            writer.endSessionAtSourceTime(CMTime::new((total * 1000.0).round() as i64, 1000));
            let (tx, rx) = mpsc::channel();
            let blk = RcBlock::new(move || {
                let _ = tx.send(());
            });
            writer.finishWritingWithCompletionHandler(&blk);
            let _ = rx.recv();
            if writer.status() != AVAssetWriterStatus::Completed {
                return err(format!(
                    "finishWriting: {}",
                    writer
                        .error()
                        .map(|e| e.userInfo().description().to_string())
                        .unwrap_or_default()
                ));
            }
            for p in &pipes {
                if let Some(r) = &p.reader
                    && r.status() == AVAssetReaderStatus::Failed
                {
                    return err(format!("reader failed: {:?}", r.error()));
                }
            }
        }
        Ok(meta.output.clone())
    }
}

/// Parse WebVTT (YouTube style) into cues. Strips tags like <c> and <00:00:01.000>.
pub fn parse_vtt(src: &str) -> Vec<Cue> {
    fn ts(s: &str) -> Option<f64> {
        let parts: Vec<&str> = s.trim().split(':').collect();
        let (h, m, sec) = match parts.as_slice() {
            [m, s] => (0.0, m.parse::<f64>().ok()?, s),
            [h, m, s] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, s),
            _ => return None,
        };
        Some(h * 3600.0 + m * 60.0 + sec.replace(',', ".").parse::<f64>().ok()?)
    }
    fn strip(l: &str) -> String {
        let mut o = String::new();
        let mut in_tag = false;
        for ch in l.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => o.push(c),
                _ => {}
            }
        }
        o
    }
    let mut cues = Vec::new();
    let mut lines = src.lines().peekable();
    while let Some(l) = lines.next() {
        if let Some((a, b)) = l.split_once("-->") {
            let (Some(s), Some(e)) = (ts(a), ts(b.split_whitespace().next().unwrap_or(""))) else {
                continue;
            };
            let mut text = Vec::new();
            while let Some(t) = lines.peek() {
                if t.trim().is_empty() {
                    break;
                }
                text.push(strip(lines.next().unwrap()));
            }
            cues.push(Cue {
                start: s,
                end: e,
                text: text.join("\n"),
            });
        }
    }
    cues
}

pub fn write_srt(cues: &[Cue], path: &Path) -> std::io::Result<()> {
    fn t(x: f64) -> String {
        let ms = (x * 1000.0).round() as u64;
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    }
    let mut s = String::new();
    for (i, c) in cues.iter().enumerate() {
        s += &format!("{}\n{} --> {}\n{}\n\n", i + 1, t(c.start), t(c.end), c.text);
    }
    std::fs::write(path, s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_text_is_clamped() {
        let fd = tx3g_fd(kCMMediaType_Subtitle).unwrap();
        let long = "é".repeat(40_000); // 80 000 bytes
        let sb = text_sample(&fd, &long, 0.0, 1.0).unwrap();
        assert!(unsafe { sb.total_sample_size() } <= 65_537);
    }

    #[test]
    fn vtt_roundtrip() {
        let c = parse_vtt(
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.500 align:start\nhi <c>there</c>\n\n01:00.000 --> 01:01.000\nx\n",
        );
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "hi there");
        assert!((c[1].start - 60.0).abs() < 1e-9);
    }
}
