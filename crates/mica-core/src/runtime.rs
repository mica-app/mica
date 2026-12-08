//! The one tokio runtime (technical plan §3, hard requirement): 2 workers, 2 blocking
//! threads, 256 KiB stacks. No other crate creates a runtime.

use tokio::runtime::{Builder, Runtime};

pub const WORKER_THREADS: usize = 2;
pub const MAX_BLOCKING_THREADS: usize = 2;
pub const THREAD_STACK_SIZE: usize = 256 * 1024;

/// The builder with Mica's shape; [`build`] is what the app calls.
pub fn builder() -> Builder {
    let mut b = Builder::new_multi_thread();
    b.worker_threads(WORKER_THREADS)
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .thread_stack_size(THREAD_STACK_SIZE)
        .thread_name("mica-rt")
        .enable_io()
        .enable_time();
    b
}

pub fn build() -> std::io::Result<Runtime> {
    builder().build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn shape_matches_the_plan() {
        assert_eq!(
            (WORKER_THREADS, MAX_BLOCKING_THREADS, THREAD_STACK_SIZE),
            (2, 2, 262_144)
        );
        let rt = build().unwrap();
        assert_eq!(rt.metrics().num_workers(), 2);

        // At most 2 blocking tasks ever run at once.
        let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        rt.block_on(async {
            let hs: Vec<_> = (0..5)
                .map(|_| {
                    let (now, peak) = (now.clone(), peak.clone());
                    tokio::task::spawn_blocking(move || {
                        let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(n, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(40));
                        now.fetch_sub(1, Ordering::SeqCst);
                    })
                })
                .collect();
            for h in hs {
                h.await.unwrap();
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 2);

        // Tasks run on our named threads (the stack size has no getter; the constant
        // above is what `builder` passes).
        let name = rt.block_on(async {
            tokio::spawn(async { std::thread::current().name().map(String::from) })
                .await
                .unwrap()
        });
        assert_eq!(name.as_deref(), Some("mica-rt"));
    }
}
