//! What a node tells its peers about the query shapes it compiled, and what it does with a
//! shape a peer told it.
//!
//! Invariants: only a shape this node ran itself before it was compiled is told; a shape heard
//! from a peer is verified, type-checked and lowered locally and never passed on; the message is
//! one format byte then the plan bytes, and anything else is refused. Modelled by
//! `proofs/tla/SagaxPlanSharing.tla` and `proofs/lean/SagaxPlanEnvelope.lean`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sagax::{ArtifactOrigin, PlanArtifact, PlanEventKind};

use super::SagaxRuntime;
use crate::error::{QueryError, Result};

/// The format byte a shared plan message starts with.
pub const SHARED_PLAN_FORMAT: u8 = 1;

/// The largest shared plan message in bytes, format byte included.
pub const MAX_SHARED_PLAN_BYTES: usize = 16 * 1024;

/// The application topic the shared plans travel on.
pub const TOPIC: &str = "defradb/compiled-queries/1";

/// Takes a message to tell peers; `false` when it was not taken.
pub type ShareSink = Arc<dyn Fn(Vec<u8>) -> bool + Send + Sync>;

/// The shared plan message for `plan_bytes`, or `None` when it is empty or too large.
pub fn encode_shared_plan(plan_bytes: &[u8]) -> Option<Vec<u8>> {
    if plan_bytes.is_empty() || plan_bytes.len() >= MAX_SHARED_PLAN_BYTES {
        return None;
    }
    let mut message = Vec::with_capacity(plan_bytes.len() + 1);
    message.push(SHARED_PLAN_FORMAT);
    message.extend_from_slice(plan_bytes);
    Some(message)
}

/// The plan bytes in `message`, or `None` when it is empty, too large, of another format, or
/// carries no plan.
pub fn decode_shared_plan(message: &[u8]) -> Option<&[u8]> {
    match message.split_first() {
        Some((&SHARED_PLAN_FORMAT, plan))
            if !plan.is_empty() && message.len() <= MAX_SHARED_PLAN_BYTES =>
        {
            Some(plan)
        }
        _ => None,
    }
}

/// Whether a plan event is a shape to tell peers: compiled after this node ran it itself.
pub fn should_share(kind: PlanEventKind, exec_count: u64) -> bool {
    kind == PlanEventKind::Compiled && exec_count > 0
}

/// How many shared plans a node told, took, and dropped.
#[derive(Default)]
pub(crate) struct SharingCounters {
    pub(crate) shared: AtomicU64,
    pub(crate) received: AtomicU64,
    pub(crate) refused: AtomicU64,
    pub(crate) unsent: AtomicU64,
}

impl SagaxRuntime {
    /// Tell `sink` the shape of every plan this node compiles after running it itself.
    pub fn set_share_sink(&self, sink: ShareSink) {
        let counters = Arc::clone(&self.sharing);
        self.disseminator.set_hook(Arc::new(move |event| {
            if !should_share(event.kind, event.exec_count) {
                return;
            }
            let taken = encode_shared_plan(&event.artifact.plan_bytes).is_some_and(|m| sink(m));
            if !taken {
                counters.unsent.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }

    /// Prepare and queue the compile of a plan a peer told, unless this node has it already.
    /// Runs no job: the compile is a background job of the runtime.
    pub fn accept_peer_plan(&self, plan_bytes: &[u8]) -> Result<bool> {
        let key = self.plan_key(plan_bytes);
        if self.engine.export_plan_by_key(&key, false).is_some() {
            return Ok(false);
        }
        let artifact = PlanArtifact::build(
            key,
            plan_bytes.to_vec(),
            None,
            None,
            self.config.integrity_key.as_ref(),
        );
        self.engine
            .import_plan_artifact(&artifact, ArtifactOrigin::RemotePeer, true)
            .map_err(|e| QueryError::execution(format!("shared plan refused: {e}")))?;
        Ok(true)
    }

    /// Count one shared plan published to the peers.
    pub fn count_shared(&self) {
        self.sharing.shared.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one shared plan a peer told that this node prepared.
    pub fn count_received(&self) {
        self.sharing.received.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one message a peer sent that this node dropped.
    pub fn count_refused(&self) {
        self.sharing.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one shape this node compiled that did not reach its peers.
    pub fn count_unsent(&self) {
        self.sharing.unsent.fetch_add(1, Ordering::Relaxed);
    }
}
