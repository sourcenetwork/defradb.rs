use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/collection/ops/purge.rs purge_rows; crates/database/db/src/collection/ops/truncate/all.rs truncate_chunk_in, note_created_during_truncate; crates/database/db/src/collection/series.rs release_series, claim_series";
const CASE: &str = "tools/integration-test/tests/testo/downsample_windows.rs truncating_rollups_allows_a_new_owner_for_the_same_series; crates/database/db/tests/collection/series.rs removing_a_target_releases_only_its_own_series, concurrent_downsample_series_claims_have_one_winner";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Rollup claims follow their current owner",
        name: "Rollup claims follow their current owner",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "RollupClaims.replace / preserve / scope",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Rollup claims follow their current owner",
        name: "INV_Claim",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_RollupClaims_{Green,Red_purge,Red_chunk,Red_arrival,Red_Blind,Red_Root,Red_Blocked,Red_Steal,Red_Stop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
