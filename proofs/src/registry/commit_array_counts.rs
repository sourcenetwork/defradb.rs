use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const RUNNER: &str = "crates/engine/query/src/runner/commits/aggregate.rs is_history_summary, QueryRunner::count_commit_aggregate_values; crates/engine/query/src/runner/commits.rs QueryRunner::execute_commits_query";
const CASES: &str = "tools/integration-test/tests/testo/query/commits/array_counts.rs counts_without_sibling_fields, explicit_group_totals_include_the_update; tools/integration-test/tests/legacy/query/commits_aggregate.rs rust_commits_aggregate";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Commit array counts",
        name: "Array counts retain all rows of the selected page without a scalar sibling",
        axis: Axis::Lean,
        anchor: RUNNER,
        model_ref: "CommitArrayCounts.array_blocks_summary / no_sibling / count_rows",
        tiers: &[Tier::Behavioral],
        bound_by: CASES,
    },
    Property {
        family: "Commit array counts",
        name: "INV_Rows",
        axis: Axis::Tla,
        anchor: RUNNER,
        model_ref: "MC_CommitArrayCounts_{Green,Red_Links,Red_Heads,Red_NoGroup,Red_NoSummary,Red_Sibling}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASES,
    },
];
