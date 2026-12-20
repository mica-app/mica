//! Ending WebKit's helper processes once the last web view is gone. The shared process pool
//! lives as long as the app, and it keeps the GPU process (about 40 MB, owned by Mica) alive
//! after the web content and network processes have been told to quit.

use objc2::msg_send;
use objc2::runtime::AnyObject;

/// The GPU process id of the pool (0 when it has none). Read before the web view is torn
/// down: the pool forgets it once the web content processes are gone.
pub fn gpu_pid(pool: &AnyObject) -> i32 {
    let sel = objc2::sel!(_gpuProcessIdentifier);
    if pool.class().responds_to(sel) {
        unsafe { msg_send![pool, _gpuProcessIdentifier] }
    } else {
        0
    }
}

/// End the web content, network and GPU processes, unless another web view still needs them.
/// The SPI calls are checked at run time; if WebKit drops one, its process exits on its own
/// after a while.
pub fn end_helpers(pool: &AnyObject, store: &AnyObject, gpu: i32) {
    if crate::intro::is_open() || crate::google_import::is_open() {
        return;
    }
    let sel = objc2::sel!(_terminateAllWebContentProcesses);
    if pool.class().responds_to(sel) {
        let _: () = unsafe { msg_send![pool, _terminateAllWebContentProcesses] };
    }
    let sel = objc2::sel!(_terminateNetworkProcess);
    if store.class().responds_to(sel) {
        let _: () = unsafe { msg_send![store, _terminateNetworkProcess] };
    }
    if gpu > 1 {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: plain system call; a GPU process that is already gone makes it fail harmlessly,
        // and WebKit starts a new one the next time a web view needs it.
        unsafe { kill(gpu, 15) };
    }
}
