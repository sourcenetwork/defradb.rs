use cid::Cid;
use document::NormalValue;
use schema::{CType, CollectionVersion};

/// An input a deferred composite waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum Awaited {
    /// A composite, by CID; a document is named by its genesis composite.
    Composite(Cid),
    /// Any composite merging into `collection` whose `@immutable` scalar LWW
    /// `field` equals `value`. For an entry that does not exist yet, so has
    /// no CID to name.
    ImmutableField {
        collection: String,
        field: String,
        value: NormalValue,
    },
}

impl Awaited {
    pub fn immutable_field(
        collection: impl Into<String>,
        field: impl Into<String>,
        value: NormalValue,
    ) -> Self {
        Self::ImmutableField {
            collection: collection.into(),
            field: field.into(),
            value,
        }
    }
}

impl From<Cid> for Awaited {
    fn from(cid: Cid) -> Self {
        Self::Composite(cid)
    }
}

/// The index key of an awaited input: values compared by canonical CBOR.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum WaitKey {
    Composite(Cid),
    ImmutableField {
        collection: String,
        field: String,
        value: Vec<u8>,
    },
    /// A document's first composite, by its DocID: a peer's chunk waits for
    /// its parent to arrive.
    Document(String),
    /// A collection version becoming active locally: a peer's future-generation
    /// chunk waits until this node activates that embedding generation.
    CollectionVersion(String),
    /// A linked field/commit block CID (e.g. a parent's `sourceCID`): a late
    /// old-generation chunk waits until the parent commit producing that block
    /// merges locally.
    Block(Cid),
    /// A relationship operation, by its CID: a block of a document under a
    /// policy waits for the operations it pins.
    Operation(Cid),
    /// The create operation of a document, by its DocID: a block built on a
    /// first block that waits for its create waits for the create too.
    Created(String),
    /// A policy, by its ID: a block of a collection under a policy the node
    /// holds no revision of waits for the policy.
    Policy(String),
}

/// How a composite that cannot merge yet is indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Deferral {
    /// Governance: the arrival of any of these inputs re-drives it.
    Awaiting(Vec<WaitKey>),
}

impl WaitKey {
    pub(crate) fn immutable_field(
        collection: &str,
        field: &str,
        value: &NormalValue,
    ) -> Result<Self, String> {
        Ok(Self::ImmutableField {
            collection: collection.to_string(),
            field: field.to_string(),
            value: crate::block::builder::encode_value_as_cbor(value)
                .map_err(|error| error.to_string())?,
        })
    }
}

/// Whether `field` is set once and so stable across replicas: an
/// `@immutable` scalar LWW field.
pub(crate) fn is_immutable_scalar_field(collection: &CollectionVersion, field: &str) -> bool {
    collection
        .fields
        .iter()
        .find(|candidate| candidate.name == field)
        .is_some_and(|field| {
            field.immutable && field.crdt_type == CType::LwwRegister && field.kind.is_scalar()
        })
}
