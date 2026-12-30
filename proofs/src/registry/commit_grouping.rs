use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";

const RUNNER: &str = "crates/engine/query/src/runner/commits.rs QueryRunner::execute_commits_query; crates/engine/query/src/runner/commits/grouping.rs QueryRunner::generate_commit_group_key; crates/engine/query/src/runner/commits/aggregate.rs QueryRunner::count_commit_aggregate_values";
const TESTS: &str = "tools/integration-test/tests/testo/query/commits/with_group.rs query_commits_empty_group, query_commits_empty_group_count, query_commits_keyed_groups";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Commit grouping",
        name: "Empty keys preserve every matching commit and yield one total for populated input",
        axis: Axis::Lean,
        anchor: RUNNER,
        model_ref: "CommitGrouping.one_group / one_count / no_matches / dropped_keys",
        tiers: &[Tier::Behavioral],
        bound_by: TESTS,
    },
    Property {
        family: "Commit grouping",
        name: "Empty keys collect all commits, absent keys preserve rows and heights split groups",
        axis: Axis::Tla,
        anchor: RUNNER,
        model_ref: "MC_CommitGrouping_{Green,Red_Drop,Red_Force,Red_Merge}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: TESTS,
    },
];
