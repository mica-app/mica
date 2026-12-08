//! The one tokio runtime (technical plan §3, hard requirement): 2 workers, 2 blocking
//! threads, 256 KiB stacks. No other crate creates a runtime.

use tokio::runtime::{Builder, Runtime};

const WORKER_THREADS: usize = 2;
const MAX_BLOCKING_THREADS: usize = 2;
const THREAD_STACK_SIZE: usize = 256 * 1024;

fn builder() -> Builder {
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    #[test]
    fn shape_matches_the_plan() {
        assert_eq!(
            (WORKER_THREADS, MAX_BLOCKING_THREADS, THREAD_STACK_SIZE),
            (2, 2, 262_144)
        );
        let rt = build().unwrap();
        assert_eq!(rt.metrics().num_workers(), 2);

        // Two blocking tasks run together (they meet at a barrier), and a third waits
        // until one of them finishes.
        let meet = Arc::new(Barrier::new(2));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let third_ran = Arc::new(AtomicBool::new(false));
        rt.block_on(async {
            let hs: Vec<_> = (0..2)
                .map(|_| {
                    let (meet, rx) = (meet.clone(), release_rx.clone());
                    tokio::task::spawn_blocking(move || {
                        meet.wait();
                        rx.lock().unwrap().recv().unwrap();
                    })
                })
                .collect();
            let flag = third_ran.clone();
            let third = tokio::task::spawn_blocking(move || flag.store(true, Ordering::SeqCst));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                !third_ran.load(Ordering::SeqCst),
                "a third blocking thread started"
            );
            release_tx.send(()).unwrap();
            release_tx.send(()).unwrap();
            for h in hs {
                h.await.unwrap();
            }
            third.await.unwrap();
        });
        assert!(third_ran.load(Ordering::SeqCst));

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
