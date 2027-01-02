//! Tests for schema validation.
//!
//! These tests verify:
//! - Empty and single collection schemas
//! - Duplicate collection name detection
//! - Relation primary side validation

use rapidhash::{HashMapExt, RapidHashMap};
use schema::{
    validate_schema, CollectionVersion, FieldDescription, FieldKind, PolicyDescription,
    QuerySource, SchemaError,
};

// ============================================================================
// Helper Functions
// ============================================================================

fn user_collection() -> CollectionVersion {
    CollectionVersion::new(
        "users",
        "v1",
        "coll-users",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
        ],
    )
}

fn post_collection_with_author(is_primary: bool) -> CollectionVersion {
    let mut author_field = FieldDescription::new(
        "1",
        "author",
        FieldKind::relation("users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts");

    if is_primary {
        author_field = author_field.as_primary();
    }

    CollectionVersion::new(
        "posts",
        "v1",
        "coll-posts",
        vec![
            FieldDescription::new(
                "0",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            author_field,
        ],
    )
}

fn user_collection_with_posts(is_primary: bool) -> CollectionVersion {
    let mut posts_field = FieldDescription::new(
        "3",
        "posts",
        FieldKind::relation("posts", true),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts");

    if is_primary {
        posts_field = posts_field.as_primary();
    }

    CollectionVersion::new(
        "users",
        "v1",
        "coll-users",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            posts_field,
        ],
    )
}

// ============================================================================
// Basic Schema Validation Tests
// ============================================================================

#[test]
fn test_validate_empty_schema() {
    let collections = RapidHashMap::new();
    assert!(validate_schema(&collections).is_ok());
}

#[test]
fn test_validate_single_collection() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection());
    assert!(validate_schema(&collections).is_ok());
}

#[test]
fn test_duplicate_collection_names_fails() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection());
    let mut dup = user_collection();
    dup.collection_id = "coll-users-2".into();
    // name stays "users" - should fail
    collections.insert("users-2".to_string(), dup);

    let result = validate_schema(&collections);
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SchemaError::DuplicateCollectionName(_)
    ));
}

#[test]
fn test_unique_collection_names_ok() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection());
    let mut other = user_collection();
    other.name = "admins".into();
    other.collection_id = "coll-admins".into();
    collections.insert("admins".to_string(), other);

    assert!(validate_schema(&collections).is_ok());
}

#[test]
fn test_multiple_active_versions_of_collection_fail() {
    let mut old_version = user_collection();
    old_version.is_active = false;

    let mut active_version = old_version.clone();
    active_version.name = "people".into();
    active_version.version_id = "v2".into();
    active_version.is_active = true;

    let old_state = vec![old_version.clone(), active_version.clone()];
    old_version.is_active = true;

    let error = schema::definition_validation::validate_collection_changes(
        &old_state,
        &[old_version, active_version],
    )
    .unwrap_err();
    assert!(error
        .to_string()
        .contains("multiple versions of same collection cannot be active"));
}

// ============================================================================
// Relation Primary Validation Tests
// ============================================================================

#[test]
fn test_relation_one_primary_valid() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection_with_posts(false));
    collections.insert("posts".to_string(), post_collection_with_author(true));

    assert!(validate_schema(&collections).is_ok());
}

#[test]
fn test_relation_both_primary_invalid() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection_with_posts(true));
    collections.insert("posts".to_string(), post_collection_with_author(true));

    let result = validate_schema(&collections);
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SchemaError::RelationPrimaryConflict { .. }
    ));
}

#[test]
fn test_relation_neither_primary_invalid() {
    let mut collections = RapidHashMap::new();
    collections.insert("users".to_string(), user_collection_with_posts(false));
    collections.insert("posts".to_string(), post_collection_with_author(false));

    let result = validate_schema(&collections);
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        SchemaError::RelationPrimaryConflict { .. }
    ));
}

#[test]
fn test_single_sided_relation_no_primary_check() {
    let mut collections = RapidHashMap::new();
    collections.insert("posts".to_string(), post_collection_with_author(false));

    let result = validate_schema(&collections);
    // Should fail because relation points to nonexistent "users" collection
    assert!(result.is_err());
}

#[test]
fn new_relation_can_target_an_existing_collection() {
    let author = FieldDescription::new(
        "3",
        "author",
        FieldKind::named("users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts")
    .as_primary();
    let posts = CollectionVersion::new("posts", "v-posts", "coll-posts", vec![author]);

    schema::definition_validation::validate_new_collections_with_existing(
        &[posts],
        &[user_collection()],
    )
    .unwrap();
}

#[test]
fn new_relation_can_target_an_inactive_collection_by_its_collection_id() {
    // An inactive version whose version ID is not its collection ID, as a
    // synced governed collection with a policy has before it is activated.
    let mut users = user_collection();
    users.is_active = false;
    let author = FieldDescription::new(
        "3",
        "author",
        FieldKind::relation("coll-users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts")
    .as_primary();
    let posts = CollectionVersion::new("posts", "v-posts", "coll-posts", vec![author]);

    schema::definition_validation::validate_new_collections_with_existing(&[posts], &[users])
        .unwrap();
}

#[test]
fn new_relation_must_target_a_known_collection() {
    let author = FieldDescription::new(
        "3",
        "author",
        FieldKind::named("missing", true),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts")
    .as_primary();
    let posts = CollectionVersion::new("posts", "v-posts", "coll-posts", vec![author]);

    let error =
        schema::definition_validation::validate_new_collections_with_existing(&[posts], &[])
            .unwrap_err();

    assert!(error
        .to_string()
        .contains("no type found for given name. Field: author, Kind: [missing]"));
}

#[test]
fn secondary_relation_requires_a_primary_counterpart() {
    let author = FieldDescription::new(
        "3",
        "author",
        FieldKind::named("users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts");
    let posts = CollectionVersion::new("posts", "v-posts", "coll-posts", vec![author]);

    let error = schema::definition_validation::validate_new_collections_with_existing(
        &[posts],
        &[user_collection()],
    )
    .unwrap_err();

    assert!(error
        .to_string()
        .contains("relation missing field. Object: users, RelationName: user_posts"));
}

#[test]
fn paired_relation_cannot_have_two_primary_fields() {
    let posts_field = FieldDescription::new(
        "3",
        "posts",
        FieldKind::named("posts", true),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts")
    .as_primary();
    let users = CollectionVersion::new("users", "v-users", "coll-users", vec![posts_field]);
    let author = FieldDescription::new(
        "3",
        "author",
        FieldKind::named("users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_posts")
    .as_primary();
    let posts = CollectionVersion::new("posts", "v-posts", "coll-posts", vec![author]);

    let error =
        schema::definition_validation::validate_new_collections_with_existing(&[users, posts], &[])
            .unwrap_err();

    assert!(error
        .to_string()
        .contains("relation can only have a single field set as primary"));
}

#[test]
fn self_relation_must_use_self_kind() {
    let manager = FieldDescription::new(
        "3",
        "manager",
        FieldKind::named("users", false),
        schema::CType::LwwRegister,
    )
    .with_relation_name("user_manager")
    .as_primary();
    let users = CollectionVersion::new("users", "v-users", "coll-users", vec![manager]);

    let error =
        schema::definition_validation::validate_new_collections_with_existing(&[users], &[])
            .unwrap_err();

    assert!(error
        .to_string()
        .contains("must specify 'Self' kind for self referencing relations. Field: manager"));
}

#[test]
fn materialized_collection_can_have_policy() {
    let collection = user_collection().with_policy(PolicyDescription::new("policy", "users"));

    schema::definition_validation::validate_collection_changes(
        std::slice::from_ref(&collection),
        std::slice::from_ref(&collection),
    )
    .unwrap();
}

#[test]
fn materialized_view_cannot_have_policy() {
    let mut collection = user_collection().with_policy(PolicyDescription::new("policy", "users"));
    collection.query = Some(QuerySource::new(serde_json::json!({})));

    let error = schema::definition_validation::validate_collection_changes(
        std::slice::from_ref(&collection),
        std::slice::from_ref(&collection),
    )
    .unwrap_err();

    assert!(error
        .to_string()
        .contains("materialized views do not support ACP"));
}

// ============================================================================
// DiskANN settings are checked when an index is created, not when it is kept
// ============================================================================

fn diskann_collection(r: u32, m: u32) -> CollectionVersion {
    let mut collection = CollectionVersion::new(
        "items",
        "v1",
        "coll-items",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "2",
                "embedding",
                FieldKind::float32_array(),
                schema::CType::LwwRegister,
            ),
        ],
    );
    collection.indexes = vec![schema::IndexDescription::new("by_embedding")
        .with_field("embedding", false)
        .as_vector(schema::VectorIndexDescription {
            algorithm: schema::VectorAlgorithm::DiskAnn,
            metric: schema::DistanceMetric::Cosine,
            dimensions: 1_536,
            hnsw: None,
            ivfpq: None,
            ivfflat: None,
            ssg: None,
            diskann: Some(schema::DiskAnnParams {
                r,
                m,
                ..schema::DiskAnnParams::default()
            }),
            maintenance: Default::default(),
            deferred: None,
        })];
    collection
}

/// One insert of R 1,024 with 768-byte codes could stage about 1.4 GB, over
/// what a write may log, so a new collection with that index is refused.
#[test]
fn a_new_collection_whose_diskann_insert_cannot_fit_a_write_is_refused() {
    let error =
        schema::definition_validation::validate_new_collections(&[diskann_collection(1_024, 768)])
            .unwrap_err();
    assert!(error.to_string().contains("lower R or m"), "{error}");
    schema::definition_validation::validate_new_collections(&[diskann_collection(1_024, 0)])
        .unwrap();
}

/// The insert bound is checked before `R` is checked on its own, so an `R`
/// far past any limit reaches it. It must come out over the limit, as a
/// refusal, rather than overflow: a panic where overflow checks are on and a
/// wrap below the limit where they are off.
#[test]
fn a_diskann_r_far_past_the_limit_is_refused_not_overflowed() {
    for (r, m) in [(2_000_000_000, 0), (u32::MAX, 0), (u32::MAX, 768)] {
        let error =
            schema::definition_validation::validate_new_collections(&[diskann_collection(r, m)])
                .unwrap_err();
        assert!(error.to_string().contains("lower R or m"), "R {r}: {error}");
    }
}

/// The bounds are public and saturate, whatever `R` and the code length: the
/// slack is counted in `u64`, so a 32-bit `usize` does not clamp an enormous
/// `R` to a small bound, and no sum of them wraps.
#[test]
fn the_diskann_bounds_saturate_instead_of_wrapping() {
    for resident_codes in [true, false] {
        let params = schema::DiskAnnParams {
            r: u32::MAX,
            resident_codes,
            ..Default::default()
        };
        assert_eq!(params.slack_edges(), 5_583_457_484);
        assert!(
            params.record_bound(768) > 40 << 30,
            "a record of {} edges is bounded at {} bytes",
            params.slack_edges(),
            params.record_bound(768)
        );
        for m in [0, 768, usize::MAX] {
            assert!(params.insert_bound(m) >= params.record_bound(m));
            assert!(params.worst_insert_bytes(m) >= params.insert_bound(m));
        }
    }
}

/// An index a collection already has, created when the rule did not exist, is
/// not judged again by a change that leaves it alone; one that adds or changes
/// the index is.
#[test]
fn a_change_that_leaves_an_over_bound_diskann_index_alone_passes() {
    let stored = diskann_collection(1_024, 768);
    let mut renamed = stored.clone();
    renamed.version_id = "v2".into();
    schema::definition_validation::validate_collection_changes(
        std::slice::from_ref(&stored),
        &[renamed],
    )
    .unwrap();

    let error = schema::definition_validation::validate_collection_changes(
        &[diskann_collection(64, 0)],
        &[stored],
    )
    .unwrap_err();
    assert!(error.to_string().contains("lower R or m"), "{error}");
}

/// An SDL that keeps a stored collection does not have its index judged again,
/// whatever the stored index's settings; one it creates is.
#[test]
fn an_add_does_not_judge_the_diskann_index_it_keeps() {
    let mut stored = diskann_collection(1_024, 768);
    stored.is_active = true;
    let kept = schema::KeptCollections::of(std::slice::from_ref(&stored));

    schema::definition_validation::validate_new_collections_beside(
        &[diskann_collection(1_024, 768)],
        &kept,
    )
    .unwrap();

    let error = schema::definition_validation::validate_new_collections_beside(
        &[diskann_collection(1_024, 768)],
        &schema::KeptCollections::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("lower R or m"), "{error}");

    let error = schema::definition_validation::validate_new_collections_beside(
        &[diskann_collection(1_023, 768)],
        &kept,
    )
    .unwrap_err();
    assert!(error.to_string().contains("lower R or m"), "{error}");
}

#[test]
fn a_second_vector_index_on_the_same_field_is_refused() {
    let base = diskann_collection(64, 0);
    let mut second = schema::IndexDescription::new("second_vec")
        .with_field("embedding", false)
        .as_vector(schema::VectorIndexDescription::with_defaults(
            schema::VectorAlgorithm::Hnsw,
            schema::DistanceMetric::Dot,
            768,
        ));
    second.id = 2;

    let mut both = base.clone();
    both.indexes.push(second.clone());

    let error = schema::definition_validation::validate_new_vector_indexes(&[both.clone()])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("vector index already exists on this field. Field: embedding"),
        "{error}"
    );

    // Adding a second vector index via collection change is also refused.
    let mut updated = base.clone();
    updated.version_id = "v2".into();
    updated.indexes.push(second);
    let error = schema::definition_validation::validate_collection_changes(&[base], &[updated])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("vector index already exists on this field. Field: embedding"),
        "{error}"
    );

    // A stored collection that already carried two vector indexes is not broken
    // by an unrelated change that leaves them alone.
    let mut unchanged = both.clone();
    unchanged.version_id = "v2".into();
    schema::definition_validation::validate_collection_changes(&[both], &[unchanged]).unwrap();
fn reserved_collection_names_are_refused() {
    for name in ["Commit", "String", "commitFields", "CommitStatus"] {
        let collection = CollectionVersion::new(name, "v1", "coll-reserved", vec![]);
        let error = schema::definition_validation::validate_new_collections(std::slice::from_ref(
            &collection,
        ))
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("schema type already exists. Name: {name}")
        );
        let error = schema::definition_validation::validate_new_collections_with_existing(
            &[collection],
            &[],
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("schema type already exists. Name: {name}")
        );
    }
}

#[test]
fn ordinary_collection_names_are_accepted() {
    schema::definition_validation::validate_new_collections(&[CollectionVersion::new(
        "Ordinary",
        "v1",
        "coll-ordinary",
        vec![],
    )])
    .unwrap();
}

#[test]
fn reserved_name_validation_skips_placeholder_orphan_and_inactive() {
    let mut placeholder = CollectionVersion::new("Commit", "v1", "coll-placeholder", vec![]);
    placeholder.is_placeholder = true;
    let orphan = CollectionVersion::new("String", "v2", schema::ORPHAN_COLLECTION_ID, vec![]);
    let mut inactive = CollectionVersion::new("CommitStatus", "v3", "coll-inactive", vec![]);
    inactive.is_active = false;
    schema::definition_validation::validate_new_collections(&[placeholder, orphan, inactive])
        .unwrap();
}

#[test]
fn collection_changes_refuse_a_placeholder_renamed_to_a_reserved_name() {
    let mut placeholder = CollectionVersion::new("Users", "v1", "coll-users", vec![]);
    placeholder.is_placeholder = true;
    let renamed = CollectionVersion::new("Commit", "v1", "coll-users", vec![]);
    let error =
        schema::definition_validation::validate_collection_changes(&[placeholder], &[renamed])
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("schema type already exists. Name: Commit"),
        "{error}"
    );
}

#[test]
fn collection_changes_refuse_a_reserved_named_placeholder_made_concrete() {
    let mut placeholder = CollectionVersion::new("Commit", "v1", "coll-users", vec![]);
    placeholder.is_placeholder = true;
    let concrete = CollectionVersion::new("Commit", "v1", "coll-users", vec![]);
    let error =
        schema::definition_validation::validate_collection_changes(&[placeholder], &[concrete])
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("schema type already exists. Name: Commit"),
        "{error}"
    );
}
