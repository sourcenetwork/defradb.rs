//! Collection version definitions

use crate::{
    ChunkSource, ChunkedField, CollectionSetDescription, CollectionSource,
    EncryptedIndexDescription, FieldDescription, FieldKind, FullTextIndexDescription,
    IndexDescription, IndexKind, PolicyDescription, QuerySource, Result, SchemaError,
    VectorEmbeddingDescription, ViewHeadMerge, ViewSourceRetention, ViewStorage,
};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use serde::{Deserialize, Deserializer, Serialize};
use std::hash::{Hash, Hasher};

/// Sentinel collection ID for placeholder versions whose real collection is unknown.
pub const ORPHAN_COLLECTION_ID: &str = "OrphanCollectionID";

/// Legacy short-ID derivation used before collections persisted a unique root ID.
///
/// This remains the compatibility fallback for older metadata that has no `root_id`.
pub fn legacy_collection_short_id(collection_id: &str) -> u32 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    collection_id.hash(&mut hasher);
    hasher.finish() as u32
}

/// Helper to deserialize `null` as an empty Vec (Go serializes empty slices as null).
fn deserialize_null_as_empty_vec<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let opt: Option<Vec<T>> = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// A versioned collection schema.
///
/// This matches Go's CollectionVersion struct.
/// Field names use serde rename to match Go's JSON format (PascalCase).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionVersion {
    /// Human-readable collection name
    #[serde(rename = "Name", default)]
    pub name: String,

    /// Content hash of this version (immutable)
    #[serde(rename = "VersionID", default)]
    pub version_id: String,

    /// Stable collection ID across versions
    #[serde(rename = "CollectionID", default)]
    pub collection_id: String,

    /// Information about this collection's membership in a collection set.
    /// Collections form a set when they have circular relations at creation time.
    #[serde(
        rename = "CollectionSet",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub collection_set: Option<CollectionSetDescription>,

    /// Query source for views that derive data from queries.
    #[serde(rename = "Query", default, skip_serializing_if = "Option::is_none")]
    pub query: Option<QuerySource>,

    /// Path to the previous collection version (for schema migrations).
    #[serde(rename = "PreviousVersion", default)]
    pub previous_version: Option<CollectionSource>,

    /// Fields in this collection
    #[serde(
        rename = "Fields",
        default,
        deserialize_with = "deserialize_null_as_empty_vec"
    )]
    pub fields: Vec<FieldDescription>,

    /// Secondary indexes on this collection
    #[serde(
        rename = "Indexes",
        default,
        deserialize_with = "deserialize_null_as_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub indexes: Vec<IndexDescription>,

    /// Encrypted indexes for searchable encryption
    #[serde(
        rename = "EncryptedIndexes",
        default,
        deserialize_with = "deserialize_null_as_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub encrypted_indexes: Vec<EncryptedIndexDescription>,

    /// BM25 full-text search indexes
    #[serde(
        rename = "FullTextIndexes",
        default,
        deserialize_with = "deserialize_null_as_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub fulltext_indexes: Vec<FullTextIndexDescription>,

    /// Access control policy for this collection
    #[serde(rename = "Policy", default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PolicyDescription>,

    /// The CID this version's identity binds its policy by, when the record
    /// was rebuilt from a synced definition block.
    ///
    /// The block carries the policy as a CID over its reference and not the
    /// reference itself, so a rebuilt record may hold the binding without
    /// the policy. Set alongside `policy` when a held version supplied the
    /// reference the CID names, and without it otherwise; in that second
    /// case the version must not be activated, since it would serve the
    /// collection with no policy at all. Never set on a locally defined
    /// version, whose policy is in hand.
    #[serde(rename = "PolicyCID", default, skip_serializing_if = "Option::is_none")]
    pub policy_cid: Option<String>,

    /// The governance root this collection is claimed by, from `@governed`.
    ///
    /// A self-addressing identifier rather than a bare public key, so one
    /// identifier covers key rotation and a later change of signing
    /// threshold, and the collection identity survives both. Hashed into the
    /// collection ID when present; absent leaves the identity untouched.
    #[serde(
        rename = "GovernanceRoot",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub governance_root: Option<String>,

    /// Whether this is the active version
    #[serde(rename = "IsActive", default = "default_active")]
    pub is_active: bool,

    /// How this node holds the view's output; `Materialized` on a collection
    /// that is not a view. A record stored before this replaced
    /// `IsMaterialized` reads its flag: true is `Materialized`, false
    /// `OnDemand`.
    ///
    /// # Encrypted source documents
    ///
    /// Selecting `Materialized` leaves encrypted source documents out of a
    /// view that can sync: every document encrypted as a whole or in any field,
    /// even one the view does not read, and even when this node holds the keys.
    /// A migration can copy an encrypted field into one the view reads, which
    /// is why the others count. There are two reasons to leave them out. The view's output is sent to peers unencrypted, so a value
    /// decrypted into it would reach peers that do not hold the key. And nodes
    /// that hold different keys would compute different output from the same
    /// documents, where syncing needs them to agree.
    ///
    /// `Dagless` and `OnDemand` views include every document this node can
    /// decrypt, as an ordinary query does: their output never leaves the node.
    /// So a view can lose documents when it is patched to `Materialized`, and
    /// gets them back when it is patched to either of the others.
    ///
    /// # Changing it
    ///
    /// Patching a view between `Dagless` and `Materialized` builds its output
    /// again in the new form, a page at a time. Until that build completes,
    /// queries read the output stored before, and the view does not sync with
    /// peers.
    #[serde(rename = "ViewStorage", alias = "IsMaterialized", default)]
    pub view_storage: ViewStorage,

    /// Whether this node merges competing heads of the view by running it again.
    #[serde(rename = "ViewHeadMerge", default)]
    pub view_head_merge: ViewHeadMerge,

    /// Which source versions this node keeps for the view.
    #[serde(rename = "ViewSourceRetention", default)]
    pub view_source_retention: ViewSourceRetention,

    /// Optional bucket interval for downsampled collections.
    #[serde(
        rename = "DownsampleInterval",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub downsample_interval: Option<String>,

    /// Source field containing the event time used for downsample windowing.
    #[serde(
        rename = "DownsampleTimeField",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub downsample_time_field: Option<String>,

    /// Optional retention duration for the source history consumed by this downsample.
    #[serde(
        rename = "DownsampleRetention",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub downsample_retention: Option<String>,

    /// Query source metadata used to drive downsample collection updates.
    #[serde(
        rename = "DownsampleSource",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub downsample_source: Option<QuerySource>,

    /// How many commit heights of each document's history `@retention`
    /// keeps when the collection's history is pruned.
    #[serde(
        rename = "RetentionMaxDepth",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub retention_max_depth: Option<u64>,

    /// Use the committed BLAKE2s and CID-order document history profile.
    #[serde(
        rename = "ProofHistory",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub proof_history: bool,
    /// Whether `@dagless` keeps each document as its current value only: no
    /// commit blocks, history, signatures or replication.
    #[serde(
        rename = "IsDagless",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_dagless: bool,

    /// Whether the collection history is tracked as a single verifiable entity
    #[serde(rename = "IsBranchable", default)]
    pub is_branchable: bool,

    /// Whether this collection exists only as embedded child objects
    #[serde(rename = "IsEmbeddedOnly", default)]
    pub is_embedded_only: bool,

    /// Whether this is a placeholder version waiting to be defined
    #[serde(rename = "IsPlaceholder", default)]
    pub is_placeholder: bool,

    /// Configuration for generating embedding vectors (AI/ML)
    #[serde(
        rename = "VectorEmbeddings",
        default,
        deserialize_with = "deserialize_null_as_empty_vec"
    )]
    pub vector_embeddings: Vec<VectorEmbeddingDescription>,

    /// The `@chunk` fields of this collection and their settings.
    #[serde(
        rename = "ChunkedFields",
        default,
        deserialize_with = "deserialize_null_as_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub chunked_fields: Vec<ChunkedField>,

    /// Set on a `@chunk` collection to the parent field it is made from. Only the
    /// parent's writes change it, and readers see only what the parent allows.
    #[serde(rename = "ChunkOf", default, skip_serializing_if = "Option::is_none")]
    pub chunk_of: Option<ChunkSource>,

    /// Deterministic generation token for a switched chunk collection version.
    ///
    /// Absent on the initial version (generation 0) and on every non-chunk
    /// collection, so their serialized definitions and CIDs stay unchanged.
    #[serde(
        rename = "EmbeddingGeneration",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub embedding_generation: Option<String>,

    /// Sequential short ID for storage prefixes (matches Go's monotonic counter).
    ///
    /// Not serialized — stored separately in system store at /collection/shortID/{collection_id}.
    /// Set during collection creation or loaded from store. 0 means not yet assigned.
    #[serde(skip)]
    pub root_id: u32,
}

fn default_active() -> bool {
    true
}

impl CollectionVersion {
    /// This version with each DiskANN index's block set to what it runs with:
    /// an index stored without a block runs at 100, not today's default, so a
    /// listing shows the parameters a reader would otherwise assume are 64.
    pub fn with_diskann_resolved(mut self) -> Self {
        for index in &mut self.indexes {
            if let Some(IndexKind::Vector(vector)) = &mut index.kind {
                *vector = vector.with_diskann_resolved();
            }
        }
        self
    }

    /// Whether an index of this version keeps no copy of a vector in its
    /// nodes ([`IndexDescription::is_codes_only`]): the only indexes whose
    /// writers need to know whether a lens sits in the collection's history.
    pub fn has_codes_only_index(&self) -> bool {
        self.indexes.iter().any(IndexDescription::is_codes_only)
    }

    /// Returns the collection storage prefix ID used for indexes, heads, and view cache keys.
    ///
    /// New collections persist a unique sequential `root_id`. Older metadata may not have it, so
    /// we fall back to the legacy hash to preserve backwards compatibility.
    pub fn resolved_root_id(&self) -> u32 {
        if self.root_id > 0 {
            self.root_id
        } else {
            legacy_collection_short_id(&self.collection_id)
        }
    }

    /// Create a new collection version with default values for optional fields.
    pub fn new(
        name: impl Into<String>,
        version_id: impl Into<String>,
        collection_id: impl Into<String>,
        fields: Vec<FieldDescription>,
    ) -> Self {
        Self {
            name: name.into(),
            version_id: version_id.into(),
            collection_id: collection_id.into(),
            collection_set: None,
            query: None,
            previous_version: None,
            fields,
            indexes: Vec::new(),
            encrypted_indexes: Vec::new(),
            fulltext_indexes: Vec::new(),
            policy: None,
            policy_cid: None,
            governance_root: None,
            is_active: true,
            view_storage: ViewStorage::Materialized,
            view_head_merge: ViewHeadMerge::Off,
            view_source_retention: ViewSourceRetention::NoHistory,
            downsample_interval: None,
            downsample_time_field: None,
            downsample_retention: None,
            downsample_source: None,
            retention_max_depth: None,
            proof_history: false,
            is_dagless: false,
            is_branchable: false,
            is_embedded_only: false,
            is_placeholder: false,
            vector_embeddings: Vec::new(),
            chunked_fields: Vec::new(),
            chunk_of: None,
            embedding_generation: None,
            root_id: 0,
        }
    }

    /// Whether this version takes view settings: a view, or a downsample
    /// collection, whose output is built from a source query too.
    pub fn holds_view_settings(&self) -> bool {
        self.query.is_some()
            || self.downsample_source.is_some()
            || self.downsample_interval.is_some()
    }

    /// Whether this version is a view this node stores the output of.
    pub fn is_stored_view(&self) -> bool {
        self.query.is_some() && self.view_storage.is_stored()
    }

    /// Whether this is a `@chunk` collection, written only through its parent.
    pub fn is_generated(&self) -> bool {
        self.chunk_of.is_some()
    }

    /// Whether reads need an access check, from a policy or a `@chunk` parent's policy.
    pub fn reads_are_gated(&self) -> bool {
        self.policy.is_some() || self.chunk_of.is_some()
    }

    /// Every index field reference this version does not hold a field for.
    ///
    /// An index names its fields by name, so a version a rename left pointing
    /// at a name it no longer has is refused here. A vector embedding's fields
    /// are checked by `validate_collection_changes`.
    pub fn missing_index_fields(&self) -> Vec<String> {
        let has = |name: &str| self.fields.iter().any(|field| field.name == name);
        let mut missing = Vec::new();
        for index in &self.indexes {
            for field in &index.fields {
                if !has(&field.name) {
                    missing.push(format!(
                        "index '{}' references field '{}' which does not exist in schema",
                        index.name, field.name
                    ));
                }
            }
        }
        for index in &self.fulltext_indexes {
            if !has(&index.field_name) {
                missing.push(format!(
                    "full-text index on field '{}' references a field which does not exist in schema",
                    index.field_name
                ));
            }
        }
        missing
    }

    /// The `@chunk` settings of `field`, if it has any.
    pub fn chunked_field(&self, field: &str) -> Option<&ChunkedField> {
        self.chunked_fields.iter().find(|c| c.field_name == field)
    }

    /// The names of the chunk collections this collection's `@chunk` fields generate.
    pub fn chunk_collection_names(&self) -> impl Iterator<Item = String> + '_ {
        self.chunked_fields
            .iter()
            .map(|chunked| chunked.collection(&self.name))
    }

    /// The chunk collection among `candidates` holding embedding `field`, when this collection has none.
    pub fn chunk_embedding<'a, I>(
        &self,
        field: &str,
        candidates: I,
    ) -> Option<&'a CollectionVersion>
    where
        I: IntoIterator<Item = &'a CollectionVersion>,
    {
        if self.field_by_name(field).is_some() {
            return None;
        }
        candidates.into_iter().find(|chunks| {
            chunks.chunk_of.as_ref().is_some_and(|source| {
                source.collection == self.name && self.chunked_field(&source.field_name).is_some()
            }) && chunks
                .vector_embeddings
                .iter()
                .any(|embedding| embedding.field_name == field)
        })
    }

    /// Set the previous version source (for migrations).
    pub fn with_previous_version(mut self, source: CollectionSource) -> Self {
        self.previous_version = Some(source);
        self
    }

    /// Set the collection set membership.
    pub fn with_collection_set(mut self, set: CollectionSetDescription) -> Self {
        self.collection_set = Some(set);
        self
    }

    /// Add an index to the collection.
    pub fn with_index(mut self, index: IndexDescription) -> Self {
        self.indexes.push(index);
        self
    }

    /// Set the access control policy.
    pub fn with_policy(mut self, policy: PolicyDescription) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Set the governance root that claims this collection.
    pub fn with_governance_root(mut self, root: impl Into<String>) -> Self {
        self.governance_root = Some(root.into());
        self
    }

    /// Mark as branchable (history tracked as verifiable entity).
    pub fn as_branchable(mut self) -> Self {
        self.is_branchable = true;
        self
    }

    /// Mark as embedded only (not directly queryable).
    pub fn as_embedded_only(mut self) -> Self {
        self.is_embedded_only = true;
        self
    }

    /// Get a field by name
    pub fn field_by_name(&self, name: &str) -> Option<&FieldDescription> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Get a field by ID
    pub fn field_by_id(&self, id: &str) -> Option<&FieldDescription> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// Get a field by relation name (simple lookup)
    pub fn field_by_relation_name(&self, relation_name: &str) -> Option<&FieldDescription> {
        self.fields
            .iter()
            .find(|f| f.relation_name.as_deref() == Some(relation_name))
    }

    /// Get a field by relation (matches Go's GetFieldByRelation)
    ///
    /// Returns the field on this collection that is part of the given relation,
    /// excluding the field that matches the "other" collection/field pair.
    /// This is needed to find the "other side" of a relation when both sides
    /// have the same relation_name.
    ///
    /// # Arguments
    /// * `relation_name` - The name of the relation
    /// * `other_collection_name` - The name of the other collection (to exclude self-matches)
    /// * `other_field_name` - The name of the other field (to exclude self-matches)
    ///
    /// # Returns
    /// Returns `None` in any of these cases:
    /// - No field exists with the given `relation_name`
    /// - All matching fields were excluded by the `other_collection_name`/`other_field_name` filter
    /// - All matching fields are `DocID` scalars (foreign key `_id` fields like `author_id`
    ///   are filtered out to return only actual relation fields, not their backing scalars)
    ///
    /// This means callers cannot distinguish "relation doesn't exist" from
    /// "relation exists but was filtered out". Use `field_by_relation_name()` for
    /// simple lookups when you don't need the exclusion filter.
    pub fn field_by_relation(
        &self,
        relation_name: &str,
        other_collection_name: &str,
        other_field_name: &str,
    ) -> Option<&FieldDescription> {
        self.fields.iter().find(|f| {
            f.relation_name.as_deref() == Some(relation_name)
                && !(self.name == other_collection_name && f.name == other_field_name)
                // Filter out _id backing fields (e.g., author_id) to return only actual
                // relation fields, not their auto-generated foreign key scalars
                && !matches!(f.kind, FieldKind::Scalar(crate::ScalarKind::DocID))
        })
    }

    /// Get all relation fields
    pub fn relation_fields(&self) -> impl Iterator<Item = &FieldDescription> {
        self.fields.iter().filter(|f| f.kind.is_relation())
    }

    /// The names a definition holds are GraphQL names: its own, its fields'
    /// and every one of its source queries'. They become query text, so no
    /// definition that holds another is stored, whichever way it arrives. Only
    /// the placeholder a migration makes, with no name and inactive, has no
    /// name to check.
    pub fn validate_names(&self) -> Result<()> {
        let unnamed_placeholder = self.is_placeholder && !self.is_active && self.name.is_empty();
        let own = (!unnamed_placeholder).then_some(self.name.as_str());
        let fields = self.fields.iter().map(|field| field.name.as_str());
        if let Some(name) = own
            .into_iter()
            .chain(fields)
            .find(|name| !crate::is_name(name))
        {
            return Err(SchemaError::DefinitionValidation(crate::name_refusal(name)));
        }
        if let Some(refusal) = [&self.query, &self.downsample_source]
            .into_iter()
            .flatten()
            .find_map(|source| crate::query_select_refusal(&source.query))
        {
            return Err(SchemaError::DefinitionValidation(refusal));
        }
        Ok(())
    }

    /// Validate the collection schema
    pub fn validate(&self) -> Result<()> {
        self.validate_names()?;
        self.validate_materialization()?;
        self.validate_no_duplicate_names()?;
        self.validate_no_duplicate_index_names()?;
        self.validate_encrypted_indexes()?;
        self.validate_fields()?;
        self.validate_relation_id_field_kinds()?;
        self.validate_policy()?;
        self.validate_downsample()?;
        self.validate_retention()?;
        self.validate_dagless()?;
        self.validate_proof_history()?;
        Ok(())
    }

    /// Validate that a proof-profile collection can write compatible DAGs.
    pub fn validate_proof_history(&self) -> Result<()> {
        if self.proof_history && self.is_dagless {
            return Err(SchemaError::InvalidProofHistory(format!(
                "@proofHistory cannot be combined with @dagless. Collection: {}",
                self.name
            )));
        }
        if self.proof_history
            && (self.policy.is_some()
                || self.policy_cid.is_some()
                || self.query.is_some()
                || self.retention_max_depth.is_some()
                || !self.encrypted_indexes.is_empty()
                || !self.chunked_fields.is_empty()
                || self.chunk_of.is_some()
                || self.fields.iter().any(|field| {
                    field.immutable
                        || !matches!(
                            field.crdt_type,
                            crate::CType::None | crate::CType::LwwRegister
                        )
                }))
        {
            return Err(SchemaError::InvalidProofHistory(format!(
                "@proofHistory requires a public, unencrypted LWW collection without automatic retention. Collection: {}",
                self.name
            )));
        }
        Ok(())
    }

    fn validate_retention(&self) -> Result<()> {
        match self.retention_max_depth {
            None => Ok(()),
            Some(0) => Err(SchemaError::InvalidRetention(format!(
                "maxDepth must be a positive integer. Collection: {}",
                self.name
            ))),
            Some(_) if self.is_branchable => Err(SchemaError::InvalidRetention(format!(
                "a branchable collection keeps its whole history. Collection: {}",
                self.name
            ))),
            Some(_) => Ok(()),
        }
    }

    /// Refuses `operation`, which works on commits, when this collection keeps none.
    pub fn require_history(&self, operation: &'static str) -> Result<()> {
        if self.is_dagless {
            return Err(SchemaError::NoHistory {
                collection: self.name.clone(),
                operation,
            });
        }
        Ok(())
    }

    /// `@dagless` keeps no commits, so nothing that is made of commits works on it.
    fn validate_dagless(&self) -> Result<()> {
        if !self.is_dagless {
            return Ok(());
        }
        let refused = [
            (self.is_branchable, "@branchable"),
            (self.governance_root.is_some(), "@governed"),
            (self.retention_max_depth.is_some(), "@retention"),
            (self.downsample_interval.is_some(), "@downsample"),
            (
                !self.chunked_fields.is_empty() || self.chunk_of.is_some(),
                "@chunk",
            ),
            (!self.encrypted_indexes.is_empty(), "@encryptedIndex"),
            (
                self.fields.iter().any(|field| {
                    !matches!(
                        field.crdt_type,
                        crate::CType::None
                            | crate::CType::LwwRegister
                            | crate::CType::Object
                            | crate::CType::Composite
                            | crate::CType::PnCounter
                            | crate::CType::PCounter
                    )
                }),
                "a CRDT other than lww, pncounter and pcounter",
            ),
        ];
        match refused.iter().find(|(used, _)| *used) {
            Some((_, feature)) => Err(SchemaError::InvalidDagless(format!(
                "{feature} needs the commit history. Collection: {}",
                self.name
            ))),
            None => Ok(()),
        }
    }

    fn validate_materialization(&self) -> Result<()> {
        if !self.holds_view_settings() && !self.view_storage.is_stored() {
            return Err(SchemaError::NonMaterializedCollection(self.name.clone()));
        }
        Ok(())
    }

    fn validate_no_duplicate_index_names(&self) -> Result<()> {
        let mut seen = RapidHashSet::new();
        for index in &self.indexes {
            if !seen.insert(&index.name) {
                return Err(SchemaError::DuplicateIndexName(index.name.clone()));
            }
        }
        Ok(())
    }

    fn validate_encrypted_indexes(&self) -> Result<()> {
        let mut encrypted_fields = RapidHashSet::new();
        for index in &self.encrypted_indexes {
            if self.field_by_name(&index.field_name).is_none() {
                return Err(SchemaError::EncryptedIndexUnknownField(
                    index.field_name.clone(),
                ));
            }
            if !encrypted_fields.insert(index.field_name.as_str()) {
                return Err(SchemaError::EncryptedIndexAlreadyExists(
                    index.field_name.clone(),
                ));
            }
        }
        Ok(())
    }

    fn validate_relation_id_field_kinds(&self) -> Result<()> {
        // Matches Go's validateRelationalFieldIDType.
        for field in self
            .relation_fields()
            .filter(|field| !field.kind.is_array())
        {
            let id_field_name = Self::relation_id_field_name(&field.name);
            if let Some(id_field) = self.field_by_name(&id_field_name) {
                if id_field.kind != FieldKind::doc_id() {
                    return Err(SchemaError::InvalidRelationIdFieldKind {
                        field_name: id_field_name,
                        actual: id_field.kind.graphql_type_name().to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    fn validate_policy(&self) -> Result<()> {
        if let Some(ref policy) = self.policy {
            policy.validate()?;
        }
        Ok(())
    }

    fn validate_downsample(&self) -> Result<()> {
        if self.downsample_interval.is_some()
            || self.downsample_time_field.is_some()
            || self.downsample_retention.is_some()
        {
            let Some(interval) = self.downsample_interval.as_ref() else {
                return Err(SchemaError::InvalidDownsample(format!(
                    "downsampled collections must define an interval. Collection: {}",
                    self.name
                )));
            };
            if interval.trim().is_empty() {
                return Err(SchemaError::InvalidDownsample(format!(
                    "interval must not be empty. Collection: {}",
                    self.name
                )));
            }
            let Some(time_field) = self.downsample_time_field.as_ref() else {
                return Err(SchemaError::InvalidDownsample(format!(
                    "downsampled collections must define a time field. Collection: {}",
                    self.name
                )));
            };
            if time_field.trim().is_empty() {
                return Err(SchemaError::InvalidDownsample(format!(
                    "time field must not be empty. Collection: {}",
                    self.name
                )));
            }
            if self
                .downsample_retention
                .as_ref()
                .is_some_and(|retention| retention.trim().is_empty())
            {
                return Err(SchemaError::InvalidDownsample(format!(
                    "retention must not be empty. Collection: {}",
                    self.name
                )));
            }
            if self.downsample_source.is_none() {
                return Err(SchemaError::InvalidDownsample(format!(
                    "downsampled collections must define a source query. Collection: {}",
                    self.name
                )));
            }
            if self.view_storage != ViewStorage::Materialized {
                return Err(SchemaError::InvalidDownsample(format!(
                    "downsampled collections must be materialized. Collection: {}",
                    self.name
                )));
            }
            if self.query.is_some() {
                return Err(SchemaError::InvalidDownsample(format!(
                    "downsampled collections can not also be query-backed views. Collection: {}",
                    self.name
                )));
            }
        }
        Ok(())
    }

    /// Validate with access to other collections for relation checking
    pub fn validate_with_collections(
        &self,
        collections: &RapidHashMap<String, CollectionVersion>,
    ) -> Result<()> {
        self.validate()?;
        self.validate_relations(collections)?;
        Ok(())
    }

    fn validate_no_duplicate_names(&self) -> Result<()> {
        let mut seen = RapidHashSet::new();
        for field in &self.fields {
            if !seen.insert(&field.name) {
                return Err(SchemaError::DuplicateFieldName(field.name.clone()));
            }
        }
        Ok(())
    }

    fn validate_fields(&self) -> Result<()> {
        for field in &self.fields {
            field.validate()?;
        }
        Ok(())
    }

    fn validate_relations(
        &self,
        collections: &RapidHashMap<String, CollectionVersion>,
    ) -> Result<()> {
        for field in self.relation_fields() {
            if let Some(collection_id) = field.kind.relation_collection_id() {
                if !collections.contains_key(collection_id) {
                    return Err(SchemaError::InvalidRelation {
                        field_name: field.name.clone(),
                        collection_id: collection_id.to_string(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Builder for creating collection versions
#[must_use = "CollectionBuilder does nothing until .build() is called"]
pub struct CollectionBuilder {
    name: String,
    collection_id: String,
    fields: Vec<FieldDescription>,
}

impl CollectionBuilder {
    /// Start building a new collection
    pub fn new(name: impl Into<String>, collection_id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            collection_id: collection_id.into(),
            fields: Vec::new(),
        }
    }

    /// Add a field to the collection
    pub fn field(mut self, field: FieldDescription) -> Self {
        self.fields.push(field);
        self
    }

    /// Add a simple scalar field
    pub fn scalar(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        kind: FieldKind,
    ) -> Self {
        self.fields.push(FieldDescription::new(
            id,
            name,
            kind,
            crate::CType::LwwRegister,
        ));
        self
    }

    /// Build the collection version (generates version_id from content hash)
    pub fn build(self) -> CollectionVersion {
        let version_id = self.compute_version_id();
        CollectionVersion::new(self.name, version_id, self.collection_id, self.fields)
    }

    fn compute_version_id(&self) -> String {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut hasher = DefaultHasher::new();
        self.name.hash(&mut hasher);
        self.collection_id.hash(&mut hasher);
        for field in &self.fields {
            field.id.hash(&mut hasher);
            field.name.hash(&mut hasher);
        }
        format!("v{:x}", hasher.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::{legacy_collection_short_id, CollectionVersion};

    #[test]
    fn legacy_short_id_collision_exists_for_known_pair() {
        let left = "coll_test_000029de";
        let right = "coll_test_0000b4ed";

        assert_eq!(
            legacy_collection_short_id(left),
            legacy_collection_short_id(right)
        );
    }

    #[test]
    fn resolved_root_id_prefers_persisted_root_id() {
        let mut left = CollectionVersion::new("left", "v1", "coll_test_000029de", Vec::new());
        let mut right = CollectionVersion::new("right", "v2", "coll_test_0000b4ed", Vec::new());

        assert_eq!(left.resolved_root_id(), right.resolved_root_id());

        left.root_id = 101;
        right.root_id = 202;

        assert_eq!(left.resolved_root_id(), 101);
        assert_eq!(right.resolved_root_id(), 202);
        assert_ne!(left.resolved_root_id(), right.resolved_root_id());
    }
}
