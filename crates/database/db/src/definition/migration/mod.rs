//! Database migrations and lens operations for schema versioning.
//!
//! Physical store-format migrations run first during database open so that
//! older data is readable by the current storage layer. Lens migrations then
//! provide document transforms between schema versions.

pub(crate) mod committed_lenses;
mod counters;
pub mod document_parts;
pub mod format;
mod head_sets;
pub mod helpers;
mod lenses;
mod prepared_path;
#[cfg(test)]
mod prepared_path_tests;
mod reindex;
mod set;
mod shortid;

use lens::TransformId;
use storage::corekv::Store;

use crate::error::Result;
use crate::DB;

pub use reindex::ReindexReport;
pub(crate) use reindex::{
    owe_reindex, owed_failure, owed_status, reindex_owed, ReindexBackoff, Settlements,
};

impl<S> DB<S>
where
    S: Store,
{
    /// Run the ordered database-open migration pipeline.
    ///
    /// Physical migrations must precede migrations that read current-format
    /// documents or persisted lens configurations.
    pub(crate) async fn initialize_migrations(&self) -> Result<()> {
        self.maybe_migrate_v015_document_storage().await?;
        self.maybe_migrate_head_sets().await?;
        self.maybe_backfill_commit_priority_index().await?;
        self.reload_lens_configs().await
    }

    /// Check if a migration exists between two schema versions.
    pub fn has_migration(&self, transform_id: &TransformId) -> bool {
        self.lens_store().has_transform(transform_id)
    }
}
