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

/// A policy a collection version uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRef {
    /// The policy's ID.
    pub id: String,
    /// The resource the policy governs.
    pub resource: String,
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
    /// A collection definition block commits to it only under a governance
    /// root, so this record is where an import finds it. Written only when
    /// true; an absent key, as in a file written before the key existed,
    /// reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub branchable: bool,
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
        }
    }

    /// The same record for a `@branchable` collection when `branchable`.
    pub fn with_branchable(mut self, branchable: bool) -> Self {
        self.branchable = branchable;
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
