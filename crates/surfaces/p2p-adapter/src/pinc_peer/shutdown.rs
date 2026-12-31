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
    rpc: crate::rpc::RpcSlot,
}

struct Parts {
    transport: PincTransport,
    coordinator: p2p::sync::SyncShutdownHandle,
    endpoint_task: p2p::Completion<edge::Task<()>>,
    retry_loop_task: crate::RetryTask,
    tasks: Vec<edge::Service>,
    /// The merges the replication loop handed to the database's pool.
    merges: workers::StopGroup,
    failure_recorder_task: crate::FailureRecorder,
    edge: edge::Edge,
}

/// The tasks that only consume what the transport and the coordinator
/// produce, the merges they handed to the database's pool, and what serves
/// peers' calls.
pub(super) struct Consumers {
    pub(super) services: Vec<edge::Service>,
    pub(super) merges: workers::StopGroup,
    pub(super) rpc: crate::rpc::RpcSlot,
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
            rpc,
        } = consumers;
        let parts = SegQueue::new();
        parts.push(Parts {
            transport,
            coordinator,
            endpoint_task,
            retry_loop_task,
            tasks,
            merges,
            failure_recorder_task,
            edge,
        });
        Self {
            parts: Arc::new(parts),
            sweeps: Arc::new(SegQueue::new()),
            rpc,
        }
    }

    /// Serves no further call of a peer. Those running go on until
    /// [`shutdown`](Self::shutdown).
    pub fn stop_serving(&self) {
        self.rpc.close();
    }

    /// Serves no further call of a peer, and waits up to 30 seconds for those
    /// running, for a caller that must stop what they use before the peer.
    pub async fn drain_calls(&self) {
        self.rpc.drain().await;
    }

    /// Holds a sweep started beside the peer, so [`shutdown`](Self::shutdown)
    /// stops it with the peer's own.
    pub fn hold_sweep(&self, sweep: db::Background) {
        self.sweeps.push(sweep);
    }

    /// Peers' calls first, then no new retries, sweeps or merges on the pool, then the
    /// coordinator's own work, then the endpoint, then the tasks that only consumed what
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
            failure_recorder_task,
            edge,
        }) = self.parts.pop()
        else {
            return;
        };

        self.drain_calls().await;
        stop_task(&edge, retry_loop_task, crate::RetryTask::abort).await;
        while let Some(sweep) = self.sweeps.pop() {
            stop_task(&edge, sweep, db::Background::abort).await;
        }
        merges.stop();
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
