//! State records: what another node needs to rebuild a collection, by content.
//!
//! Four kinds, named by a `kind` field: a collection version with its indexes
//! and policy, a policy's body, a relationship, and a lens configuration
//! between two versions. An index's `config` is a DAG-CBOR value passed through
//! untouched: this crate carries it and never reads inside it.

use std::collections::BTreeMap;

use cid::Cid;
use ipld_core::ipld::Ipld;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::record::{
    cid_bytes, decode_record, encode_record, LensTag, PolicyTag, RelationshipTag, StateTag, Tagged,
    VersionTag,
};

/// What an index orders by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexKind {
    /// A b-tree index.
    Ordered,
    /// A vector index.
    Vector,
    /// A full-text index.
    Fulltext,
}

/// One field an index orders by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexField {
    /// The field's name.
    pub name: String,
    /// Whether the index orders this field descending.
    pub descending: bool,
}

/// One index of a collection version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexDef {
    /// The index's name.
    pub name: String,
    /// Whether the index is unique.
    pub unique: bool,
    /// The fields it orders by.
    pub fields: Vec<IndexField>,
    /// The index kind.
    pub kind: IndexKind,
    /// The kind's whole configuration, opaque here.
    pub config: Ipld,
}

/// Deserializes a field that is a value when present: a `null` names nothing, so
/// it is refused instead of read as an absent field.
fn absent_or<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Read a key the format writes only for a value, where absence is the field's
/// own default and an explicit `null` is damage: a `null` order is one nobody
/// wrote, and reading it as "by name" would place the fields another way.
fn present_value<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer)
}

/// A policy a collection version uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRef {
    /// The policy's ID.
    pub id: String,
    /// The resource the policy governs.
    pub resource: String,
}

/// A collection set a version is a member of.
///
/// Collections form a set when their relations are circular at creation time,
/// and a version's membership is in no definition block: the block a set is
/// carries its members' IDs and nothing says which of them a version is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionSetRef {
    /// The set's ID: the CID of the block naming its members.
    #[serde(with = "cid_bytes::one")]
    pub id: Cid,
    /// This member's place in the set, ordered by name.
    pub relative_id: i32,
}

/// What a field a definition block does not carry holds.
///
/// A relation's secondary side is local-only: it is in no field definition
/// block, so a reader rebuilding a version from blocks alone has nothing to
/// rebuild it from and this record is where it comes from.
///
/// `rename_all` renames the variants, and `rename_all_fields` the fields of
/// those variants that are structs: both are needed, since a `serde` container
/// attribute does not reach inside a variant on its own.
///
/// A `Collection` target holds a CID, so this enum is large; it is a field of
/// a record a file holds one of per version, never per document, and boxing it
/// would put an allocation in every one.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FieldTarget {
    /// A scalar or scalar-array field, by the numeric kind a field block
    /// writes.
    Kind(u8),
    /// A relation to another collection, by that collection's ID.
    Collection {
        /// The related collection's ID.
        #[serde(with = "cid_bytes::one")]
        id: Cid,
        /// Whether this side holds many of them.
        array: bool,
    },
    /// A relation to a member of this collection's set, by its place in it.
    Relative {
        /// The related member's relative ID.
        relative_id: i32,
        /// Whether this side holds many of them.
        array: bool,
    },
    /// A relation to this collection itself.
    This {
        /// Whether this side holds many of them.
        array: bool,
    },
}

/// A field a version holds that no definition block carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UncarriedField {
    /// The FieldID the version holds the field under, when it has one: a patch
    /// numbers every field of the version it writes, and a restored version's
    /// fields must describe as the source's do. Empty for a field the parser
    /// never numbered, which is most of them.
    ///
    /// An explicit `null` names no ID either, so it is refused rather than
    /// read as empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// What the field holds.
    pub target: FieldTarget,
    /// The CRDT's code, as a field block writes it.
    pub crdt: u8,
    /// The custom CRDT's name beside `crdt`'s custom code, absent otherwise.
    ///
    /// An explicit `null` names no type, and with no name the code would be
    /// read as a native CRDT's, so it is refused rather than read as absent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub custom_crdt: Option<String>,
}

/// One relation field of a version, as no definition block states it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationField {
    /// The field's name.
    pub name: String,
    /// The relation it belongs to: both sides of one relation share it.
    pub relation_name: String,
    /// Whether this side stores the related document's ID.
    pub primary: bool,
    /// The field itself, when no definition block carries it: a relation's
    /// secondary side and the ID field beside it, which are local-only. A
    /// field a block does carry is absent here, since the block states its
    /// kind and CRDT and this record states only the relation.
    ///
    /// An explicit `null` names no field, so it is refused rather than read
    /// as a carried one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub uncarried: Option<UncarriedField>,
}

/// What a collection version states about one field that no definition block
/// carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldMetadata {
    /// The field's name.
    pub name: String,
    /// The field's default value, as JSON text.
    ///
    /// The value is text because DAG-CBOR has no floats and JSON defaults can
    /// carry them. Written only when the field has a default; an explicit
    /// `null` names no default, so it is refused rather than read as absent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub default_value: Option<String>,
    /// The array-size constraint, zero when there is none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub size: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// One automatic embedding configuration of a collection version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorEmbeddingState {
    /// The field the generated vectors are stored in.
    pub field_name: String,
    /// The source fields used to build the embedding input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// The embedding model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The embedding provider.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The optional template used to build the embedding input.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub template: String,
    /// The provider URL, when one is set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The explicit input limit, when one is set.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub max_tokens: Option<u32>,
}

/// How a view's version was held: its settings, each by the name a collection
/// version gives it. They are local to a node, so no definition block carries
/// them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewState {
    /// The view's `ViewStorage`.
    pub storage: String,
    /// The view's `ViewHeadMerge`.
    pub head_merge: String,
    /// The view's `ViewSourceRetention`.
    pub source_retention: String,
}

/// A collection version, its indexes and the policy it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionState {
    #[serde(rename = "$dbk")]
    dbk: Tagged<StateTag>,
    /// The tag naming this kind.
    pub kind: Tagged<VersionTag>,
    /// The collection ID all versions share.
    #[serde(with = "cid_bytes::one")]
    pub collection_id: Cid,
    /// The collection definition block this version is.
    #[serde(with = "cid_bytes::one")]
    pub version_id: Cid,
    /// Whether this version is the active one.
    pub active: bool,
    /// Every index this version carries, including ones added after it.
    pub indexes: Vec<IndexDef>,
    /// The fields with an encrypted index.
    pub encrypted_indexes: Vec<String>,
    /// The policy the version uses, if any.
    ///
    /// The format has a policy map or no `policy` key at all, so an explicit
    /// `null` is refused rather than read as an absent policy.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub policy: Option<PolicyRef>,
    /// Whether the collection's history is a DAG of its own (`@branchable`).
    /// A collection definition block also commits to it, but a file written
    /// before that still restores a branchable collection from this record.
    /// Written only when true; an absent key, as in a file written before the
    /// key existed, reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub branchable: bool,
    /// The set this version is a member of, when its relations are circular.
    /// Written only for a member, so all but a circular version's record is
    /// the bytes it was before sets existed; an absent key reads as no set.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub collection_set: Option<CollectionSetRef>,
    /// Every relation field of the version, both sides, by field name. Written
    /// only when the version has one, so a scalar collection's record is the
    /// bytes it was before relations existed; an absent key reads as no
    /// relation, which is right for a collection that has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<RelationField>,
    /// The version's fields in the order its node keeps them, written with
    /// `relations`, which no other key states: a merge that rebuilds a version
    /// from blocks alone meets the fields in the blocks' order, and a node
    /// that patched a version appends the fields it adds rather than sorting
    /// them, so the order is neither the blocks' nor the names'.
    ///
    /// A file written before the key had relation metadata without it, and an
    /// import then places the fields by name as it did.
    ///
    /// An explicit `null` names no order, so it is refused rather than read as
    /// absent.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "present_value"
    )]
    pub field_order: Vec<String>,
    /// Whether a view caches its rows. Written only when true; an absent key
    /// reads as false, as a live view does.
    #[serde(
        rename = "materialized",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_materialized: bool,
    /// Whether the collection is a GraphQL interface embedded by others.
    /// Written only when true; an absent key reads as false.
    #[serde(
        rename = "embeddedOnly",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_embedded_only: bool,
    /// Field defaults and size constraints, which Go stores only in the
    /// collection version. Written only when the version has one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_metadata: Vec<FieldMetadata>,
    /// Automatic embedding configurations, which Go keeps out of definition
    /// blocks. Absence leaves the definition intact, an empty list clears it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub vector_embeddings: Option<Vec<VectorEmbeddingState>>,
    /// The settings of a view's version. Written for every view, and only for
    /// a view; absent for one in a file written before the key, which an
    /// import holds `OnDemand`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "absent_or"
    )]
    pub view: Option<ViewState>,
}

impl VersionState {
    /// A version's state record.
    pub fn new(
        collection_id: Cid,
        version_id: Cid,
        active: bool,
        indexes: Vec<IndexDef>,
        encrypted_indexes: Vec<String>,
        policy: Option<PolicyRef>,
    ) -> Self {
        Self {
            dbk: Tagged::new(),
            kind: Tagged::new(),
            collection_id,
            version_id,
            active,
            indexes,
            encrypted_indexes,
            policy,
            branchable: false,
            collection_set: None,
            relations: Vec::new(),
            field_order: Vec::new(),
            is_materialized: false,
            is_embedded_only: false,
            field_metadata: Vec::new(),
            vector_embeddings: None,
            view: None,
        }
    }

    /// The same record for a `@branchable` collection when `branchable`.
    pub fn with_branchable(mut self, branchable: bool) -> Self {
        self.branchable = branchable;
        self
    }

    /// The same record for a view held as `view` states.
    pub fn with_view(mut self, view: ViewState) -> Self {
        self.view = Some(view);
        self
    }

    /// The same record as a member of the collection set `set`.
    pub fn with_collection_set(mut self, set: CollectionSetRef) -> Self {
        self.collection_set = Some(set);
        self
    }

    /// The same record carrying `relations`, in field order.
    pub fn with_relations(mut self, relations: Vec<RelationField>) -> Self {
        self.relations = relations;
        self
    }

    /// The same record, stating the order the version keeps its fields in.
    pub fn with_field_order(mut self, field_order: Vec<String>) -> Self {
        self.field_order = field_order;
        self
    }

    /// The same record marking a materialized view when `materialized`.
    pub fn with_materialized(mut self, materialized: bool) -> Self {
        self.is_materialized = materialized;
        self
    }

    /// The same record marking an embedded-only GraphQL interface.
    pub fn with_embedded_only(mut self, embedded_only: bool) -> Self {
        self.is_embedded_only = embedded_only;
        self
    }

    /// The same record carrying field defaults and size constraints.
    pub fn with_field_metadata(mut self, metadata: Vec<FieldMetadata>) -> Self {
        self.field_metadata = metadata;
        self
    }

    /// The same record carrying automatic embedding configurations.
    pub fn with_vector_embeddings(mut self, embeddings: Vec<VectorEmbeddingState>) -> Self {
        self.vector_embeddings = Some(embeddings);
        self
    }
}

/// A policy's ID and body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyState {
    #[serde(rename = "$dbk")]
    dbk: Tagged<StateTag>,
    /// The tag naming this kind.
    pub kind: Tagged<PolicyTag>,
    /// The policy's ID.
    pub id: String,
    /// The policy as it was added.
    pub body: String,
}

impl PolicyState {
    /// A policy's state record.
    pub fn new(id: String, body: String) -> Self {
        Self {
            dbk: Tagged::new(),
            kind: Tagged::new(),
            id,
            body,
        }
    }
}

/// One relationship on a covered document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationshipState {
    #[serde(rename = "$dbk")]
    dbk: Tagged<StateTag>,
    /// The tag naming this kind.
    pub kind: Tagged<RelationshipTag>,
    /// The policy's ID.
    pub policy: String,
    /// The resource the relationship is on.
    pub resource: String,
    /// The document ID the relationship is on.
    pub object: String,
    /// The relation granted.
    pub relation: String,
    /// The subject granted it: an identity's DID or `*`.
    pub subject: String,
}

impl RelationshipState {
    /// A relationship's state record.
    pub fn new(
        policy: String,
        resource: String,
        object: String,
        relation: String,
        subject: String,
    ) -> Self {
        Self {
            dbk: Tagged::new(),
            kind: Tagged::new(),
            policy,
            resource,
            object,
            relation,
            subject,
        }
    }
}

/// One lens migration in a lens state record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensRef {
    /// The CID of the module's lens block.
    #[serde(with = "cid_bytes::one")]
    pub wasm: Cid,
    /// Whether the lens runs in reverse.
    pub inverse: bool,
    /// The lens's arguments: a map by type, so a non-map can't be written,
    /// and decoding refuses one. Its values are opaque here.
    pub arguments: BTreeMap<String, Ipld>,
}

/// A lens configuration between two collection versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensState {
    #[serde(rename = "$dbk")]
    dbk: Tagged<StateTag>,
    /// The tag naming this kind.
    pub kind: Tagged<LensTag>,
    /// The version the migration runs from.
    #[serde(with = "cid_bytes::one")]
    pub source: Cid,
    /// The version the migration runs to.
    #[serde(with = "cid_bytes::one")]
    pub destination: Cid,
    /// The lenses applied, in order.
    pub lenses: Vec<LensRef>,
}

impl LensState {
    /// A lens configuration's state record.
    pub fn new(source: Cid, destination: Cid, lenses: Vec<LensRef>) -> Self {
        Self {
            dbk: Tagged::new(),
            kind: Tagged::new(),
            source,
            destination,
            lenses,
        }
    }
}

/// A state record: what a node needs to rebuild a collection's state.
///
/// A version's record is the largest variant, at about twice a lens record,
/// because it holds a collection's fields, indexes and relations; a version
/// record is also the one a file holds most of. The box clippy suggests would
/// put every one of them behind an allocation of its own, so the size is left
/// where the format puts it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateRecord {
    /// A collection version, its indexes and its policy.
    Version(VersionState),
    /// A policy's body.
    Policy(PolicyState),
    /// One relationship.
    Relationship(RelationshipState),
    /// A lens configuration.
    Lens(LensState),
}

impl StateRecord {
    /// The `kind` value this record is written with.
    pub fn kind(&self) -> &'static str {
        match self {
            StateRecord::Version(_) => VersionTag::VALUE,
            StateRecord::Policy(_) => PolicyTag::VALUE,
            StateRecord::Relationship(_) => RelationshipTag::VALUE,
            StateRecord::Lens(_) => LensTag::VALUE,
        }
    }

    /// The record's DAG-CBOR bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        match self {
            StateRecord::Version(record) => encode_record(record),
            StateRecord::Policy(record) => encode_record(record),
            StateRecord::Relationship(record) => encode_record(record),
            StateRecord::Lens(record) => encode_record(record),
        }
    }

    /// Decodes a whole state record's bytes of a kind already known.
    pub fn decode(bytes: &[u8], kind: &str) -> Result<Self> {
        let record = match kind {
            VersionTag::VALUE => StateRecord::Version(decode_record(bytes)?),
            PolicyTag::VALUE => StateRecord::Policy(decode_record(bytes)?),
            RelationshipTag::VALUE => StateRecord::Relationship(decode_record(bytes)?),
            LensTag::VALUE => StateRecord::Lens(decode_record(bytes)?),
            other => return Err(Error::UnknownRecord(format!("state/{other}"))),
        };
        Ok(record)
    }
}
