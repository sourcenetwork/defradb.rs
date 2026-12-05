//! The node each submission went to.
//!
//! A switch stops the node a submission was sent to and starts another in
//! its place, behind the same link. The provider's wait for the receipt
//! then asks the new node, which never took the submission: a backup takes
//! none, and the active device it follows was never sent this one. Unless
//! one of its asks fell between the old node stopping and the new one
//! serving, the wait would ask until its deadline. The record lets the
//! transport answer such an ask as the stopped node would: the submission
//! gets no answer, and the provider keeps it owed for the next node
//! (proofs/tla/EmbeddedReceiptSwitch.tla).

use regolith::sync::Atom;
use vera_jsonrpc::LocalRpc;

/// How many submissions the record keeps. The provider sends one at a time
/// through its worker; the oldest entry is dropped first, and a dropped
/// submission's wait only loses the early answer.
pub(crate) const KEPT: usize = 64;

/// Whether a node has stopped.
pub(crate) trait Stops: Clone + Send + Sync + 'static {
    fn stopped(&self) -> bool;
}

impl Stops for LocalRpc {
    fn stopped(&self) -> bool {
        self.method_names().is_empty()
    }
}

#[derive(Clone)]
struct Entry<N> {
    submission: String,
    node: N,
}

/// The node each of the last [`KEPT`] submissions was sent to, by
/// submission ID.
pub(crate) struct Sent<N = LocalRpc>(Atom<Vec<Entry<N>>>)
where
    N: Stops;

impl<N> Sent<N>
where
    N: Stops,
{
    pub(crate) fn new() -> Self {
        Self(Atom::new(Vec::new()))
    }

    /// Notes that `node` took `submission`.
    pub(crate) fn record(&self, submission: &str, node: &N) {
        let submission = submission.to_ascii_lowercase();
        self.0.rcu(|entries| {
            let mut kept: Vec<Entry<N>> = entries
                .iter()
                .filter(|entry| entry.submission != submission)
                .cloned()
                .collect();
            if kept.len() >= KEPT {
                kept.drain(..=kept.len() - KEPT);
            }
            kept.push(Entry {
                submission: submission.clone(),
                node: node.clone(),
            });
            kept
        });
    }

    /// Whether the node `submission` was sent to has stopped. A stopped
    /// node's submission is forgotten: its wait ends with this answer.
    pub(crate) fn taken_by_stopped(&self, submission: &str) -> bool {
        let submission = submission.to_ascii_lowercase();
        let stopped = self
            .0
            .load_clone()
            .iter()
            .any(|entry| entry.submission == submission && entry.node.stopped());
        if stopped {
            self.forget(&submission);
        }
        stopped
    }

    /// Forgets `submission`, whose receipt came.
    pub(crate) fn forget(&self, submission: &str) {
        let submission = submission.to_ascii_lowercase();
        self.0.rcu(|entries| {
            entries
                .iter()
                .filter(|entry| entry.submission != submission)
                .cloned()
                .collect()
        });
    }

    /// Forgets every submission, and with them every node.
    #[cfg(any(feature = "node", test))]
    pub(crate) fn clear(&self) {
        self.0.store(Vec::new());
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.load_clone().len()
    }
}

#[cfg(test)]
mod tests;
