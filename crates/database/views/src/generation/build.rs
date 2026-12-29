//! A build's steps, each in the transaction the caller gives it: start in a
//! new generation, write a page, switch the view to it, or end it failed.
//! Each reads `h/vg/` with a validated get, so a change another transaction
//! commits first aborts the step and its re-run decides again.

use datastore::NamespaceView;
use storage::corekv::Key;
use storage::keys::datastore::ViewCacheKey;
use storage::keys::view::{ViewEntryCountKey, ViewPositionKey};

use super::record::{read_record, write_record, Generation, GenerationRecord};
use crate::error::{AbandonReason, Error, Result};
use crate::role::ViewRole;

/// The most rows one build page writes.
pub const PAGE_MAX_ROWS: usize = 256;
/// The most bytes of rows one build page writes, past its first row.
pub const PAGE_MAX_BYTES: usize = 1024 * 1024;

/// The pages `rows` are written in: bounded by rows and by bytes, each
/// holding at least one row.
pub fn pages(rows: &[Vec<u8>]) -> Vec<std::ops::Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (index, row) in rows.iter().enumerate() {
        if index > start && (index - start == PAGE_MAX_ROWS || bytes + row.len() > PAGE_MAX_BYTES) {
            pages.push(start..index);
            start = index;
            bytes = 0;
        }
        bytes += row.len();
    }
    if start < rows.len() {
        pages.push(start..rows.len());
    }
    pages
}

/// Starts a build of the view `view` in `generation`, abandoning any build
/// that runs: the latest activation wins (`defra.view.generation.latest_wins`).
/// A switch it replaces has no task of its own to end it, so its rows go
/// here; a replaced rebuild removes its own at its next page.
pub async fn start_build(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    generation: Generation,
) -> Result<()> {
    let mut record = read_record(headstore, view).await?;
    record.building = Some(generation);
    write_record(headstore, view, &record).await
}

/// What starting a switch did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchStart {
    /// A new switch fills the given generation.
    Started(u64),
    /// A switch of the same definition already runs, in the given
    /// generation; the request joins it (`defra.view.sync.view_only.refresh`).
    Joined(u64),
}

/// The switch of a view-only peer to the definition `version_id` that
/// `record` names as running, if one does.
pub fn switch_to<'record>(
    record: &'record GenerationRecord,
    version_id: &str,
) -> Option<&'record Generation> {
    record
        .building
        .as_ref()
        .filter(|running| running.role == ViewRole::ViewOnly && running.version_id == version_id)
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

/// Writes `rows`, the outputs at `first` onward, into `generation`, the
/// build of view `name` (`view`) that must still be running.
pub async fn write_page(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    name: &str,
    generation: u64,
    first: u64,
    rows: &[Vec<u8>],
) -> Result<()> {
    building_record(headstore, view, name, generation).await?;
    for (offset, row) in rows.iter().enumerate() {
        let key = ViewCacheKey::new(view, generation, first + offset as u64);
        datastore.set(&key.bytes(), row).await?;
    }
    Ok(())
}

/// The record of the view `name` (`view`), read with a validated get, when
/// `generation` is still its running build; why the build was abandoned
/// otherwise.
pub async fn building_record(
    headstore: &NamespaceView,
    view: u32,
    name: &str,
    generation: u64,
) -> Result<GenerationRecord> {
    let record = read_record(headstore, view).await?;
    still_building(&record, name, generation)?;
    Ok(record)
}

/// Switches the view to serve `generation`, whose build has written every
/// page, in one write of `h/vg/`. The truncated mark clears with it. The
/// generation it served is left to the sweep, so the switch stays one small
/// write however large the view.
pub async fn complete_build(
    headstore: &NamespaceView,
    view: u32,
    name: &str,
    generation: u64,
) -> Result<()> {
    let mut record = read_record(headstore, view).await?;
    still_building(&record, name, generation)?;
    record.serving = record.building.take();
    record.truncated = false;
    record.truncated_on_demand = false;
    record.live_until_built = false;
    write_record(headstore, view, &record).await
}

/// Ends the build in `generation` as failed: the view keeps serving what it
/// served (`defra.view.generation.failed_build`). A build another one has
/// replaced already is left as it is. Its rows are left to the sweep.
pub async fn fail_build(headstore: &NamespaceView, view: u32, generation: u64) -> Result<()> {
    let mut record = read_record(headstore, view).await?;
    if record
        .building
        .as_ref()
        .is_some_and(|building| building.id == generation)
    {
        record.building = None;
        write_record(headstore, view, &record).await?;
    }
    Ok(())
}

/// Abandons the running build of the view, if any, with nothing started in
/// its place: an activation of the definition already served, or a change
/// of the view's storage to `OnDemand`. A change to `OnDemand` also clears the
/// truncated mark and stops serving the stored output, whose rows it removes,
/// so a later change back to a stored mode builds the view again.
pub async fn abandon_build(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    on_demand: bool,
) -> Result<()> {
    let mut record = read_record(headstore, view).await?;
    let before = record.clone();
    record.building = None;
    if on_demand {
        record = GenerationRecord::default();
    }
    if record == before {
        return Ok(());
    }
    write_record(headstore, view, &record).await
}

/// The active version of the view changes from `OnDemand` to a stored mode:
/// its queries go on running live until a build completes, unless it is
/// truncated (`defra.view.settings.storage.change`).
pub async fn run_live_until_built(headstore: &NamespaceView, view: u32) -> Result<()> {
    let mut record = read_record(headstore, view).await?;
    if record.truncated || record.live_until_built {
        return Ok(());
    }
    record.live_until_built = true;
    write_record(headstore, view, &record).await
}

/// An activation of the view's definition `version_id`, stored as `storage`:
/// a running build of another definition is abandoned, and the latest
/// activation wins (`defra.view.generation.latest_wins`); a version stored
/// `OnDemand` also clears the truncated mark and stops serving the stored
/// output, whose rows are left to the sweep, as its queries run live
/// (`defra.view.generation.activation_storage`). A stored version that
/// replaces an `OnDemand` one (`was_on_demand`) goes on running live until its
/// build completes. The build the activation owes, [`owes_build`], starts
/// after its commit.
pub async fn activate(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    version_id: &str,
    storage: schema::ViewStorage,
    was_on_demand: bool,
) -> Result<()> {
    if !storage.is_stored() {
        return abandon_build(headstore, view, true).await;
    }
    let mut record = read_record(headstore, view).await?;
    let before = record.clone();
    record
        .building
        .take_if(|building| building.version_id != version_id);
    record.live_until_built |= was_on_demand && !record.truncated;
    if record == before {
        return Ok(());
    }
    write_record(headstore, view, &record).await
}

/// Whether a stored view whose active definition is `version_id` owes a
/// build: none runs, and it serves no output of that definition, or it was
/// truncated while stored `OnDemand` (`defra.view.generation.activation`,
/// `defra.view.settings.storage.change`). After a restart, a build the record
/// names as running is owed too, as nothing runs it any more.
pub fn owes_build(record: &GenerationRecord, version_id: &str, after_restart: bool) -> bool {
    if record.building.is_some() {
        return after_restart;
    }
    record.truncated_on_demand
        || record
            .serving
            .as_ref()
            .is_none_or(|serving| serving.version_id != version_id)
}

/// Truncates the view: it serves `generation`, new and empty, at once, is
/// marked truncated until a build completes, and a running build is
/// abandoned (`defra.view.truncate.view`). The caller removes the rows of
/// every older generation.
pub async fn truncate(
    headstore: &NamespaceView,
    view: u32,
    generation: Generation,
    on_demand: bool,
) -> Result<()> {
    let record = GenerationRecord {
        serving: Some(generation),
        building: None,
        truncated: true,
        truncated_on_demand: on_demand,
        live_until_built: false,
    };
    write_record(headstore, view, &record).await
}

/// Removes the rows of `abandoned` when it is a switch's generation: a
/// switch has no task of its own to remove them, as a rebuild has.
async fn drop_switch_rows(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    abandoned: Option<Generation>,
) -> Result<()> {
    match abandoned {
        Some(abandoned) if abandoned.role == ViewRole::ViewOnly => {
            delete_generation_rows(headstore, datastore, view, abandoned.id).await
        }
        _ => Ok(()),
    }
}

pub(super) fn still_building(record: &GenerationRecord, name: &str, generation: u64) -> Result<()> {
    match &record.building {
        Some(building) if building.id == generation => Ok(()),
        Some(building) => Err(abandoned(
            name,
            AbandonReason::Activated(building.version_id.clone()),
        )),
        None if record.truncated => Err(abandoned(name, AbandonReason::Truncated)),
        None => Err(abandoned(
            name,
            AbandonReason::Activated(
                record
                    .serving
                    .as_ref()
                    .map(|serving| serving.version_id.clone())
                    .unwrap_or_default(),
            ),
        )),
    }
}

fn abandoned(name: &str, reason: AbandonReason) -> Error {
    Error::Abandoned {
        view: name.to_string(),
        reason,
    }
}
