//! The replication filter a scenario starts a Rust node with: an embedder's
//! `db::replication_filter::ReplicationFilter` (`defra.replication_filter`).

use db::replication_filter::{FieldValues, ReplicationFilter};
use serde::{Deserialize, Serialize};

/// Refuses every replicated document whose commit sets the text field
/// `field` to `value`; any other document is kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefuseReplication {
    pub field: String,
    pub value: String,
}

impl ReplicationFilter for RefuseReplication {
    fn allow_replication(
        &self,
        _collection_id: &str,
        _collection_name: &str,
        _doc_id: &str,
        fields: &FieldValues,
    ) -> bool {
        fields
            .get(self.field.as_str())
            .and_then(|value| value.as_text())
            != Some(self.value.as_str())
    }
}
