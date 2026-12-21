//! A composite the merge handler holds back, as a caller lists it: what it
//! is and what it awaits.

use serde::Serialize;

use super::WaitKey;

/// One composite held back, waiting to be judged.
#[derive(Clone, Debug, Serialize)]
pub struct HeldBack {
    pub cid: String,
    #[serde(rename = "docID")]
    pub doc_id: String,
    #[serde(rename = "collectionID")]
    pub collection_id: String,
    pub height: u64,
    pub parents: Vec<String>,
    pub pin: Vec<String>,
    /// It links field blocks: it carries data.
    #[serde(rename = "hasData")]
    pub has_data: bool,
    /// The verified signer, when its signature block is held and verifies.
    pub signer: Option<String>,
    pub awaiting: Vec<Awaiting>,
}

/// One input a held composite awaits: `{kind, id}`.
#[derive(Clone, Debug, Serialize)]
pub struct Awaiting {
    /// `operation`, `create`, `policy`, `block`, `document`,
    /// `collectionVersion` or `field`.
    pub kind: &'static str,
    pub id: String,
}

impl Awaiting {
    pub(crate) fn of(key: &WaitKey) -> Self {
        let (kind, id) = match key {
            WaitKey::Composite(cid) | WaitKey::Block(cid) => ("block", cid.to_string()),
            WaitKey::Operation(cid) => ("operation", cid.to_string()),
            WaitKey::Created(doc) => ("create", doc.clone()),
            WaitKey::Policy(policy) => ("policy", policy.clone()),
            WaitKey::Document(doc) => ("document", doc.clone()),
            WaitKey::CollectionVersion(version) => ("collectionVersion", version.clone()),
            WaitKey::ImmutableField {
                collection, field, ..
            } => ("field", format!("{collection}.{field}")),
        };
        Self { kind, id }
    }
}
