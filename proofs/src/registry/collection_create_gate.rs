use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (the collection create gate, #3490)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A create in a collection with a policy is an operation of the
        // policy's relationship log, recorded and judged in the create's own
        // transaction; the judgement watches withdrawals, so a revocation
        // that commits first makes the create run again. A create with no
        // caller identity is the node's and is judged as any other.
        family: "Collection create gate",
        name: "INV_NoSquat / INV_EveryCreateHasACreator: whoever holds a document's ID held the right to create when its create committed, and every create has a creator, the caller or the node",
        axis: Tla,
        anchor: "crates/database/db/src/write/create.rs record_create; crates/database/db/src/access/relationships/create.rs DB::record_create; crates/database/db/src/access/relationships/judge.rs judge; crates/database/db/src/write/autocommit/helpers.rs register_created_doc",
        model_ref: "MC_CreateGate_{Green_Local,Red_LocalUngated,Red_UnwatchedWithdrawal,Red_AnonymousUnbound}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/create_gate/local_gate.rs a_refused_create_stores_nothing_and_an_admitted_one_takes_its_id, an_anonymous_create_is_the_nodes_and_is_judged_as_the_nodes",
    },
];
