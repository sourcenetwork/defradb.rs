//! The exact JSON a Go node exchanges for an index description.
//!
//! Transcribed from `sourcenetwork/defradb` @ `f73a903f`,
//! `client/index.go`. None of those structs carry json tags, so
//! `encoding/json` uses the Go field names verbatim, and `IndexDescription`
//! marshals through the `indexDescription` mirror: `Name`, `ID`, `Fields`,
//! `Kind`, `KindDescription`, `Unique`.
//!
//! **This is read from source, not from a running Go node.** What it pins is
//! that our shape matches the shape that source produces. `GO_COMPAT_COMMIT`
//! now reaches past PR 5096, so CI's go-compat suite can exchange a vector
//! index with a real Go node; this file stays the cheap unit-level fence that
//! fails before that suite has to run.
//!
//! The key-set assertions are the point: a field Go emits and we do not, or one
//! we add, fails here rather than at a peer.

use schema::{
    DeferredVectorIndexConfig, DistanceMetric, HnswParams, IndexDescription, IndexKind,
    OrderedIndexDescription, PendingLimit, VectorAlgorithm, VectorIndexDescription,
    VectorIndexMaintenance,
};
use serde_json::{json, Value};

fn keys(value: &Value) -> Vec<String> {
    let mut names: Vec<String> = value
        .as_object()
        .expect("a JSON object")
        .keys()
        .cloned()
        .collect();
    names.sort();
    names
}

fn vector() -> VectorIndexDescription {
    VectorIndexDescription {
        algorithm: VectorAlgorithm::Hnsw,
        metric: DistanceMetric::Cosine,
        dimensions: 768,
        hnsw: Some(HnswParams {
            m: 16,
            ef_construction: 128,
            ef_search: 64,
        }),
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: None,
        maintenance: Default::default(),
        deferred: None,
    }
}

#[test]
fn go_hnsw_fixture_is_byte_identical() {
    let mut desc = IndexDescription::new("by_embedding")
        .with_field("embedding", false)
        .as_vector(VectorIndexDescription {
            dimensions: 3,
            ..vector()
        })
        .normalized();
    desc.id = 1;

    let fixture = r#"{"Name":"by_embedding","ID":1,"Fields":[{"Name":"embedding","Descending":false}],"Kind":1,"KindDescription":{"Algorithm":"HNSW","Metric":"COSINE","Dimensions":3,"HNSW":{"M":16,"EfConstruction":128,"EfSearch":64}},"Unique":false}"#;
    assert_eq!(serde_json::to_string(&desc).unwrap(), fixture);
    assert_eq!(
        serde_json::from_str::<IndexDescription>(fixture).unwrap(),
        desc
    );
}

#[test]
fn a_vector_index_matches_gos_marshalled_shape() {
    let desc = IndexDescription::new("by_embedding")
        .with_field("embedding", false)
        .as_vector(vector())
        .normalized();

    assert_eq!(
        serde_json::to_value(&desc).unwrap(),
        json!({
            "Name": "by_embedding",
            "ID": 0,
            "Fields": [{"Name": "embedding", "Descending": false}],
            "Kind": 1,
            "KindDescription": {
                "Algorithm": "HNSW",
                "Metric": "COSINE",
                "Dimensions": 768,
                "HNSW": {"M": 16, "EfConstruction": 128, "EfSearch": 64}
            },
            "Unique": false
        })
    );
}

#[test]
fn an_ordered_index_matches_gos_marshalled_shape() {
    let desc = IndexDescription::new("by_email")
        .with_field("email", false)
        .as_unique()
        .normalized();

    assert_eq!(
        serde_json::to_value(&desc).unwrap(),
        json!({
            "Name": "by_email",
            "ID": 0,
            "Fields": [{"Name": "email", "Descending": false}],
            "Kind": 0,
            "KindDescription": {"Unique": true},
            "Unique": true
        })
    );
}

#[test]
fn no_level_carries_a_field_go_does_not() {
    let desc = IndexDescription::new("by_embedding")
        .with_field("embedding", false)
        .as_vector(vector())
        .normalized();
    let json = serde_json::to_value(&desc).unwrap();

    assert_eq!(
        keys(&json),
        ["Fields", "ID", "Kind", "KindDescription", "Name", "Unique"]
    );
    assert_eq!(
        keys(&json["KindDescription"]),
        ["Algorithm", "Dimensions", "HNSW", "Metric"]
    );
    assert_eq!(
        keys(&json["KindDescription"]["HNSW"]),
        ["EfConstruction", "EfSearch", "M"]
    );
    assert_eq!(keys(&json["Fields"][0]), ["Descending", "Name"]);

    let ordered =
        serde_json::to_value(IndexDescription::new("i").as_unique().normalized()).unwrap();
    assert_eq!(keys(&ordered["KindDescription"]), ["Unique"]);
}

#[test]
fn kind_is_the_sole_authority() {
    let ordered: IndexDescription = serde_json::from_value(json!({
        "Name": "i",
        "ID": 1,
        "Kind": 0,
        "KindDescription": {"Algorithm": "HNSW", "Unique": true}
    }))
    .unwrap();
    assert!(!ordered.is_vector());
    assert!(ordered.resolved_unique());

    let vector: IndexDescription = serde_json::from_value(json!({
        "Name": "i",
        "ID": 1,
        "Kind": 1,
        "KindDescription": {"Dimensions": 4, "Unique": true}
    }))
    .unwrap();
    assert!(vector.is_vector());
    assert!(!vector.resolved_unique());
}

#[test]
fn an_unknown_kind_is_rejected() {
    let error = serde_json::from_value::<IndexDescription>(json!({
        "Name": "i",
        "Kind": 42,
        "KindDescription": {}
    }))
    .unwrap_err();

    assert!(error.to_string().contains("unknown index kind: 42"));
}

/// `HNSW` is a nil pointer in Go, which `encoding/json` emits as `null`; serde
/// omits the key instead. Go's decoder reads a missing field as nil, so the two
/// round-trip, but the emitted bytes differ and that is worth knowing.
#[test]
fn an_absent_hnsw_block_is_omitted_and_parses_back() {
    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            hnsw: None,
            ..vector()
        })
        .normalized();
    let json = serde_json::to_value(&desc).unwrap();
    assert!(
        !json["KindDescription"]
            .as_object()
            .unwrap()
            .contains_key("HNSW"),
        "serde omits the key rather than emitting null"
    );

    let back: IndexDescription = serde_json::from_value(json).unwrap();
    assert_eq!(back.vector().map(|v| v.hnsw), Some(None));

    // Go's `null` must still parse, since that is what a Go node sends.
    let from_go: IndexDescription = serde_json::from_value(json!({
        "Name": "i", "ID": 1,
        "Kind": 1,
        "KindDescription": {"Algorithm": "HNSW", "Metric": "COSINE", "Dimensions": 4, "HNSW": null}
    }))
    .unwrap();
    assert_eq!(from_go.vector().map(|v| v.hnsw), Some(None));
}

/// Every metric is Go's, spelled Go's way, so the metric axis carries no
/// divergence at all: `EUCLIDEAN` and `DOT` are both `client.DistanceMetric`
/// values as of sourcenetwork/defradb#5169. Anything deciding whether a
/// definition can leave this node reads that off `is_go_compatible`.
#[test]
fn every_metric_is_one_go_parses() {
    for metric in DistanceMetric::ALL {
        assert!(metric.is_go_compatible(), "{metric:?} must be exchangeable");
    }

    assert_eq!(
        DistanceMetric::ALL
            .iter()
            .map(|metric| serde_json::to_value(metric).unwrap())
            .collect::<Vec<_>>(),
        vec![json!("COSINE"), json!("EUCLIDEAN"), json!("DOT")]
    );

    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            metric: DistanceMetric::Dot,
            ..vector()
        })
        .normalized();
    assert_eq!(
        serde_json::to_value(&desc).unwrap()["KindDescription"]["Metric"],
        json!("DOT")
    );
}

/// Go writes the compat top-level `Unique` from the resolved kind, so a reader
/// predating `Kind` still sees uniqueness.
#[test]
fn the_compat_unique_field_tracks_the_kind() {
    let mut desc = IndexDescription::new("i");
    desc.kind = Some(IndexKind::Ordered(OrderedIndexDescription { unique: true }));
    let json = serde_json::to_value(desc.normalized()).unwrap();
    assert_eq!(json["Unique"], true);
    assert_eq!(json["KindDescription"]["Unique"], true);
}

/// `FLAT` is the second divergence: Go's `VectorAlgorithm` defines only `HNSW`.
/// Its `HNSW` block is null, since it has no build parameters.
#[test]
fn flat_is_an_algorithm_go_cannot_parse() {
    assert!(VectorAlgorithm::Hnsw.is_go_compatible());
    assert!(!VectorAlgorithm::Flat.is_go_compatible());

    assert_eq!(
        serde_json::to_value(VectorAlgorithm::Hnsw).unwrap(),
        json!("HNSW")
    );
    assert_eq!(
        serde_json::to_value(VectorAlgorithm::Flat).unwrap(),
        json!("FLAT")
    );

    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            algorithm: VectorAlgorithm::Flat,
            hnsw: None,
            ..vector()
        })
        .normalized();
    let json = serde_json::to_value(&desc).unwrap();
    assert_eq!(json["KindDescription"]["Algorithm"], json!("FLAT"));
    assert!(!json["KindDescription"]
        .as_object()
        .unwrap()
        .contains_key("HNSW"));

    let back: IndexDescription = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.vector().map(|v| v.algorithm),
        Some(VectorAlgorithm::Flat)
    );
}

/// A definition is exchangeable only when every divergent value is absent. The
/// algorithm is the only axis that still carries one; the check reads both so
/// that a Rust-only metric added later is caught here rather than on the wire.
#[test]
fn go_compatibility_is_checkable_across_both_axes() {
    let ok = vector();
    assert!(ok.algorithm.is_go_compatible() && ok.metric.is_go_compatible());

    for metric in DistanceMetric::ALL {
        let exchangeable = VectorIndexDescription {
            metric: *metric,
            ..vector()
        };
        assert!(
            exchangeable.algorithm.is_go_compatible() && exchangeable.metric.is_go_compatible(),
            "{exchangeable:?} must be exchangeable"
        );
    }

    for diverged in [
        VectorIndexDescription {
            algorithm: VectorAlgorithm::Flat,
            hnsw: None,
            ..vector()
        },
        VectorIndexDescription {
            algorithm: VectorAlgorithm::Ssg,
            hnsw: None,
            ..vector()
        },
    ] {
        assert!(
            !(diverged.algorithm.is_go_compatible() && diverged.metric.is_go_compatible()),
            "{diverged:?} must be flagged"
        );
    }
}

/// `IVF_PQ` is the third divergence, and it brings a parameter block Go has no
/// field for at all.
#[test]
fn ivfpq_is_an_algorithm_go_cannot_parse() {
    use schema::IvfPqParams;

    assert!(!VectorAlgorithm::IvfPq.is_go_compatible());
    assert_eq!(
        serde_json::to_value(VectorAlgorithm::IvfPq).unwrap(),
        json!("IVF_PQ")
    );

    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            algorithm: VectorAlgorithm::IvfPq,
            hnsw: None,
            ivfpq: Some(IvfPqParams {
                nlist: 256,
                nprobe: 16,
                m: 32,
                sample_bytes: 1 << 20,
                rerank: 10,
            }),
            ssg: None,
            diskann: None,
            ..vector()
        })
        .normalized();

    let json = serde_json::to_value(&desc).unwrap();
    assert_eq!(json["KindDescription"]["Algorithm"], json!("IVF_PQ"));
    assert_eq!(
        json["KindDescription"]["IVFPQ"],
        json!({"NList": 256, "NProbe": 16, "M": 32, "SampleBytes": 1_048_576, "Rerank": 10})
    );
    assert!(!json["KindDescription"]
        .as_object()
        .unwrap()
        .contains_key("HNSW"));

    let back: IndexDescription = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.vector().map(|v| v.algorithm),
        Some(VectorAlgorithm::IvfPq)
    );
    assert_eq!(
        back.vector().and_then(|v| v.ivfpq).map(|p| p.nlist),
        Some(256)
    );
}

/// An HNSW description must not grow an IVFPQ key, or every Go-compatible
/// definition would start carrying a field Go cannot parse.
#[test]
fn an_hnsw_description_carries_no_ivfpq_key() {
    let json =
        serde_json::to_value(IndexDescription::new("i").as_vector(vector()).normalized()).unwrap();
    assert_eq!(
        keys(&json["KindDescription"]),
        ["Algorithm", "Dimensions", "HNSW", "Metric"]
    );
}

/// `SSG` is the fourth divergence.
#[test]
fn ssg_is_an_algorithm_go_cannot_parse() {
    use schema::SsgParams;

    assert!(!VectorAlgorithm::Ssg.is_go_compatible());
    assert_eq!(
        serde_json::to_value(VectorAlgorithm::Ssg).unwrap(),
        json!("SSG")
    );

    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            algorithm: VectorAlgorithm::Ssg,
            hnsw: None,
            ssg: Some(SsgParams {
                r: 32,
                angle: 45,
                pool: 200,
            }),
            ..vector()
        })
        .normalized();

    let json = serde_json::to_value(&desc).unwrap();
    assert_eq!(json["KindDescription"]["Algorithm"], json!("SSG"));
    assert_eq!(
        json["KindDescription"]["SSG"],
        json!({"R": 32, "Angle": 45, "Pool": 200})
    );

    let back: IndexDescription = serde_json::from_value(json).unwrap();
    assert_eq!(back.vector().and_then(|v| v.ssg).map(|p| p.r), Some(32));
}

/// `IVF_FLAT` is the fifth divergence, and its parameter block has no `M`:
/// a list holds the full vector, so there is nothing to quantize.
#[test]
fn ivfflat_is_an_algorithm_go_cannot_parse() {
    use schema::IvfFlatParams;

    assert!(!VectorAlgorithm::IvfFlat.is_go_compatible());
    assert_eq!(
        serde_json::to_value(VectorAlgorithm::IvfFlat).unwrap(),
        json!("IVF_FLAT")
    );

    let desc = IndexDescription::new("i")
        .as_vector(VectorIndexDescription {
            algorithm: VectorAlgorithm::IvfFlat,
            hnsw: None,
            ivfflat: Some(IvfFlatParams {
                nlist: 64,
                nprobe: 12,
                sample_bytes: 1 << 20,
            }),
            ..vector()
        })
        .normalized();

    let json = serde_json::to_value(&desc).unwrap();
    assert_eq!(json["KindDescription"]["Algorithm"], json!("IVF_FLAT"));
    assert_eq!(
        json["KindDescription"]["IVFFLAT"],
        json!({"NList": 64, "NProbe": 12, "SampleBytes": 1_048_576})
    );
    assert!(!json["KindDescription"]
        .as_object()
        .unwrap()
        .contains_key("HNSW"));
    assert!(
        !json["KindDescription"]
            .as_object()
            .unwrap()
            .contains_key("M"),
        "IVF_FLAT has no M to quantize with"
    );

    let back: IndexDescription = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.vector().map(|v| v.algorithm),
        Some(VectorAlgorithm::IvfFlat)
    );
    assert_eq!(
        back.vector().and_then(|v| v.ivfflat).map(|p| p.nlist),
        Some(64)
    );
}

/// An HNSW description must not grow an IVFFLAT key either, mirroring the
/// existing IVFPQ check: every Go-compatible definition stays free of every
/// Rust-only algorithm's block.
#[test]
fn an_hnsw_description_carries_no_ivfflat_key() {
    let json =
        serde_json::to_value(IndexDescription::new("i").as_vector(vector()).normalized()).unwrap();
    assert_eq!(
        keys(&json["KindDescription"]),
        ["Algorithm", "Dimensions", "HNSW", "Metric"]
    );
}

/// Go's `Maintenance` member (sourcenetwork/defradb#5326): `DEFERRED` is
/// written, `SYNC` is omitted, so every description stored before the modes
/// keeps its bytes.
#[test]
fn maintenance_round_trips_as_go_writes_it() {
    let deferred = VectorIndexDescription {
        maintenance: VectorIndexMaintenance::Deferred,
        ..vector()
    };
    let json = serde_json::to_value(deferred).unwrap();
    assert_eq!(json["Maintenance"], "DEFERRED");
    assert_eq!(
        serde_json::from_value::<VectorIndexDescription>(json).unwrap(),
        deferred
    );

    let sync = serde_json::to_value(vector()).unwrap();
    assert!(!keys(&sync).contains(&"Maintenance".to_string()));
    for spelled in ["SYNC", ""] {
        let mut read = sync.clone();
        read["Maintenance"] = json!(spelled);
        assert_eq!(
            serde_json::from_value::<VectorIndexDescription>(read).unwrap(),
            vector(),
            "{spelled:?} reads as the default"
        );
    }
}

/// The `Deferred` member, from Go's proposal sourcenetwork/defradb#5328
/// (not in Go v1.2.0): written only when set, and read back exactly.
#[test]
fn a_pending_limit_round_trips_and_is_omitted_when_unset() {
    let deferred = VectorIndexDescription {
        maintenance: VectorIndexMaintenance::Deferred,
        deferred: Some(DeferredVectorIndexConfig::new(10_000)),
        ..vector()
    };
    let json = serde_json::to_value(deferred).unwrap();
    assert_eq!(json["Deferred"], json!({"PendingLimit": 10_000}));
    assert_eq!(
        serde_json::from_value::<VectorIndexDescription>(json).unwrap(),
        deferred
    );
    assert!(!keys(&serde_json::to_value(vector()).unwrap()).contains(&"Deferred".to_string()));

    let mut empty = serde_json::to_value(deferred).unwrap();
    empty["Deferred"] = json!({});
    let error = serde_json::from_value::<VectorIndexDescription>(empty).unwrap_err();
    assert!(error.to_string().contains("PendingLimit"), "got: {error}");
}

#[test]
fn a_pending_limit_selects_one_of_three_behaviours() {
    assert_eq!(
        DeferredVectorIndexConfig::new(i64::MIN).limit(),
        PendingLimit::Unbounded
    );
    assert_eq!(
        DeferredVectorIndexConfig::new(-1).limit(),
        PendingLimit::Unbounded
    );
    assert_eq!(
        DeferredVectorIndexConfig::new(0).limit(),
        PendingLimit::Inline
    );
    assert_eq!(
        DeferredVectorIndexConfig::new(1).limit(),
        PendingLimit::Refuse(1)
    );
    assert_eq!(
        DeferredVectorIndexConfig::new(i64::MAX).limit(),
        PendingLimit::Refuse(i64::MAX as u64)
    );
}

#[test]
fn deferred_parameters_require_deferred_maintenance() {
    let mut description = vector();
    description.deferred = Some(DeferredVectorIndexConfig::new(100));
    assert_eq!(
        description.creation_errors("by_embedding"),
        ["index 'by_embedding' cannot set deferred parameters unless maintenance is DEFERRED"]
    );
    description.maintenance = VectorIndexMaintenance::Deferred;
    assert!(description.creation_errors("by_embedding").is_empty());
}

/// Go's create path refuses an unknown mode as `vector index with unknown
/// maintenance`.
#[test]
fn an_unknown_maintenance_is_refused() {
    let mut json = serde_json::to_value(vector()).unwrap();
    json["Maintenance"] = json!("LAZY");
    let err = serde_json::from_value::<VectorIndexDescription>(json).unwrap_err();
    assert!(
        err.to_string()
            .contains("vector index with unknown maintenance. Maintenance: LAZY"),
        "got: {err}"
    );
}

/// A DiskANN definition stored before `CodesOnly` existed carries no such key:
/// it reads as not setting it, and writes back as the same bytes, so a stored
/// definition is not rewritten and still matches the one a node holds in memory.
#[test]
fn a_diskann_definition_without_codes_only_round_trips_byte_for_byte() {
    let stored = r#"{"R":64,"LBuild":100,"LSearch":100,"AlphaPercent":120,"M":0,"SampleBytes":134217728,"ResidentCodes":false}"#;
    let params: schema::DiskAnnParams = serde_json::from_str(stored).unwrap();
    assert!(!params.codes_only);
    assert_eq!(serde_json::to_string(&params).unwrap(), stored);

    let set = schema::DiskAnnParams {
        codes_only: true,
        ..params
    };
    let written = serde_json::to_string(&set).unwrap();
    assert!(written.contains(r#""CodesOnly":true"#), "{written}");
    assert!(
        serde_json::from_str::<schema::DiskAnnParams>(&written)
            .unwrap()
            .codes_only
    );
}
