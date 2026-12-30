//! An app peer-read validator that lets a peer receive a document of one
//! collection only while the value of one field is in a list the scenario
//! sets, for a node started with `peerRead` (`defra.peer_read_validator`).

use async_trait::async_trait;
use db::peer_read::{FieldValue, PeerReadRequest, PeerReadValidator};
use document::NormalValue;
use regolith::sync::Atom;
use schema::CollectionVersion;

pub struct PeerReadByField {
    collection: String,
    field: String,
    /// The field values the peer may read documents of; replaced by a
    /// scenario to take access away.
    allowed: Atom<Vec<String>>,
}

impl PeerReadByField {
    pub fn new(collection: String, field: String) -> Self {
        Self {
            collection,
            field,
            allowed: Atom::new(Vec::new()),
        }
    }

    /// The field whose value it decides by.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The values the peer may read from now on.
    pub fn set_allowed(&self, values: Vec<String>) {
        self.allowed.store(values);
    }
}

#[async_trait]
impl PeerReadValidator for PeerReadByField {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == self.collection
    }

    async fn may_receive(&self, request: &PeerReadRequest<'_>) -> db::Result<bool> {
        // A collection commit names no document, so no field decides it.
        if request.doc_id.is_none() {
            return Ok(false);
        }
        let fields = match request.view.fields(&[self.field.as_str()]).await? {
            Some(fields) => fields,
            None => return Ok(false),
        };
        let allowed = self.allowed.load_clone();
        let value = fields
            .into_iter()
            .find(|(name, _)| *name == self.field)
            .map(|(_, value)| value);
        Ok(match value {
            Some(FieldValue::Value(NormalValue::String(text))) => allowed.contains(&text),
            _ => false,
        })
    }
}
