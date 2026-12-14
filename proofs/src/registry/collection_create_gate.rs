use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "acp, db, query (the collection create gate, #3490)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A create in a collection whose policy gates creates is decided
        // in its own transaction, where the engine registers the document.
        family: "Collection create gate",
        name: "INV_NoSquat / INV_NoAnonymous: whoever holds a gated document's ID was admitted by the rights when its create committed, and no anonymous create commits",
        axis: Tla,
        anchor: "crates/database/db/src/write/create/gate.rs create_gate; crates/database/db/src/write/autocommit/helpers.rs register_created_doc; crates/engine/acp/src/create_decision.rs authorize_create_through",
        model_ref: "MC_CreateGate_{Green_Local,Red_LocalUngated,Red_AnonymousAdmitted}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/create_gate/local_gate.rs a_refused_create_stores_nothing_and_an_admitted_one_takes_its_id, an_anonymous_create_in_a_gated_collection_is_refused",
    },
    Property {
        family: "Collection create gate",
        name: "decide_is_reference / arrow_needs_its_relation / other_never_admits: deciding `create` by one check per linked object is acp-rs's check_create, an arrow through an absent relationship never admits, and a name that is not an arrow admits nothing",
        axis: Lean,
        anchor: "crates/engine/acp/src/create_decision.rs authorize_create, admits",
        model_ref: "CreateDecision (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/create_decision_tests.rs an_arrow_holds_when_the_linked_object_grants_its_name, intersections_and_differences_combine_the_checks, an_arrow_through_a_relation_the_document_lacks_never_holds, a_name_that_is_not_an_arrow_never_admits",
    },
];
