//! Stopping a peer, in one order for every node.

use std::sync::Arc;
use std::time::Duration;

use defra_pinc::PincTransport;
use kovan_queue::seg_queue::SegQueue;
use p2p::P2PTransport;

const TASK_STOP_TIMEOUT: Duration = Duration::from_secs(1);
const ENDPOINT_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Stops the peer once; later calls, from any clone, return immediately.
#[derive(Clone)]
pub struct PincPeerShutdown {
    /// One slot: popping hands back an owned `Parts`, so every handle is
    /// stopped here instead of at a deferred drop.
    parts: Arc<SegQueue<Parts>>,
    /// The sweeps over the peer's database, each stopped and awaited at
    /// shutdown: one still in a transaction would hold the store's close.
    sweeps: Arc<SegQueue<db::Background>>,
}

struct Parts {
    transport: PincTransport,
    coordinator: p2p::sync::SyncShutdownHandle,
    endpoint_task: p2p::Completion<edge::Task<()>>,
    retry_loop_task: crate::RetryTask,
    tasks: Vec<edge::Service>,
    /// The merges the replication loop handed to the database's pool.
    merges: workers::StopGroup,
    /// The pull loops of the views' switches, and the admission of pushed
    /// versions.
    views: edge::Scope,
    failure_recorder_task: crate::FailureRecorder,
    edge: edge::Edge,
}

/// The tasks that only consume what the transport and the coordinator
/// produce, the merges they handed to the database's pool, and what the
/// views' switches and pushes run.
pub(super) struct Consumers {
    pub(super) services: Vec<edge::Service>,
    pub(super) merges: workers::StopGroup,
    pub(super) views: edge::Scope,
}

impl PincPeerShutdown {
    pub(super) fn new(
        transport: PincTransport,
        coordinator: p2p::sync::SyncShutdownHandle,
        endpoint_task: p2p::Completion<edge::Task<()>>,
        retry_loop_task: crate::RetryTask,
        consumers: Consumers,
        failure_recorder_task: crate::FailureRecorder,
        edge: edge::Edge,
    ) -> Self {
        let Consumers {
            services: tasks,
            merges,
            views,
        } = consumers;
        let parts = SegQueue::new();
        parts.push(Parts {
            transport,
            coordinator,
            endpoint_task,
            retry_loop_task,
            tasks,
            merges,
            views,
            failure_recorder_task,
            edge,
        });
        Self {
            parts: Arc::new(parts),
            sweeps: Arc::new(SegQueue::new()),
        }
    }

    /// Holds a sweep started beside the peer, so [`shutdown`](Self::shutdown)
    /// stops it with the peer's own.
    pub fn hold_sweep(&self, sweep: db::Background) {
        self.sweeps.push(sweep);
    }

    /// No new retries, sweeps or merges on the pool, nor views' pulls and admissions, then the coordinator's
    /// own work, then the endpoint, then the tasks that only consumed what
    /// those produced, then the wait for the stopped merges to end, so none
    /// runs on into the database's close.
    pub async fn shutdown(&self) {
        let Some(Parts {
            transport,
            coordinator,
            endpoint_task,
            retry_loop_task,
            tasks,
            merges,
            views,
            failure_recorder_task,
            edge,
        }) = self.parts.pop()
        else {
            return;
        };

        stop_task(&edge, retry_loop_task, crate::RetryTask::abort).await;
        while let Some(sweep) = self.sweeps.pop() {
            stop_task(&edge, sweep, db::Background::abort).await;
        }
        merges.stop();
        if !views.drain(TASK_STOP_TIMEOUT).await.is_complete() {
            tracing::warn!("a view's pull or pushed version did not stop in time");
        }
        coordinator.shutdown().await;
        if let Err(error) = transport.shutdown().await {
            tracing::debug!(%error, "pinc transport shutdown returned an error");
        }
        drop(transport);

        for task in tasks {
            let _ = edge.timeout(TASK_STOP_TIMEOUT, task.stopped()).await;
        }
        if edge
            .timeout(TASK_STOP_TIMEOUT, merges.stopped())
            .await
            .is_err()
        {
            tracing::warn!("a merge P2P started did not stop in time; the pool's stop ends it");
        }
        stop_task(&edge, failure_recorder_task, crate::FailureRecorder::abort).await;

        let mut endpoint = std::pin::pin!(endpoint_task);
        if edge
            .timeout(ENDPOINT_STOP_TIMEOUT, endpoint.as_mut())
            .await
            .is_err()
        {
            tracing::warn!("pinc endpoint did not stop after graceful shutdown; aborting");
            endpoint.abort();
            let _ = edge.timeout(TASK_STOP_TIMEOUT, endpoint).await;
        }
    }
}

async fn stop_task<T, A>(edge: &edge::Edge, task: T, abort: A)
where
    T: std::future::Future,
    A: StopTaskCallback<T>,
{
    abort(&task);
    let _ = edge.timeout(TASK_STOP_TIMEOUT, task).await;
}

trait StopTaskCallback<T>: FnOnce(&T)
where
    T: std::future::Future,
{
}

impl<CallbackImplementation, T> StopTaskCallback<T> for CallbackImplementation
where
    T: std::future::Future,
    CallbackImplementation: FnOnce(&T) + ?Sized,
{
}
