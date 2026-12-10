use std::time::Duration;

use kovan_queue::seg_queue::SegQueue;

/// How long shutdown waits for a worker or edge task to reach its next poll.
const TASK_STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// How long node shutdown waits for an in-flight compiled-query blocking job to
/// finish and release the cache directory lock. Bounded so a wedged job cannot
/// stall teardown indefinitely; if it expires, shutdown logs that the
/// `compiled-queries` cache directory may remain locked until the job exits.
const COMPILED_QUERY_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// The tasks a node owns, each holding the database open until stopped.
pub struct BackgroundTasks {
    tasks: SegQueue<Background>,
}

impl BackgroundTasks {
    pub(crate) fn new<Task>(tasks: impl IntoIterator<Item = Task>) -> Self
    where
        Task: Into<Background>,
    {
        let queue = SegQueue::new();
        for task in tasks {
            queue.push(task.into());
        }
        Self { tasks: queue }
    }

    pub(crate) fn push<Task>(&self, task: Task)
    where
        Task: Into<Background>,
    {
        self.tasks.push(task.into());
    }

    /// Stop and await all node-owned background tasks.
    ///
    /// Awaiting the stop is important for persistent stores: a stopped task
    /// holds the final database or compiled-query handle until it exits, which
    /// otherwise leaves the on-disk database or cache lock held after close.
    /// Every task is signalled up front so blocking jobs stop starting new work
    /// immediately; each wait is bounded, so a task that never polls again
    /// cannot stall shutdown.
    pub async fn shutdown(&self) {
        let mut tasks = Vec::new();
        while let Some(task) = self.tasks.pop() {
            task.abort();
            tasks.push(task);
        }
        for task in tasks {
            let timeout = task.stop_timeout();
            let is_compiled_queries = matches!(task, Background::CompiledQueries(_));
            if workers::timeout(timeout, task.ended()).await.is_err() {
                if is_compiled_queries {
                    tracing::warn!(
                        timeout_secs = timeout.as_secs(),
                        "compiled-query background job did not finish before the shutdown timeout; \
                         the compiled-queries cache directory may remain locked until it exits"
                    );
                } else {
                    tracing::warn!(
                        timeout_secs = timeout.as_secs(),
                        "background task did not end before the shutdown timeout"
                    );
                }
            }
        }
    }
}

pub(crate) enum Background {
    Database(db::Background),
    CompiledQueries(db::compiled_queries::CompiledQueryTask),
    Worker(workers::Background),
    Edge(edge::Service),
}

impl Background {
    fn abort(&self) {
        match self {
            Self::Database(task) => task.abort(),
            Self::CompiledQueries(task) => task.stop(),
            Self::Worker(task) => task.abort(),
            Self::Edge(task) => task.stop(),
        }
    }

    fn stop_timeout(&self) -> Duration {
        match self {
            Self::CompiledQueries(_) => COMPILED_QUERY_STOP_TIMEOUT,
            Self::Database(_) | Self::Worker(_) | Self::Edge(_) => TASK_STOP_TIMEOUT,
        }
    }

    async fn ended(self) {
        match self {
            Self::Database(task) => {
                let _ = task.await;
            }
            Self::CompiledQueries(task) => task.shutdown().await,
            Self::Worker(task) => {
                let _ = task.await;
            }
            Self::Edge(task) => task.stopped().await,
        }
    }
}

impl From<db::Background> for Background {
    fn from(task: db::Background) -> Self {
        Self::Database(task)
    }
}

impl From<db::compiled_queries::CompiledQueryTask> for Background {
    fn from(task: db::compiled_queries::CompiledQueryTask) -> Self {
        Self::CompiledQueries(task)
    }
}

impl From<workers::Background> for Background {
    fn from(task: workers::Background) -> Self {
        Self::Worker(task)
    }
}

impl From<edge::Service> for Background {
    fn from(task: edge::Service) -> Self {
        Self::Edge(task)
    }
}

/// A node dropped without [`shutdown`](BackgroundTasks::shutdown) still
/// stops its tasks, so they let go of the database and its pool. The abort
/// only signals: each task ends at its next poll on its own worker, and the
/// dropping thread, which may be one of those workers, waits for none.
/// Modeled by proofs/tla/NodeDrop.tla.
impl Drop for BackgroundTasks {
    fn drop(&mut self) {
        while let Some(task) = self.tasks.pop() {
            task.abort();
        }
    }
}

#[cfg(test)]
pub(crate) use tests::ReclaimLifecycle;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use regolith::sync::Event;

    #[derive(Default)]
    pub(crate) struct ReclaimLifecycle {
        started: Event,
        stopped: Event,
    }

    impl ReclaimLifecycle {
        pub(crate) fn start(&self) -> impl Drop + '_ {
            self.started.set();
            ReclaimLifetime(&self.stopped)
        }
    }

    struct ReclaimLifetime<'task>(&'task Event);

    impl Drop for ReclaimLifetime<'_> {
        fn drop(&mut self) {
            self.0.set();
        }
    }

    #[test]
    fn prolly_reclaim_starts_with_the_node_and_stops_on_shutdown_or_drop() {
        workers::block_on(async {
            let node = crate::Node::builder().build().await.unwrap();
            let lifecycle = Arc::clone(&node.prolly_reclaim);
            workers::timeout(Duration::from_secs(5), lifecycle.started.wait())
                .await
                .expect("the node's reclaim task started");
            assert!(!lifecycle.stopped.is_set());

            node.shutdown().await.unwrap();

            workers::timeout(Duration::from_secs(5), lifecycle.stopped.wait())
                .await
                .expect("the node's reclaim task stopped after shutdown");
            drop(node);

            let node = crate::Node::builder().build().await.unwrap();
            let lifecycle = Arc::clone(&node.prolly_reclaim);
            // Keep the workers alive so only the node's task set can stop reclaim.
            let pool = node
                .database()
                .pool()
                .expect("the second node's pool")
                .clone();
            workers::timeout(Duration::from_secs(5), lifecycle.started.wait())
                .await
                .expect("the second node's reclaim task started");
            assert!(!lifecycle.stopped.is_set());

            drop(node);

            workers::timeout(Duration::from_secs(5), lifecycle.stopped.wait())
                .await
                .expect("dropping the node stopped its reclaim task while the pool was retained");
            drop(pool);
        })
        .unwrap();
    }
}
