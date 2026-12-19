//! Join a video-only and an audio-only file (passthrough, no re-encode) into one `.mp4` /
//! `.m4v` / `.m4a` with metadata, chapters and subtitles, using `AVAssetReader` ->
//! `AVAssetWriter`. See docs/spikes/spike4.md.
//!
//! [`Mux::join`] blocks for as long as the join takes (seconds to minutes): call it from
//! `tokio::task::spawn_blocking` or a dedicated thread, never from an async task or the
//! main thread.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_av_foundation::*;
use objc2_core_foundation::CFRetained;
use objc2_core_media::*;
use objc2_foundation::{NSArray, NSData, NSError, NSString, NSURL};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Reading an input file failed.
    #[error("source: {0}")]
    Source(String),
    /// AVAssetWriter failed.
    #[error("writer: {0}")]
    Writer(String),
    /// The writer or container refused an input or a track association.
    #[error("rejected: {0}")]
    Rejected(&'static str),
    #[error("no progress for {0:?}")]
    Timeout(Duration),
    /// Bad input: invalid duration, non-UTF-8 path, oversized subtitles…
    #[error("invalid: {0}")]
    Invalid(String),
    /// A weak-linked AVFoundation constant is missing on this macOS.
    #[error("missing system symbol {0}")]
    Unavailable(&'static str),
    /// A CoreMedia call returned an error status.
    #[error("{0} failed with status {1}")]
    CoreMedia(&'static str, i32),
}

pub type Result<T> = std::result::Result<T, Error>;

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
}

#[derive(Clone, Debug)]
pub struct Meta {
    /// Destination file. Callers must build it from a directory they chose plus a name
    /// from [`safe_file_name`]; the path is used as given.
    pub output: PathBuf,
    pub container: Container,
    pub title: String,
    pub artist: String,
    pub description: String,
    /// ISO 8601, e.g. 2008-10-10T00:00:00Z
    pub created: Option<String>,
    pub url: Option<String>,
    /// JPEG cover (≤ 2 MB); anything else is skipped with [`Warning::ArtworkSkipped`].
    pub artwork_jpeg: Option<PathBuf>,
    pub chapters: Vec<Chapter>,
    pub subtitles: Vec<Cue>,
    /// ISO 639-2 language of the subtitle track, e.g. "eng".
    pub subtitle_lang: String,
}

/// Something left out of a save that still succeeded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    ArtworkSkipped(&'static str),
}

#[derive(Clone, Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub warnings: Vec<Warning>,
}

pub struct Mux;

/// A sample from a reader (objc-retained) or one built here (CF-retained).
type Sample = Box<dyn std::ops::Deref<Target = CMSampleBuffer>>;

struct Pipe {
    reader: Option<Retained<AVAssetReader>>,
    output: Option<Retained<AVAssetReaderTrackOutput>>,
    queue: VecDeque<CFRetained<CMSampleBuffer>>,
    input: Retained<AVAssetWriterInput>,
    pending: Option<Sample>,
    done: bool,
    /// Asset duration, or the track's when the asset's is not usable.
    duration: Option<f64>,
}

/// On any early return after the readers and writer exist: cancel them, so AVFoundation
/// stops its threads and releases the partial file.
struct Cancel {
    writer: Retained<AVAssetWriter>,
    readers: Vec<Retained<AVAssetReader>>,
    done: bool,
}

impl Drop for Cancel {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        for r in &self.readers {
            // SAFETY: `r` is a live reader; cancelReading is valid in any state.
            unsafe { r.cancelReading() };
        }
        // SAFETY: `writer` is live; cancelWriting is only valid while writing.
        unsafe {
            if self.writer.status() == AVAssetWriterStatus::Writing {
                self.writer.cancelWriting();
                #[cfg(test)]
                CANCELS.with(|c| c.set(c.get() + 1));
            }
        }
    }
}

// Test hooks: inject an append failure and count cancellations (per thread).
#[cfg(test)]
thread_local! {
    static FAIL_APPEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CANCELS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const STALL: Duration = Duration::from_secs(30);
const IDLE_MIN: Duration = Duration::from_micros(100);
const IDLE_MAX: Duration = Duration::from_millis(5);
const FINISH_TIMEOUT: Duration = Duration::from_secs(120);
const ARTWORK_MAX: u64 = 2 * 1024 * 1024;
pub const VTT_MAX_BYTES: usize = 5 * 1024 * 1024;
pub const VTT_MAX_CUES: usize = 20_000;
pub const CUE_MAX_CHARS: usize = 1_000;

/// A weak-linked AVFoundation constant, or a typed error when this macOS lacks it.
fn sym<T: ?Sized>(s: Option<&'static T>, name: &'static str) -> Result<&'static T> {
    s.ok_or(Error::Unavailable(name))
}

fn nsstr(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn ns_err(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

fn cm(s: f64) -> CMTime {
    // SAFETY: CMTimeMake only builds a struct.
    unsafe { CMTime::new((s * 1000.0).round() as i64, 1000) }
}

/// Seconds of a valid, finite CMTime with a positive timescale.
fn time_s(t: CMTime) -> Option<f64> {
    let bad =
        CMTimeFlags::PositiveInfinity | CMTimeFlags::NegativeInfinity | CMTimeFlags::Indefinite;
    let ok = t.flags.contains(CMTimeFlags::Valid) && !t.flags.intersects(bad) && t.timescale > 0;
    let s = t.value as f64 / t.timescale as f64;
    (ok && s.is_finite()).then_some(s)
}

/// Like [`time_s`], and the duration must be positive.
fn duration_s(t: CMTime) -> Option<f64> {
    time_s(t).filter(|s| *s > 0.0)
}

fn pts(sb: &CMSampleBuffer) -> f64 {
    // SAFETY: `sb` is a valid sample buffer.
    time_s(unsafe { sb.presentation_time_stamp() }).unwrap_or(f64::INFINITY)
}

fn item<T: AsRef<AnyObject> + ?Sized>(
    id: &AVMetadataIdentifier,
    value: &T,
) -> Retained<AVMetadataItem> {
    // SAFETY: a fresh mutable item, configured with live objects before it is shared.
    unsafe {
        let it = AVMutableMetadataItem::new();
        it.setIdentifier(Some(id));
        it.setValue(Some(value.as_ref()));
        it.setExtendedLanguageTag(Some(&nsstr("und")));
        Retained::into_super(it)
    }
}

/// The cover bytes, or why they were skipped: must be a JPEG (FF D8 FF) of at most 2 MB.
fn artwork(p: &Path) -> std::result::Result<Vec<u8>, &'static str> {
    let len = std::fs::metadata(p).map_err(|_| "unreadable")?.len();
    if len > ARTWORK_MAX {
        return Err("larger than 2 MB");
    }
    let b = std::fs::read(p).map_err(|_| "unreadable")?;
    if b.len() as u64 > ARTWORK_MAX {
        return Err("larger than 2 MB");
    }
    if !b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err("not a JPEG");
    }
    Ok(b)
}

fn metadata_items(
    m: &Meta,
    warnings: &mut Vec<Warning>,
) -> Result<Retained<NSArray<AVMetadataItem>>> {
    // SAFETY (all `unsafe` reads below): weak-linked extern statics, read once; `sym`
    // turns a missing symbol into an error.
    let mut v: Vec<Retained<AVMetadataItem>> = Vec::new();
    if !m.title.is_empty() {
        v.push(item(
            sym(
                unsafe { AVMetadataIdentifieriTunesMetadataSongName },
                "SongName",
            )?,
            &*nsstr(&m.title),
        ));
    }
    if !m.artist.is_empty() {
        v.push(item(
            sym(
                unsafe { AVMetadataIdentifieriTunesMetadataArtist },
                "Artist",
            )?,
            &*nsstr(&m.artist),
        ));
    }
    if !m.description.is_empty() {
        v.push(item(
            sym(
                unsafe { AVMetadataIdentifieriTunesMetadataDescription },
                "Description",
            )?,
            &*nsstr(&m.description),
        ));
    }
    if let Some(c) = &m.created {
        let id = sym(
            unsafe { AVMetadataIdentifieriTunesMetadataReleaseDate },
            "ReleaseDate",
        )?;
        v.push(item(id, &*nsstr(c)));
    }
    if let Some(u) = &m.url {
        let id = sym(
            unsafe { AVMetadataIdentifieriTunesMetadataUserComment },
            "UserComment",
        )?;
        v.push(item(id, &*nsstr(u)));
    }
    if let Some(p) = &m.artwork_jpeg {
        match artwork(p) {
            Ok(bytes) => {
                let id = sym(
                    unsafe { AVMetadataIdentifieriTunesMetadataCoverArt },
                    "CoverArt",
                )?;
                let data = NSData::with_bytes(&bytes);
                // SAFETY: a fresh mutable item, configured before it is shared.
                unsafe {
                    let it = AVMutableMetadataItem::new();
                    it.setIdentifier(Some(id));
                    it.setValue(Some(AsRef::<AnyObject>::as_ref(&*data)));
                    it.setDataType(Some(&nsstr("com.apple.metadata.datatype.JPEG")));
                    it.setExtendedLanguageTag(Some(&nsstr("und")));
                    v.push(Retained::into_super(it));
                }
            }
            Err(why) => warnings.push(Warning::ArtworkSkipped(why)),
        }
    }
    Ok(NSArray::from_retained_slice(&v))
}

fn block_buffer(bytes: &[u8]) -> Result<CFRetained<CMBlockBuffer>> {
    // Copy into a CF-owned block so the sample outlives `bytes`.
    let mut out: *mut CMBlockBuffer = std::ptr::null_mut();
    // SAFETY: `out` is a valid out-pointer; a null block + allocator asks CoreMedia to
    // allocate `bytes.len()` bytes itself.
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
            NonNull::from(&mut out),
        )
    };
    let out = NonNull::new(out).filter(|_| st == 0);
    let out = out.ok_or(Error::CoreMedia("CMBlockBufferCreateWithMemoryBlock", st))?;
    // SAFETY: CoreMedia returned a +1 block buffer we now own.
    let bb = unsafe { CFRetained::from_raw(out) };
    // SAFETY: copies `bytes.len()` bytes from a live slice into the block allocated above
    // with exactly that size.
    let st = unsafe {
        CMBlockBuffer::replace_data_bytes(
            NonNull::from(bytes).cast::<c_void>(),
            &bb,
            0,
            bytes.len(),
        )
    };
    if st != 0 {
        return Err(Error::CoreMedia("CMBlockBufferReplaceDataBytes", st));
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
    let timing = CMSampleTimingInfo {
        duration: cm(dur),
        presentationTimeStamp: cm(start),
        decodeTimeStamp: CMTime {
            value: 0,
            timescale: 0,
            flags: CMTimeFlags(0),
            epoch: 0,
        },
    };
    let size = payload.len();
    let mut out: *mut CMSampleBuffer = std::ptr::null_mut();
    // SAFETY: all pointers refer to live locals (one timing entry, one size entry, as
    // the counts say); `out` is a valid out-pointer.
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
            NonNull::from(&mut out),
        )
    };
    let out = NonNull::new(out).filter(|_| st == 0);
    let out = out.ok_or(Error::CoreMedia("CMSampleBufferCreate", st))?;
    // SAFETY: CoreMedia returned a +1 sample buffer we now own.
    Ok(unsafe { CFRetained::from_raw(out) })
}

fn text_fd_from(d: &mut [u8], mt: CMMediaType) -> Result<CFRetained<CMFormatDescription>> {
    let mut out: *const CMFormatDescription = std::ptr::null();
    // SAFETY: `d` is a live buffer of `d.len()` bytes; `out` is a valid out-pointer.
    let st = unsafe {
        CMTextFormatDescriptionCreateFromBigEndianTextDescriptionData(
            None,
            NonNull::from(&mut *d).cast::<u8>(),
            d.len(),
            None,
            mt,
            NonNull::from(&mut out).cast(),
        )
    };
    let out = NonNull::new(out as *mut CMFormatDescription).filter(|_| st == 0);
    let out = out.ok_or(Error::CoreMedia("CMTextFormatDescriptionCreate", st))?;
    // SAFETY: CoreMedia returned a +1 format description we now own.
    Ok(unsafe { CFRetained::from_raw(out) })
}

/// Big-endian tx3g sample description (3GPP TS 26.245), white 18 pt Helvetica.
/// Chapters use it under media type 'text': a hand-built QuickTime 'text' description is
/// rejected (-12714) and a bare 'text' description fails at finish (-12712).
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

/// One text sample, in session time.
#[derive(Debug, PartialEq)]
struct Timed<'a> {
    text: &'a str,
    start: f64,
    dur: f64,
}

/// Chapter samples: sorted, deduplicated, each lasting until the next, shifted by `t0`
/// (the first media sample's time) and clipped to `end`.
fn chapter_plan(chapters: &[Chapter], t0: f64, end: f64) -> Vec<Timed<'_>> {
    let mut cs: Vec<&Chapter> = chapters
        .iter()
        .filter(|c| c.start.is_finite() && c.start >= 0.0 && t0 + c.start < end)
        .collect();
    cs.sort_by(|a, b| a.start.total_cmp(&b.start));
    cs.dedup_by(|b, a| (b.start - a.start).abs() < 0.001);
    (0..cs.len())
        .map(|i| {
            let start = t0 + cs[i].start;
            let next = cs.get(i + 1).map_or(end, |n| t0 + n.start);
            Timed {
                text: &cs[i].title,
                start,
                dur: (next - start).max(0.001),
            }
        })
        .collect()
}

/// Subtitle samples in time order without overlap (YouTube's rolling captions overlap,
/// so each cue starts no earlier than the previous one ended), empty samples in the
/// gaps, shifted by `t0` and clipped to `end`.
fn subtitle_plan(cues: &[Cue], t0: f64, end: f64) -> Vec<Timed<'_>> {
    let mut cs: Vec<&Cue> = cues
        .iter()
        .filter(|c| c.start.is_finite() && c.end.is_finite())
        .collect();
    cs.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out = vec![];
    let mut t = t0;
    for c in cs {
        let start = (t0 + c.start).max(t);
        let stop = (t0 + c.end).min(end);
        if stop - start < 0.001 {
            continue;
        }
        if start > t {
            out.push(Timed {
                text: "",
                start: t,
                dur: start - t,
            });
        }
        out.push(Timed {
            text: &c.text,
            start,
            dur: stop - start,
        });
        t = stop;
    }
    out
}

fn file_url(p: &Path) -> Result<Retained<NSURL>> {
    let s = p
        .to_str()
        .ok_or_else(|| Error::Invalid("path is not UTF-8".into()))?;
    Ok(NSURL::fileURLWithPath(&nsstr(s)))
}

fn first_track(
    path: &Path,
    media: &AVMediaType,
) -> Result<(Retained<AVURLAsset>, Retained<AVAssetTrack>)> {
    let url = file_url(path)?;
    // SAFETY: `url` is a valid file URL; the asset and track are used on this thread.
    let (asset, first) = unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated)]
        let first = asset.tracksWithMediaType(media).firstObject();
        (asset, first)
    };
    match first {
        Some(t) => Ok((asset, t)),
        None => Err(Error::Source(format!(
            "no {media} track in {}",
            path.display()
        ))),
    }
}

fn pipe(path: &Path, media: &AVMediaType, writer: &AVAssetWriter) -> Result<Pipe> {
    let (asset, track) = first_track(path, media)?;
    // SAFETY: asset and track are live; durations are plain structs.
    let duration =
        unsafe { duration_s(asset.duration()).or_else(|| duration_s(track.timeRange().duration)) };
    // SAFETY: creating a reader for a live asset.
    let reader = unsafe { AVAssetReader::assetReaderWithAsset_error(&asset) }
        .map_err(|e| Error::Source(ns_err(&e)))?;
    // SAFETY: passthrough output (nil settings) for a track of the reader's asset.
    let output = unsafe {
        let o =
            AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, None);
        reader.addOutput(&o);
        o
    };
    // formatDescriptions are CF objects bridged as id: take a CF retain of the same
    // object and let the Retained release its own reference when it drops (no leak).
    // SAFETY: the array element is a CMFormatDescription (documented element type), so
    // retaining its pointer as one is sound.
    let hint: Option<CFRetained<CMFormatDescription>> = unsafe {
        track.formatDescriptions().firstObject().and_then(|o| {
            NonNull::new(Retained::as_ptr(&o) as *mut CMFormatDescription)
                .map(|p| CFRetained::retain(p))
        })
    };
    // SAFETY: passthrough input (nil settings) with a valid format hint; the writer has not
    // started, so inputs may still be added.
    let input = unsafe {
        let input =
            AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                media,
                None,
                hint.as_deref(),
            );
        input.setExpectsMediaDataInRealTime(false);
        if !writer.canAddInput(&input) {
            return Err(Error::Rejected("writer rejects a media input"));
        }
        writer.addInput(&input);
        input
    };
    // SAFETY: the reader has its output and has not started.
    if !unsafe { reader.startReading() } {
        // SAFETY: reading the error of a live reader.
        let why = unsafe { reader.error() }
            .map(|e| ns_err(&e))
            .unwrap_or_default();
        return Err(Error::Source(format!("startReading: {why}")));
    }
    Ok(Pipe {
        reader: Some(reader),
        output: Some(output),
        queue: Default::default(),
        input,
        pending: None,
        done: false,
        duration,
    })
}

/// Next sample of a pipe: queued text samples first, then the reader. `None` at the end;
/// an error if the reader failed rather than finished.
fn next_sample(p: &mut Pipe) -> Result<Option<Sample>> {
    if let Some(s) = p.queue.pop_front() {
        return Ok(Some(Box::new(s)));
    }
    let Some(o) = &p.output else {
        return Ok(None);
    };
    loop {
        // SAFETY: the output belongs to a reader that is reading.
        match unsafe { o.copyNextSampleBuffer() } {
            // Marker buffers (no samples) carry edit-list info and a bogus end time.
            // SAFETY: `s` is a valid sample buffer.
            Some(s) if unsafe { s.num_samples() } == 0 => continue,
            Some(s) => return Ok(Some(Box::new(s))),
            None => {
                if let Some(r) = &p.reader
                    // SAFETY: status/error of a live reader.
                    && unsafe { r.status() } == AVAssetReaderStatus::Failed
                {
                    let why = unsafe { r.error() }.map(|e| ns_err(&e)).unwrap_or_default();
                    return Err(Error::Source(why));
                }
                return Ok(None);
            }
        }
    }
}

/// One interleave step: append the earliest pending sample whose input is ready. Returns
/// whether anything happened (a sample appended or a pipe finished).
fn step(pipes: &mut [Pipe], writer: &AVAssetWriter) -> Result<bool> {
    let mut progressed = false;
    let mut best: Option<(usize, f64)> = None;
    for (i, p) in pipes.iter_mut().enumerate() {
        if p.done {
            continue;
        }
        if p.pending.is_none() {
            match next_sample(p)? {
                Some(s) => p.pending = Some(s),
                None => {
                    // SAFETY: a live input of a writer that is writing.
                    unsafe { p.input.markAsFinished() };
                    p.done = true;
                    progressed = true;
                    continue;
                }
            }
        }
        // SAFETY: a live input of a writer that is writing.
        if !unsafe { p.input.isReadyForMoreMediaData() } {
            continue;
        }
        let t = p.pending.as_deref().map_or(f64::INFINITY, |s| pts(s));
        if best.is_none_or(|(_, bt)| t < bt) {
            best = Some((i, t));
        }
    }
    if let Some((i, _)) = best
        && let Some(s) = pipes[i].pending.take()
    {
        #[cfg(test)]
        if FAIL_APPEND.with(|f| f.get()) {
            return Err(Error::Writer("injected append failure".into()));
        }
        // SAFETY: the input is ready and `s` is a valid sample of its media type.
        if !unsafe { pipes[i].input.appendSampleBuffer(&s) } {
            // SAFETY: error of a live writer.
            let why = unsafe { writer.error() }
                .map(|e| ns_err(&e))
                .unwrap_or_default();
            return Err(Error::Writer(format!("append: {why}")));
        }
        progressed = true;
    }
    Ok(progressed)
}

impl Mux {
    /// Join `video` (optional: None = audio only, writes .m4a) and `audio` into
    /// `meta.output`.
    ///
    /// Blocking: run it with `spawn_blocking` or on a background thread.
    ///
    /// Writes to a hidden temporary file with an unpredictable name next to `meta.output`
    /// and renames it into place only on success, so a failed join never leaves a
    /// half-written file or destroys an existing one. `meta.output` must already be
    /// sanitised by the caller (a chosen directory + [`safe_file_name`]).
    pub fn join(video: Option<&Path>, audio: &Path, meta: &Meta) -> Result<Saved> {
        let tmp = temp_path(&meta.output)?;
        let mut m = meta.clone();
        m.output = tmp.clone();
        let res = autoreleasepool(|_| Self::join_inner(video, audio, &m));
        let res = res.and_then(|w| {
            std::fs::rename(&tmp, &meta.output)?;
            Ok(w)
        });
        match res {
            Ok(warnings) => Ok(Saved {
                path: meta.output.clone(),
                warnings,
            }),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    fn join_inner(video: Option<&Path>, audio: &Path, meta: &Meta) -> Result<Vec<Warning>> {
        let mut warnings = vec![];
        // SAFETY (the three reads): weak-linked extern statics, checked by `sym`.
        let ftype = match (video.is_some(), meta.container) {
            (false, _) => sym(unsafe { AVFileTypeAppleM4A }, "AVFileTypeAppleM4A")?,
            (true, Container::Mp4) => sym(unsafe { AVFileTypeMPEG4 }, "AVFileTypeMPEG4")?,
            (true, Container::M4v) => sym(unsafe { AVFileTypeAppleM4V }, "AVFileTypeAppleM4V")?,
        };
        let url = file_url(&meta.output)?;
        // SAFETY: valid file URL and file type; the writer stays on this thread.
        let writer = unsafe { AVAssetWriter::assetWriterWithURL_fileType_error(&url, ftype) }
            .map_err(|e| Error::Writer(ns_err(&e)))?;
        let items = metadata_items(meta, &mut warnings)?;
        // SAFETY: the writer has not started; metadata may be set.
        unsafe { writer.setMetadata(&items) };
        let mut guard = Cancel {
            writer: writer.clone(),
            readers: vec![],
            done: false,
        };

        let mut pipes: Vec<Pipe> = Vec::new();
        if let Some(v) = video {
            // SAFETY: weak-linked extern static, checked by `sym`.
            let mt = sym(unsafe { AVMediaTypeVideo }, "AVMediaTypeVideo")?;
            pipes.push(pipe(v, mt, &writer)?);
        }
        // SAFETY: weak-linked extern static, checked by `sym`.
        let mt = sym(unsafe { AVMediaTypeAudio }, "AVMediaTypeAudio")?;
        pipes.push(pipe(audio, mt, &writer)?);
        guard.readers = pipes.iter().filter_map(|p| p.reader.clone()).collect();

        // Audio duration: fragmented DASH video reports a doubled asset duration. An
        // unusable duration fails the save instead of writing a truncated file.
        let end = pipes
            .last()
            .and_then(|p| p.duration)
            .ok_or_else(|| Error::Invalid("audio has no valid duration".into()))?;

        // The session starts at the first media sample, so chapters and subtitles
        // (relative to the start of the content) line up with a non-zero start.
        let mut t0: Option<(f64, CMTime)> = None;
        for p in &mut pipes {
            let s = next_sample(p)?.ok_or_else(|| Error::Source("input has no samples".into()))?;
            // SAFETY: `s` is a valid sample buffer.
            let t = unsafe { s.presentation_time_stamp() };
            if let Some(ts) = time_s(t)
                && t0.is_none_or(|(b, _)| ts < b)
            {
                t0 = Some((ts, t));
            }
            p.pending = Some(s);
        }
        let (t0, t0_cm) = t0.ok_or_else(|| Error::Source("no valid start time".into()))?;
        if t0 >= end {
            return Err(Error::Invalid("media starts after it ends".into()));
        }

        let mut aux: Vec<(
            Retained<AVAssetWriterInput>,
            Vec<CFRetained<CMSampleBuffer>>,
        )> = Vec::new();
        let chap_plan = chapter_plan(&meta.chapters, t0, end);
        if !chap_plan.is_empty() {
            let fd = tx3g_fd(kCMMediaType_Text)?;
            // SAFETY: reads of AVFoundation extern statics; the weak-linked one is checked by `sym`.
            let (text, chap) = unsafe {
                (
                    sym(AVMediaTypeText, "AVMediaTypeText")?,
                    AVTrackAssociationTypeChapterList,
                )
            };
            // SAFETY: a text input with a valid tx3g hint; the writer has not started, and
            // the association is checked with canAdd before it is added.
            unsafe {
                let input =
                    AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                        text,
                        None,
                        Some(&fd),
                    );
                input.setMarksOutputTrackAsEnabled(false);
                if !writer.canAddInput(&input) {
                    return Err(Error::Rejected("writer rejects the chapter text track"));
                }
                writer.addInput(&input);
                let owner = &pipes[0].input;
                if !owner.canAddTrackAssociationWithTrackOfInput_type(&input, chap) {
                    return Err(Error::Rejected(
                        "container rejects the chapter-list association",
                    ));
                }
                owner.addTrackAssociationWithTrackOfInput_type(&input, chap);
                let samples = chap_plan
                    .iter()
                    .map(|c| text_sample(&fd, c.text, c.start, c.dur))
                    .collect::<Result<_>>()?;
                aux.push((input, samples));
            }
        }
        let sub_plan = subtitle_plan(&meta.subtitles, t0, end);
        if !sub_plan.is_empty() {
            let fd = tx3g_fd(kCMMediaType_Subtitle)?;
            // SAFETY: weak-linked extern static, checked by `sym`.
            let sub = sym(unsafe { AVMediaTypeSubtitle }, "AVMediaTypeSubtitle")?;
            // SAFETY: a subtitle input with a valid tx3g hint; the writer has not started.
            unsafe {
                let input =
                    AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings_sourceFormatHint(
                        sub,
                        None,
                        Some(&fd),
                    );
                input.setExtendedLanguageTag(Some(&nsstr(&meta.subtitle_lang)));
                if !writer.canAddInput(&input) {
                    return Err(Error::Rejected("writer rejects the tx3g subtitle track"));
                }
                writer.addInput(&input);
                let samples = sub_plan
                    .iter()
                    .map(|c| text_sample(&fd, c.text, c.start, c.dur))
                    .collect::<Result<_>>()?;
                aux.push((input, samples));
            }
        }

        // SAFETY: all inputs are added; start once, then open the session at the first
        // sample's own time (not rounded) so no sample falls before it.
        unsafe {
            if !writer.startWriting() {
                let why = writer.error().map(|e| ns_err(&e)).unwrap_or_default();
                return Err(Error::Writer(format!("startWriting: {why}")));
            }
            writer.startSessionAtSourceTime(t0_cm);
        }

        for (input, samples) in aux {
            pipes.push(Pipe {
                reader: None,
                output: None,
                queue: samples.into(),
                input,
                pending: None,
                done: false,
                duration: None,
            });
        }

        // Interleave by presentation time so the writer never has to buffer one side.
        let mut last = Instant::now();
        // Back off from 100 µs to 5 ms while the writer is busy: short waits keep
        // throughput, long ones stop the thread spinning.
        let mut idle = IDLE_MIN;
        while pipes.iter().any(|p| !p.done) {
            if autoreleasepool(|_| step(&mut pipes, &writer))? {
                last = Instant::now();
                idle = IDLE_MIN;
                continue;
            }
            // SAFETY: status/error of a live writer.
            let st = unsafe { writer.status() };
            if st == AVAssetWriterStatus::Failed || st == AVAssetWriterStatus::Cancelled {
                let why = unsafe { writer.error() }
                    .map(|e| ns_err(&e))
                    .unwrap_or_default();
                return Err(Error::Writer(why));
            }
            if last.elapsed() > STALL {
                return Err(Error::Timeout(STALL));
            }
            std::thread::sleep(idle);
            idle = (idle * 2).min(IDLE_MAX);
        }

        let (tx, rx) = mpsc::channel();
        let blk = RcBlock::new(move || {
            let _ = tx.send(());
        });
        // SAFETY: every input is marked finished; the block lives until it is called
        // (AVFoundation copies it).
        unsafe {
            writer.endSessionAtSourceTime(cm(end));
            writer.finishWritingWithCompletionHandler(&blk);
        }
        rx.recv_timeout(FINISH_TIMEOUT)
            .map_err(|_| Error::Timeout(FINISH_TIMEOUT))?;
        // SAFETY: status/error of a live writer.
        unsafe {
            if writer.status() != AVAssetWriterStatus::Completed {
                let why = writer
                    .error()
                    .map(|e| e.userInfo().description().to_string())
                    .unwrap_or_default();
                return Err(Error::Writer(format!("finishWriting: {why}")));
            }
        }
        for p in &pipes {
            if let Some(r) = &p.reader
                // SAFETY: status/error of a live reader.
                && unsafe { r.status() } == AVAssetReaderStatus::Failed
            {
                let why = unsafe { r.error() }.map(|e| ns_err(&e)).unwrap_or_default();
                return Err(Error::Source(why));
            }
        }
        guard.done = true;
        Ok(warnings)
    }
}

unsafe extern "C" {
    fn arc4random_buf(buf: *mut std::ffi::c_void, nbytes: usize);
}

/// A hidden sibling of `out` with a random suffix that does not exist yet. AVAssetWriter
/// refuses to write over an existing file, so a name taken between this check and the
/// writer's open makes the join fail rather than clobber it.
fn temp_path(out: &Path) -> Result<PathBuf> {
    let name = out
        .file_name()
        .ok_or_else(|| Error::Invalid("output has no file name".into()))?
        .to_string_lossy();
    for _ in 0..8 {
        // 128 bits from the system CSPRNG (arc4random_buf never fails on macOS).
        let mut r = [0u8; 16];
        // SAFETY: r is a valid writable buffer of exactly r.len() bytes.
        unsafe { arc4random_buf(r.as_mut_ptr().cast(), r.len()) };
        let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
        let p = out.with_file_name(format!(".{name}.{hex}.mica-part"));
        match std::fs::symlink_metadata(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(p),
            Err(e) => return Err(e.into()),
            Ok(_) => continue,
        }
    }
    Err(Error::Invalid("no free temporary name".into()))
}

/// A file name (no directories) for a video title: drops control and bidi-override
/// characters, `/`, `:` and leading dots, keeps at most 200 bytes (on a char boundary),
/// and falls back to "video". Use it for every path built from YouTube data
/// ([`Meta::output`], [`write_srt`]).
pub fn safe_file_name(title: &str) -> String {
    let bidi = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let s: String = title
        .chars()
        .filter(|&c| !c.is_control() && !bidi(c) && c != '/' && c != ':')
        .collect();
    let s = s.trim().trim_start_matches('.').trim();
    let mut cut = s.len().min(200);
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let s = s[..cut].trim_end();
    if s.is_empty() {
        "video".into()
    } else {
        s.into()
    }
}

/// Decode the entities YouTube's WebVTT uses, in one pass (so `&amp;lt;` stays `&lt;`).
fn decode_entities(s: &str) -> String {
    const E: [(&str, char); 6] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&#39;", '\''),
        ("&nbsp;", '\u{a0}'),
    ];
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let (c, n) = E
            .iter()
            .find(|(e, _)| rest.starts_with(e))
            .map_or(('&', 1), |(e, c)| (*c, e.len()));
        out.push(c);
        rest = &rest[n..];
    }
    out.push_str(rest);
    out
}

/// `[hh:]mm:ss.ttt` with digits only, minutes and seconds below 60.
fn vtt_time(s: &str) -> Option<f64> {
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = s.trim().split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [m, s] => ("0", *m, *s),
        [h, m, s] => (*h, *m, *s),
        _ => return None,
    };
    let sec = sec.replace(',', ".");
    let (whole, frac) = sec.split_once('.').unwrap_or((&sec, "0"));
    if !(digits(h) && digits(m) && digits(whole) && digits(frac)) {
        return None;
    }
    let (h, m, s): (f64, f64, f64) = (h.parse().ok()?, m.parse().ok()?, sec.parse().ok()?);
    (m < 60.0 && s < 60.0)
        .then_some(h * 3600.0 + m * 60.0 + s)
        .filter(|t| t.is_finite())
}

/// Parse WebVTT (YouTube style) into cues. Strips tags like <c> and <00:00:01.000> and
/// decodes entities. Input over 5 MB is rejected; at most 20 000 cues of 1 000 chars are
/// kept; cues with bad or reversed timestamps are skipped.
pub fn parse_vtt(src: &str) -> Result<Vec<Cue>> {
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
    if src.len() > VTT_MAX_BYTES {
        return Err(Error::Invalid("subtitles larger than 5 MB".into()));
    }
    let mut cues = Vec::new();
    let mut lines = src.lines().peekable();
    while let Some(l) = lines.next() {
        if cues.len() == VTT_MAX_CUES {
            break;
        }
        let Some((a, b)) = l.split_once("-->") else {
            continue;
        };
        let mut text = Vec::new();
        while let Some(t) = lines.next_if(|t| !t.trim().is_empty()) {
            text.push(strip(t));
        }
        let (Some(s), Some(e)) = (
            vtt_time(a),
            vtt_time(b.split_whitespace().next().unwrap_or("")),
        ) else {
            continue;
        };
        if e < s {
            continue;
        }
        cues.push(Cue {
            start: s,
            end: e,
            text: decode_entities(&text.join("\n"))
                .chars()
                .take(CUE_MAX_CHARS)
                .collect(),
        });
    }
    Ok(cues)
}

/// Write cues as SubRip. `path` must be built from a chosen directory plus
/// [`safe_file_name`], never from a raw title.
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
        // SAFETY: `sb` is a valid sample buffer created above.
        assert!(unsafe { sb.total_sample_size() } <= 65_537);
    }

    #[test]
    fn vtt_roundtrip() {
        let c = parse_vtt(
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.500 align:start\nhi <c>there</c>\n\n01:00.000 --> 01:01.000\nx\n",
        )
        .unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "hi there");
        assert!((c[1].start - 60.0).abs() < 1e-9);
    }

    #[test]
    fn vtt_input_is_capped() {
        let big = "x".repeat(5 * 1024 * 1024 + 1);
        assert!(matches!(parse_vtt(&big), Err(Error::Invalid(_))));
        let mut many = String::from("WEBVTT\n\n");
        for i in 0..20_010 {
            many += &format!(
                "{:02}:{:02}.000 --> {:02}:{:02}.500\nc\n\n",
                i / 60 % 60,
                i % 60,
                i / 60 % 60,
                i % 60
            );
        }
        assert_eq!(parse_vtt(&many).unwrap().len(), 20_000);
        let long = format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{}\n", "é".repeat(5000));
        assert_eq!(parse_vtt(&long).unwrap()[0].text.chars().count(), 1000);
    }

    #[test]
    fn vtt_rejects_bad_timestamps() {
        for bad in [
            "-00:01.000 --> 00:02.000",
            "00:01.000 --> 00:61.000",
            "00:60.000 --> 01:01.000",
            "NaN:01.000 --> 00:02.000",
            "00:inf --> 00:02.000",
            "00:1e1 --> 00:20.000",
            "00:05.000 --> 00:02.000",
        ] {
            let c = parse_vtt(&format!("WEBVTT\n\n{bad}\nx\n")).unwrap();
            assert!(c.is_empty(), "{bad} -> {c:?}");
        }
    }

    #[test]
    fn vtt_decodes_entities_once() {
        let c = parse_vtt(
            "WEBVTT\n\n00:01.000 --> 00:02.000\nTom &amp; Jerry &lt;3 &gt; &quot;hi&quot; it&#39;s&nbsp;ok &amp;lt; &bogus;\n",
        )
        .unwrap();
        assert_eq!(
            c[0].text,
            "Tom & Jerry <3 > \"hi\" it's\u{a0}ok &lt; &bogus;"
        );
    }

    #[test]
    fn safe_file_names() {
        assert_eq!(safe_file_name("A normal title"), "A normal title");
        assert_eq!(safe_file_name("../../etc/passwd"), "etcpasswd");
        assert_eq!(safe_file_name("AC/DC: Live"), "ACDC Live");
        assert_eq!(safe_file_name("...hidden"), "hidden");
        assert_eq!(safe_file_name("evil\u{202E}gpj.exe"), "evilgpj.exe");
        assert_eq!(safe_file_name("a\u{2066}b\u{2069}c\u{0}d\ne"), "abcde");
        assert_eq!(safe_file_name(""), "video");
        assert_eq!(safe_file_name("./"), "video");
        let long = safe_file_name(&"é".repeat(300));
        assert!(long.len() <= 200 && long.chars().all(|c| c == 'é'));
    }

    #[test]
    fn artwork_must_be_small_jpeg() {
        let dir = std::env::temp_dir();
        let p = |n: &str| dir.join(format!("mica-art-{}-{n}", std::process::id()));
        let jpg = p("ok.jpg");
        std::fs::write(&jpg, [0xFF, 0xD8, 0xFF, 0xE0, 0, 0]).unwrap();
        assert!(artwork(&jpg).is_ok());
        let png = p("x.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(artwork(&png).is_err());
        let big = p("big.jpg");
        let mut b = vec![0u8; 2 * 1024 * 1024 + 1];
        b[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        std::fs::write(&big, b).unwrap();
        assert!(artwork(&big).is_err());
        assert!(artwork(&p("missing.jpg")).is_err());
        for f in [jpg, png, big] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    fn temp_names_are_unpredictable_and_free() {
        let out = std::env::temp_dir().join("mica-out.mp4");
        let a = temp_path(&out).unwrap();
        let b = temp_path(&out).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.parent(), out.parent());
        assert!(!a.exists());
        let name = a.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with(".mica-out.mp4.") && name.ends_with(".mica-part"),
            "{name}"
        );
    }

    #[test]
    fn cmtime_validation() {
        let t = |value, timescale, flags| CMTime {
            value,
            timescale,
            flags: CMTimeFlags(flags),
            epoch: 0,
        };
        assert_eq!(duration_s(t(3000, 1000, 1)), Some(3.0));
        assert_eq!(duration_s(t(3000, 0, 1)), None);
        assert_eq!(duration_s(t(3000, 1000, 0)), None); // not valid
        assert_eq!(duration_s(t(3000, 1000, 1 | 16)), None); // indefinite
        assert_eq!(duration_s(t(3000, 1000, 1 | 4)), None); // +infinity
        assert_eq!(duration_s(t(0, 1000, 1)), None);
        assert_eq!(duration_s(t(-5, 1000, 1)), None);
        assert_eq!(time_s(t(0, 1000, 1)), Some(0.0));
    }

    /// A real AAC file from the system `say`, so no media fixture is needed.
    fn spoken_m4a(dir: &Path) -> PathBuf {
        let p = dir.join("in.m4a");
        let ok = std::process::Command::new("say")
            .args([
                "-o",
                p.to_str().unwrap(),
                "--data-format=aac",
                "one two three",
            ])
            .status()
            .unwrap()
            .success();
        assert!(ok, "say failed");
        p
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mica-mux-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn meta(out: PathBuf) -> Meta {
        Meta {
            output: out,
            container: Container::Mp4,
            title: "t".into(),
            artist: "a".into(),
            description: "d".into(),
            created: None,
            url: None,
            artwork_jpeg: None,
            chapters: vec![Chapter {
                start: 0.0,
                title: "c".into(),
            }],
            subtitles: vec![Cue {
                start: 0.2,
                end: 0.8,
                text: "s".into(),
            }],
            subtitle_lang: "eng".into(),
        }
    }

    #[test]
    fn audio_only_join_end_to_end() {
        let d = scratch("ok");
        let out = d.join("out.m4a");
        let saved = Mux::join(None, &spoken_m4a(&d), &meta(out.clone())).unwrap();
        assert_eq!(saved.path, out);
        assert!(std::fs::metadata(&out).unwrap().len() > 1000);
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().collect();
        assert_eq!(left.len(), 2, "only input and output remain");

        // Verify AVURLAsset sees the output as playable, readable, with metadata & chapters.
        let url = file_url(&out).unwrap();
        #[allow(deprecated)]
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            assert!(asset.isPlayable());
            assert!(asset.isReadable());
            assert!(!asset.metadata().is_empty());
            let langs = asset.availableChapterLocales();
            assert!(!langs.is_empty());
        }

        // Empty metadata + out-of-range chapters/subtitles also produce a valid playable file.
        let bare_out = d.join("bare.m4a");
        let bare_meta = Meta {
            output: bare_out.clone(),
            container: Container::Mp4,
            title: String::new(),
            artist: String::new(),
            description: String::new(),
            created: None,
            url: None,
            artwork_jpeg: None,
            chapters: vec![Chapter {
                start: 9999.0,
                title: "past end".into(),
            }],
            subtitles: vec![],
            subtitle_lang: "eng".into(),
        };
        let mut bare_warnings = Vec::new();
        assert!(
            metadata_items(&bare_meta, &mut bare_warnings)
                .unwrap()
                .is_empty()
        );
        assert!(bare_warnings.is_empty());
        Mux::join(None, &d.join("in.m4a"), &bare_meta).unwrap();
        let bare_url = file_url(&bare_out).unwrap();
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&bare_url, None);
            #[allow(deprecated)]
            {
                assert!(asset.isPlayable());
                assert!(asset.isReadable());
                assert!(asset.availableChapterLocales().is_empty());
                assert_eq!(asset.tracks().count(), 1);
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failure_after_start_cancels_and_leaves_nothing() {
        let d = scratch("fail");
        let input = spoken_m4a(&d);
        FAIL_APPEND.with(|f| f.set(true));
        CANCELS.with(|c| c.set(0));
        let r = Mux::join(None, &input, &meta(d.join("out.m4a")));
        FAIL_APPEND.with(|f| f.set(false));
        assert!(matches!(r, Err(Error::Writer(_))), "{r:?}");
        assert_eq!(CANCELS.with(|c| c.get()), 1);
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("in.m4a")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn aux_timing_is_offset_by_the_media_start() {
        let chapters = vec![
            Chapter {
                start: 5.0,
                title: "b".into(),
            },
            Chapter {
                start: 0.0,
                title: "a".into(),
            },
            Chapter {
                start: 99.0,
                title: "past the end".into(),
            },
        ];
        let p = chapter_plan(&chapters, 2.0, 12.0);
        let got: Vec<_> = p.iter().map(|t| (t.text, t.start, t.dur)).collect();
        assert_eq!(got, vec![("a", 2.0, 5.0), ("b", 7.0, 5.0)]);

        let cues = vec![
            Cue {
                start: 1.0,
                end: 2.0,
                text: "x".into(),
            },
            Cue {
                start: 1.5,
                end: 3.0,
                text: "y".into(),
            },
            Cue {
                start: 9.0,
                end: 20.0,
                text: "z".into(),
            },
        ];
        let p = subtitle_plan(&cues, 2.0, 12.0);
        let got: Vec<_> = p.iter().map(|t| (t.text, t.start, t.dur)).collect();
        assert_eq!(
            got,
            vec![
                ("", 2.0, 1.0),
                ("x", 3.0, 1.0),
                ("y", 4.0, 1.0),
                ("", 5.0, 6.0),
                ("z", 11.0, 1.0)
            ]
        );
    }
}
