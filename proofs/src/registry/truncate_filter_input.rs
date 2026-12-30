use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli, integration-test";
const PLAN: &str = "crates/entry-points/cli/src/commands/client/collection/document.rs TruncateArgs::execute, parse_truncate_filter; crates/entry-points/cli/src/commands/client/http_client/collection.rs HttpClient::collection_truncate";
const CASE: &str = "tools/integration-test/tests/testo/collection/truncate/cli_filter.rs only_omitting_the_filter_sends_a_bodyless_truncate; proofs/tests/behavioral/truncate_filter_input.rs an_empty_filter_never_truncates_the_collection";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Only an omitted CLI filter can request a full truncate",
        name: "Only an omitted CLI filter can request a full truncate",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "TruncateFilterInput.all_iff_missing / invalid / supplied",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Only an omitted CLI filter can request a full truncate",
        name: "INV_Request",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_TruncateFilterInput_{Green,Red_empty,Red_spaces,Red_malformed,Red_null,Red_Omit,Red_Drop,Red_Late,Red_Bare}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
