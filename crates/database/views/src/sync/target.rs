//! Which of a view's generations a pull takes an answer into: those of the
//! answer's definition, the one served and the one being built
//! (`defra.view.sync.pull.answer_definition`,
//! `defra.view.sync.admission.every_generation`). An answer for any other
//! definition pulls nothing.

use datastore::NamespaceView;
use storage::corekv::Key;
use storage::keys::view::ViewGenerationKey;

use crate::error::Result;
use crate::generation::{read_record, GenerationRecord};

/// Where a pull of one answer goes on this node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullTarget {
    /// The generation whose view-level tree the peer's is compared with:
    /// the serving one when it holds the answer's definition, else the one
    /// being built.
    pub compare: u64,
    /// Every live generation of the answer's definition, `compare` first.
    pub generations: Vec<u64>,
}

/// The target of an answer for the definition `definition` of the view
/// `view`, from a snapshot read: `None` when this node neither serves nor
/// builds that definition.
pub async fn pull_target(
    headstore: &NamespaceView,
    view: u32,
    definition: &str,
) -> Result<Option<PullTarget>> {
    let generations = live_generations(headstore, view, definition, false).await?;
    Ok(generations.first().map(|compare| PullTarget {
        compare: *compare,
        generations: generations.clone(),
    }))
}

/// The live generations of `definition`: the serving one, then the one being
/// built. With `validated`, read with a validated get, for a transaction that
/// writes into them.
pub(crate) async fn live_generations(
    headstore: &NamespaceView,
    view: u32,
    definition: &str,
    validated: bool,
) -> Result<Vec<u64>> {
    let record = if validated {
        read_record(headstore, view).await?
    } else {
        match headstore
            .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
            .await?
        {
            Some(bytes) => GenerationRecord::decode(&bytes)?,
            None => GenerationRecord::default(),
        }
    };
    Ok([record.serving, record.building]
        .into_iter()
        .flatten()
        .filter(|generation| generation.version_id == definition)
        .map(|generation| generation.id)
        .collect())
}
