//! Index-related types for collection schemas.
//!
//! Matches Go's client/index.go and client/encrypted_index.go

use defra_core::vector::Metric;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{DeferredVectorIndexConfig, VectorIndexMaintenance};

/// Describes a field within an index.
/// Matches Go's IndexedFieldDescription.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedFieldDescription {
    /// Name of the field being indexed.
    #[serde(rename = "Name", default)]
    pub name: String,

    /// Whether the field is indexed in descending order.
    #[serde(rename = "Descending", default)]
    pub descending: bool,
}

/// Describes a secondary index on a collection.
/// Matches Go's IndexDescription.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexDescription {
    /// Name of the index.
    pub name: String,

    /// Local identifier for this index.
    pub id: u32,

    /// Fields that are being indexed.
    pub fields: Vec<IndexedFieldDescription>,

    /// Whether the index enforces uniqueness.
    pub unique: bool,

    /// Kind-specific configuration.
    ///
    /// `None` in a description written before kinds existed, or by a caller
    /// that set only `unique`; [`IndexDescription::normalized`] resolves that.
    pub kind: Option<IndexKind>,

    /// Internal-only marker for auto-generated schema indexes.
    pub auto_generated: bool,
}

#[derive(Serialize)]
struct IndexDescriptionRef<'a> {
    #[serde(rename = "Name")]
    name: &'a str,
    #[serde(rename = "ID")]
    id: u32,
    #[serde(rename = "Fields")]
    fields: &'a [IndexedFieldDescription],
    #[serde(rename = "Kind")]
    kind: u8,
    #[serde(rename = "KindDescription")]
    kind_description: IndexKindDescriptionWire,
    #[serde(rename = "Unique")]
    unique: bool,
}

#[derive(Deserialize)]
struct IndexDescriptionWire {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "ID", default)]
    id: u32,
    #[serde(rename = "Fields", default)]
    fields: Vec<IndexedFieldDescription>,
    #[serde(rename = "Kind", default)]
    kind: u8,
    #[serde(rename = "KindDescription", default)]
    kind_description: Option<serde_json::Value>,
    #[serde(rename = "Unique", default)]
    unique: bool,
}

impl Serialize for IndexDescription {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let kind = self
            .kind
            .clone()
            .unwrap_or(IndexKind::Ordered(OrderedIndexDescription {
                unique: self.unique,
            }));
        let unique = match kind {
            IndexKind::Ordered(ordered) => ordered.unique,
            IndexKind::Vector(_) => false,
            IndexKind::FullText(_) => false,
        };
        let (kind, kind_description) = kind.to_wire();

        IndexDescriptionRef {
            name: &self.name,
            id: self.id,
            fields: &self.fields,
            kind,
            kind_description,
            unique,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for IndexDescription {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = IndexDescriptionWire::deserialize(deserializer)?;
        let kind = IndexKind::from_wire(wire.kind, wire.kind_description, wire.unique)?;
        let unique = match kind {
            IndexKind::Ordered(ref ordered) => ordered.unique,
            IndexKind::Vector(_) => false,
            IndexKind::FullText(_) => false,
        };

        Ok(Self {
            name: wire.name,
            id: wire.id,
            fields: wire.fields,
            unique,
            kind: Some(kind),
            auto_generated: false,
        })
    }
}

impl IndexDescription {
    /// Create a new index description.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            id: 0,
            fields: Vec::new(),
            unique: false,
            kind: None,
            auto_generated: false,
        }
    }

    /// Add a field to the index.
    pub fn with_field(mut self, name: impl Into<String>, descending: bool) -> Self {
        self.fields.push(IndexedFieldDescription {
            name: name.into(),
            descending,
        });
        self
    }

    /// This index with a DiskANN block set to what it runs with: the block it
    /// stored, or [`DiskAnnParams::unstored`] for an index created without
    /// one, so a listing shows the effective `lBuild` rather than none.
    pub fn with_diskann_resolved(mut self) -> Self {
        if let Some(IndexKind::Vector(vector)) = &mut self.kind {
            *vector = vector.with_diskann_resolved();
        }
        self
    }

    /// The vector configuration, when this is a vector index.
    pub fn vector(&self) -> Option<&VectorIndexDescription> {
        match self.kind.as_ref()? {
            IndexKind::Vector(vector) => Some(vector),
            IndexKind::Ordered(_) | IndexKind::FullText(_) => None,
        }
    }

    /// The full-text configuration, when this is a full-text index.
    pub fn fulltext(&self) -> Option<&FullTextIndexDescription> {
        match self.kind.as_ref()? {
            IndexKind::FullText(fulltext) => Some(fulltext),
            IndexKind::Ordered(_) | IndexKind::Vector(_) => None,
        }
    }

    /// Whether this is a DiskANN index that keeps no copy of a vector in its
    /// nodes once trained (`CodesOnly`).
    pub fn is_codes_only(&self) -> bool {
        self.vector().is_some_and(|vector| {
            vector.algorithm == VectorAlgorithm::DiskAnn
                && vector.diskann.is_some_and(|diskann| diskann.codes_only)
        })
    }

    /// Whether this index is a vector index.
    pub fn is_vector(&self) -> bool {
        self.vector().is_some()
    }

    /// Whether this index stores entries in key order.
    pub fn is_ordered(&self) -> bool {
        matches!(self.kind, None | Some(IndexKind::Ordered(_)))
    }

    /// Uniqueness, taken from the kind when one is set and from the legacy
    /// field otherwise. A vector index is never unique.
    pub fn resolved_unique(&self) -> bool {
        match self.kind {
            Some(IndexKind::Ordered(ordered)) => ordered.unique,
            Some(IndexKind::Vector(_) | IndexKind::FullText(_)) => false,
            None => self.unique,
        }
    }

    /// A copy in its stored form: kind and legacy `unique` flag agree, and
    /// `auto_generated`, which is never stored, is cleared.
    ///
    /// Two descriptions that mean the same thing but were built in different
    /// styles, one setting only `unique` and one setting only `kind`, compare
    /// unequal until both are normalized, as does a relation index the schema
    /// builder marked against the same index read back from storage. Mirrors
    /// Go's `Normalize`.
    pub fn normalized(mut self) -> Self {
        self.auto_generated = false;
        let kind = self
            .kind
            .unwrap_or(IndexKind::Ordered(OrderedIndexDescription {
                unique: self.unique,
            }));
        self.unique = match kind {
            IndexKind::Ordered(ordered) => ordered.unique,
            IndexKind::Vector(_) | IndexKind::FullText(_) => false,
        };
        self.kind = Some(kind);
        self
    }

    /// Marks this as a vector index with the given configuration.
    pub fn as_vector(mut self, vector: VectorIndexDescription) -> Self {
        self.unique = false;
        self.kind = Some(IndexKind::Vector(vector));
        self
    }

    pub fn as_unique(mut self) -> Self {
        self.unique = true;
        self
    }

    /// Mark the index as auto-generated.
    pub fn as_auto_generated(mut self) -> Self {
        self.auto_generated = true;
        self
    }
}

/// Type of encrypted index.
/// Matches Go's EncryptedIndexType.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum EncryptedIndexType {
    /// Equality-based searchable encryption.
    #[serde(rename = "equality")]
    #[default]
    Equality,
}

/// Describes an encrypted index for searchable encryption.
/// Matches Go's EncryptedIndexDescription.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncryptedIndexDescription {
    /// Name of the field being indexed.
    #[serde(rename = "FieldName")]
    pub field_name: String,

    /// Type of searchable encryption.
    #[serde(rename = "Type", default)]
    pub index_type: EncryptedIndexType,
}

impl EncryptedIndexDescription {
    /// Create a new encrypted index description.
    pub fn new(field_name: impl Into<String>) -> Self {
        Self {
            field_name: field_name.into(),
            index_type: EncryptedIndexType::Equality,
        }
    }
}

/// Describes a BM25 full-text search index on a collection field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FullTextIndexDescription {
    /// Name of the field being indexed.
    #[serde(rename = "FieldName", default)]
    pub field_name: String,

    /// Language for tokenization and stemming (default: "english").
    #[serde(rename = "Language", default = "default_language")]
    pub language: String,

    /// BM25 term frequency saturation parameter (default: 1.2).
    #[serde(rename = "K1", default = "default_k1")]
    pub k1: f64,

    /// BM25 document length normalization parameter (default: 0.75).
    #[serde(rename = "B", default = "default_b")]
    pub b: f64,
}

fn default_language() -> String {
    "english".to_string()
}

fn default_k1() -> f64 {
    1.2
}

fn default_b() -> f64 {
    0.75
}

impl FullTextIndexDescription {
    pub fn new(field_name: impl Into<String>) -> Self {
        Self {
            field_name: field_name.into(),
            language: default_language(),
            k1: default_k1(),
            b: default_b(),
        }
    }

    /// Configuration errors a dynamic full-text index must not store.
    pub fn validation_errors(&self) -> Vec<String> {
        const LANGUAGES: &[&str] = &[
            "arabic",
            "danish",
            "dutch",
            "english",
            "french",
            "german",
            "greek",
            "hungarian",
            "italian",
            "norwegian",
            "portuguese",
            "romanian",
            "russian",
            "spanish",
            "swedish",
            "tamil",
            "turkish",
        ];
        let mut errors = Vec::new();
        if !LANGUAGES.contains(&self.language.to_lowercase().as_str()) {
            errors.push(format!(
                "unsupported full-text language '{}': expected one of {}",
                self.language,
                LANGUAGES.join(", ")
            ));
        }
        errors.extend(self.parameter_errors());
        errors
    }

    /// Validate scoring parameters independently of the build's language policy.
    pub fn parameter_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if !self.k1.is_finite() || self.k1 <= 0.0 {
            errors.push("full-text k1 must be finite and greater than zero".to_string());
        }
        if !self.b.is_finite() || !(0.0..=1.0).contains(&self.b) {
            errors.push("full-text b must be finite and between zero and one".to_string());
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_index_builder() {
        let index = IndexDescription::new("user_email_idx")
            .with_field("email", false)
            .as_unique();

        assert_eq!(index.name, "user_email_idx");
        assert!(index.unique);
        assert_eq!(index.fields.len(), 1);
        assert_eq!(index.fields[0].name, "email");
        assert!(!index.fields[0].descending);
    }

    #[test]
    fn test_index_serialization() {
        let index = IndexDescription::new("test_idx")
            .with_field("name", false)
            .with_field("created_at", true);

        let json = serde_json::to_string(&index).unwrap();
        assert!(json.contains("\"Name\""));
        assert!(json.contains("\"Fields\""));

        let parsed: IndexDescription = serde_json::from_str(&json).unwrap();
        assert_eq!(index.normalized(), parsed);
    }

    #[test]
    fn test_encrypted_index_serialization() {
        let enc_idx = EncryptedIndexDescription::new("ssn");
        let json = serde_json::to_string(&enc_idx).unwrap();

        assert!(json.contains("\"FieldName\""));
        assert!(json.contains("\"Type\""));
        assert!(json.contains("equality"));

        let parsed: EncryptedIndexDescription = serde_json::from_str(&json).unwrap();
        assert_eq!(enc_idx, parsed);
    }
}

/// Algorithm a vector index is built and searched with.
///
/// Go defines only `HNSW`. `FLAT` is a wire divergence: exact and linear in the
/// corpus, so it is the right choice for a small collection and the oracle an
/// approximate index is checked against.
/// Declares the variants, their wire names, and `ALL` from one list, so an
/// engine cannot be added to the enum yet be missing from the name mapping or
/// from the coverage every consumer derives from `ALL`.
macro_rules! vector_algorithms {
    (
        $(#[doc = $first_doc:literal])* $first:ident => $first_name:literal / $first_block:literal,
        $($(#[doc = $doc:literal])* $variant:ident => $name:literal / $block:literal),+ $(,)?
    ) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
        pub enum VectorAlgorithm {
            $(#[doc = $first_doc])*
            #[default]
            #[serde(rename = $first_name)]
            $first,
            $(
                $(#[doc = $doc])*
                #[serde(rename = $name)]
                $variant,
            )+
        }

        impl VectorAlgorithm {
            /// Every algorithm the engine can build and search.
            ///
            /// The SDL parser, the CLI, and the query-path tests all derive from
            /// this, so adding a variant makes it selectable and covered rather
            /// than reachable only through its own engine tests.
            pub const ALL: &'static [Self] = &[Self::$first, $(Self::$variant),+];

            /// The name used in `@index(vector: {alg:})` and on the wire.
            pub fn as_str(self) -> &'static str {
                match self {
                    Self::$first => $first_name,
                    $(Self::$variant => $name),+
                }
            }

            /// The `@index(vector: {...})` block that configures this
            /// algorithm, and whose presence selects it.
            ///
            /// Every algorithm has one even when it has nothing to tune,
            /// because under this grammar the metric lives inside the block:
            /// an algorithm with no block could only ever be built with the
            /// default metric.
            pub fn sdl_block(self) -> &'static str {
                match self {
                    Self::$first => $first_block,
                    $(Self::$variant => $block),+
                }
            }

            /// The algorithm a `@index(vector: {...})` block name selects.
            pub fn from_sdl_block(block: &str) -> Option<Self> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|algorithm| algorithm.sdl_block() == block)
            }
        }
    };
}

// The first entry is the default.
vector_algorithms! {
    /// Hierarchical Navigable Small World graph.
    Hnsw => "HNSW" / "hnsw",
    /// Exhaustive scan. Exact, no build parameters, no tuning.
    Flat => "FLAT" / "flat",
    /// Coarse lists of product-quantized codes. Approximate and lossy, in
    /// exchange for a code far smaller than the vector it stands for.
    IvfPq => "IVF_PQ" / "ivfpq",
    /// Coarse lists of full-precision vectors: the same partitioning as
    /// `IvfPq`, with nothing compressed, so inside a probed list the ranking
    /// is exact.
    IvfFlat => "IVF_FLAT" / "ivfflat",
    /// Satellite System Graph: one flat layer, edges pruned by angle.
    Ssg => "SSG" / "ssg",
    /// FreshDiskANN: a Vamana graph walked by product-quantized codes stored
    /// beside each node, so memory stays bounded whatever the corpus size.
    DiskAnn => "DISKANN" / "diskann",
}

impl VectorAlgorithm {
    pub fn from_sdl_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|algorithm| algorithm.as_str() == name)
    }

    pub fn is_go_compatible(self) -> bool {
        matches!(self, Self::Hnsw)
    }

    /// Whether this algorithm can rank by `metric`.
    ///
    /// IVF-PQ scores through its codebooks by squared distance. Under cosine
    /// the vectors are unit length, so that squared distance orders them the
    /// way the cosine does; a dot product it cannot order at all. `EUCLIDEAN`
    /// is the metric that squared distance *is*, so the restriction is not
    /// inherent there, but the quantized path has no measured recall for it, so
    /// it stays refused rather than shipped unmeasured.
    ///
    /// IVF_FLAT has no ADC: it ranks a probed list at full precision, in
    /// whatever metric was asked for. What is restricted is the *coarse*
    /// step, which partitions by centroid distance and is sound only when
    /// vectors are normalized, as cosine does on insert. `DOT` would silently
    /// cost recall in a way no cosine-corpus test would catch, so it stays
    /// refused for the same reason IVF-PQ's `EUCLIDEAN` does: unmeasured.
    ///
    /// DISKANN walks and ranks by the same ADC as IVF-PQ, so it takes the same
    /// line: cosine only, with `EUCLIDEAN` refused as unmeasured rather than
    /// unsound.
    ///
    /// Refused when the definition is written rather than when the first
    /// document is indexed.
    pub fn supports_metric(self, metric: DistanceMetric) -> bool {
        match self {
            Self::IvfPq | Self::IvfFlat | Self::DiskAnn => metric == DistanceMetric::Cosine,
            Self::Hnsw | Self::Flat | Self::Ssg => true,
        }
    }

    /// Whether this algorithm holds a write apart from the structure a search
    /// walks, applying it later: the pending set a FreshDiskANN graph merges
    /// instead of inserting inline.
    ///
    /// A search that means to read only what has been applied (`includePending`
    /// off) is the one caller: on such an index it is a different answer, so it
    /// must be answered from the index; on any other it is the plain answer, so
    /// every shape of query keeps working. Declared here rather than spelled out
    /// at a call site so a new algorithm answers for itself.
    pub fn keeps_pending_writes(self) -> bool {
        match self {
            Self::DiskAnn => true,
            Self::Hnsw | Self::Flat | Self::IvfPq | Self::IvfFlat | Self::Ssg => false,
        }
    }
}

/// How a vector index compares two vectors.
///
/// The three Go defines, spelled its way, so a description carrying any of them
/// crosses runtimes unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DistanceMetric {
    /// Direction only: magnitude is normalized away before anything is
    /// compared.
    #[default]
    #[serde(rename = "COSINE")]
    Cosine,
    /// Straight-line (L2) distance. Compares direction and magnitude.
    #[serde(rename = "EUCLIDEAN")]
    Euclidean,
    /// Dot product, which grows with magnitude, so a longer vector pointing the
    /// same way is nearer.
    #[serde(rename = "DOT")]
    Dot,
}

impl DistanceMetric {
    pub const ALL: &'static [Self] = &[Self::Cosine, Self::Euclidean, Self::Dot];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cosine => "COSINE",
            Self::Euclidean => "EUCLIDEAN",
            Self::Dot => "DOT",
        }
    }

    pub fn from_sdl_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|metric| metric.as_str() == name)
    }

    /// Every metric here is one Go defines, so a description carrying any of
    /// them parses on either runtime. Exhaustive rather than `true` so a
    /// Rust-only metric cannot be added without answering the question.
    pub fn is_go_compatible(self) -> bool {
        match self {
            Self::Cosine | Self::Euclidean | Self::Dot => true,
        }
    }

    /// The maths this metric names.
    ///
    /// The single mapping from the described metric to the computed one. Both
    /// the index engines and the query planner resolve through here, so a
    /// selection scored by a full scan cannot rank a collection differently
    /// from the index that would have answered it.
    pub fn engine_metric(self) -> Metric {
        match self {
            Self::Cosine => Metric::Cosine,
            Self::Euclidean => Metric::Euclidean,
            Self::Dot => Metric::NegativeDot,
        }
    }
}

/// HNSW build and search parameters.
///
/// `u32` rather than `usize` because these replicate inside a collection
/// definition, and a width that differs between runtimes is a value that
/// survives one and not the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HnswParams {
    /// Maximum connections per node above layer 0.
    #[serde(rename = "M", default = "default_hnsw_m")]
    pub m: u32,
    /// Candidate-list size while building.
    #[serde(rename = "EfConstruction", default = "default_hnsw_ef_construction")]
    pub ef_construction: u32,
    /// Candidate-list size while searching.
    #[serde(rename = "EfSearch", default = "default_hnsw_ef_search")]
    pub ef_search: u32,
}

fn default_hnsw_m() -> u32 {
    16
}

fn default_hnsw_ef_construction() -> u32 {
    128
}

fn default_hnsw_ef_search() -> u32 {
    64
}

impl Default for HnswParams {
    fn default() -> Self {
        Self {
            m: default_hnsw_m(),
            ef_construction: default_hnsw_ef_construction(),
            ef_search: default_hnsw_ef_search(),
        }
    }
}

/// Configuration of a vector (approximate nearest neighbor) index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VectorIndexDescription {
    /// Go writes an unset algorithm or metric as `""`, meaning the default.
    #[serde(
        rename = "Algorithm",
        default,
        deserialize_with = "crate::vector_index_defaults::empty_is_default"
    )]
    pub algorithm: VectorAlgorithm,
    #[serde(
        rename = "Metric",
        default,
        deserialize_with = "crate::vector_index_defaults::empty_is_default"
    )]
    pub metric: DistanceMetric,
    /// Length of the vectors indexed. A new index must set it; `0` survives
    /// only in definitions stored before that rule, where the first vector
    /// inserted fixes the length.
    #[serde(rename = "Dimensions", default)]
    pub dimensions: u32,
    /// Present when `algorithm` is HNSW.
    #[serde(rename = "HNSW", default, skip_serializing_if = "Option::is_none")]
    pub hnsw: Option<HnswParams>,
    /// Present when `algorithm` is IVF_PQ.
    #[serde(rename = "IVFPQ", default, skip_serializing_if = "Option::is_none")]
    pub ivfpq: Option<IvfPqParams>,
    /// Present when `algorithm` is IVF_FLAT.
    #[serde(rename = "IVFFLAT", default, skip_serializing_if = "Option::is_none")]
    pub ivfflat: Option<IvfFlatParams>,
    /// Present when `algorithm` is SSG.
    #[serde(rename = "SSG", default, skip_serializing_if = "Option::is_none")]
    pub ssg: Option<SsgParams>,
    /// Present when `algorithm` is DISKANN.
    #[serde(rename = "DISKANN", default, skip_serializing_if = "Option::is_none")]
    pub diskann: Option<DiskAnnParams>,
    /// When a write reaches the graph. Omitted on the wire for `SYNC`, as Go
    /// stores it.
    #[serde(
        rename = "Maintenance",
        default,
        skip_serializing_if = "VectorIndexMaintenance::is_sync"
    )]
    pub maintenance: VectorIndexMaintenance,
    /// The `deferred` object, only with `maintenance: DEFERRED`. Omitted when
    /// unset.
    #[serde(rename = "Deferred", default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<DeferredVectorIndexConfig>,
}

impl VectorIndexDescription {
    /// Whether this index holds a write apart from the graph a search walks,
    /// scoring it only once maintenance has applied it: the algorithm's own
    /// pending set, or a backlog `maintenance: DEFERRED` keeps until the drain
    /// applies it.
    ///
    /// The two are the same answer to a search, so they are one property here
    /// rather than a check per mechanism. A similarity query asking for the
    /// applied graph only (`includePending` off) is answered differently on
    /// such an index, which is what makes it answerable from the index alone.
    pub fn keeps_pending_writes(&self) -> bool {
        self.algorithm.keeps_pending_writes() || self.maintenance.is_deferred()
    }
}

/// DiskANN build and search parameters.
///
/// `alpha_percent` is the pruning slack in hundredths, so 120 is the paper's
/// `alpha = 1.2`: an integer so the stored definition holds it exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskAnnParams {
    /// Maximum out-degree of a node.
    #[serde(rename = "R", default = "default_diskann_r")]
    pub r: u32,
    /// Candidate-list size while inserting. New indexes default to 64; an
    /// index that stored no DiskANN block runs with
    /// [`DiskAnnParams::LEGACY_L_BUILD`].
    ///
    /// 64 was measured on a 1,000,000-record load (193,778 distinct vectors,
    /// each repeated five or six times) on the #4371 build with the RobustPrune
    /// duplicate-cover fix (`<=` to `<`, not on main): the merge's backlog
    /// drained 32-36 % sooner with the same recall as 100. Unfiltered p50
    /// search latency was 6-13 % higher (one run at 100, two at 64; the noise
    /// was not separated).
    #[serde(rename = "LBuild", default = "default_diskann_l_build")]
    pub l_build: u32,
    /// Candidate-list size while searching.
    #[serde(rename = "LSearch", default = "default_diskann_l_search")]
    pub l_search: u32,
    /// Pruning slack in hundredths; must be at least 100.
    #[serde(rename = "AlphaPercent", default = "default_diskann_alpha_percent")]
    pub alpha_percent: u32,
    /// Subquantizers, and therefore bytes per code. `0` derives it from the
    /// vector width.
    #[serde(rename = "M", default)]
    pub m: u32,
    /// Cap on the resident training sample.
    #[serde(rename = "SampleBytes", default = "default_diskann_sample_bytes")]
    pub sample_bytes: u64,
    /// Keep every PQ code in memory and store only neighbour ids in graph
    /// records. Searches read far less from disk, for `m` bytes of memory per
    /// vector.
    #[serde(rename = "ResidentCodes", default)]
    pub resident_codes: bool,
    /// Keep no copy of a vector in the index once it is trained: a node is an
    /// id and a tombstone, and a search re-ranks its final candidates by the
    /// vector read from the document. The index is smaller by the width of
    /// one vector per document, and a search reads a document for each
    /// candidate it re-ranks.
    ///
    /// An index cannot change this after it is created, as it cannot change
    /// any other of its parameters. Left out of a stored definition while it
    /// is false, so a definition written before the option existed reads, and
    /// is written back, as it was.
    #[serde(rename = "CodesOnly", default, skip_serializing_if = "is_false")]
    pub codes_only: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_diskann_r() -> u32 {
    64
}

fn default_diskann_l_build() -> u32 {
    64
}

fn default_diskann_l_search() -> u32 {
    100
}

fn default_diskann_alpha_percent() -> u32 {
    120
}

fn default_diskann_sample_bytes() -> u64 {
    128 << 20
}

impl DiskAnnParams {
    /// The `lBuild` an index runs with when it stored no DiskANN block, as it
    /// did while that was the default. Such an index keeps it.
    pub const LEGACY_L_BUILD: u32 = 100;

    /// What an index that stored no DiskANN block runs with: today's defaults
    /// but the `lBuild` it was built with.
    pub fn unstored() -> Self {
        Self {
            l_build: Self::LEGACY_L_BUILD,
            ..Self::default()
        }
    }
}

impl Default for DiskAnnParams {
    fn default() -> Self {
        Self {
            r: default_diskann_r(),
            l_build: default_diskann_l_build(),
            l_search: default_diskann_l_search(),
            alpha_percent: default_diskann_alpha_percent(),
            m: 0,
            sample_bytes: default_diskann_sample_bytes(),
            resident_codes: false,
            codes_only: false,
        }
    }
}

/// Most subquantizers a DiskANN index may use, and so bytes per code.
pub const DISKANN_MAX_M: u32 = 4_096;

/// How far past `R` a DiskANN record may grow from back-edges before it is
/// pruned back to `R`, in percent. Microsoft's DiskANN uses the same 1.3:
/// without slack every back-edge to a full node re-prunes it, which made
/// pruning three quarters of a build.
pub const DISKANN_SLACK_PERCENT: usize = 130;

/// What a DiskANN write adds to the log beyond its key's and value's bytes,
/// as a merge's byte budget counts it. Regolith frames a put as its key and
/// value plus 17 bytes and a delete as its key plus 13, and the key it logs
/// is the aux key's bytes under the index's own prefix; 64 covers both.
pub const DISKANN_WRITE_OVERHEAD: u64 = 64;

/// Most bytes one DiskANN insert may be able to stage. A merge always links
/// at least one vector whatever it stages, and the storage engine refuses a
/// write that would log over 1 GiB, so an index whose single insert could
/// pass this half of that limit is refused when it is created: the other half
/// is for what else a merge round stages with it.
pub const DISKANN_INSERT_LIMIT: u64 = 512 << 20;

impl DiskAnnParams {
    /// The most edges a record holds: `R` plus its slack, rounded up.
    ///
    /// Computed in `u64`, so a 32-bit `usize` does not saturate it below `R`
    /// before the division: an absurd `R` reads as a bound too large to
    /// accept, not as a small one.
    pub fn slack_edges(&self) -> u64 {
        u64::from(self.r)
            .saturating_mul(DISKANN_SLACK_PERCENT as u64)
            .div_ceil(100)
    }

    /// [`slack_edges`](Self::slack_edges) as a `usize`, for the code that
    /// counts the edges a record holds.
    pub fn slack_limit(&self) -> usize {
        usize::try_from(self.slack_edges()).unwrap_or(usize::MAX)
    }

    /// The largest `m` that divides the width and keeps subvectors at least 2
    /// wide, matching IVF-PQ's derivation, unless one is configured.
    pub fn resolved_m(&self, dimensions: usize) -> usize {
        if self.m > 0 {
            return self.m as usize;
        }
        let target = (dimensions / 8).clamp(1, DISKANN_MAX_M as usize);
        (1..=target)
            .rev()
            .find(|m| dimensions.is_multiple_of(*m))
            .unwrap_or(1)
    }

    /// The most bytes writing one graph record stages for codes `m` bytes
    /// long: the record at its slack limit, which is as many edges as a
    /// write leaves it with, and its key. These bounds saturate: `R` is
    /// validated against them before it is validated on its own, so a value
    /// far past any limit must come out over the limit, not wrap or panic.
    pub fn record_bound(&self, m: usize) -> u64 {
        let edges = self.slack_edges();
        let m = m as u64;
        let body = if self.resident_codes {
            edges.saturating_mul(8).saturating_add(4)
        } else {
            edges
                .saturating_mul(m.saturating_add(8))
                .saturating_add(m)
                .saturating_add(4)
        };
        body.saturating_add(DISKANN_WRITE_OVERHEAD + 12)
    }

    /// The most bytes linking one new node stages before its back-edges: its
    /// record, and with resident codes its code.
    pub fn insert_bound(&self, m: usize) -> u64 {
        let code = if self.resident_codes {
            (m as u64)
                .saturating_add(DISKANN_WRITE_OVERHEAD)
                .saturating_add(16)
        } else {
            0
        };
        self.record_bound(m).saturating_add(code)
    }

    /// The most bytes one insert stages with the record of each of its `R`
    /// out-edges patched for the back-edge it owes.
    pub fn worst_insert_bytes(&self, m: usize) -> u64 {
        self.insert_bound(m)
            .saturating_add(u64::from(self.r).saturating_mul(self.record_bound(m)))
    }

    /// Why an index named `index_name` over vectors of `dimensions` cannot be
    /// created with these parameters, empty when it can.
    pub fn creation_errors(&self, index_name: &str, dimensions: usize) -> Vec<String> {
        let mut errs = self.shape_errors(index_name, dimensions);
        if errs.is_empty() {
            errs.extend(self.insert_bound_errors(index_name, dimensions));
        }
        errs
    }

    /// Why these parameters cannot describe an index over vectors of
    /// `dimensions` at all, whenever it was created: `m` must divide them.
    pub fn shape_errors(&self, index_name: &str, dimensions: usize) -> Vec<String> {
        let mut errs = Vec::new();
        let m = self.m as usize;
        if m != 0 && (m > dimensions || !dimensions.is_multiple_of(m)) {
            errs.push(format!(
                "index '{index_name}' DiskANN m must divide the dimensions: {m} does not divide {dimensions}"
            ));
        }
        errs
    }

    /// Why one insert under these parameters could stage more than a merge can
    /// write. An index stored before the bound existed may exceed it and
    /// still opens and takes writes, so only a creation is judged by this.
    pub fn insert_bound_errors(&self, index_name: &str, dimensions: usize) -> Vec<String> {
        let mut errs = Vec::new();
        let worst = self.worst_insert_bytes(self.resolved_m(dimensions));
        if worst > DISKANN_INSERT_LIMIT {
            errs.push(format!(
                "index '{index_name}' DiskANN R {} with codes of {} bytes makes one insert stage up to \
                 {worst} bytes, over the {DISKANN_INSERT_LIMIT} a merge can write; lower R or m",
                self.r,
                self.resolved_m(dimensions)
            ));
        }
        errs
    }
}

/// SSG build and search parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsgParams {
    /// Maximum edges kept per node.
    #[serde(rename = "R", default = "default_ssg_r")]
    pub r: u32,
    /// Minimum angle between two kept edges, in degrees.
    #[serde(rename = "Angle", default = "default_ssg_angle")]
    pub angle: u32,
    /// Candidate pool size during search.
    #[serde(rename = "Pool", default = "default_ssg_pool")]
    pub pool: u32,
}

fn default_ssg_r() -> u32 {
    50
}

fn default_ssg_angle() -> u32 {
    60
}

fn default_ssg_pool() -> u32 {
    100
}

impl Default for SsgParams {
    fn default() -> Self {
        Self {
            r: default_ssg_r(),
            angle: default_ssg_angle(),
            pool: default_ssg_pool(),
        }
    }
}

/// IVF-PQ build and search parameters.
///
/// `0` means derive: `nlist` from the corpus size, `m` from the vector width,
/// `nprobe` from `nlist`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IvfPqParams {
    /// Coarse centroids, and therefore inverted lists.
    #[serde(rename = "NList", default)]
    pub nlist: u32,
    /// Lists probed per query.
    #[serde(rename = "NProbe", default = "default_ivfpq_nprobe")]
    pub nprobe: u32,
    /// Subquantizers, and therefore bytes per code.
    #[serde(rename = "M", default)]
    pub m: u32,
    /// Cap on the resident training sample.
    #[serde(rename = "SampleBytes", default = "default_ivfpq_sample_bytes")]
    pub sample_bytes: u64,
    /// Candidates per result PQ shortlists for an exact re-score.
    #[serde(rename = "Rerank", default = "default_ivfpq_rerank")]
    pub rerank: u32,
}

fn default_ivfpq_nprobe() -> u32 {
    0
}

fn default_ivfpq_rerank() -> u32 {
    10
}

fn default_ivfpq_sample_bytes() -> u64 {
    128 << 20
}

impl Default for IvfPqParams {
    fn default() -> Self {
        Self {
            nlist: 0,
            nprobe: default_ivfpq_nprobe(),
            m: 0,
            sample_bytes: default_ivfpq_sample_bytes(),
            rerank: default_ivfpq_rerank(),
        }
    }
}

/// IVF_FLAT build and search parameters.
///
/// `0` means derive `nlist` from the corpus, matching [`IvfPqParams`]. There
/// is no `m`: a list holds the full vector rather than a quantized code, so
/// there is nothing to quantize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IvfFlatParams {
    /// Coarse centroids, and therefore inverted lists.
    #[serde(rename = "NList", default)]
    pub nlist: u32,
    /// Lists probed per query.
    #[serde(rename = "NProbe", default = "default_ivfflat_nprobe")]
    pub nprobe: u32,
    /// Cap on the resident training sample.
    #[serde(rename = "SampleBytes", default = "default_ivfflat_sample_bytes")]
    pub sample_bytes: u64,
}

fn default_ivfflat_nprobe() -> u32 {
    0
}

fn default_ivfflat_sample_bytes() -> u64 {
    128 << 20
}

impl Default for IvfFlatParams {
    fn default() -> Self {
        Self {
            nlist: 0,
            nprobe: default_ivfflat_nprobe(),
            sample_bytes: default_ivfflat_sample_bytes(),
        }
    }
}

impl VectorIndexDescription {
    /// The DiskANN parameters the index runs with: those it stored, or, for an
    /// index created without a DiskANN block, [`DiskAnnParams::unstored`].
    pub fn diskann_params(&self) -> DiskAnnParams {
        self.diskann.unwrap_or_else(DiskAnnParams::unstored)
    }

    /// This description with the DiskANN block a new index stores: the
    /// parameters it asked for, or the defaults when it asked for none, so a
    /// later change of a default never changes an index that exists. An index
    /// that exists is read with [`Self::with_diskann_resolved`] instead.
    pub fn with_diskann_stored(mut self) -> Self {
        if self.algorithm == VectorAlgorithm::DiskAnn {
            self.diskann = Some(self.diskann.unwrap_or_default());
        }
        self
    }

    /// This description with the DiskANN block it runs with: the one it
    /// stored, or, for an index created without a block,
    /// [`DiskAnnParams::unstored`]. Used wherever an index that exists is
    /// built, listed or compared with a new request, so it keeps what it was
    /// built with; a restore compares and stores the raw block instead.
    pub fn with_diskann_resolved(mut self) -> Self {
        if self.algorithm == VectorAlgorithm::DiskAnn {
            self.diskann = Some(self.diskann_params());
        }
        self
    }

    /// Whether `self`, an index that exists, is the same index as `new`, one
    /// a schema or request defines. Both are read in their stored and running
    /// form, and a legacy stored 100 matches a new 64 because a schema that
    /// omits `lBuild` parses to the current default while an index that stored
    /// 100 omits it too (`DiskAnnLBuild.kept`). Per index, so a collection
    /// holding both spellings in different indexes matches each on its own.
    pub fn same_l_build_as_new(&self, new: &Self) -> bool {
        let mut existing = self.with_diskann_resolved();
        let new = new.with_diskann_stored();
        if existing == new {
            return true;
        }
        if let (Some(held), Some(asked)) = (&mut existing.diskann, new.diskann) {
            if held.l_build == DiskAnnParams::LEGACY_L_BUILD
                && asked.l_build == DiskAnnParams::default().l_build
            {
                held.l_build = asked.l_build;
                return existing == new;
            }
        }
        false
    }

    /// A description carrying the chosen algorithm's default parameters.
    ///
    /// The per-algorithm block belongs to exactly one algorithm, so filling it
    /// here keeps every caller that has no tuning to express from repeating the
    /// match and forgetting an engine.
    pub fn with_defaults(
        algorithm: VectorAlgorithm,
        metric: DistanceMetric,
        dimensions: u32,
    ) -> Self {
        Self {
            algorithm,
            metric,
            dimensions,
            hnsw: matches!(algorithm, VectorAlgorithm::Hnsw).then(HnswParams::default),
            ivfpq: matches!(algorithm, VectorAlgorithm::IvfPq).then(IvfPqParams::default),
            ivfflat: matches!(algorithm, VectorAlgorithm::IvfFlat).then(IvfFlatParams::default),
            ssg: matches!(algorithm, VectorAlgorithm::Ssg).then(SsgParams::default),
            diskann: matches!(algorithm, VectorAlgorithm::DiskAnn).then(DiskAnnParams::default),
            maintenance: VectorIndexMaintenance::Sync,
            deferred: None,
        }
    }

    /// Why an index named `index_name` with this description cannot be
    /// created, empty when it can.
    ///
    /// The schema and the index API both call this, so an index the SDL
    /// refuses cannot be created through the CLI or HTTP instead.
    pub fn creation_errors(&self, index_name: &str) -> Vec<String> {
        self.errors(index_name, true)
    }

    /// [`creation_errors`](Self::creation_errors) for an index a backup
    /// restores: one the exporting node already held, so what bounds an insert
    /// is not judged again, as it is not for an index that is already stored.
    pub fn restore_errors(&self, index_name: &str) -> Vec<String> {
        self.errors(index_name, false)
    }

    fn errors(&self, index_name: &str, judge_insert_bound: bool) -> Vec<String> {
        let mut errs = Vec::new();
        // Go required this from sourcenetwork/defradb#5188, which dropped
        // inferring the length from an `@embedding` on the same field. A
        // zero-dimension index cannot check a query vector's length, so a
        // wrong-length query would silently be scored on its shared leading
        // elements.
        if self.dimensions == 0 {
            errs.push(format!(
                "index '{index_name}' must set dimensions greater than zero"
            ));
        }
        if !self.algorithm.supports_metric(self.metric) {
            errs.push(format!(
                "index '{index_name}' cannot rank by {}: the {} algorithm does not order it",
                self.metric.as_str(),
                self.algorithm.as_str()
            ));
        }
        if self.deferred.is_some() && !self.maintenance.is_deferred() {
            errs.push(format!(
                "index '{index_name}' cannot set deferred parameters unless maintenance is DEFERRED"
            ));
        }
        if self.algorithm == VectorAlgorithm::DiskAnn && self.dimensions != 0 {
            let params = self.diskann.unwrap_or_default();
            let dimensions = self.dimensions as usize;
            errs.extend(if judge_insert_bound {
                params.creation_errors(index_name, dimensions)
            } else {
                params.shape_errors(index_name, dimensions)
            });
        }
        errs
    }

    /// Why a browser cannot declare an index named `index_name` with this
    /// description, empty when it can.
    ///
    /// Kept apart from [`Self::creation_errors`] because this answer depends on
    /// whether the index is being declared or merely carried along: a stored
    /// description a browser could not build today must still load, or a store
    /// an earlier build wrote becomes unopenable. The callers pass only the
    /// indexes a definition is adding, the way the full-text language check
    /// refuses a new Spanish index while still opening a stored one.
    ///
    /// The sweep in `rebuild_due_vector_indexes` is the only pass that yields in
    /// bounded slices, and it maintains HNSW (rebuild) and DISKANN (merge)
    /// alone. IVF-PQ, IVF-Flat and SSG are instead trained by `build` inside the
    /// writing task, which `should_build_inline` answers true for them: over a
    /// whole sample and with no yield, which on a page's one worker is the page.
    /// FLAT builds nothing, and HNSW builds nothing inline, so both are fine.
    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
    pub fn browser_creation_errors(&self, index_name: &str) -> Vec<String> {
        #[cfg(target_arch = "wasm32")]
        if matches!(
            self.algorithm,
            VectorAlgorithm::IvfPq | VectorAlgorithm::IvfFlat | VectorAlgorithm::Ssg
        ) {
            return vec![format!(
                "index '{index_name}': {} cannot run in the browser, which trains it inside a write on the page's one worker; use 'hnsw' or 'flat' instead",
                self.algorithm.as_str()
            )];
        }
        Vec::new()
    }
}

/// Configuration of an ordered index: one that stores field values in key
/// order, which is every index kind that predates vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OrderedIndexDescription {
    #[serde(rename = "Unique", default)]
    pub unique: bool,
}

/// Which kind of index a description configures.
///
/// The concrete variant *is* the kind, so an index can never be in a state
/// where a kind tag and its config disagree.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexKind {
    Ordered(OrderedIndexDescription),
    Vector(VectorIndexDescription),
    FullText(FullTextIndexDescription),
}

impl Default for IndexKind {
    fn default() -> Self {
        IndexKind::Ordered(OrderedIndexDescription::default())
    }
}

const INDEX_KIND_ORDERED: u8 = 0;
const INDEX_KIND_VECTOR: u8 = 1;
const INDEX_KIND_FULLTEXT: u8 = 2;

#[derive(Serialize)]
#[serde(untagged)]
enum IndexKindDescriptionWire {
    Ordered(OrderedIndexDescription),
    Vector(VectorIndexDescription),
    FullText(FullTextIndexDescription),
}

#[derive(Serialize)]
struct IndexKindRef {
    #[serde(rename = "Kind")]
    kind: u8,
    #[serde(rename = "KindDescription")]
    kind_description: IndexKindDescriptionWire,
}

#[derive(Deserialize)]
struct IndexKindWire {
    #[serde(rename = "Kind")]
    kind: u8,
    #[serde(rename = "KindDescription", default)]
    kind_description: Option<serde_json::Value>,
}

impl IndexKind {
    fn to_wire(&self) -> (u8, IndexKindDescriptionWire) {
        match self {
            Self::Ordered(ordered) => (
                INDEX_KIND_ORDERED,
                IndexKindDescriptionWire::Ordered(*ordered),
            ),
            Self::Vector(vector) => (INDEX_KIND_VECTOR, IndexKindDescriptionWire::Vector(*vector)),
            Self::FullText(fulltext) => (
                INDEX_KIND_FULLTEXT,
                IndexKindDescriptionWire::FullText(fulltext.clone()),
            ),
        }
    }

    fn from_wire<E>(
        kind: u8,
        kind_description: Option<serde_json::Value>,
        legacy_unique: bool,
    ) -> std::result::Result<Self, E>
    where
        E: serde::de::Error,
    {
        match kind {
            INDEX_KIND_ORDERED => {
                let ordered = match kind_description {
                    Some(value) => serde_json::from_value(value).map_err(E::custom)?,
                    None => OrderedIndexDescription {
                        unique: legacy_unique,
                    },
                };
                Ok(Self::Ordered(ordered))
            }
            INDEX_KIND_VECTOR => {
                let vector = match kind_description {
                    Some(value) => serde_json::from_value(value).map_err(E::custom)?,
                    None => VectorIndexDescription::default(),
                };
                Ok(Self::Vector(vector))
            }
            INDEX_KIND_FULLTEXT => {
                let fulltext = match kind_description {
                    Some(value) => serde_json::from_value(value).map_err(E::custom)?,
                    None => FullTextIndexDescription::new(""),
                };
                Ok(Self::FullText(fulltext))
            }
            _ => Err(E::custom(format!("unknown index kind: {kind}"))),
        }
    }
}

impl Serialize for IndexKind {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let (kind, kind_description) = self.to_wire();
        IndexKindRef {
            kind,
            kind_description,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for IndexKind {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = IndexKindWire::deserialize(deserializer)?;
        Self::from_wire(wire.kind, wire.kind_description, false)
    }
}
