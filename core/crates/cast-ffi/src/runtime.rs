//! One shared tokio runtime for everything the core does.

use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();

/// Handle to the shared runtime, created on first use. `None` only if the OS refused to start
/// the worker threads.
pub fn try_handle() -> Option<Handle> {
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("cast-core")
                .enable_all()
                .build()
                .map_err(|e| tracing::error!("cannot start the runtime: {e}"))
                .ok()
        })
        .as_ref()
        .map(|rt| rt.handle().clone())
}

/// Like [`try_handle`] for callers that can report a [`crate::CastError`].
pub fn handle() -> Result<Handle, crate::CastError> {
    try_handle().ok_or_else(|| crate::CastError::Server {
        message: "the core runtime could not start".into(),
    })
}

type Job = Box<dyn FnOnce() + Send>;

static CALLBACKS: OnceLock<Option<std::sync::mpsc::Sender<Job>>> = OnceLock::new();

/// Runs `job` on the dedicated callback thread, in submission order. Swift listeners are invoked
/// from there, so a listener that blocks can never stall the two runtime workers that carry
/// heartbeats, the HTTP server and discovery. If the thread cannot be started the job runs inline.
pub fn deliver(job: impl FnOnce() + Send + 'static) {
    let sender = CALLBACKS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("cast-callbacks".into())
            .spawn(move || {
                for job in rx {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                }
            })
            .map(|_| tx)
            .map_err(|e| tracing::error!("cannot start the callback thread: {e}"))
            .ok()
    });
    match sender {
        Some(tx) => {
            if let Err(e) = tx.send(Box::new(job)) {
                (e.0)();
            }
        }
        None => job(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Barrier,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use super::*;

    #[test]
    fn a_blocked_callback_does_not_stall_the_runtime() {
        let gate = Arc::new(Barrier::new(2));
        let release = gate.clone();
        deliver(move || {
            release.wait();
        });
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let rt = handle().unwrap();
        rt.block_on(async {
            tokio::spawn(async move { flag.store(true, Ordering::SeqCst) })
                .await
                .unwrap();
        });
        assert!(
            ran.load(Ordering::SeqCst),
            "runtime tasks run while a callback is blocked"
        );
        gate.wait();
    }

    #[test]
    fn callbacks_run_in_order_and_survive_a_panicking_one() {
        let (tx, rx) = std::sync::mpsc::channel();
        let a = tx.clone();
        deliver(move || a.send(1).unwrap());
        deliver(|| {
            #[allow(clippy::panic)]
            {
                panic!("listener bug");
            }
        });
        deliver(move || tx.send(2).unwrap());
        let got: Vec<i32> = (0..2)
            .map(|_| rx.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        assert_eq!(got, [1, 2]);
    }
}
