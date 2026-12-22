use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "http, p2p-adapter, db, acp, pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Management-channel auth (NAC gate)",
        name: "INV_OnlyAuthorizedManages — management ops require a valid scoped token",
        axis: Tla,
        anchor: "crates/surfaces/http manage channel; crates/database/db (nac)",
        model_ref: "MC_Auth_{Green,Red_PeerOnly,Red_Stale,Red_WrongScope}.cfg",
        tiers: &[Behavioral],
        bound_by: "proofs/tests/behavioral/nac.rs nac_management_requires_admin",
    },
    Property {
        // #4743, defra.net.management_channel: any peer can sign a token for a
        // DID it just made, so the channel runs nothing on the strength of NAC
        // being off, outside development mode.
        family: "Management-channel auth (NAC gate)",
        name: "INV_NoRunWhileOff / INV_OnlyPermittedRun / INV_Served: a peer's operation runs only while NAC is on and grants it",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/manage/serve.rs bind_actor; crates/surfaces/p2p-adapter/src/pinc.rs bind_request; crates/foundation/defra-core/src/request_context.rs with_node_acp_required; crates/database/db/src/access/nac.rs check_required_node_permissions; crates/database/db/src/nac/mod.rs decide_while_enabled; crates/database/db/src/nac/edge.rs check_all_while_enabled; crates/engine/acp/src/nac/node_acp/operations.rs check_in_order_while_enabled",
        model_ref: "MC_ManageChannelGate_{Green,Red_OffAllows,Red_TwoReads,Red_NodeFirst,Red_Unbound,Red_DevRefused}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/net/manage_channel.rs a_node_that_never_set_up_access_control_refuses_every_actor, disabling_access_control_closes_the_channel_to_its_owner_too, access_control_decides_who_manages_the_node, a_development_node_without_access_control_serves_any_actor",
    },
    Property {
        // #4753: the same requirement once the request works in a transaction.
        family: "Management-channel auth (NAC gate)",
        name: "INV_NothingWhileOff / INV_RefusedOnlyWhileOff: a request that requires NAC commits and answers nothing while it is off, in its own transaction or one already open",
        axis: Tla,
        anchor: "crates/database/db/src/access/nac.rs require_node_acp, require_node_acp_in_txn, decide_required; crates/database/db/src/txn/registry/lifecycle.rs exec_in_txn, exec_read; crates/database/db/src/txn/registry/mod.rs in_txn_for; crates/engine/query/src/runner/executor.rs prepare_request, run_prepared; crates/engine/query/src/fetcher.rs require_node_acp",
        model_ref: "MC_NodeAcpRequired_{Green,Red_EdgeOnly,Red_OwnOnly,Red_NotRecorded,Red_DevRefused}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/nac/required.rs every_decision_outside_a_transaction_refuses_while_it_is_off, every_decision_in_a_transaction_refuses_while_it_is_off, turning_it_off_between_the_check_and_the_commit_aborts_the_write, an_attempt_refuses_what_only_its_transaction_sees_is_off, development_mode_serves_it_while_off",
    },
    Property {
        family: "Management-channel auth (NAC gate)",
        name: "the_ordinary_check_allows_everyone_while_off / required_allows_only_a_holder_while_on / required_agrees_while_on",
        axis: Lean,
        anchor: "crates/database/db/src/nac/mod.rs decide_while_enabled, decide; crates/database/db/src/access/nac.rs check_required_node_permissions",
        model_ref: "NacToggle (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
