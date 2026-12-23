use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, db (#4406)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Commit shape",
    name: "load_serves_selection / load_within_shape / load_grows_with_selection / two_level_load_loses_a_level / two_level_load_loses_a_nested_signature — a commit query loads every nested commit and signature its selection renders, at any depth and under every alias, and nothing it does not select, where the load before #4406 stopped two levels below a commit",
    axis: Lean,
    anchor: "crates/engine/query/src/fetcher/commit_shape.rs CommitShape::of, CommitShape::merge; crates/database/db/src/read/commits/conversion.rs CommitsFetcher::below, CommitsFetcher::nested_commits",
    model_ref: "CommitShape.load_serves_selection / load_within_shape / load_grows_with_selection / two_level_load_loses_a_level / two_level_load_loses_a_nested_signature",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/query/commits/with_nested_depth.rs commits_resolve_heads_three_levels_down, version_resolves_heads_three_levels_down, nested_commits_carry_their_signature",
}];
