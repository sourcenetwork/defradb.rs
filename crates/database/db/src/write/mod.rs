//! The write path: the mutators that produce document deltas.
pub mod autocommit;
pub(crate) mod blob_claim;
pub(crate) mod blob_cut;
pub mod blob_edit;
pub(crate) mod blob_kept;
pub(crate) mod blob_source;
pub mod blob_stream;
pub mod blob_upload;
pub mod blob_writer;
pub(crate) mod create;
pub(crate) mod dagless;
pub mod doc;
pub(crate) mod genesis_reader;
pub mod piece_sweep;
pub(crate) mod prepare;
mod prepare_create;
pub(crate) mod update;

/// The transaction's views a document write goes through.
pub(crate) struct WriteStores<'a> {
    pub datastore: &'a datastore::NamespaceView,
    pub systemstore: &'a datastore::NamespaceView,
    pub blockstore: &'a datastore::NamespaceView,
    pub headstore: &'a datastore::NamespaceView,
    /// The downsample collections the transaction created: a write into
    /// their source is checked against them as after the commit.
    pub staged_downsamples: &'a [crate::collection::Collection],
}
