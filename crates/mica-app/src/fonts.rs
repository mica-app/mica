//! Inter (variable: weight and optical size), registered for this process from the
//! bundled file (DESIGN.md §3, plan §4 "Fonts"). The system font is the fallback.

use std::cell::Cell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSFont, NSFontDescriptor, NSFontFamilyAttribute, NSFontVariationAttribute, NSFontWeightRegular,
    NSFontWeightSemibold,
};
use objc2_core_foundation::{CFURL, CGFloat};
use objc2_core_text::{CTFontManagerRegisterFontsForURL, CTFontManagerScope};
use objc2_foundation::{NSDictionary, NSNumber, NSString, ns_string};

const FILE: &str = "Inter-opsz-wght.ttf";
/// OpenType axis tags as 32-bit integers, the form `NSFontVariationAttribute` takes.
const WGHT: u32 = u32::from_be_bytes(*b"wght");
const OPSZ: u32 = u32::from_be_bytes(*b"opsz");

thread_local! {
    static READY: Cell<bool> = const { Cell::new(false) };
    /// Text size setting over its 14 pt default, and whether the font is the system one.
    static SCALE: Cell<CGFloat> = const { Cell::new(1.0) };
    static SYSTEM: Cell<bool> = const { Cell::new(false) };
}

/// The text size over its 14 pt default: card rows grow with it.
pub fn scale() -> CGFloat {
    SCALE.get()
}

/// Apply the text size and font settings to every font made from now on.
pub fn set_prefs(text_size: u8, font: mica_core::settings::FontName) {
    SCALE.set(CGFloat::from(text_size) / 14.0);
    SYSTEM.set(font == mica_core::settings::FontName::System);
}

/// Where `cargo xtask bundle` puts it (`resources/` is copied as is), and in debug
/// builds the source tree, so `cargo run` finds it. Release binaries do not carry the
/// builder's path (security review).
fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(macos) = exe.parent()
    {
        v.push(macos.join("../Resources/fonts/inter").join(FILE));
    }
    #[cfg(debug_assertions)]
    v.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources/fonts/inter")
            .join(FILE),
    );
    v
}

/// Register Inter once at launch; logs and falls back to the system font if missing.
pub fn register() {
    let found = candidates().into_iter().find(|p| p.is_file());
    let ok = found.is_some_and(|p| {
        CFURL::from_file_path(&p).is_some_and(|url| {
            // SAFETY: a file URL; errors are not needed beyond the bool.
            unsafe {
                CTFontManagerRegisterFontsForURL(
                    &url,
                    CTFontManagerScope::Process,
                    std::ptr::null_mut(),
                )
            }
        })
    });
    if !ok {
        eprintln!("mica: Inter not found or not registered; using the system font");
    }
    READY.set(ok);
}

/// Inter at `size` points, 400 or 600 (the only weights DESIGN.md allows), with the
/// optical size axis following the point size (14–32).
pub fn font(size: CGFloat, strong: bool) -> Retained<NSFont> {
    let size = (size * SCALE.get()).round();
    if READY.get()
        && !SYSTEM.get()
        && let Some(f) = inter(size, strong)
    {
        return f;
    }
    // SAFETY: framework constants, only read.
    let weight = unsafe {
        if strong {
            NSFontWeightSemibold
        } else {
            NSFontWeightRegular
        }
    };
    NSFont::systemFontOfSize_weight(size, weight)
}

fn inter(size: CGFloat, strong: bool) -> Option<Retained<NSFont>> {
    let axes = NSDictionary::<NSNumber, NSNumber>::from_retained_objects(
        &[&*NSNumber::new_u32(WGHT), &*NSNumber::new_u32(OPSZ)],
        &[
            NSNumber::new_f64(if strong { 600.0 } else { 400.0 }),
            NSNumber::new_f64(size.clamp(14.0, 32.0)),
        ],
    );
    // SAFETY: framework constants, only read.
    let keys = unsafe { [NSFontFamilyAttribute, NSFontVariationAttribute] };
    let vals: [&AnyObject; 2] = [ns_string!("Inter").as_ref(), axes.as_ref()];
    let attrs = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &vals);
    // SAFETY: the attributes dictionary has NSString keys and the documented value types.
    let desc = unsafe { NSFontDescriptor::fontDescriptorWithFontAttributes(Some(&attrs)) };
    NSFont::fontWithDescriptor_size(&desc, size)
        .filter(|f| f.familyName().is_some_and(|n| n.to_string() == "Inter"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_inter_registers_and_resolves() {
        register();
        assert!(READY.get(), "Inter should register from resources/fonts");
        let f = inter(14.0, true).expect("Inter resolves");
        assert_eq!(f.pointSize(), 14.0);
    }
}
