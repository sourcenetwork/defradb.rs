use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http, integration-test";
const PLAN: &str = "crates/surfaces/http/src/handlers/collections.rs delete_collection_versions; crates/surfaces/http/src/handlers/txn_header.rs txn_id_from_headers";
const CASE: &str = "tools/integration-test/tests/testo/collection_version/delete_transaction.rs a_version_delete_cannot_escape_discard; crates/surfaces/http/src/handlers/collections_tests.rs version_deletion_refuses_transaction_headers_before_dispatch";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "A version deletion cannot commit outside the selected transaction",
        name: "A version deletion cannot commit outside the selected transaction",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "VersionDeleteScope.selected / standalone / discard",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "A version deletion cannot commit outside the selected transaction",
        name: "INV_Scope",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_VersionDeleteScope_{Green,Red_live,Red_malformed,Red_empty,Red_absent,Red_Late,Red_Extra,Red_Split,Red_Discard}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
