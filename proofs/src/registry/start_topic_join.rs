use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The KMS's and the default topics are tried once at start. One no
        // hub confirms is retried in the background, so a hub that is down
        // does not keep the node from starting.
        family: "start topic join",
        name: "INV_StartNotRefused / INV_NoTopicLost / INV_NoRetryAfterStop: a hub that is down never refuses a node's start, a running node has each start topic joined or being retried, and no retry outlives the node",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/subscriptions/start_topics.rs SyncCoordinator::join_start_topics, SyncCoordinator::retry_start_topic",
        model_ref: "MC_StartTopicJoin_{Green,Red_FailFast,Red_NoRetry,Red_RetryAfterStop}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/subscriptions/tests.rs failed_start_topic_is_joined_in_the_background, shutdown_ends_the_retry_of_a_start_topic; tools/integration-test/tests/testo/net/hub_members.rs a_node_naming_only_a_hub_that_does_not_list_it_starts_but_joins_no_topic",
    },
];
