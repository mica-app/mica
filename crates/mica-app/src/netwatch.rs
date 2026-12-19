//! Tells the app when the network comes back, so screens that failed because the internet
//! was gone load by themselves. The system calls us (NWPathMonitor): nothing polls.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use dispatch2::DispatchQueue;

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
    fn nw_path_monitor_set_update_handler(
        monitor: *mut c_void,
        handler: &block2::DynBlock<dyn Fn(*mut c_void)>,
    );
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_get_status(path: *mut c_void) -> i32;
}

/// `nw_path_status_satisfied`: there is a route out.
const SATISFIED: i32 = 1;

/// Whether a path update that reports `up` is the network coming back after it was down.
fn came_back(was_up: &AtomicBool, up: bool) -> bool {
    !was_up.swap(up, Ordering::AcqRel) && up
}

static WAS_UP: AtomicBool = AtomicBool::new(true);

/// Whether the Mac has a usable network path (true until the first report says otherwise).
pub(crate) fn online() -> bool {
    WAS_UP.load(Ordering::Acquire)
}

/// Start watching. Called once, at launch; the monitor lives as long as the app.
pub(crate) fn start() {
    let handler = RcBlock::new(|path: *mut c_void| {
        // SAFETY: `path` is the nw_path_t the system passes to the handler.
        let up = unsafe { nw_path_get_status(path) } == SATISFIED;
        #[cfg(feature = "test-hooks")]
        eprintln!("mica: netwatch up={up}");
        if came_back(&WAS_UP, up) {
            crate::on_main(|d| d.network_back());
        }
    });
    let queue = DispatchQueue::new("mica.netwatch", None);
    // SAFETY: plain Network.framework calls; the monitor retains the queue and the handler
    // and is never released (it runs for the life of the app).
    unsafe {
        let m = nw_path_monitor_create();
        nw_path_monitor_set_queue(m, (&*queue as *const DispatchQueue).cast_mut().cast());
        nw_path_monitor_set_update_handler(m, &handler);
        nw_path_monitor_start(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_down_then_up_counts_as_coming_back() {
        let was_up = AtomicBool::new(true);
        assert!(!came_back(&was_up, true), "still up");
        assert!(!came_back(&was_up, false), "going down");
        assert!(!came_back(&was_up, false), "still down");
        assert!(came_back(&was_up, true), "back");
        assert!(!came_back(&was_up, true), "and stays up");
    }
}
