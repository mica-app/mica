//! Copy text from frame (review F-2): Vision reads the text in the picture that is on
//! screen and puts it on the clipboard. On this Mac only; nothing is sent anywhere and
//! nothing exists until the menu item is used.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use dispatch2::DispatchQueue;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{AnyThread, Encode, Encoding, RefEncode, msg_send};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_av_foundation::{AVPlayerItem, AVPlayerItemVideoOutput};
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSRect, NSString, NSTimer};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// Tenths of a second to wait for the frame before giving up.
const TRIES: u32 = 30;

/// A `CVPixelBufferRef` as Objective-C method signatures encode it.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct CvRef(*const c_void);
// SAFETY: encoded like the typedef'd pointer to an opaque `__CVBuffer` struct.
unsafe impl Encode for CvRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}
// SAFETY: as above.
unsafe impl RefEncode for CvRef {
    const ENCODING_REF: Encoding = Encoding::Pointer(&<CvRef as Encode>::ENCODING);
}

struct SendBuf(Retained<CVPixelBuffer>);
// SAFETY: a pixel buffer is thread-safe; Vision only reads it.
unsafe impl Send for SendBuf {}

/// Hand `then` the picture on screen as a BGRA pixel buffer (`size`: scaled to that many
/// pixels, else as large as the video), or None when the player gave none in 3 seconds.
/// A paused picture is only handed over after the player shows it once more, so a seek to
/// where it is nudges it.
pub(crate) fn when_ready(
    size: Option<(usize, usize)>,
    then: impl FnOnce(Option<Retained<CVPixelBuffer>>) + 'static,
) {
    let Some(item) = crate::playback::with_player(|p| p.item().clone()) else {
        then(None);
        return;
    };
    // SAFETY: plain attributes; the output is removed again when the frame is taken.
    let out = unsafe {
        let mut keys = vec![NSString::from_str("PixelFormatType")];
        let mut nums = vec![NSNumber::new_u32(BGRA)];
        if let Some((w, h)) = size {
            keys.push(NSString::from_str("Width"));
            keys.push(NSString::from_str("Height"));
            nums.push(NSNumber::new_isize(w as isize));
            nums.push(NSNumber::new_isize(h as isize));
        }
        let vals: Vec<&AnyObject> = nums.iter().map(|n| &**n as &AnyObject).collect();
        let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let attrs = NSDictionary::from_slices(&keys, &vals);
        let o = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
            AVPlayerItemVideoOutput::alloc(),
            Some(&attrs),
        );
        item.addOutput(&o);
        o
    };
    let tries = Rc::new(Cell::new(0u32));
    let then = Cell::new(Some(then));
    let block = block2::RcBlock::new(move |t: NonNull<NSTimer>| {
        let n = tries.get() + 1;
        tries.set(n);
        let frame = take_frame(&item, &out);
        if frame.is_none() && n < TRIES {
            if n == 3 {
                crate::playback::with_player(|p| p.seek_to(p.position()));
            }
            return;
        }
        // SAFETY: the timer is this block's own; the output was added above.
        unsafe {
            t.as_ref().invalidate();
            item.removeOutput(&out);
        }
        if let Some(then) = then.take() {
            then(frame);
        }
    });
    // SAFETY: the block only touches main-thread state and ends its own timer.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.1, true, &block) };
}

/// Pause on the frame that is shown, take it, read it, copy the text.
pub(crate) fn copy_from_frame() {
    let Some(()) = crate::playback::with_player(|p| {
        if p.is_playing() {
            p.pause();
        }
    }) else {
        return;
    };
    toast("Reading the frame");
    when_ready(None, |frame| match frame {
        Some(buf) => read_async(SendBuf(buf)),
        None => toast("Could not get the picture"),
    });
}

fn take_frame(
    item: &AVPlayerItem,
    out: &AVPlayerItemVideoOutput,
) -> Option<Retained<CVPixelBuffer>> {
    // SAFETY: AVPlayerItemVideoOutput calls on the main thread.
    unsafe {
        let now = item.currentTime();
        if !out.hasNewPixelBufferForItemTime(now) {
            return None;
        }
        out.copyPixelBufferForItemTime_itemTimeForDisplay(now, std::ptr::null_mut())
    }
}

fn read_async(buf: SendBuf) {
    let queue = DispatchQueue::new("mica.frametext", None);
    queue.exec_async(move || {
        let buf = buf;
        let lines = recognise(&buf.0);
        DispatchQueue::main().exec_async(move || done(lines));
    });
}

fn done(lines: Option<Vec<String>>) {
    #[cfg(feature = "test-hooks")]
    eprintln!("copytext: {lines:?}");
    match lines {
        None => toast("Could not read the frame"),
        Some(l) if l.is_empty() => toast("No text found"),
        Some(l) => {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            // SAFETY: framework constant, only read.
            pb.setString_forType(&NSString::from_str(&l.join("\n")), unsafe {
                NSPasteboardTypeString
            });
            toast(&format!(
                "Copied {} line{}",
                l.len(),
                if l.len() == 1 { "" } else { "s" }
            ));
        }
    }
}

fn toast(text: &str) {
    crate::with_app(|d| d.toast(text));
}

/// Vision's answer, top to bottom. None when Vision failed.
fn recognise(buf: &Retained<CVPixelBuffer>) -> Option<Vec<String>> {
    let handler_class = AnyClass::get(c"VNImageRequestHandler")?;
    let request_class = AnyClass::get(c"VNRecognizeTextRequest")?;
    // SAFETY: Vision's documented API; every object is used on this thread only.
    unsafe {
        let options: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
        let alloc: Allocated<AnyObject> = msg_send![handler_class, alloc];
        let handler: Retained<AnyObject> = msg_send![
            alloc,
            initWithCVPixelBuffer: CvRef(Retained::as_ptr(buf).cast()),
            options: &*options
        ];
        let request: Retained<AnyObject> = msg_send![request_class, new];
        // VNRequestTextRecognitionLevelAccurate
        let _: () = msg_send![&*request, setRecognitionLevel: 0isize];
        let _: () = msg_send![&*request, setUsesLanguageCorrection: Bool::YES];
        let requests = NSArray::from_slice(&[&*request]);
        let done: Result<(), Retained<NSError>> =
            msg_send![&*handler, performRequests: &*requests, error: _];
        done.ok()?;
        let results: Option<Retained<NSArray<AnyObject>>> = msg_send![&*request, results];
        let mut found = Vec::new();
        for obs in results?.iter() {
            let top: Retained<NSArray<AnyObject>> = msg_send![&*obs, topCandidates: 1usize];
            let Some(first) = top.firstObject() else {
                continue;
            };
            let text: Retained<NSString> = msg_send![&*first, string];
            let at: NSRect = msg_send![&*obs, boundingBox];
            found.push((text.to_string(), at));
        }
        Some(in_reading_order(found))
    }
}

/// Lines that sit on one row (Vision splits a row at wide gaps) join; rows go top to
/// bottom. Vision's boxes have their origin at the bottom left.
fn in_reading_order(mut found: Vec<(String, NSRect)>) -> Vec<String> {
    let mid = |r: &NSRect| r.origin.y + r.size.height / 2.0;
    found.sort_by(|a, b| mid(&b.1).total_cmp(&mid(&a.1)));
    // (middle height, box height, (left edge, text) parts) per row.
    type Row = (f64, f64, Vec<(f64, String)>);
    let mut rows: Vec<Row> = Vec::new();
    for (text, r) in found {
        match rows.last_mut() {
            Some(row) if (row.0 - mid(&r)).abs() < 0.6 * row.1.max(r.size.height) => {
                row.2.push((r.origin.x, text));
            }
            _ => rows.push((mid(&r), r.size.height, vec![(r.origin.x, text)])),
        }
    }
    rows.into_iter()
        .map(|(_, _, mut parts)| {
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            parts.into_iter().map(|p| p.1).collect::<Vec<_>>().join(" ")
        })
        .filter(|l| !l.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSPoint, NSSize};

    fn at(x: f64, y: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(0.2, 0.05))
    }

    #[test]
    fn rows_run_top_to_bottom_and_left_to_right() {
        let lines = in_reading_order(vec![
            ("world".into(), at(0.5, 0.8)),
            ("low".into(), at(0.1, 0.2)),
            ("hello".into(), at(0.1, 0.81)),
        ]);
        assert_eq!(lines, vec!["hello world", "low"]);
    }
}
