//! mica-media — see docs/technical-plan.md §2.

#[cfg(target_os = "macos")]
pub mod aac;
pub mod adts;
pub mod cinema_sound;
#[cfg(target_os = "macos")]
pub mod mux;
pub mod resample;

#[cfg(test)]
mod exception_tests {
    /// Release builds use panic = "unwind" so this works there too (technical plan §17).
    #[test]
    fn objc_exception_becomes_err() {
        use objc2::exception::catch;
        use objc2::{class, msg_send, runtime::AnyObject};
        let r = catch(|| unsafe {
            let arr: *mut AnyObject = msg_send![class!(NSArray), array];
            let _: *mut AnyObject = msg_send![arr, objectAtIndex: 5usize];
        });
        assert!(r.is_err(), "NSRangeException must be caught as Err");
    }
}
