//! DefraDB's own directives, and the types only their arguments use.
//!
//! The SDL and query parsers define what each directive accepts. This module
//! describes them to clients, with Go's names and types where Go has them.

use schema::{
    DiskAnnParams, HnswParams, IvfFlatParams, IvfPqParams, SsgParams, VectorAlgorithm,
    VectorIndexMaintenance, DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_MAX_KIB, DEFAULT_PIECE_MIN_KIB,
};

use crate::sdl_parse::DEFAULT_CHUNK_MAX_CHARS;

use super::aggregates::vector_distance_metric_enum;
use super::descriptions as d;
use super::mutations::build_explain_enum;
use super::schema_model::{
    DirectiveDef, DirectiveLocation, EnumDef, EnumValueDef, InputObjectDef, InputValueDef,
    ScalarDef, TypeDef, TypeRef,
};

const FIELD: &[DirectiveLocation] = &[DirectiveLocation::FieldDefinition];
const OBJECT: &[DirectiveLocation] = &[DirectiveLocation::Object];
const OBJECT_AND_FIELD: &[DirectiveLocation] = &[
    DirectiveLocation::Object,
    DirectiveLocation::FieldDefinition,
];

fn directive(
    name: &str,
    description: &str,
    locations: &[DirectiveLocation],
    args: Vec<InputValueDef>,
) -> DirectiveDef {
    DirectiveDef {
        name: name.to_string(),
        description: Some(description.to_string()),
        locations: locations.to_vec(),
        args,
        is_repeatable: false,
    }
}

fn arg(name: &str, type_name: &str, description: &str) -> InputValueDef {
    InputValueDef::new(name, TypeRef::named(type_name)).description(description)
}

fn required(name: &str, type_name: &str, description: &str) -> InputValueDef {
    InputValueDef::new(name, TypeRef::named_nn(type_name)).description(description)
}

fn list(name: &str, type_name: &str, description: &str) -> InputValueDef {
    InputValueDef::new(name, TypeRef::named_list(type_name)).description(description)
}

/// An `Int` argument with its default.
fn int<T>(name: &str, default: T, description: &str) -> InputValueDef
where
    T: ToString,
{
    arg(name, TypeRef::INT, description).default_value(default.to_string())
}

fn ordered_index_args() -> Vec<InputValueDef> {
    vec![
        arg("unique", TypeRef::BOOLEAN, "Makes the index unique."),
        arg("direction", "Ordering", d::INDEX_DIRECTION),
        list("includes", "IndexInclude", d::INDEX_INCLUDES),
        list(
            "fields",
            "IndexInclude",
            "Another name for `includes`. Set only one of them.",
        ),
    ]
}

/// Every directive DefraDB defines, on schemas and on requests.
pub(super) fn defra_directives() -> Vec<DirectiveDef> {
    let mut index_args = vec![
        arg("name", TypeRef::STRING, "Sets the index name."),
        arg(
            "kind",
            "IndexKind",
            "Selects an index kind using its default configuration.",
        ),
        arg(
            "ordered",
            "OrderedIndexConfig",
            "Configures an ordered index.",
        ),
        arg(
            "vector",
            "VectorIndexConfig",
            "Configures a vector index. Only valid on a field.",
        ),
    ];
    index_args.extend(ordered_index_args());

    vec![
        directive(
            "explain",
            "@explain is a directive that can be used to explain the query.",
            &[DirectiveLocation::Query, DirectiveLocation::Mutation],
            vec![arg(
                "type",
                "ExplainType",
                "The kind of explanation to return. Defaults to simple.",
            )],
        ),
        directive(
            "exhaustive",
            "@exhaustive signals that complete/exhaustive results are desired even at performance cost.",
            &[DirectiveLocation::Query],
            vec![],
        ),
        DirectiveDef {
            is_repeatable: true,
            ..directive(
                "export",
                "@export saves the value of a field in a variable that later root fields of the same operation can use.",
                &[DirectiveLocation::Field],
                vec![required(
                    "as",
                    TypeRef::STRING,
                    "The name of the variable, without the `$`.",
                )],
            )
        },
        directive("primary", d::PRIMARY_DIRECTIVE, FIELD, vec![]),
        directive(
            "relation",
            d::RELATION_DIRECTIVE,
            FIELD,
            vec![arg("name", TypeRef::STRING, d::RELATION_NAME)],
        ),
        directive(
            "crdt",
            d::CRDT_DIRECTIVE,
            FIELD,
            vec![
                arg(
                    "type",
                    "CRDTType",
                    "The built-in CRDT type of the field. Set this or `custom`, not both.",
                ),
                arg(
                    "custom",
                    TypeRef::STRING,
                    "The name of a custom CRDT type registered on the node.",
                ),
            ],
        ),
        directive(
            "default",
            "@default is a directive that can be used to set a default field value.\n\nSetting a default value on a field within a view has no effect.",
            FIELD,
            vec![arg(
                "value",
                "Any",
                "The default value. Its type must match the type of the field.",
            )],
        ),
        directive(
            "constraints",
            "\nSet constrains on a field.",
            FIELD,
            vec![arg(
                "size",
                TypeRef::INT,
                "The size constraint for array fields.",
            )],
        ),
        directive(
            "immutable",
            "@immutable makes a field write-once: its value cannot change after the document is created.",
            FIELD,
            vec![],
        ),
        DirectiveDef {
            is_repeatable: true,
            ..directive(
                "index",
                "@index is a directive that can be used to add an index on a type or a field.",
                OBJECT_AND_FIELD,
                index_args,
            )
        },
        directive(
            "encryptedIndex",
            "Marks a field for searchable encryption, allowing queries on encrypted data.",
            FIELD,
            vec![arg(
                "type",
                TypeRef::STRING,
                "The type of searchable encryption (currently only 'equality' is supported).",
            )
            .default_value("\"equality\"")],
        ),
        directive(
            "fulltext",
            "@fulltext adds a full-text search index, ranked with BM25, on a field.",
            FIELD,
            vec![
                arg(
                    "language",
                    TypeRef::STRING,
                    "The language used to split and stem the text.",
                )
                .default_value("\"english\""),
                arg("k1", "Float64", "The BM25 term frequency saturation.")
                    .default_value("1.2"),
                arg("b", "Float64", "The BM25 document length normalization.")
                    .default_value("0.75"),
            ],
        ),
        directive(
            "embedding",
            "\nIndicate that a [float!] type is used to store embeddings.\n",
            FIELD,
            vec![
                arg(
                    "provider",
                    TypeRef::STRING,
                    "The provider to use for embedding. (ollama, openAI, etc.)",
                ),
                arg(
                    "model",
                    TypeRef::STRING,
                    "The model to use for embedding. (nomic-embed-text, etc.)",
                ),
                arg("url", TypeRef::STRING, "The URL of the provider API."),
                list(
                    "fields",
                    TypeRef::STRING,
                    "The fields to pass to the model.",
                ),
                arg("template", TypeRef::STRING, "Deprecated: the template is not applied. Leave it out when the field is split by @chunk."),
                arg("maxTokens", TypeRef::INT, d::EMBEDDING_MAX_TOKENS),
            ],
        ),
        directive(
            "chunk",
            "@chunk splits the text of a field into chunks, stored in a generated collection. An @embedding of the field then embeds each chunk.",
            FIELD,
            vec![
                int(
                    "maxChars",
                    DEFAULT_CHUNK_MAX_CHARS,
                    "The most characters a chunk may have.",
                ),
                int(
                    "overlap",
                    0,
                    "How many sentences a chunk repeats from the one before it.",
                ),
                arg(
                    "cutter",
                    TypeRef::STRING,
                    "The name of the cutter, registered on the node, that splits the text.",
                )
                .default_value(format!("\"{}\"", defra_core::DEFAULT_CUTTER)),
            ],
        ),
        directive(
            "pieces",
            "@pieces sets the sizes of the pieces a Blob field's content is cut into.",
            FIELD,
            vec![
                int("min", DEFAULT_PIECE_MIN_KIB, "The smallest piece, in KiB."),
                int("avg", DEFAULT_PIECE_AVG_KIB, "The average piece, in KiB."),
                int("max", DEFAULT_PIECE_MAX_KIB, "The largest piece, in KiB."),
            ],
        ),
        directive(
            "policy",
            "@policy is a directive that can be used to link a policy on a collection type. On a field, it binds the field to a relation of that policy.",
            OBJECT_AND_FIELD,
            vec![
                arg("id", TypeRef::STRING, "The ID of the policy. Only valid on a type."),
                arg(
                    "resource",
                    TypeRef::STRING,
                    "The policy resource that governs the collection. Only valid on a type.",
                ),
                arg(
                    "relation",
                    TypeRef::STRING,
                    "The policy relation the field is bound to. Only valid on a field.",
                ),
            ],
        ),
        directive(
            "governed",
            "@governed sets the governance root that claims a collection. The root is part of the collection's identity.",
            OBJECT,
            vec![required(
                "root",
                TypeRef::STRING,
                "The self-addressing identifier of the governance root.",
            )],
        ),
        directive(
            "materialized",
            "@materialized is a directive that specifies whether a collection is cached or not.\n It will default to true if omitted.",
            OBJECT,
            vec![arg("if", TypeRef::BOOLEAN, "Whether to cache the collection. True when left out.")],
        ),
        directive(
            "branchable",
            d::BRANCHABLE_DIRECTIVE,
            OBJECT,
            vec![
                arg("if", TypeRef::BOOLEAN, "Whether to track the collection's history. True when left out."),
            ],
        ),
        directive(
            "dagless",
            "@dagless keeps only the current value of each document in the collection: no commits, history, signatures or replication.",
            OBJECT,
            vec![],
        ),
        directive(
            "retention",
            "@retention sets how much history is kept when a collection's history is pruned.",
            OBJECT,
            vec![required(
                "maxDepth",
                TypeRef::INT,
                "How many commit heights of each document to keep. Must be greater than zero.",
            )],
        ),
        directive(
            "downsample",
            "@downsample makes a view a materialized downsample, which groups its source documents into time buckets.",
            OBJECT,
            vec![
                required(
                    "interval",
                    "DownsampleInterval",
                    "The length of a time bucket.",
                ),
                required(
                    "timeField",
                    TypeRef::STRING,
                    "The field that places a document in a time bucket.",
                ),
                arg(
                    "retention",
                    TypeRef::STRING,
                    "How long to keep the source history, as a duration such as \"24h\".",
                ),
            ],
        ),
    ]
}

/// The types that only the arguments of [`defra_directives`] use.
pub(super) fn directive_types() -> Vec<TypeDef> {
    let algorithms = VectorAlgorithm::ALL.iter().copied().fold(
        EnumDef::new("VectorIndexAlgorithm").description("The algorithm of a vector index."),
        |algorithms, algorithm| {
            algorithms.item(
                EnumValueDef::new(algorithm.as_str()).description(algorithm_description(algorithm)),
            )
        },
    );
    let maintenance = VectorIndexMaintenance::ALL.iter().fold(
        EnumDef::new("VectorIndexMaintenance")
            .description("When changes are applied to a vector index."),
        |modes, mode| {
            modes.item(EnumValueDef::new(mode.as_str()).description(match mode {
                VectorIndexMaintenance::Sync => {
                    "Update the graph in the writing transaction (default)."
                }
                VectorIndexMaintenance::Deferred => d::MAINTENANCE_DEFERRED,
            }))
        },
    );
    let mut vector = InputObjectDef::new("VectorIndexConfig")
        .description("Configures an approximate-nearest-neighbour index over a vector field.")
        .field(arg(
            "dimensions",
            TypeRef::INT,
            "Vector dimensions; must be greater than zero.",
        ))
        .field(arg(
            "alg",
            "VectorIndexAlgorithm",
            "Selects the vector index algorithm using its default configuration.",
        ))
        .field(arg(
            "maintenance",
            "VectorIndexMaintenance",
            "Selects when index changes are applied to the graph. Defaults to SYNC.",
        ))
        .field(arg(
            "deferred",
            "DeferredVectorIndexConfig",
            "Configures deferred maintenance. Requires `maintenance: DEFERRED`.",
        ));
    let mut types: Vec<TypeDef> = Vec::new();
    for algorithm in VectorAlgorithm::ALL.iter().copied() {
        let block = algorithm_config(algorithm);
        vector = vector.field(arg(
            algorithm.sdl_block(),
            &block.name,
            &format!("Configures the {} algorithm.", algorithm.as_str()),
        ));
        types.push(block.into());
    }
    let ordered = ordered_index_args().into_iter().fold(
        InputObjectDef::new("OrderedIndexConfig")
            .description("Configures an ordered index over one or more scalar fields."),
        InputObjectDef::field,
    );

    types.extend([
        ScalarDef::new("Any")
            .description("The `Any` scalar type represents any GQL value.")
            .into(),
        ScalarDef::new("IndexInclude")
            .description(d::INDEX_INCLUDE_SCALAR)
            .into(),
        ScalarDef::new("DownsampleInterval")
            .description(d::DOWNSAMPLE_INTERVAL_SCALAR)
            .into(),
        EnumDef::new("CRDTType")
            .description("One of the possible CRDT Types.")
            .item(EnumValueDef::new("lww").description("Last Write Wins register"))
            .item(EnumValueDef::new("pncounter").description(d::CRDT_PN_COUNTER))
            .item(EnumValueDef::new("pcounter").description(d::CRDT_P_COUNTER))
            .item(
                EnumValueDef::new("text")
                    .description("Collaborative text: concurrent edits of a String are merged."),
            )
            .item(
                EnumValueDef::new("json").description(
                    "Collaborative JSON: concurrent edits of different paths are merged.",
                ),
            )
            .into(),
        EnumDef::new("IndexKind")
            .description("An index kind that has a default configuration.")
            .item(EnumValueDef::new("ordered").description("ordered scalar index"))
            .into(),
        InputObjectDef::new("DeferredVectorIndexConfig")
            .description("Configures deferred maintenance of a vector index.")
            .field(required(
                "pendingLimit",
                TypeRef::INT,
                "The most changes the pending list may hold.",
            ))
            .into(),
        vector_distance_metric_enum().into(),
        build_explain_enum().into(),
        algorithms.into(),
        maintenance.into(),
        ordered.into(),
        vector.into(),
    ]);
    types
}

fn algorithm_description(algorithm: VectorAlgorithm) -> &'static str {
    match algorithm {
        VectorAlgorithm::Hnsw => "HNSW (Hierarchical Navigable Small World)",
        VectorAlgorithm::Flat => "Exhaustive scan. Exact, with nothing to tune.",
        VectorAlgorithm::IvfPq => "Inverted lists of compressed (product-quantized) vectors.",
        VectorAlgorithm::IvfFlat => "Inverted lists of full vectors.",
        VectorAlgorithm::Ssg => "SSG (Satellite System Graph)",
        VectorAlgorithm::DiskAnn => "DiskANN: a graph kept on disk, so memory use stays bounded.",
    }
}

/// The `@index(vector:)` block of one algorithm, with the defaults `schema`
/// gives a member left out.
fn algorithm_config(algorithm: VectorAlgorithm) -> InputObjectDef {
    let (name, params) = match algorithm {
        VectorAlgorithm::Hnsw => {
            let default = HnswParams::default();
            (
                "HNSWIndexConfig",
                vec![
                    int("M", default.m, "Max connections per node. Higher improves recall at the cost of memory and build time."),
                    int("efConstruction", default.ef_construction, "Build-time exploration factor. Higher improves graph quality (recall) at the cost of build time."),
                    int("efSearch", default.ef_search, "Default query-time exploration factor. Higher improves recall at the cost of query latency."),
                ],
            )
        }
        VectorAlgorithm::Flat => ("FlatIndexConfig", vec![]),
        VectorAlgorithm::IvfPq => {
            let default = IvfPqParams::default();
            (
                "IVFPQIndexConfig",
                vec![
                    int("nlist", default.nlist, d::IVF_NLIST),
                    int("nprobe", default.nprobe, d::IVF_NPROBE),
                    int("m", default.m, d::PQ_M),
                    int(
                        "sampleBytes",
                        default.sample_bytes,
                        d::TRAINING_SAMPLE_BYTES,
                    ),
                    int(
                        "rerank",
                        default.rerank,
                        "Candidates per result that are scored again with the exact vector.",
                    ),
                ],
            )
        }
        VectorAlgorithm::IvfFlat => {
            let default = IvfFlatParams::default();
            (
                "IVFFlatIndexConfig",
                vec![
                    int("nlist", default.nlist, d::IVF_NLIST),
                    int("nprobe", default.nprobe, d::IVF_NPROBE),
                    int(
                        "sampleBytes",
                        default.sample_bytes,
                        d::TRAINING_SAMPLE_BYTES,
                    ),
                ],
            )
        }
        VectorAlgorithm::Ssg => {
            let default = SsgParams::default();
            (
                "SSGIndexConfig",
                vec![
                    int("R", default.r, "Max edges kept per node."),
                    int(
                        "angle",
                        default.angle,
                        "Minimum angle between two kept edges, in degrees.",
                    ),
                    int("pool", default.pool, "Candidate pool size during a search."),
                ],
            )
        }
        VectorAlgorithm::DiskAnn => {
            let default = DiskAnnParams::default();
            (
                "DiskANNIndexConfig",
                vec![
                    int("R", default.r, "Max edges per node."),
                    int("lBuild", default.l_build, "Candidate list size while inserting."),
                    int("lSearch", default.l_search, "Candidate list size while searching."),
                    int("alphaPercent", default.alpha_percent, "Pruning slack in hundredths, so 120 means 1.2. Must be at least 100."),
                    int("m", default.m, d::PQ_M),
                    int("sampleBytes", default.sample_bytes, d::TRAINING_SAMPLE_BYTES),
                    arg("residentCodes", TypeRef::BOOLEAN, "Keeps every compressed vector in memory. Searches read less from disk, for `m` bytes of memory per vector.")
                        .default_value(default.resident_codes.to_string()),
                    arg("codesOnly", TypeRef::BOOLEAN, "Keeps no full vector in the index once it is trained. The index is smaller, and a search reads a document for each candidate it scores again.")
                        .default_value(default.codes_only.to_string()),
                ],
            )
        }
    };
    let metric_description = if schema::DistanceMetric::ALL
        .iter()
        .all(|metric| algorithm.supports_metric(*metric))
    {
        "Distance metric used to compare vectors."
    } else {
        "Distance metric used to compare vectors. This algorithm supports only COSINE."
    };
    let metric = arg("metric", "VectorDistanceMetric", metric_description)
        .default_value(schema::DistanceMetric::default().as_str());
    params.into_iter().fold(
        InputObjectDef::new(name)
            .description(format!("{} vector index parameters.", algorithm.as_str()))
            .field(metric),
        InputObjectDef::field,
    )
}
