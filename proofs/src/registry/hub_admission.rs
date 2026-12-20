use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pinc, cli";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // A closed hub admits only the peers it lists: one answer (HubMembers)
    // is the endpoint's access hook, asked for every session and topic
    // message origin, and the relay role's, asked for every carrier. Each
    // RED drops one of the two hooks.
    family: "hub admission",
    name: "INV_OnlyMembersHeld / INV_OnlyMembersHear / INV_OnlyMembersRelayed / LIVE_MembersHear: a closed hub holds sessions and carriers of its members only, carries topic messages and relays only between members, and its members still hear each other",
    axis: Tla,
    anchor: "crates/database/pinc/src/hub_members.rs HubMembers; crates/database/pinc/src/hub.rs spawn_hub",
    model_ref: "MC_HubAdmission_{Green_Closed,Green_Empty,Green_Open,Red_NoSessionCheck,Red_NoCarrierCheck}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/net/hub_members.rs a_closed_hub_relays_only_between_its_members, a_closed_hub_carries_no_document_to_a_node_it_does_not_list, members_replicate_a_document_through_a_closed_hub, a_node_naming_only_a_hub_that_does_not_list_it_starts_but_joins_no_topic; crates/database/pinc/src/tests/hub_members.rs a_closed_hub_confirms_its_members_join_and_a_node_it_refuses_hears_why_its_join_failed",
}];
