use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // The downsample job rests while no collection declares an interval and
    // wakes when a publication brings one: it arms its wait on the
    // collection map's bell before it reads the map, and every applied
    // publication rings that bell. Live, it reads the map again whenever the
    // map's epoch moved, so it rests once no collection downsamples even
    // while updates keep beating its tick.
    family: "Downsample rest",
    name: "NoLostWake / PicksUp / RestsAgain: a job waiting at rest with a downsample collection always has a wake owed; a collection that keeps its interval is served live; once none downsamples the job rests for good, however fast updates come",
    axis: Tla,
    anchor: "crates/database/db/src/downsample/task.rs DB::run_downsamples, DB::run_downsamples_live, DB::has_downsample_collections; crates/database/db/src/collection/epoch.rs EpochedCollections::rcu, EpochedCollections::rcu_if_epoch, EpochedCollections::changed, EpochedCollections::epoch",
    model_ref: "MC_DownsampleRest_{Green,Red_CheckBeforeArm,Red_SilentPublish,Red_TickOnlyRecheck}.cfg",
    tiers: &[Behavioral],
        bound_by: "crates/database/db/src/downsample/task.rs the_job_rests_once_no_collection_downsamples_under_steady_updates; crates/database/db/src/collection/epoch.rs a_publication_wakes_a_reader_waiting_on_the_collection_set, a_reload_refused_by_its_epoch_does_not_wake_readers; tools/integration-test/tests/testo/view/simple/downsample_background.rs a_downsample_view_added_after_an_idle_period_refreshes_on_its_own",
}];
