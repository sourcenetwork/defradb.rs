//! How many items the longest list a call carries holds, so the limit on
//! lists (`net.p2p_rpc_max_list_items`) is applied once, to a decoded call,
//! before anything runs. Every match names each operation, so a new one is
//! counted or says why it has no list.

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::Deserializer as _;

use super::access::Access;
use super::frame::Operation;
use super::network::NetworkOperation;
use super::node::NodeOperation;
use super::stream::StreamOperation;

impl Operation {
    /// The items of the longest list the call carries: the names, IDs and
    /// addresses it acts on, the operations of a patch, the fields of an index.
    /// The text of a query, a lens or a migration holds none that is counted.
    pub(crate) fn longest_list(&self) -> usize {
        match self {
            Self::PatchCollections { patch, .. } => match patch {
                serde_json::Value::Array(operations) => operations.len(),
                serde_json::Value::String(text) => items_of(text),
                _ => 0,
            },
            Self::PurgeDocuments { doc_ids, .. } => doc_ids.len(),
            Self::DeleteCollectionVersions { version_ids } => version_ids.len(),
            Self::DeleteCollections { names, .. } => names.len(),
            Self::CreateIndex { index, .. } => index.fields.len(),
            Self::RefreshViews { names, .. } | Self::GcDownsampleHistories { names } => {
                names.as_ref().map_or(0, Vec::len)
            }
            Self::Access(operation) => operation.longest_list(),
            Self::Network(operation) => operation.longest_list(),
            Self::Node(operation) => operation.longest_list(),
            Self::Graphql { .. }
            | Self::BeginTransaction { .. }
            | Self::CommitTransaction
            | Self::DiscardTransaction
            | Self::TransactionOutcome
            | Self::AddCollection { .. }
            | Self::GetCollections { .. }
            | Self::SetActiveCollection { .. }
            | Self::TruncateCollection { .. }
            | Self::CollectionExists { .. }
            | Self::PruneHistory { .. }
            | Self::ListActions
            | Self::ListIndexes { .. }
            | Self::DeleteIndex { .. }
            | Self::AddEncryptedIndex { .. }
            | Self::ListEncryptedIndexes { .. }
            | Self::ListAllEncryptedIndexes
            | Self::DeleteEncryptedIndex { .. }
            | Self::SetMigration { .. }
            | Self::AddLens { .. }
            | Self::ListLenses
            | Self::AddView { .. }
            | Self::StoreBackup(_) => 0,
        }
    }
}

impl Access {
    fn longest_list(&self) -> usize {
        match self {
            Self::AddDocRelationships(relationships) => relationships.len(),
            Self::AddNodeRelationships(relationships) => relationships.len(),
            Self::OwnDocuments(body) => body.doc_ids.len(),
            Self::AddPolicy { .. }
            | Self::ListPolicies
            | Self::GetPolicy { .. }
            | Self::DocumentAcpStatus
            | Self::DecideDocAccess(_)
            | Self::AddDocRelationship(_)
            | Self::DeleteDocRelationship(_)
            | Self::HasDocRelationship(_)
            | Self::ListDocRelationships { .. }
            | Self::NodeAcpStatus
            | Self::ExplainNodeAcp { .. }
            | Self::EnableNodeAcp { .. }
            | Self::DisableNodeAcp
            | Self::ReEnableNodeAcp
            | Self::AddNodeRelationship(_)
            | Self::DeleteNodeRelationship(_)
            | Self::ChangeSourcePermission(_)
            | Self::AddCollectionRelationship(_)
            | Self::DeleteCollectionRelationship(_) => 0,
        }
    }
}

impl NetworkOperation {
    fn longest_list(&self) -> usize {
        match self {
            Self::Connect { addresses } | Self::Disconnect { addresses } => addresses.len(),
            Self::AddReplicator {
                addresses,
                collections,
                filters,
                explicit_replay_capabilities,
            } => addresses
                .len()
                .max(collections.len())
                .max(filters.len())
                .max(explicit_replay_capabilities.len()),
            Self::DeleteReplicator { collections, .. } => collections.len(),
            Self::AddP2pCollections { names } | Self::DeleteP2pCollections { names } => names.len(),
            Self::SyncCollectionVersions { version_ids } => version_ids.len(),
            Self::AddP2pDocuments { doc_ids }
            | Self::DeleteP2pDocuments { doc_ids }
            | Self::SyncDocuments { doc_ids, .. } => doc_ids.len(),
            Self::PeerInfo
            | Self::ShareableAddress
            | Self::ActivePeers
            | Self::SyncStatus
            | Self::PeerDetails { .. }
            | Self::ListReplicators
            | Self::ListP2pCollections
            | Self::SyncBranchableCollection { .. }
            | Self::ListP2pDocuments => 0,
        }
    }
}

impl NodeOperation {
    fn longest_list(&self) -> usize {
        match self {
            Self::VerifyBatch(body) => body.cids.len(),
            Self::Version
            | Self::Schema
            | Self::Options
            | Self::Identity
            | Self::StorageStats { .. }
            | Self::SignedBlock { .. }
            | Self::VerifyBlockSignature { .. }
            | Self::StartBatch
            | Self::SignBatch
            | Self::Dump
            | Self::Purge => 0,
        }
    }
}

impl StreamOperation {
    /// The items of the longest list the call carries: the collections and
    /// parents of a block export. An incremental export's request arrives in
    /// its uploaded chain, and is counted once parsed.
    pub(crate) fn longest_list(&self) -> usize {
        match self {
            Self::BackupExport(request) => request.collections.len().max(request.parents.len()),
            Self::Subscribe { .. }
            | Self::Events { .. }
            | Self::ClientSign { .. }
            | Self::BackupExportChain
            | Self::BackupImport { .. } => 0,
        }
    }
}

/// The items of the JSON array `text` holds, 0 when it is not one: whatever
/// reads it refuses it. Counted as it is read, with nothing kept.
fn items_of(text: &str) -> usize {
    struct Items;

    impl<'de> Visitor<'de> for Items {
        type Value = usize;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an array")
        }

        fn visit_seq<A>(self, mut items: A) -> Result<usize, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut count = 0;
            while items.next_element::<IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }
    }

    serde_json::Deserializer::from_str(text)
        .deserialize_seq(Items)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
