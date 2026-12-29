//! A view-only peer's switch (`defra.view.sync.view_only.switch`,
//! `proofs/tla/ViewSwitch.tla`): it starts in the transaction that registers
//! the build, its generation is filled by admissions of pulled versions, and
//! it completes in one validated write of `h/vg/` that makes that
//! generation the served one.

use datastore::NamespaceView;

use super::build::{start_build, still_building};
use super::record::{read_record, write_record, Generation, GenerationRecord};
use crate::error::{Error, Result};
use crate::role::ViewRole;

/// What starting a switch did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchStart {
    /// A new switch fills the given generation.
    Started(u64),
    /// A switch of the same definition already runs, in the given
    /// generation; the request joins it (`defra.view.sync.view_only.refresh`).
    Joined(u64),
}

impl SwitchStart {
    /// The generation the switch fills.
    pub fn generation(self) -> u64 {
        match self {
            Self::Started(id) | Self::Joined(id) => id,
        }
    }
}

/// Starts a switch of the view `view` to `generation`'s definition, the
/// build of a view-only peer (`defra.view.sync.view_only.switch`), or joins
/// the switch of that definition already running. Anything else that runs
/// is replaced, as [`start_build`] replaces it.
pub async fn start_switch(
    headstore: &NamespaceView,
    view: u32,
    generation: Generation,
) -> Result<SwitchStart> {
    let record = read_record(headstore, view).await?;
    if let Some(running) = switch_to(&record, &generation.version_id) {
        return Ok(SwitchStart::Joined(running.id));
    }
    let id = generation.id;
    start_build(
        headstore,
        view,
        Generation {
            role: ViewRole::ViewOnly,
            ..generation
        },
    )
    .await?;
    Ok(SwitchStart::Started(id))
}

/// The switch `record` names as running: its building generation, when a
/// switch fills it.
pub fn running_switch(record: &GenerationRecord) -> Option<&Generation> {
    record
        .building
        .as_ref()
        .filter(|building| building.role == ViewRole::ViewOnly)
}

/// The switch to the definition `version_id` that `record` names as running,
/// if one does.
pub fn switch_to<'record>(
    record: &'record GenerationRecord,
    version_id: &str,
) -> Option<&'record Generation> {
    running_switch(record).filter(|running| running.version_id == version_id)
}

/// Why the switch filling `generation` of the view `name` no longer runs,
/// as `record` says, or `None` while it still does: the error a refresh
/// waiting on it fails with (`defra.view.sync.view_only.second_activation`).
pub fn switch_abandoned(record: &GenerationRecord, name: &str, generation: u64) -> Option<Error> {
    if record
        .serving
        .as_ref()
        .is_some_and(|serving| serving.id == generation)
    {
        return None;
    }
    still_building(record, name, generation).err()
}

/// Completes the switch filling `generation` of the view `view`: in one
/// write of `h/vg/`, read with a validated get, the generation becomes the
/// served one, the truncated mark clears and queries stop running live. The generation served before is
/// left to the sweep, which the caller asks for on commit. Returns `false`,
/// writing nothing, when the switch no longer runs: an activation, a refresh
/// or a truncate replaced it first.
pub async fn complete_switch(
    headstore: &NamespaceView,
    view: u32,
    generation: u64,
) -> Result<bool> {
    let mut record = read_record(headstore, view).await?;
    if running_switch(&record).is_none_or(|running| running.id != generation) {
        return Ok(false);
    }
    record.serving = record.building.take();
    record.truncated = false;
    record.truncated_on_demand = false;
    record.live_until_built = false;
    write_record(headstore, view, &record).await?;
    Ok(true)
}
