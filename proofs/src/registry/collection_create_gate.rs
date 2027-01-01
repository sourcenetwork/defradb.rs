use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "acp, db, query (the collection create gate, #3490)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A create in a collection whose policy gates creates is decided
        // before it writes: on Vera's certified state outside the
        // transaction, or in the transaction under the local engine. Vera
        // decides again at registration; a document it does not hold is
        // read by nobody but the creator this node admitted, a refusal is
        // final and hides it from that creator too, and a replica refused as
        // a create is parked after a bounded number of sends. Under the local
        // engine a later link through a relation the create follows is
        // decided as a create, in the transaction that stores it.
        family: "Collection create gate",
        name: "INV_NoSquat / INV_NoAnonymous / INV_HiddenUntilRegistered / INV_RefusalFinal / INV_ReplicaBounded / INV_NoForeignLink: whoever holds a gated document's ID was admitted by the state the node decided on, no anonymous create commits, nobody but the creator this node admitted reads a gated document Vera does not hold, and nobody one it refused or a takeover voided, a create refusal is never resent, a replica's refused registration is sent a bounded number of times, and under the local engine nobody links a document to an object they could not have created it under",
        axis: Tla,
        anchor: "crates/database/db/src/write/create/gate.rs create_gate; crates/database/db/src/write/prepare_create.rs resolve_create_decision, resolve_dac_policy; crates/database/db/src/write/autocommit/helpers.rs register_created_doc; crates/engine/acp/src/create_decision.rs authorize_create_through; crates/engine/acp/src/zanzibar/acp/create_gate.rs check_link; crates/engine/acp/src/pending.rs PendingRegistration::hidden, create_refused, refuse_create; crates/engine/acp/src/external/registration.rs note_failure, parked_create, MAX_REPLICA_CREATE_SENDS; crates/engine/acp/src/external/voided.rs owe_again",
        model_ref: "MC_CreateGate_{Green,Green_Local,Red_LinkUngated,Red_NoPreCheck,Red_LocalUngated,Red_AnonymousAdmitted,Red_OthersReadOwed,Red_CreatorReadsRefused,Red_RestageForgetsRefusal,Red_ArchiveOverridesRefusal,Red_HiddenParentVouches,Red_VoidDropsGated,Red_ResendRefused,Red_StaleReauthorization,Red_ReplicaUnbounded}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/vera/create_gate.rs a_gated_collection_admits_creators_its_policy_lets_create; tools/integration-test/tests/testo/acp/dac/create_gate/local_gate.rs a_refused_create_stores_nothing_and_an_admitted_one_takes_its_id, an_anonymous_create_in_a_gated_collection_is_refused; tools/integration-test/tests/testo/acp/dac/create_gate/link_gate.rs a_link_needs_the_right_to_create_under_the_object_it_names, a_link_in_a_transaction_is_decided_in_it; crates/engine/acp/src/external/registration.rs a_create_refusal_is_final_and_hides_the_document_from_its_creator, a_refused_gated_document_stays_hidden_while_it_is_sent_again, a_replica_refused_as_a_create_is_parked_after_its_bound; crates/engine/acp/src/pending.rs only_a_waiting_local_create_is_shown_to_its_creator, a_refused_registration_staged_again_stays_hidden; crates/entry-points/defra-node/tests/embedded_vera/owed_create.rs a_creator_reads_its_gated_create_while_vera_is_owed_it; crates/engine/acp/src/external/voided_tests.rs a_voided_registration_with_derived_relationships_stays_hidden_from_its_creator",
    },
    Property {
        family: "Collection create gate",
        name: "decide_is_reference / arrow_needs_its_relation / other_never_admits / link_needs_its_own_object / an_existing_link_must_not_vouch / a_link_is_no_wider_than_a_create / other_relations_are_free: deciding `create` by one check per linked object is acp-rs's check_create, an arrow through an absent relationship never admits, and a name that is not an arrow admits nothing; a later link through a relation the create follows is decided on the object it names, whatever the document already links",
        axis: Lean,
        anchor: "crates/engine/acp/src/create_decision.rs authorize_create, admits, followed_relations; crates/engine/acp/src/zanzibar/acp/create_gate.rs check_link",
        model_ref: "CreateDecision (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/create_decision_tests.rs an_arrow_holds_when_the_linked_object_grants_its_name, intersections_and_differences_combine_the_checks, an_arrow_through_a_relation_the_document_lacks_never_holds, a_name_that_is_not_an_arrow_never_admits; crates/engine/acp/tests/integration/link_gate.rs an_owner_links_only_objects_it_may_create_under, a_link_keeps_the_other_relations_of_the_create",
    },
    Property {
        // A create under a parent the node still owes Vera is decided on
        // the node's live record of it, and its registration waits for the
        // parent's and for the grant it was admitted on: a refusal at
        // registration is final and deletes the document.
        family: "Collection create gate",
        name: "INV_OnRecord / INV_NoLostChild / INV_ChildOfHeld: a child is made under an owed parent only by somebody a live record or Vera shows the right of, over a parent, one grant on it and one ungated grandparent the child is refused for good only when the parent or the grant or grandparent its maker's right came from was refused, or the grant taken back, and Vera holds no child of a parent it does not hold",
        axis: Tla,
        anchor: "crates/engine/acp/src/owed_create.rs OwedCreate::decide; crates/engine/acp/src/pending.rs PendingRegistration::vouches; crates/database/db/src/write/create/gate.rs create_gate; crates/engine/acp/src/external/held.rs waits_for, settle_awaited; crates/engine/acp/src/external/registration_batch.rs follows, send_group",
        model_ref: "MC_OwedParent_{Green,Red_ClaimedCreator,Red_StuckCounts,Red_RevokedCounts,Red_ChildFirst,Red_GrantNotAwaited,Red_GrandNotAwaited}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/embedded_vera/owed_parent.rs a_child_is_created_in_the_transaction_that_creates_its_parent, a_child_is_created_while_its_committed_parent_is_still_owed, an_actor_the_creator_granted_creates_under_the_owed_parent, a_stranger_creates_nothing_under_an_owed_parent; crates/engine/acp/src/owed_create_tests.rs a_record_that_is_not_waiting_for_its_first_answer_admits_nobody, a_grant_counts_when_the_creator_made_it_and_until_it_is_taken_back, a_registration_follows_its_parents, a_registration_follows_the_grant_it_was_admitted_on, a_registration_follows_the_house_it_was_admitted_through, a_child_of_a_parent_refused_for_good_is_refused_for_good",
    },
    Property {
        family: "Collection create gate",
        name: "admitted_holds_once_registered / a_dead_record_admits_nobody / a_difference_must_not_admit / an_unasked_name_changes_nothing: whoever the owed records admit holds the name once those objects are registered with at least what the records say, a record that is not live admits nobody, and a grant of a name the decision never asks for changes no answer",
        axis: Lean,
        anchor: "crates/engine/acp/src/owed_create.rs OwedCreate, asked_names; crates/engine/acp/src/external/voided.rs OwedAgain::basis",
        model_ref: "OwedCreate (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/owed_create_tests.rs the_creator_of_an_owed_object_creates_under_it_and_a_stranger_does_not, an_owed_object_passes_on_what_the_provider_grants_on_the_object_it_names, an_intersection_needs_both_sides_and_a_difference_admits_only_the_owner, a_registration_owed_again_does_not_wait_for_a_grant_its_create_never_asks_for",
    },
];
