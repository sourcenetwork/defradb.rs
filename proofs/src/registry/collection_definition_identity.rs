use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema, defra-core, db, query";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Collection definition identity",
    // A branchable or dagless collection must reach a peer that holds only its
    // definition block, so each flag is in the delta for every schema; the
    // root and the policy stay behind the governance gate, and a collection
    // that declares neither flag nor a root keeps the bytes, and so the ID,
    // it had. The old gate, which kept the branchable flag out of an
    // ungoverned delta, is the RED witness: its peer reads a branchable
    // collection as flat.
    name: "flat_keeps_its_identity / governed_keeps_its_identity / branchable_is_written / peer_holds_it_branchable / a_flat_definition_reads_back_flat / the_flag_is_in_the_identity / dagless_is_written / peer_holds_it_dagless / a_definition_without_dagless_reads_back_not_dagless / the_dagless_flag_is_in_the_identity / gated_loses_an_ungoverned_flag",
    axis: Lean,
    anchor: "crates/foundation/schema/src/cid.rs build_collection_delta, generate_collection_cid_governed, Commitments; crates/foundation/defra-core/src/block_delta.rs CollectionDefinitionDeltaPayload, with_branchable, with_dagless, is_false; crates/foundation/defra-core/src/ipld/to_ipld.rs and from_ipld.rs dagless flag; crates/database/db/src/merge/merge_handler/definition.rs process_collection_definition_delta_merge, uncarried_commitments",
    model_ref: "BranchableDefinitionIdentity (lake build)",
    tiers: &[Boundary],
    bound_by: "crates/engine/query/src/sdl_parse/identity_tests.rs an_ungoverned_identity_commits_to_branchability_alone, ungoverned_identities_are_pinned, a_governance_root_changes_the_collection_id; crates/entry-points/defra-node/tests/integration/definition_cids.rs native_definitions_keep_their_ids",
}];
