use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http, cli, db, integration-test";
const PLAN: &str = "crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names; crates/entry-points/cli/src/commands/client/collection/document.rs CollectionDeleteArgs::execute; crates/database/db/src/collection/ops/delete.rs DB::delete_collections_as";
const CASE: &str = "tools/integration-test/tests/testo/collection/delete_members.rs an_empty_member_refuses_the_whole_batch, http_keeps_spaces_in_collection_names, the_cli_trims_without_dropping_members";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deleting collections preserves all comma-separated members",
        name: "Deleting collections preserves all comma-separated members",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "CollectionDeleteMembers.count / gap / literal",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Deleting collections preserves all comma-separated members",
        name: "INV_Batch",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_CollectionDeleteMembers_{Green,Red_http,Red_cli,Red_Trim,Red_Literal,Red_Duplicate,Red_Partial}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
