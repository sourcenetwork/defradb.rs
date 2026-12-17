//! The lensed fetcher's cache of migration contexts.
//!
//! A context (whether a collection version has lens migrations, and its
//! targeted history) is computed from the committed migration graph, so it
//! holds for one generation of that graph: a [`GenerationCache`] keyed by the
//! graph's committed generation, read without a lock.

use lens::TargetedHistoryLink;
use rapidhash::RapidHashMap;

use super::super::generation_cache::GenerationCache;

/// Whether a collection version has lens migrations, and its targeted
/// history when it has.
pub(super) type MigrationContext = (bool, Option<RapidHashMap<String, TargetedHistoryLink>>);

/// Migration contexts keyed by `"{collection_id}:{version_id}"`, one snapshot
/// per committed migration-graph generation.
pub(super) type MigrationCache = GenerationCache<MigrationContext>;

/// Whether a collection has any registered lens migration, keyed by
/// `"{collection_id}:{version_id}"`, one snapshot per committed schema
/// version.
///
/// A committed schema version names one immutable collection view (every
/// catalog write advances it in the same transaction), so two snapshots that
/// read the same version answer the same versions of every collection. A
/// raw stream reads that one key and consults this cache instead of scanning
/// the collection's version index and reading each definition.
pub(super) type MigrationsPresent = GenerationCache<bool>;

#[cfg(test)]
type Snapshot = super::super::generation_cache::Snapshot<MigrationContext>;

#[cfg(test)]
#[path = "../../../../tests/read/lensed_migration_cache.rs"]
mod tests;
