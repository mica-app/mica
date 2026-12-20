//! Safe face of `swift/speech.swift`: Apple's on-device speech recognition (macOS 26 and
//! later). Everything is blocking except the callback, so call it from a worker thread.
//! Without the Swift library (no swiftc at build time) or on an older macOS, `supported()`
//! is false and nothing else is reachable.

use std::ffi::{CStr, CString, c_char, c_void};

// Without the Swift library (an older SDK, as on CI) only `Unsupported` is ever made.
#[cfg_attr(not(mica_speech), allow(dead_code))]
pub(crate) enum Status {
    /// Ready; the system's name for the language.
    Installed(String),
    /// Supported, but Apple has to download it first.
    NeedsDownload(String),
    Unsupported,
}

/// One word: start and end in milliseconds of film time, its text, and whether it ends a phrase.
pub(crate) type OnWord = extern "C" fn(*mut c_void, i64, i64, *const c_char, i32);

#[cfg(mica_speech)]
mod ffi {
    use super::OnWord;
    use std::ffi::{c_char, c_void};
    unsafe extern "C" {
        pub fn mica_speech_supported() -> i32;
        pub fn mica_speech_status(want: *const c_char, out: *mut c_char, cap: i32) -> i32;
        pub fn mica_speech_installed(out: *mut c_char, cap: i32);
        pub fn mica_speech_download(locale: *const c_char) -> i32;
        pub fn mica_speech_open(locale: *const c_char, cb: OnWord, ctx: *mut c_void)
        -> *mut c_void;
        pub fn mica_speech_feed(h: *mut c_void, s: *const f32, n: i32, rate: i32, at: f64) -> i32;
        pub fn mica_speech_finish(h: *mut c_void);
        pub fn mica_speech_close(h: *mut c_void);
    }
}

pub(crate) fn supported() -> bool {
    #[cfg(mica_speech)]
    {
        // SAFETY: plain call, no arguments.
        unsafe { ffi::mica_speech_supported() == 1 }
    }
    #[cfg(not(mica_speech))]
    false
}

#[cfg(mica_speech)]
fn text_of(buf: &[u8]) -> String {
    CStr::from_bytes_until_nul(buf)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn status(lang: &str) -> Status {
    #[cfg(mica_speech)]
    {
        let Ok(c) = CString::new(lang) else {
            return Status::Unsupported;
        };
        let mut out = [0u8; 64];
        // SAFETY: `c` is a C string and `out` has the capacity given.
        let code = unsafe { ffi::mica_speech_status(c.as_ptr(), out.as_mut_ptr().cast(), 64) };
        let name = text_of(&out);
        match code {
            0 => Status::Installed(name),
            1 => Status::NeedsDownload(name),
            _ => Status::Unsupported,
        }
    }
    #[cfg(not(mica_speech))]
    {
        let _: (&str, &CStr) = (lang, c"");
        let _ = CString::new("");
        Status::Unsupported
    }
}

pub(crate) fn installed() -> Vec<String> {
    #[cfg(mica_speech)]
    {
        let mut out = vec![0u8; 4096];
        // SAFETY: `out` has the capacity given.
        unsafe { ffi::mica_speech_installed(out.as_mut_ptr().cast(), 4096) };
        text_of(&out).lines().map(str::to_owned).collect()
    }
    #[cfg(not(mica_speech))]
    Vec::new()
}

/// Ask the system to download `lang`. Only call after the person said yes.
pub(crate) fn download(lang: &str) -> bool {
    #[cfg(mica_speech)]
    {
        let Ok(c) = CString::new(lang) else {
            return false;
        };
        // SAFETY: `c` is a C string.
        unsafe { ffi::mica_speech_download(c.as_ptr()) == 0 }
    }
    #[cfg(not(mica_speech))]
    {
        let _ = lang;
        false
    }
}

/// A listening session. `ctx` must stay valid until the callback has seen its end marker
/// (start of -1) or for ever: the callback may still run after `drop`.
pub(crate) struct Engine {
    #[cfg(mica_speech)]
    h: *mut c_void,
}

// SAFETY: the Swift side takes calls from any thread.
unsafe impl Send for Engine {}

impl Engine {
    pub(crate) fn open(lang: &str, cb: OnWord, ctx: *mut c_void) -> Option<Engine> {
        #[cfg(mica_speech)]
        {
            let c = CString::new(lang).ok()?;
            // SAFETY: `c` is a C string; the caller keeps `ctx` valid.
            let h = unsafe { ffi::mica_speech_open(c.as_ptr(), cb, ctx) };
            (!h.is_null()).then_some(Engine { h })
        }
        #[cfg(not(mica_speech))]
        {
            let _ = (lang, cb, ctx);
            None
        }
    }

    /// Mono samples at `rate` Hz; `at` is the film time in seconds of the first one.
    pub(crate) fn feed(&self, samples: &[f32], rate: u32, at: f64) -> bool {
        #[cfg(mica_speech)]
        {
            let n = i32::try_from(samples.len()).unwrap_or(0);
            // SAFETY: the slice is valid for `n` samples and the handle is open.
            n > 0
                && unsafe { ffi::mica_speech_feed(self.h, samples.as_ptr(), n, rate as i32, at) }
                    == 0
        }
        #[cfg(not(mica_speech))]
        {
            let _ = (samples, rate, at);
            false
        }
    }

    pub(crate) fn finish(&self) {
        #[cfg(mica_speech)]
        // SAFETY: the handle is open.
        unsafe {
            ffi::mica_speech_finish(self.h);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        #[cfg(mica_speech)]
        // SAFETY: closed once, here.
        unsafe {
            ffi::mica_speech_close(self.h);
        }
    }
}

/// The text of a callback word.
pub(crate) fn word_text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: Swift passes a NUL-terminated string valid for the call.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}
