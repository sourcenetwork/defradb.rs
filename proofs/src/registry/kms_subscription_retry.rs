use super::{Axis::*, Property, Tier::*};

/// The retry protocol lives on the network edge of p2p.
pub(super) const CRATES: &str = "p2p, edge";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "KMS subscription retry",
        name: "INV_RetryGuards: stop at shutdown and retain confirmed joins",
        axis: Tla,
        anchor: "crates/database/p2p/src/kms/pubsub_transport.rs start_subscription_retry, retry_subscriptions",
        model_ref: "MC_KmsSubscriptionRetry_{Green,Red_Stop,Red_Rejoin}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/p2p/src/kms/pubsub_transport.rs subscription_retry_drains_while_the_transport_is_retained, a_named_hub_outage_does_not_fail_transport_construction",
    },
    Property {
        family: "KMS subscription retry",
        name: "confirmed_stays, stopped_never_attempts, confirmed_never_attempts",
        axis: Lean,
        anchor: "crates/database/p2p/src/kms/pubsub_transport.rs start_subscription_retry, retry_subscriptions",
        model_ref: "KmsSubscriptionRetry (lake build)",
        tiers: &[Behavioral],
        bound_by: "crates/database/p2p/src/kms/pubsub_transport.rs subscription_retry_drains_while_the_transport_is_retained, a_named_hub_outage_does_not_fail_transport_construction",
    },
];
