//! The pool's one error type.

/// What can go wrong submitting to, waiting on or running the pool.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A blocking wait was called on a worker thread, where it would wait on
    /// the very thread that has to finish the work.
    #[error("a blocking wait was called on a worker thread; await the completion instead")]
    OnWorker,
    /// A worker-local call (`spawn_local`, `sleep`) was made off a worker.
    #[error("this call works only on a worker thread")]
    NotOnWorker,
    /// The pool is shut down, or shut down before the task ran or finished.
    #[error("the worker pool is shut down")]
    ShutDown,
    /// The task panicked; the worker went on.
    #[error("task {task} panicked: {message}")]
    Panicked {
        /// The task's name.
        task: &'static str,
        /// The panic message.
        message: String,
    },
    /// A target named a worker the pool does not have.
    #[error("worker {index} does not exist; the pool has {workers}")]
    NoSuchWorker {
        /// The index asked for.
        index: usize,
        /// How many workers there are.
        workers: usize,
    },
    /// A target named a node with no worker.
    #[error("no worker runs on node {0}")]
    NoSuchNode(usize),
    /// A wait passed its deadline.
    #[error("the wait timed out")]
    TimedOut,
    /// The configuration cannot be run.
    #[error("invalid worker pool configuration: {0}")]
    Config(String),
    /// A thread could not be started.
    #[error("could not start a pool thread: {0}")]
    Spawn(String),
    /// A completion was polled again after it returned its result.
    #[error("the completion already returned its result")]
    Consumed,
    /// A submission that may not wait found no room on the worker.
    #[error("the worker has no room for more work now; try again")]
    Full,
    /// The calling thread's CPU set could not be restricted.
    #[error("could not restrict this thread's CPUs: {0}")]
    Affinity(String),
}

impl Error {
    /// The sentence shown to a caller when work fails on the pool.
    pub fn caller_message(&self) -> &'static str {
        match self {
            Error::ShutDown => "the node is shutting down; try again",
            _ => "the request failed on an internal error; see the node's log",
        }
    }

    /// Logs that `work` did not finish on the pool because of this error (a
    /// warning while the pool shuts down, an error otherwise) and returns the
    /// one sentence its caller is told.
    pub fn report(&self, work: &str) -> &'static str {
        match self {
            Error::ShutDown => {
                tracing::warn!(work, "work did not run: the worker pool is shut down");
            }
            error => {
                tracing::error!(work, %error, "work failed on the worker pool");
            }
        }
        self.caller_message()
    }
}
