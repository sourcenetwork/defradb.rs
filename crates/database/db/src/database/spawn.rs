//! Detached work of a database: a task of the worker that starts it, or,
//! off the pool, of the database's pool (the process's default pool where
//! it has none: a test, a one-shot tool).

use std::pin::Pin;

use futures::channel::oneshot;

#[cfg(not(target_arch = "wasm32"))]
type BoxedTask = Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>;

#[cfg(target_arch = "wasm32")]
type BoxedTask = Pin<Box<dyn std::future::Future<Output = ()> + 'static>>;

#[cfg(not(target_arch = "wasm32"))]
fn spawn_boxed(pool: Option<&workers::Pool>, name: &'static str, future: BoxedTask) {
    if let Err(error) = workers::spawn_detached(pool, name, move || future) {
        tracing::error!(task = name, %error, "detached database work did not start");
    }
}

#[cfg(target_arch = "wasm32")]
fn spawn_boxed(_pool: Option<&workers::Pool>, name: &'static str, future: BoxedTask) {
    if let Err(error) = workers::spawn_local(future) {
        tracing::error!(task = name, %error, "detached database work did not start");
    }
}

/// Runs `future` to its end with nobody awaiting it. Failing to place it is
/// said out loud: only a stopped pool refuses work.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_task<F>(pool: Option<&workers::Pool>, name: &'static str, future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    spawn_boxed(pool, name, Box::pin(future));
}

/// The browser's one worker is the page's own thread, where every task of a
/// database starts, so the work stays there; its futures are not `Send`.
#[cfg(target_arch = "wasm32")]
pub(crate) fn spawn_task<F>(pool: Option<&workers::Pool>, name: &'static str, future: F)
where
    F: std::future::Future<Output = ()> + 'static,
{
    spawn_boxed(pool, name, Box::pin(future));
}

/// [`spawn_task`] for work whose caller waits for its output. The output
/// arrives only once `future`, and all it holds, is dropped. A caller woken
/// by it never runs ahead of the task's last hold on the database: a close
/// and drop that follows lets go of the store. A database with no pool of its
/// own has nothing else that waits for the task. Work that did not start or
/// that panicked never answers, and the receiver ends canceled.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_reported<F>(
    pool: Option<&workers::Pool>,
    name: &'static str,
    future: F,
) -> oneshot::Receiver<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (done, outcome) = oneshot::channel();
    spawn_boxed(pool, name, Box::pin(report(future, done)));
    outcome
}

/// [`spawn_reported`] on the page's thread.
#[cfg(target_arch = "wasm32")]
pub(crate) fn spawn_reported<F>(
    pool: Option<&workers::Pool>,
    name: &'static str,
    future: F,
) -> oneshot::Receiver<F::Output>
where
    F: std::future::Future + 'static,
    F::Output: 'static,
{
    let (done, outcome) = oneshot::channel();
    spawn_boxed(pool, name, Box::pin(report(future, done)));
    outcome
}

/// Awaits `future` and only then sends its output: the await takes the
/// future and drops it as it ends, before the send.
async fn report<F>(future: F, done: oneshot::Sender<F::Output>)
where
    F: std::future::Future,
{
    let output = future.await;
    let _ = done.send(output);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::pin::Pin;
    use std::sync::mpsc;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use super::spawn_reported;

    /// How long either side waits on the other before the test gives up.
    const DEADLINE: Duration = Duration::from_secs(10);

    /// Something the work holds, the database in the code. Its drop says it
    /// started, then holds on until the test has looked at the output.
    struct Held {
        dropping: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Drop for Held {
        fn drop(&mut self) {
            let _ = self.dropping.send(());
            let _ = self.release.recv_timeout(DEADLINE);
        }
    }

    /// Work that ends holding `Held` still: a future is not obliged to let go
    /// of what it holds when it returns its output, so only dropping the
    /// future does.
    struct Work {
        held: Held,
    }

    impl std::future::Future for Work {
        type Output = u32;

        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<u32> {
            let _ = &self.held;
            Poll::Ready(7)
        }
    }

    #[mantra_macros::req_test("defra.db.detached_work_lets_go_first")]
    #[test]
    fn a_reported_task_lets_go_of_what_it_holds_before_its_output_arrives() {
        let (dropping, started) = mpsc::channel();
        let (let_go, release) = mpsc::channel();
        let mut outcome = spawn_reported(
            None,
            "test::reported",
            Work {
                held: Held { dropping, release },
            },
        );
        started
            .recv_timeout(DEADLINE)
            .expect("the work ran and its future is being dropped");
        // The future is mid-drop: what it holds is still held.
        let early = outcome.try_recv();
        let_go.send(()).expect("the drop waits for the release");
        assert!(
            matches!(early, Ok(None)),
            "the output reached the caller while the work still held what it captured: {early:?}"
        );
        assert_eq!(
            workers::block_on(outcome).expect("on a thread").ok(),
            Some(7),
            "the output arrives once the work let go"
        );
    }
}
