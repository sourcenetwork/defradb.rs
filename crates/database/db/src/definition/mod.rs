//! Collection definitions: schema loading, patching and lens migration.

#[allow(dead_code)]
pub(crate) mod lens;
pub mod loader;
pub mod migration;
pub mod patch;
pub(crate) mod version_index_repair;
