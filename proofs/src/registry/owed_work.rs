use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db (owed work, and the deferred index kind that runs on it)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Every write that owes a target asks for its drain; the task keeps a
        // failed target for its retry and the sweep, and the sweep runs on a
        // fixed deadline that requests cannot push back.
        family: "Owed work",
        name: "INV_OwedKept / PROP_QuietSettles: work a target owes is always asked for or being done, and settles under steady traffic",
        axis: Tla,
        anchor: "crates/database/db/src/owed/pass.rs pass; crates/database/db/src/owed/task.rs Drain::next_wake, Drain::serve, Drain::settle; crates/database/db/src/owed/start.rs DB::start_owed_work",
        model_ref: "MC_OwedWork_{Green,Green_RetryOnly,Red_StopAtFailure,Red_DropFailed,Red_NoRequeue,Red_SilentPurge,Red_RearmSweep,Red_NoSweep,Red_RequestFirst,Red_RequestBeforeRetry,Red_SharedNote}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred_task.rs",
    },
    Property {
        // A batch asks for each target's drain once per attempt, not once
        // per item it owes.
        family: "Owed work",
        name: "INV_OneAsk: an attempt registers one drain callback per target it owes",
        axis: Tla,
        anchor: "crates/database/db/src/owed/note.rs owe, Asks; crates/database/db/src/index/manager/deferred.rs IndexManager::owe",
        model_ref: "MC_OwedWork_{Green,Red_AskPerDoc}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred/requests.rs",
    },
    Property {
        // A failed target is left to its backoff: plain requests do not run
        // it again, and a due retry is served before stored requests.
        family: "Owed work",
        name: "INV_FailedWaits: a failed target is tried again only by its retry or the sweep",
        axis: Tla,
        anchor: "crates/database/db/src/owed/health.rs Health::backing_off, Health::arm, Health::fired; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedWork_{Green,Red_RequestRetriesFailed}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred_task.rs",
    },
    Property {
        // Status counts the requests, the targets a running pass took and the
        // failing targets, so asked-for work never drops out of it.
        family: "Owed work",
        name: "INV_StatusCovers: the status counts every target that owes asked-for work",
        axis: Tla,
        anchor: "crates/database/db/src/owed/status.rs status, Board; crates/database/db/src/owed/pass.rs pass",
        model_ref: "MC_OwedWork_{Green,Red_StatusForgetsPass}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/index/deferred_task.rs",
    },
    Property {
        // A page is planned on a snapshot, prepared outside any transaction
        // and applied in one that may run again on what was prepared.
        family: "Owed work",
        name: "INV_NoLostWork / INV_FetchOutside / INV_OneFetch: no owed entry is dropped, remote inputs are fetched once and never inside a transaction",
        axis: Tla,
        anchor: "crates/database/db/src/owed/page.rs run_page; crates/database/db/src/owed/kind.rs Kind; crates/database/db/src/index/deferred/drain.rs plan, apply",
        model_ref: "MC_OwedPage_{Green,Red_TruncateAll,Red_FetchInside,Red_Refetch}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The wait before a failing target's retry is capped by the sweep
        // interval, grows with failures and is jittered within half to all.
        family: "Owed work",
        name: "OwedBackoff.full_le_cap / full_mono / full_one / pause_le / half_le_pause / delay_le_cap",
        axis: Lean,
        anchor: "crates/database/db/src/owed/backoff.rs full, delay, FIRST",
        model_ref: "OwedBackoff (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The drain reads the item an entry holds and the position its key
        // ends in; both must read back as written.
        family: "Owed work",
        name: "OwedNote.item_itemBytes / item_wrong_length / itemBytes_injective / position_digits",
        axis: Lean,
        anchor: "crates/database/db/src/owed/log.rs item_bytes, item, position",
        model_ref: "OwedNote (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
