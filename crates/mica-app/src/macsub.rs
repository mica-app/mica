//! Captions made on this Mac for videos that have none (or none in the spoken language).
//! The film's own sound is taken through the same AAC path as the Cinema soundtrack
//! (never the microphone or system audio), cut to 16 kHz mono and handed to Apple's
//! on-device speech recognition (`speech.rs`). It runs ahead of the playhead, a few
//! times faster than real time, and the lines go to `captions_yt`'s timer for drawing.
//! Nothing runs until the person asks, and nothing leaves the Mac.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use mica_media::aac::AacDecoder;
use mica_media::adts;
use mica_media::resample::Resampler;
use mica_yt::hls;
use mica_yt::timedtext::{Cue, Word, lines_from_words};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::speech::{self, Engine, Status};

/// Speech gets 16 kHz mono.
const RATE: u32 = 16_000;
/// How far past the playhead the sound is sent (seconds): more only costs power.
const AHEAD: f64 = 90.0;
/// The sound is sent at most this many times faster than it plays: Speech gives no sign of
/// how far it has got through quiet stretches, so the pace is set here.
const SPEED: f64 = 15.0;
/// The playhead this far past what was sent (or before where it began) is a seek.
const SEEK_FWD: f64 = 10.0;
const SEEK_BACK: f64 = 1.0;
const SEGMENT_CAP: usize = adts::MAX_SEGMENT;
const NOTICE: &str = "Made on this Mac, may be wrong";
const MAC_TAG: isize = 9001;
/// A saved file is at most this big, and this many are kept.
const FILE_MAX: usize = 400 * 1024;
const FILES_KEEP: usize = 60;
const FILE_HEAD: &str = "mica-captions 1";

/// What the worker and the main thread share about one run.
struct Made {
    cues: Arc<Mutex<Vec<Cue>>>,
    stop: AtomicBool,
    epoch: AtomicU32,
    pos: AtomicU64,
    want: AtomicU64,
    /// Film seconds sent so far: `(first, last)`.
    cover: Mutex<(f64, f64)>,
    complete: AtomicBool,
    /// Where to save the finished lines, when remembering is allowed.
    save_to: Option<std::path::PathBuf>,
    lang: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn f(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Relaxed))
}

impl Made {
    fn notice(&self, text: &str, at: f64) {
        let ms = (at * 1000.0) as u32;
        let mut c = lock(&self.cues);
        let i = c.partition_point(|x| x.start_ms <= ms);
        c.insert(
            i,
            Cue {
                start_ms: ms,
                end_ms: ms + 4_000,
                text: text.into(),
            },
        );
    }
}

struct Sink {
    made: Weak<Made>,
    epoch: u32,
    cur: Mutex<Vec<Word>>,
    done: AtomicBool,
}

extern "C" fn on_word(
    ctx: *mut std::ffi::c_void,
    a: i64,
    b: i64,
    text: *const std::ffi::c_char,
    last: i32,
) {
    // SAFETY: `ctx` is a leaked `Sink` (see `open_engine`), valid for ever.
    let sink = unsafe { &*(ctx as *const Sink) };
    if a < 0 {
        sink.done.store(true, Relaxed);
        return;
    }
    let Some(made) = sink.made.upgrade() else {
        return;
    };
    if made.epoch.load(Relaxed) != sink.epoch || made.stop.load(Relaxed) {
        return;
    }
    let ms = |v: i64| u32::try_from(v.clamp(0, 86_400_000)).unwrap_or(0);
    let mut cur = lock(&sink.cur);
    cur.push(Word {
        start_ms: ms(a),
        end_ms: ms(b),
        text: speech::word_text(text),
    });
    if last == 1 {
        #[cfg(feature = "test-hooks")]
        eprintln!("macsub: phrase of {} words ending {b} ms", cur.len());
        let cues = lines_from_words(&std::mem::take(&mut *cur));
        let mut all = lock(&made.cues);
        for c in cues {
            let i = all.partition_point(|x| x.start_ms <= c.start_ms);
            all.insert(i, c);
        }
    }
}

/// The sink lives for ever: Swift may call back after the engine was closed. It holds only
/// a weak reference, so the words themselves are freed with the run.
fn open_engine(made: &Arc<Made>, epoch: u32) -> Option<(Engine, &'static Sink)> {
    let sink: &'static Sink = Box::leak(Box::new(Sink {
        made: Arc::downgrade(made),
        epoch,
        cur: Mutex::new(Vec::new()),
        done: AtomicBool::new(false),
    }));
    let ctx = std::ptr::from_ref(sink).cast_mut().cast();
    Engine::open(&made.lang, on_word, ctx).map(|e| (e, sink))
}

fn segment_starts(segs: &[hls::MediaSegment]) -> Vec<f64> {
    let mut t = 0.0;
    segs.iter()
        .map(|s| {
            let a = t;
            t += s.secs;
            a
        })
        .collect()
}

async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let yt = crate::yt().ok_or("no client")?;
    yt.fetch_segment(url, SEGMENT_CAP)
        .await
        .map_err(|e| crate::data::err_kind(&e).to_string())
}

fn ahead() -> f64 {
    #[cfg(feature = "test-hooks")]
    if let Some(v) = std::env::var("MICA_TEST_MAC_AHEAD")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return v;
    }
    AHEAD
}

fn wait(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// The sound is made at utility priority: the picture and the sound of the video come first.
fn set_qos(class: u32) {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }
    // SAFETY: plain call that changes this thread's priority.
    unsafe { pthread_set_qos_class_self_np(class, 0) };
}

/// The worker: the film's sound, segment by segment, into the engine. From the playhead to
/// the end first; then, if it began mid-film, from the start up to where it began, so a
/// finished film has all its lines (and can be kept).
fn work(made: &Arc<Made>, playlist: &str) -> Result<(), String> {
    let handle = crate::runtime().handle().clone();
    let text = handle.block_on(async {
        let yt = crate::yt().ok_or("no client".to_string())?;
        yt.fetch_master(playlist)
            .await
            .map_err(|e| crate::data::err_kind(&e).to_string())
    })?;
    let segs = hls::media_segments(&text).map_err(|e| e.to_string())?;
    let begin = segment_starts(&segs);
    let total = begin.last().copied().unwrap_or(0.0) + segs.last().map_or(0.0, |s| s.secs);
    'epochs: loop {
        if made.stop.load(Relaxed) {
            return Ok(());
        }
        let epoch = made.epoch.load(Relaxed);
        let want = f(&made.want);
        let first_idx = begin.partition_point(|s| *s <= want).saturating_sub(1);
        let first_at = begin.get(first_idx).copied().unwrap_or(0.0);
        *lock(&made.cover) = (first_at, first_at);
        // Pass one runs to the end of the film, pass two (only when pass one began
        // mid-film) from the start to where pass one began.
        for pass in 0..2 {
            if pass == 1 && first_idx == 0 {
                break;
            }
            let (mut i, stop_at) = if pass == 0 {
                (first_idx, segs.len())
            } else {
                (0, first_idx)
            };
            let Some((engine, sink)) = open_engine(made, epoch) else {
                made.notice("Captions could not be made on this Mac", want);
                return Err("speech did not start".into());
            };
            if pass == 0 {
                made.notice(NOTICE, want);
            }
            #[cfg(feature = "test-hooks")]
            eprintln!(
                "macsub: engine open for {} pass {pass} at {:.1}s",
                made.lang, begin[i]
            );
            let (began, from) = (
                std::time::Instant::now(),
                begin.get(i).copied().unwrap_or(0.0),
            );
            let mut fed = from;
            let mut first_buffer = true;
            let mut dec: Option<AacDecoder> = None;
            let mut rs: Option<Resampler> = None;
            let mut expected: Option<f64> = None;
            loop {
                // Pause here while far enough ahead; leave for a seek or stop.
                loop {
                    if made.stop.load(Relaxed) {
                        return Ok(());
                    }
                    if made.epoch.load(Relaxed) != epoch {
                        continue 'epochs;
                    }
                    let paced = began.elapsed().as_secs_f64() * SPEED >= fed - from;
                    if paced && (pass == 1 || fed - f(&made.pos) < ahead()) {
                        break;
                    }
                    wait(200);
                }
                if i >= stop_at {
                    engine.finish();
                    let mut waited = 0;
                    while !sink.done.load(Relaxed) && waited < 60_000 {
                        if made.stop.load(Relaxed) {
                            return Ok(());
                        }
                        if made.epoch.load(Relaxed) != epoch {
                            continue 'epochs;
                        }
                        wait(100);
                        waited += 100;
                    }
                    break;
                }
                let info = &segs[i];
                let bytes = handle.block_on(fetch(&info.uri))?;
                let seg = adts::parse(&bytes).map_err(|e| e.to_string())?;
                let ts = seg.start_secs();
                let broke = expected.is_some_and(|e| (e - ts).abs() > 0.03);
                if dec.is_none() || broke || dec.as_ref().is_some_and(|d| d.rate() != seg.rate) {
                    dec = Some(AacDecoder::new(&seg).map_err(|e| e.to_string())?);
                    rs = Some(Resampler::new(seg.rate, RATE, 1, 0.0));
                }
                let mut pcm =
                    Vec::with_capacity(seg.frames.len() * 1024 * usize::from(seg.channels));
                dec.as_mut()
                    .ok_or("no decoder")?
                    .decode(&bytes, &seg, &mut pcm)
                    .map_err(|e| e.to_string())?;
                expected = Some(ts + seg.secs());
                let ch = usize::from(seg.channels).max(1);
                let mono: Vec<f32> = pcm
                    .chunks_exact(ch)
                    .map(|f| f.iter().sum::<f32>() / ch as f32)
                    .collect();
                let mut out = Vec::with_capacity(mono.len() * 16_000 / seg.rate as usize + 16);
                if let Some(r) = rs.as_mut() {
                    r.push(&mono, &mut out);
                }
                if made.epoch.load(Relaxed) != epoch {
                    continue 'epochs;
                }
                let at = if first_buffer { begin[i] } else { -1.0 };
                first_buffer = false;
                if !engine.feed(&out, RATE, at) {
                    return Err("speech stopped taking sound".into());
                }
                #[cfg(feature = "test-hooks")]
                eprintln!("macsub: fed segment {i} at {:.1}s", begin[i]);
                fed = begin[i] + seg.secs();
                if pass == 0 {
                    lock(&made.cover).1 = fed;
                }
                i += 1;
            }
        }
        if made.epoch.load(Relaxed) == epoch {
            *lock(&made.cover) = (0.0, total);
            made.complete.store(true, Relaxed);
            save(made, total);
        }
        // Done: wait for a seek (which cannot leave [0, total]) or the end.
        loop {
            if made.stop.load(Relaxed) {
                return Ok(());
            }
            if made.epoch.load(Relaxed) != epoch {
                continue 'epochs;
            }
            wait(200);
        }
    }
}

// MARK: saved lines

fn save(made: &Made, total: f64) {
    #[cfg(feature = "test-hooks")]
    if let Some(p) = std::env::var_os("MICA_TEST_MAC_DUMP") {
        let all: String = lock(&made.cues)
            .iter()
            .filter(|c| c.text != NOTICE)
            .map(|c| {
                format!(
                    "{}\t{}\t{}\n",
                    c.start_ms,
                    c.end_ms,
                    c.text.replace('\n', " ")
                )
            })
            .collect();
        let _ = std::fs::write(p, all);
    }
    let Some(path) = &made.save_to else { return };
    let mut s = format!("{FILE_HEAD}\t{}\t{total:.0}\n", made.lang);
    for c in lock(&made.cues).iter().filter(|c| c.text != NOTICE) {
        s.push_str(&format!(
            "{}\t{}\t{}\n",
            c.start_ms,
            c.end_ms,
            c.text.replace('\n', "\\n")
        ));
    }
    if s.len() > FILE_MAX {
        return;
    }
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() || std::fs::write(path, s).is_err() {
        eprintln!("mica: could not save captions");
        return;
    }
    prune(dir);
    #[cfg(feature = "test-hooks")]
    eprintln!(
        "macsub: saved {} bytes",
        std::fs::metadata(path).map_or(0, |m| m.len())
    );
}

fn prune(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = rd
        .filter_map(|e| {
            let e = e.ok()?;
            Some((e.metadata().ok()?.modified().ok()?, e.path()))
        })
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(FILES_KEEP);
    for (_, p) in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(p);
    }
}

fn parse_file(text: &str) -> Option<(String, Vec<Cue>)> {
    let mut lines = text.lines();
    let mut head = lines.next()?.split('\t');
    if head.next()? != FILE_HEAD {
        return None;
    }
    let lang = head.next()?.to_owned();
    let cues: Vec<Cue> = lines
        .filter_map(|l| {
            let mut p = l.splitn(3, '\t');
            Some(Cue {
                start_ms: p.next()?.parse().ok()?,
                end_ms: p.next()?.parse().ok()?,
                text: p.next()?.replace("\\n", "\n"),
            })
        })
        .collect();
    (!cues.is_empty() && cues.windows(2).all(|w| w[0].start_ms <= w[1].start_ms))
        .then_some((lang, cues))
}

fn file_for(id: &str) -> Option<std::path::PathBuf> {
    crate::data::valid_video_id(id)
        .then(crate::startup::data_folder)
        .flatten()
        .map(|d| d.join("captions").join(format!("{id}.tsv")))
}

/// History was cleared: the lines made for those videos go too.
pub(crate) fn clear_files() {
    if let Some(d) = crate::startup::data_folder() {
        let _ = std::fs::remove_dir_all(d.join("captions"));
    }
}

// MARK: the person's side

struct Run {
    made: Arc<Made>,
    thread: bool,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    /// The language picked for the video on screen: (video id, language).
    static CHOSEN: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Retained<MacTarget>>> = const { RefCell::new(None) };
}

static INSTALLED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn installed_cache() -> &'static Mutex<Vec<String>> {
    INSTALLED.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn supported() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(speech::supported)
}

/// The language the captions made on this Mac are in.
pub(crate) fn language() -> Option<String> {
    RUN.with_borrow(|r| r.as_ref().map(|r| r.made.lang.clone()))
}

pub(crate) fn active() -> bool {
    RUN.with_borrow(Option::is_some)
}

fn lang_name(id: &str) -> String {
    NSLocale::currentLocale()
        .localizedStringForLocaleIdentifier(&NSString::from_str(id))
        .to_string()
}

/// "English" of "en-US": the closed menu's title and the language list use the name only.
fn short_name(id: &str) -> String {
    let l = lang_name(id);
    l.split(" (").next().unwrap_or(&l).to_owned()
}

/// C key and the menu item: on, or off again.
pub(crate) fn toggle() {
    if active() {
        stop();
        crate::playback::show_captions();
    } else {
        start();
    }
}

/// Off: the worker ends, the lines go, the drawing stops.
pub(crate) fn stop() {
    if let Some(r) = RUN.take() {
        r.made.stop.store(true, Relaxed);
        lock(&r.made.cues).clear();
        crate::captions_yt::release_shared();
    }
}

/// Leaving the video.
pub(crate) fn clear() {
    stop();
    CHOSEN.take();
}

/// Called every 100 ms with the playhead (seconds) while these captions are on.
pub(crate) fn position(pos: f64) {
    RUN.with_borrow(|r| {
        let Some(r) = r.as_ref().filter(|r| r.thread) else {
            return;
        };
        let m = &r.made;
        m.pos.store(pos.to_bits(), Relaxed);
        let (lo, hi) = *lock(&m.cover);
        if pos < lo - SEEK_BACK || pos > hi + SEEK_FWD {
            // A seek out of what was sent: start again from here.
            lock(&m.cues).clear();
            *lock(&m.cover) = (pos, pos);
            m.want.store(pos.to_bits(), Relaxed);
            m.epoch.fetch_add(1, Relaxed);
        }
    });
}

enum Outcome {
    Go(String),
    Ask(String),
    Nothing,
}

/// "en" becomes the installed English the person's own settings point at (else en-US).
fn with_region(lang: &str, installed: &[String], prefs: &[String]) -> String {
    if lang.contains(['-', '_']) {
        return lang.to_owned();
    }
    let same = |l: &&String| l.split(['-', '_']).next() == Some(lang);
    prefs
        .iter()
        .filter(same)
        .find(|p| {
            installed
                .iter()
                .any(|i| i.replace('_', "-") == p.replace('_', "-"))
        })
        .or_else(|| installed.iter().find(|l| l.ends_with("-US") && same(l)))
        .or_else(|| installed.iter().find(same))
        .cloned()
        .unwrap_or_else(|| lang.to_owned())
}

/// The languages to try, best first. `known`: from the video itself (so a missing
/// download is worth asking about); the rest are the person's own.
fn candidates(id: &str) -> (Vec<String>, bool) {
    if let Some(c) =
        CHOSEN.with_borrow(|c| c.as_ref().filter(|(i, _)| i == id).map(|(_, l)| l.clone()))
    {
        return (vec![c], true);
    }
    if let Some(l) = crate::captions_yt::spoken_language(id) {
        return (vec![l], true);
    }
    let prefs = NSLocale::preferredLanguages()
        .iter()
        .map(|l| l.to_string())
        .collect();
    (prefs, false)
}

fn resolve(cands: &[String], known: bool) -> Outcome {
    let have = speech::installed();
    *lock(installed_cache()) = have.clone();
    let prefs: Vec<String> = NSLocale::preferredLanguages()
        .iter()
        .map(|l| l.to_string())
        .collect();
    let mut ask = None;
    for c in cands {
        match speech::status(&with_region(c, &have, &prefs)) {
            Status::Installed(l) => return Outcome::Go(l),
            Status::NeedsDownload(l) if known => return Outcome::Ask(l),
            Status::NeedsDownload(l) => {
                ask.get_or_insert(l);
            }
            Status::Unsupported => {}
        }
    }
    ask.map_or(Outcome::Nothing, Outcome::Ask)
}

/// Make captions for the video on screen.
pub(crate) fn start() {
    if !supported() || active() {
        return;
    }
    let Some(inp) = crate::playback::mac_input() else {
        return;
    };
    if inp.live {
        crate::captions_yt::notice("Captions can't be made for a live stream yet");
        return;
    }
    let Some((playlist, _)) = hls::soundtrack_of(&inp.master) else {
        crate::captions_yt::notice("This video has no sound Mica can caption");
        return;
    };
    // Lines kept from earlier: shown at once, nothing runs.
    if let Some((lang, cues)) = file_for(&inp.id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| parse_file(&t))
    {
        #[cfg(feature = "test-hooks")]
        eprintln!("macsub: {} lines from file", cues.len());
        let made = Arc::new(Made {
            cues: Arc::new(Mutex::new(cues)),
            stop: AtomicBool::new(false),
            epoch: AtomicU32::new(0),
            pos: AtomicU64::new(0),
            want: AtomicU64::new(0),
            cover: Mutex::new((0.0, 0.0)),
            complete: AtomicBool::new(true),
            save_to: None,
            lang,
        });
        crate::captions_yt::show_shared(made.cues.clone(), true);
        RUN.set(Some(Run {
            made,
            thread: false,
        }));
        crate::playback::show_captions();
        return;
    }
    let (cands, known) = candidates(&inp.id);
    #[cfg(feature = "test-hooks")]
    eprintln!("macsub: start, {} candidates, known={known}", cands.len());
    let remember = crate::state::may_remember();
    let id = inp.id.clone();
    crate::runtime().spawn_blocking(move || {
        let out = resolve(&cands, known);
        crate::on_main(move |d| match out {
            Outcome::Go(lang) => launch(&id, &lang, &playlist, inp.pos, remember),
            Outcome::Ask(lang) => {
                if ask_download(d.mtm(), &lang) {
                    crate::captions_yt::notice("Downloading the language from Apple");
                    crate::runtime().spawn_blocking(move || {
                        let ok = speech::download(&lang);
                        crate::on_main(move |_| {
                            if ok {
                                launch(&id, &lang, &playlist, inp.pos, remember);
                            } else {
                                crate::captions_yt::notice("The download did not finish");
                            }
                        });
                    });
                }
            }
            Outcome::Nothing => {
                crate::captions_yt::notice("This Mac cannot make captions in that language")
            }
        });
    });
}

fn launch(id: &str, lang: &str, playlist: &str, pos: f64, remember: bool) {
    if crate::playback::mac_input().is_none_or(|i| i.id != id) || active() {
        return;
    }
    CHOSEN.set(Some((id.to_owned(), lang.to_owned())));
    let made = Arc::new(Made {
        cues: Arc::new(Mutex::new(Vec::new())),
        stop: AtomicBool::new(false),
        epoch: AtomicU32::new(0),
        pos: AtomicU64::new(pos.to_bits()),
        want: AtomicU64::new(pos.to_bits()),
        cover: Mutex::new((pos, pos)),
        complete: AtomicBool::new(false),
        save_to: remember.then(|| file_for(id)).flatten(),
        lang: lang.to_owned(),
    });
    crate::captions_yt::show_shared(made.cues.clone(), true);
    RUN.set(Some(Run {
        made: made.clone(),
        thread: true,
    }));
    let playlist = playlist.to_owned();
    std::thread::Builder::new()
        .name("mica-captions".into())
        .spawn(move || {
            set_qos(0x11);
            if let Err(e) = work(&made, &playlist) {
                eprintln!("mica: captions on this Mac stopped: {e}");
            }
        })
        .map_or_else(
            |_| eprintln!("mica: could not start the captions thread"),
            |_| (),
        );
    crate::playback::show_captions();
}

/// Say that Apple has to download the language, and ask. In test copies nothing is shown
/// and nothing is downloaded.
fn ask_download(mtm: MainThreadMarker, lang: &str) -> bool {
    let name = short_name(lang);
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_MAC_ASK").is_some() {
        eprintln!("mica: would ask to download {name} for captions");
        return false;
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&format!(
        "{name} captions need a download from Apple"
    )));
    a.setInformativeText(&NSString::from_str(
        "To make captions in this language your Mac needs Apple's speech files for it. They are downloaded once by macOS (Mica does not know their size), then kept by the system. The sound of the video stays on this Mac.",
    ));
    a.addButtonWithTitle(&NSString::from_str("Download"));
    a.addButtonWithTitle(&NSString::from_str("Not now"));
    crate::settings::profiles_card::run_alert(&a) == NSAlertFirstButtonReturn
}

// MARK: the menu

define_class!(
    /// Target of "Make captions on this Mac" and of the spoken-language list.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaMacCaptions"]
    struct MacTarget;

    unsafe impl NSObjectProtocol for MacTarget {}

    unsafe impl NSMenuDelegate for MacTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn needs_update(&self, menu: &NSMenu) {
            crate::guard(|| fill_languages(menu, self));
        }
    }

    impl MacTarget {
        #[unsafe(method(makeCaptions:))]
        fn make_captions(&self, _item: Option<&AnyObject>) {
            crate::guard(|| {
                toggle();
                crate::playback::show_captions();
            })
        }

        #[unsafe(method(pickLanguage:))]
        fn pick_language(&self, item: &NSMenuItem) {
            crate::guard(|| {
                let lang = item
                    .representedObject()
                    .and_then(|o| o.downcast::<NSString>().ok())
                    .map(|s| s.to_string());
                let Some(lang) = lang else { return };
                let Some(inp) = crate::playback::mac_input() else {
                    return;
                };
                stop();
                CHOSEN.set(Some((inp.id, lang)));
                start();
            })
        }
    }
);

fn fill_languages(menu: &NSMenu, target: &MacTarget) {
    menu.removeAllItems();
    let mtm = target.mtm();
    let list = lock(installed_cache()).clone();
    if list.is_empty() {
        let it = NSMenuItem::new(mtm);
        it.setTitle(&NSString::from_str(
            "Switch the captions on to see languages",
        ));
        it.setEnabled(false);
        menu.addItem(&it);
        return;
    }
    let now = RUN.with_borrow(|r| r.as_ref().map(|r| r.made.lang.clone()));
    for l in list {
        // SAFETY: the target is kept in TARGET; the selector exists on it.
        let it = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&lang_name(&l)),
                Some(sel!(pickLanguage:)),
                ns_string!(""),
            )
        };
        // SAFETY: as above.
        unsafe { it.setTarget(Some(target)) };
        // SAFETY: the item keeps the string.
        unsafe { it.setRepresentedObject(Some(&NSString::from_str(&l))) };
        if now.as_deref() == Some(&l) {
            it.setState(NSControlStateValueOn);
        }
        menu.addItem(&it);
    }
}

/// Under the caption tracks: "Make captions on this Mac" (shown as "Mac, English" while
/// on) and the spoken language. Only on a Mac that can do it.
pub(crate) fn extend_menu(pop: &NSPopUpButton, mtm: MainThreadMarker) {
    if !supported() {
        return;
    }
    let Some(menu) = pop.menu() else { return };
    let target = TARGET.with_borrow_mut(|t| {
        t.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object.
            unsafe { msg_send![MacTarget::alloc(mtm), init] }
        })
        .clone()
    });
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let on = active();
    let title = item_title();
    // SAFETY: the target is kept in TARGET; the selector exists on it.
    let it = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&title),
            Some(sel!(makeCaptions:)),
            ns_string!(""),
        )
    };
    // SAFETY: as above.
    unsafe { it.setTarget(Some(&target)) };
    it.setTag(MAC_TAG);
    it.setToolTip(Some(&NSString::from_str(
        "Captions made by this Mac from the video's sound. Nothing is sent anywhere. They may be wrong.",
    )));
    it.setState(if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    menu.addItem(&it);
    let sub = NSMenu::new(mtm);
    sub.setAutoenablesItems(false);
    sub.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    // SAFETY: `initWithTitle` on a freshly allocated item.
    let head = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Spoken language"),
            None,
            ns_string!(""),
        )
    };
    head.setSubmenu(Some(&sub));
    menu.addItem(&head);
}

fn item_title() -> String {
    match RUN.with_borrow(|r| r.as_ref().map(|r| r.made.lang.clone())) {
        // The closed button is narrow: the language's code, the list has its name.
        Some(l) => format!(
            "Mac, {}",
            l.split(['-', '_']).next().unwrap_or("").to_uppercase()
        ),
        None => "Make captions on this Mac".to_owned(),
    }
}

/// The captions menu shows these captions: their item says which language and is the one
/// on the closed button; off, it is the plain offer again.
pub(crate) fn sync_item(pop: &NSPopUpButton) {
    let Some(it) = pop.menu().and_then(|m| m.itemWithTag(MAC_TAG)) else {
        return;
    };
    it.setTitle(&NSString::from_str(&item_title()));
    if active() {
        it.setState(NSControlStateValueOn);
        pop.selectItemWithTag(MAC_TAG);
    } else {
        it.setState(NSControlStateValueOff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_language_takes_the_persons_region_then_the_us_one() {
        let have: Vec<String> = ["en-AU", "en-GB", "en-US", "ja-JP"]
            .map(String::from)
            .into();
        let prefs: Vec<String> = ["en-GB", "ja-JP"].map(String::from).into();
        assert_eq!(with_region("en", &have, &prefs), "en-GB");
        assert_eq!(with_region("en", &have, &[]), "en-US");
        assert_eq!(with_region("ja", &have, &prefs), "ja-JP");
        assert_eq!(with_region("hi", &have, &prefs), "hi");
        assert_eq!(with_region("en-AU", &have, &prefs), "en-AU");
    }

    #[test]
    fn saved_lines_round_trip_and_bad_files_are_refused() {
        let text = format!("{FILE_HEAD}\ten-US\t120\n1000\t3000\tHello\\nthere\n4000\t5000\tBye\n");
        let (lang, cues) = parse_file(&text).unwrap();
        assert_eq!(lang, "en-US");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello\nthere");
        assert!(parse_file("nonsense").is_none());
        assert!(parse_file(&format!("{FILE_HEAD}\ten\t1\n")).is_none());
        assert!(parse_file(&format!("{FILE_HEAD}\ten\t1\n9\t10\ta\n1\t2\tb\n")).is_none());
    }
}
