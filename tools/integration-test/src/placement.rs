//! Test nodes run many to a host, and each process's CPU ledger knows only
//! itself, so pinned nodes would all put worker N on the same CPU. This crate
//! unpins the workers of nodes built by [`node_builder`], of configs passed to
//! [`unpin_workers`] and, by default, of its `defradb start` processes.

use defra_node::NodeBuilder;

/// The `defradb start` flag and value that run a node unpinned. The flag wins
/// over `config.yaml` and is refused when given twice: a scenario's process
/// omits it where its flags or config name a placement, and
/// [`crate::launcher::ProcessSpec::defradb`] always adds it.
pub(crate) const UNPINNED_START: [&str; 2] = ["--worker-placement", "unpinned"];

/// A builder of a node whose workers run unpinned, every other worker setting
/// at its default. The node's network runtime needs nothing: one built for a
/// counted number of threads, as the process's and a node's own are, holds no
/// CPU.
pub fn node_builder() -> NodeBuilder {
    NodeBuilder::default().with_workers(workers::Config {
        placement: workers::Placement::Unpinned,
        ..Default::default()
    })
}

/// Runs the workers of the CLI node `config` starts unpinned, as
/// [`node_builder`] does a `defra-node` one's.
pub fn unpin_workers(config: &mut cli::config::Config) {
    config.workers.placement = Some(UNPINNED_START[1].to_owned());
}
