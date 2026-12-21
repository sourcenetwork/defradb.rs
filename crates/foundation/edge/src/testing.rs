//! Network runtimes for tests of components that take an [`Edge`] at
//! construction: one a test binary's tests share, and one a test runs on
//! alone with its clock paused.

#[cfg(not(target_arch = "wasm32"))]
use std::future::Future;
use std::num::NonZeroUsize;

use regolith::sync::Lazy;

use crate::{Edge, EdgeConfig, EdgeRuntime};

static RUNTIME: Lazy<EdgeRuntime> = Lazy::new(start);

fn start() -> EdgeRuntime {
    EdgeRuntime::start(EdgeConfig {
        threads: NonZeroUsize::new(2),
        thread_name: "defra-edge-test".to_string(),
        ..EdgeConfig::default()
    })
    .expect("the test network runtime starts")
}

/// A handle onto the runtime this test binary shares, started on first
/// use and stopped when the process exits.
pub fn edge() -> Edge {
    RUNTIME.edge().clone()
}

/// A loopback address no test listener holds, below the ephemeral ranges of
/// Linux (from 32,768) and macOS (from 49,152).
///
/// A port the system hands out for port 0 can be taken by another node's
/// outgoing connection before the node that was given it binds, so tests of
/// listeners that may restart use a port from a range the system does not
/// assign. Each process starts at its own offset in the range, and holds a
/// lock file for every port it hands out until the process exits, so test
/// processes started together do not take each other's ports.
#[cfg(not(target_arch = "wasm32"))]
pub fn reserved_loopback() -> std::net::SocketAddr {
    use std::fs::TryLockError;
    use std::sync::atomic::{AtomicU16, Ordering};

    const FIRST: u16 = 20_000;
    const SPAN: u16 = 12_000;
    static NEXT: AtomicU16 = AtomicU16::new(0);
    static LOCKS: Lazy<regolith::sync::SegQueue<std::fs::File>> =
        Lazy::new(regolith::sync::SegQueue::new);

    let locks = std::env::temp_dir().join("defra-test-ports");
    std::fs::create_dir_all(&locks).expect("the test port lock directory");
    let start = u16::try_from(std::process::id() % u32::from(SPAN))
        .expect("a process offset within the port span");
    loop {
        let step = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(
            step < SPAN,
            "no free loopback port below the ephemeral range"
        );
        let port = FIRST + (start + step) % SPAN;
        let path = locks.join(port.to_string());
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .unwrap_or_else(|error| {
                panic!("cannot open the test port lock {}: {error}", path.display())
            });
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => {
                panic!("cannot lock the test port lock {}: {error}", path.display());
            }
        }
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            // The locks stay held in the process-wide queue until the process
            // exits, when the OS closes the files and releases them: this
            // process must not reuse a port it handed out.
            LOCKS.push(lock);
            return listener
                .local_addr()
                .expect("a bound loopback listener has its address");
        }
    }
}

/// Runs `test` as `#[nuclei::test(start_paused = true)]` runs a test: on a
/// runtime of its own whose clock stands still until the test advances it
/// or nothing on the runtime has work. `test` is given the runtime's
/// handle, so the tasks of the components it builds run on the paused
/// clock too. The runtime stops once `test` ends.
#[cfg(not(target_arch = "wasm32"))]
pub fn paused<M, F>(test: M) -> F::Output
where
    M: PausedCallback<F>,
    F: Future,
{
    let runtime = EdgeRuntime::start(EdgeConfig {
        threads: NonZeroUsize::new(1),
        thread_name: "defra-edge-paused-test".to_string(),
        ..EdgeConfig::default()
    })
    .expect("the paused test network runtime starts");
    let edge = runtime.edge().clone();
    let output = edge
        .block_on(async {
            nuclei::time::pause();
            test(edge.clone()).await
        })
        .expect("the test runs to its end");
    let _ = runtime.shutdown();
    output
}

#[cfg(not(target_arch = "wasm32"))]
pub trait PausedCallback<F>: FnOnce(Edge) -> F
where
    F: Future,
{
}

#[cfg(not(target_arch = "wasm32"))]
impl<CallbackImplementation, F> PausedCallback<F> for CallbackImplementation
where
    F: Future,
    CallbackImplementation: FnOnce(Edge) -> F + ?Sized,
{
}
