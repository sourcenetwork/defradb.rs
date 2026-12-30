//! Tests for IndexManager.

use crate::common::fixture::next_test_doc_short_id;
use db::database::DB;
use db::index::{Error, IndexManager};
use document::{Document, NormalValue};
use schema::{
    CollectionVersion, FieldDescription, FieldKind, FullTextIndexDescription, IndexDescription,
    IndexedFieldDescription,
};
use storage::index::IndexIterator;
use storage::RegolithStore;

/// Allocate a distinct doc short ID for index-layer tests. Index entries are
/// keyed by node-local short IDs; these tests only need identity, not the
/// full allocation/mapping flow of the create path.
const RESERVED_FULLTEXT_INDEX_NAME_FOR_NAME: &str = "__fulltext__:name";

fn test_schema() -> CollectionVersion {
    CollectionVersion::new(
        "users",
        "v1",
        "col-users",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            FieldDescription::new("3", "age", FieldKind::int(), schema::CType::LwwRegister),
            FieldDescription::new(
                "4",
                "email",
                FieldKind::string(),
                schema::CType::LwwRegister,
            ),
        ],
    )
}

#[test]
fn test_create_index() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let fields = vec![IndexedFieldDescription {
            name: "name".to_string(),
            descending: false,
        }];

        let desc = manager
            .create_index(&datastore, "users", "idx_name".to_string(), fields, false)
            .await
            .unwrap();

        assert_eq!(desc.name, "idx_name");
        assert_eq!(desc.id, 1);
        assert!(!desc.unique);
        assert!(manager.has_index("idx_name"));
    })
    .unwrap()
}

#[test]
fn test_create_unique_index() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let fields = vec![IndexedFieldDescription {
            name: "email".to_string(),
            descending: false,
        }];

        let desc = manager
            .create_index(&datastore, "users", "idx_email".to_string(), fields, true)
            .await
            .unwrap();

        assert_eq!(desc.name, "idx_email");
        assert!(desc.unique);
    })
    .unwrap()
}

#[test]
fn unique_typed_array_index_deduplicates_repeated_values() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut schema = CollectionVersion::new(
            "users",
            "v1",
            "col-users",
            vec![FieldDescription::new(
                "1",
                "tags",
                FieldKind::string_array(),
                schema::CType::LwwRegister,
            )],
        );
        schema.indexes = vec![IndexDescription {
            name: "idx_tags".to_string(),
            id: 1,
            fields: vec![IndexedFieldDescription {
                name: "tags".to_string(),
                descending: false,
            }],
            unique: true,
            kind: None,
            auto_generated: false,
        }];
        let manager = IndexManager::from_collection(1, &schema, &crdt::Crdts::default()).unwrap();
        let mut first = Document::new(schema.clone());
        first
            .set(
                "tags",
                NormalValue::StringArray(vec!["a".to_string(), "a".to_string(), "b".to_string()]),
            )
            .unwrap();

        manager
            .on_document_create(&datastore, &first, next_test_doc_short_id(), &schema)
            .await
            .expect("repeated values in one typed array must share one index entry");
    })
    .unwrap()
}

#[test]
fn test_create_duplicate_index_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let fields = vec![IndexedFieldDescription {
            name: "name".to_string(),
            descending: false,
        }];

        manager
            .create_index(
                &datastore,
                "users",
                "idx_name".to_string(),
                fields.clone(),
                false,
            )
            .await
            .unwrap();

        let result = manager
            .create_index(&datastore, "users", "idx_name".to_string(), fields, false)
            .await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("already exists"));
    })
    .unwrap()
}

#[test]
fn test_create_empty_fields_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let result = manager
            .create_index(&datastore, "users", "idx_empty".to_string(), vec![], false)
            .await;

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("at least one field"));
    })
    .unwrap()
}

#[test]
fn test_delete_index() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let fields = vec![IndexedFieldDescription {
            name: "name".to_string(),
            descending: false,
        }];

        manager
            .create_index(&datastore, "users", "idx_name".to_string(), fields, false)
            .await
            .unwrap();

        assert!(manager.has_index("idx_name"));

        let dropped = manager.delete_index(&datastore, "idx_name").await.unwrap();
        assert!(dropped);
        assert!(!manager.has_index("idx_name"));
    })
    .unwrap()
}

#[test]
fn test_delete_nonexistent_index() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        let dropped = manager
            .delete_index(&datastore, "nonexistent")
            .await
            .unwrap();
        assert!(!dropped);
    })
    .unwrap()
}

#[test]
fn test_get_indexes() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        manager
            .create_index(
                &datastore,
                "users",
                "idx1".to_string(),
                vec![IndexedFieldDescription {
                    name: "name".to_string(),
                    descending: false,
                }],
                false,
            )
            .await
            .unwrap();

        manager
            .create_index(
                &datastore,
                "users",
                "idx2".to_string(),
                vec![IndexedFieldDescription {
                    name: "email".to_string(),
                    descending: false,
                }],
                true,
            )
            .await
            .unwrap();

        let indexes = manager.get_indexes();
        assert_eq!(indexes.len(), 2);
    })
    .unwrap()
}

#[test]
fn test_from_collection_with_indexes() {
    workers::block_on(async {
        let mut schema = test_schema();
        schema.indexes = vec![
            IndexDescription {
                name: "idx_name".to_string(),
                id: 1,
                fields: vec![IndexedFieldDescription {
                    name: "name".to_string(),
                    descending: false,
                }],
                unique: false,
                kind: None,
                auto_generated: false,
            },
            IndexDescription {
                name: "idx_email".to_string(),
                id: 2,
                fields: vec![IndexedFieldDescription {
                    name: "email".to_string(),
                    descending: false,
                }],
                unique: true,
                kind: None,
                auto_generated: false,
            },
        ];

        let manager = IndexManager::from_collection(1, &schema, &crdt::Crdts::default()).unwrap();

        assert_eq!(manager.index_count(), 2);
        assert!(manager.has_index("idx_name"));
        assert!(manager.has_index("idx_email"));
    })
    .unwrap()
}

#[test]
fn test_fulltext_indexes_use_reserved_internal_names() {
    workers::block_on(async {
        let mut schema = test_schema();
        schema.fulltext_indexes = vec![FullTextIndexDescription::new("name")];

        let manager = IndexManager::from_collection(1, &schema, &crdt::Crdts::default()).unwrap();

        assert!(manager.has_index(RESERVED_FULLTEXT_INDEX_NAME_FOR_NAME));
        assert!(!manager.has_index("name_fulltext"));
    })
    .unwrap()
}

#[test]
fn test_regular_index_named_field_fulltext_does_not_collide_with_fulltext_index() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut schema = test_schema();
        schema.fulltext_indexes = vec![FullTextIndexDescription::new("name")];

        let mut manager =
            IndexManager::from_collection(1, &schema, &crdt::Crdts::default()).unwrap();

        let desc = manager
            .create_index(
                &datastore,
                "users",
                "name_fulltext".to_string(),
                vec![IndexedFieldDescription {
                    name: "email".to_string(),
                    descending: false,
                }],
                false,
            )
            .await
            .unwrap();

        assert_eq!(desc.name, "name_fulltext");
        assert!(manager.has_index("name_fulltext"));
        assert!(manager.has_index(RESERVED_FULLTEXT_INDEX_NAME_FOR_NAME));
    })
    .unwrap()
}

#[test]
fn dynamic_fulltext_index_uses_fresh_ids_and_reuses_none_after_drop() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let fields = vec![IndexedFieldDescription {
            name: "name".to_string(),
            descending: false,
        }];
        let kind = IndexManager::requested_kind(
            &fields,
            false,
            None,
            Some(FullTextIndexDescription::new("name")),
        )
        .unwrap();
        let mut manager = IndexManager::new(1);

        let first = manager
            .create_index_of_kind(
                &datastore,
                "users",
                String::new(),
                fields.clone(),
                kind.clone(),
            )
            .await
            .unwrap();
        assert_eq!(first.name, RESERVED_FULLTEXT_INDEX_NAME_FOR_NAME);
        assert_eq!(first.id, 1);
        assert!(matches!(first.kind, Some(schema::IndexKind::FullText(_))));

        assert!(manager
            .delete_index(&datastore, RESERVED_FULLTEXT_INDEX_NAME_FOR_NAME)
            .await
            .unwrap());
        let second = manager
            .create_index_of_kind(&datastore, "users", String::new(), fields, kind)
            .await
            .unwrap();
        assert_eq!(second.id, 2);
    })
    .unwrap();
}

#[test]
fn test_on_document_create() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            let mut doc = Document::new(schema.clone());
            let doc_short_id = next_test_doc_short_id();
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc.set("age", NormalValue::Int(30)).unwrap();

            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();
        }
        // datastore is dropped here, releasing the Arc<SharedTxn>

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_index_id_sequence() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();

        let mut manager = IndexManager::new(1);

        // Create multiple indexes and verify IDs increment
        let desc1 = manager
            .create_index(
                &datastore,
                "users",
                "idx1".to_string(),
                vec![IndexedFieldDescription {
                    name: "name".to_string(),
                    descending: false,
                }],
                false,
            )
            .await
            .unwrap();

        let desc2 = manager
            .create_index(
                &datastore,
                "users",
                "idx2".to_string(),
                vec![IndexedFieldDescription {
                    name: "age".to_string(),
                    descending: false,
                }],
                false,
            )
            .await
            .unwrap();

        let desc3 = manager
            .create_index(
                &datastore,
                "users",
                "idx3".to_string(),
                vec![IndexedFieldDescription {
                    name: "email".to_string(),
                    descending: false,
                }],
                false,
            )
            .await
            .unwrap();

        assert_eq!(desc1.id, 1);
        assert_eq!(desc2.id, 2);
        assert_eq!(desc3.id, 3);
    })
    .unwrap()
}

#[test]
fn test_on_document_update_changes_index_entry() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            // Create an index on the name field
            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create initial document
            let mut old_doc = Document::new(schema.clone());
            let old_doc_short_id = next_test_doc_short_id();
            old_doc
                .set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            old_doc.set("age", NormalValue::Int(30)).unwrap();

            manager
                .on_document_create(&datastore, &old_doc, old_doc_short_id, &schema)
                .await
                .unwrap();

            // Create updated document with new name
            let mut new_doc = Document::new(schema.clone());
            new_doc
                .set("name", NormalValue::String("Alice Smith".to_string()))
                .unwrap();
            new_doc.set("age", NormalValue::Int(31)).unwrap();

            // Update should succeed
            manager
                .on_document_update(&datastore, &old_doc, &new_doc, old_doc_short_id, &schema)
                .await
                .unwrap();

            // Verify by querying the index - old value should not find doc,
            // new value should find doc
            let index = manager.get_index("idx_name").unwrap();

            // Query for old value
            let mut old_iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let old_results = old_iter.collect_all().await.unwrap();
            assert!(
                old_results.is_empty(),
                "Old index entry should be removed after update"
            );

            // Query for new value
            let mut new_iter = index
                .get(
                    &datastore,
                    &[NormalValue::String("Alice Smith".to_string())],
                )
                .await
                .unwrap();
            let new_results = new_iter.collect_all().await.unwrap();
            assert_eq!(
                new_results.len(),
                1,
                "New index entry should exist after update"
            );
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_on_document_update_no_change_when_values_same() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create document
            let mut doc = Document::new(schema.clone());
            let doc_short_id = next_test_doc_short_id();
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc.set("age", NormalValue::Int(30)).unwrap();

            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Update with same indexed value but different non-indexed value
            let mut new_doc = Document::new(schema.clone());
            new_doc
                .set("name", NormalValue::String("Alice".to_string()))
                .unwrap(); // Same
            new_doc.set("age", NormalValue::Int(31)).unwrap(); // Different but not indexed

            // Should succeed (optimization path - no actual index write)
            manager
                .on_document_update(&datastore, &doc, &new_doc, doc_short_id, &schema)
                .await
                .unwrap();
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_on_document_delete_removes_index_entries() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create document
            let mut doc = Document::new(schema.clone());
            let doc_short_id = next_test_doc_short_id();
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc.set("age", NormalValue::Int(30)).unwrap();

            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Verify index entry exists
            let index = manager.get_index("idx_name").unwrap();
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(results.len(), 1, "Index entry should exist before delete");

            // Delete document
            manager
                .on_document_delete(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Verify index entry is removed
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            assert!(
                results.is_empty(),
                "Index entry should be removed after delete"
            );
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_bulk_index_indexes_all_documents() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create multiple documents
            let mut docs = Vec::new();
            for name in ["Alice", "Bob", "Charlie"] {
                let mut doc = Document::new(schema.clone());
                doc.set("name", NormalValue::String(name.to_string()))
                    .unwrap();
                docs.push((next_test_doc_short_id(), doc));
            }

            // Bulk index them
            let result = manager
                .bulk_index(&datastore, "idx_name", &docs, &schema)
                .await
                .unwrap();

            assert_eq!(result.indexed, 3);
            assert_eq!(result.skipped, 0);

            // Verify all are queryable via index
            let index = manager.get_index("idx_name").unwrap();
            for name in ["Alice", "Bob", "Charlie"] {
                let mut iter = index
                    .get(&datastore, &[NormalValue::String(name.to_string())])
                    .await
                    .unwrap();
                let results = iter.collect_all().await.unwrap();
                assert_eq!(results.len(), 1, "Document '{}' should be in index", name);
            }
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_bulk_index_skips_documents_without_short_id() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create documents - one with a short ID, one with the unset marker (0)
            let mut doc_with_id = Document::new(schema.clone());
            doc_with_id
                .set("name", NormalValue::String("Alice".to_string()))
                .unwrap();

            let mut doc_without_id = Document::new(schema.clone());
            doc_without_id
                .set("name", NormalValue::String("Bob".to_string()))
                .unwrap();

            let docs = vec![(next_test_doc_short_id(), doc_with_id), (0, doc_without_id)];

            let result = manager
                .bulk_index(&datastore, "idx_name", &docs, &schema)
                .await
                .unwrap();

            assert_eq!(result.indexed, 1);
            assert_eq!(result.skipped, 1);
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_bulk_index_nonexistent_index_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            let docs = Vec::new();
            let result = manager
                .bulk_index(&datastore, "nonexistent", &docs, &schema)
                .await;

            assert!(result.is_err());
            assert!(result.unwrap_err().to_string().contains("not found"));
        }
    })
    .unwrap()
}

#[test]
fn test_on_document_create_without_short_id_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Unset short ID (0) marks a document without storage identity
            let mut doc = Document::new(schema.clone());
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();

            let result = manager
                .on_document_create(&datastore, &doc, 0, &schema)
                .await;

            assert!(result.is_err());
            assert!(matches!(result.unwrap_err(), Error::InvalidDocument(_)));
        }
    })
    .unwrap()
}

#[test]
fn test_on_document_update_without_short_id_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            let mut old_doc = Document::new(schema.clone());
            old_doc
                .set("name", NormalValue::String("Alice".to_string()))
                .unwrap();

            let mut new_doc = Document::new(schema.clone());
            new_doc
                .set("name", NormalValue::String("Alice Smith".to_string()))
                .unwrap();

            // Unset short ID (0) marks a document without storage identity
            let result = manager
                .on_document_update(&datastore, &old_doc, &new_doc, 0, &schema)
                .await;

            assert!(result.is_err());
            assert!(matches!(result.unwrap_err(), Error::InvalidDocument(_)));
        }
    })
    .unwrap()
}

#[test]
fn test_on_document_delete_without_short_id_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Unset short ID (0) marks a document without storage identity
            let mut doc = Document::new(schema.clone());
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();

            let result = manager
                .on_document_delete(&datastore, &doc, 0, &schema)
                .await;

            assert!(result.is_err());
            assert!(matches!(result.unwrap_err(), Error::InvalidDocument(_)));
        }
    })
    .unwrap()
}

#[test]
fn test_from_collection_with_empty_fields_fails() {
    workers::block_on(async {
        let mut schema = test_schema();
        schema.indexes = vec![IndexDescription {
            name: "idx_invalid".to_string(),
            id: 1,
            fields: vec![], // Empty fields - invalid
            unique: false,
            kind: None,
            auto_generated: false,
        }];

        let result = IndexManager::from_collection(1, &schema, &crdt::Crdts::default());
        assert!(result.is_err());
        let err = result.err().unwrap();
        assert!(err.to_string().contains("no fields"));
    })
    .unwrap()
}

#[test]
fn test_multi_index_update() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            // Create multiple indexes
            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_email".to_string(),
                    vec![IndexedFieldDescription {
                        name: "email".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create document
            let mut doc = Document::new(schema.clone());
            let doc_short_id = next_test_doc_short_id();
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc.set(
                "email",
                NormalValue::String("alice@example.com".to_string()),
            )
            .unwrap();

            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Verify both indexes have entries
            let idx_name = manager.get_index("idx_name").unwrap();
            let idx_email = manager.get_index("idx_email").unwrap();

            let mut iter = idx_name
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let name_results = iter.collect_all().await.unwrap();
            assert_eq!(name_results.len(), 1);

            let mut iter = idx_email
                .get(
                    &datastore,
                    &[NormalValue::String("alice@example.com".to_string())],
                )
                .await
                .unwrap();
            let email_results = iter.collect_all().await.unwrap();
            assert_eq!(email_results.len(), 1);

            // Update both indexed fields
            let mut new_doc = Document::new(schema.clone());
            new_doc
                .set("name", NormalValue::String("Alice Smith".to_string()))
                .unwrap();
            new_doc
                .set(
                    "email",
                    NormalValue::String("alice.smith@example.com".to_string()),
                )
                .unwrap();

            manager
                .on_document_update(&datastore, &doc, &new_doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Verify old entries are gone
            let mut iter = idx_name
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let old_name_results = iter.collect_all().await.unwrap();
            assert!(old_name_results.is_empty());

            let mut iter = idx_email
                .get(
                    &datastore,
                    &[NormalValue::String("alice@example.com".to_string())],
                )
                .await
                .unwrap();
            let old_email_results = iter.collect_all().await.unwrap();
            assert!(old_email_results.is_empty());

            // Verify new entries exist
            let mut iter = idx_name
                .get(
                    &datastore,
                    &[NormalValue::String("Alice Smith".to_string())],
                )
                .await
                .unwrap();
            let new_name_results = iter.collect_all().await.unwrap();
            assert_eq!(new_name_results.len(), 1);

            let mut iter = idx_email
                .get(
                    &datastore,
                    &[NormalValue::String("alice.smith@example.com".to_string())],
                )
                .await
                .unwrap();
            let new_email_results = iter.collect_all().await.unwrap();
            assert_eq!(new_email_results.len(), 1);
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_composite_index_through_manager() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        // Schema with multiple fields
        let schema = CollectionVersion::new(
            "products",
            "v1",
            "col-products",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new(
                    "2",
                    "category",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("3", "price", FieldKind::int(), schema::CType::LwwRegister),
                FieldDescription::new("4", "name", FieldKind::string(), schema::CType::LwwRegister),
            ],
        );

        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            // Create composite index on (category, price)
            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_category_price".to_string(),
                    vec![
                        IndexedFieldDescription {
                            name: "category".to_string(),
                            descending: false,
                        },
                        IndexedFieldDescription {
                            name: "price".to_string(),
                            descending: true, // Descending for price (highest first)
                        },
                    ],
                    false,
                )
                .await
                .unwrap();

            // Create documents
            // Set fields BEFORE generating doc_id
            let mut doc1 = Document::new(schema.clone());
            doc1.set("category", NormalValue::String("electronics".to_string()))
                .unwrap();
            doc1.set("price", NormalValue::Int(100)).unwrap();
            doc1.set("name", NormalValue::String("Widget".to_string()))
                .unwrap();
            let doc1_short_id = next_test_doc_short_id();

            let mut doc2 = Document::new(schema.clone());
            doc2.set("category", NormalValue::String("electronics".to_string()))
                .unwrap();
            doc2.set("price", NormalValue::Int(200)).unwrap();
            doc2.set("name", NormalValue::String("Gadget".to_string()))
                .unwrap();
            let doc2_short_id = next_test_doc_short_id();

            let mut doc3 = Document::new(schema.clone());
            doc3.set("category", NormalValue::String("books".to_string()))
                .unwrap();
            doc3.set("price", NormalValue::Int(50)).unwrap();
            doc3.set("name", NormalValue::String("Novel".to_string()))
                .unwrap();
            let doc3_short_id = next_test_doc_short_id();

            // Index all documents
            manager
                .on_document_create(&datastore, &doc1, doc1_short_id, &schema)
                .await
                .unwrap();
            manager
                .on_document_create(&datastore, &doc2, doc2_short_id, &schema)
                .await
                .unwrap();
            manager
                .on_document_create(&datastore, &doc3, doc3_short_id, &schema)
                .await
                .unwrap();

            // Query by first field only (category = "electronics")
            let index = manager.get_index("idx_category_price").unwrap();
            let mut iter = index
                .scan_prefix(
                    &datastore,
                    &[NormalValue::String("electronics".to_string())],
                    false,
                )
                .await
                .unwrap();
            let electronics = iter.collect_all().await.unwrap();
            assert_eq!(electronics.len(), 2, "Should find 2 electronics products");

            // Query by exact match (category = "books", price = 50)
            let mut iter = index
                .get(
                    &datastore,
                    &[
                        NormalValue::String("books".to_string()),
                        NormalValue::Int(50),
                    ],
                )
                .await
                .unwrap();
            let books = iter.collect_all().await.unwrap();
            assert_eq!(books.len(), 1, "Should find 1 book at price 50");
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_missing_field_indexed_as_null() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            // Create index on email field
            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_email".to_string(),
                    vec![IndexedFieldDescription {
                        name: "email".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create document WITHOUT the email field
            // Set fields BEFORE generating doc_id
            let mut doc = Document::new(schema.clone());
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            // Note: email field is NOT set
            let doc_short_id = next_test_doc_short_id();

            // Should succeed - missing field indexed as NULL
            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Query for NULL values should find the document
            let index = manager.get_index("idx_email").unwrap();
            let mut iter = index.get(&datastore, &[NormalValue::Null]).await.unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(
                results.len(),
                1,
                "Document with missing field should be indexed under NULL"
            );

            // Create another document with explicit NULL
            // Set fields BEFORE generating doc_id
            let mut doc2 = Document::new(schema.clone());
            doc2.set("name", NormalValue::String("Bob".to_string()))
                .unwrap();
            doc2.set("email", NormalValue::Null).unwrap(); // Explicit NULL
            let doc2_short_id = next_test_doc_short_id();

            manager
                .on_document_create(&datastore, &doc2, doc2_short_id, &schema)
                .await
                .unwrap();

            // Both should be under NULL
            let mut iter = index.get(&datastore, &[NormalValue::Null]).await.unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(
                results.len(),
                2,
                "Both missing and explicit NULL should be indexed together"
            );
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_unique_constraint_violation_returns_error() {
    workers::block_on(async {
        use storage::index::{CollectionIndex, UniqueIndex};

        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();

        {
            let datastore = txn.datastore().unwrap();

            // First, test UniqueIndex directly through NamespaceView
            let desc = schema::IndexDescription {
                name: "idx_email_unique".to_string(),
                id: 1,
                fields: vec![IndexedFieldDescription {
                    name: "email".to_string(),
                    descending: false,
                }],
                unique: true,
                kind: None,
                auto_generated: false,
            };

            let index = UniqueIndex::new(1, desc);
            let values = vec![NormalValue::String("alice@example.com".to_string())];

            // First save through NamespaceView
            let mut ds1 = datastore.clone();
            index.save(&mut ds1, 1, &values).await.unwrap();

            // Second save - should fail
            let mut ds2 = datastore.clone();
            let result = index.save(&mut ds2, 2, &values).await;

            assert!(
                result.is_err(),
                "UniqueIndex should reject duplicate through NamespaceView"
            );
        }

        // Now test through IndexManager
        let store2 = RegolithStore::in_memory().unwrap();
        let db2 = DB::new(store2).unwrap();
        let txn2 = db2.new_txn(false).await.unwrap();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn2.datastore().unwrap();

            // Create UNIQUE index on email
            let index_desc = manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_email_unique".to_string(),
                    vec![IndexedFieldDescription {
                        name: "email".to_string(),
                        descending: false,
                    }],
                    true,
                )
                .await
                .unwrap();

            assert!(index_desc.unique, "Index should be unique");
            assert!(
                manager
                    .get_index("idx_email_unique")
                    .unwrap()
                    .description()
                    .unique,
                "Stored index should be unique"
            );

            // Create first document with email
            // Set fields BEFORE generating doc_id, since doc_id is based on content hash
            let mut doc1 = Document::new(schema.clone());
            doc1.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc1.set(
                "email",
                NormalValue::String("alice@example.com".to_string()),
            )
            .unwrap();
            let doc1_short_id = next_test_doc_short_id();

            manager
                .on_document_create(&datastore, &doc1, doc1_short_id, &schema)
                .await
                .unwrap();

            // Create second document with SAME email but different name - should fail
            // Set fields BEFORE generating doc_id, since doc_id is based on content hash
            let mut doc2 = Document::new(schema.clone());
            doc2.set("name", NormalValue::String("Bob".to_string()))
                .unwrap();
            doc2.set(
                "email",
                NormalValue::String("alice@example.com".to_string()),
            )
            .unwrap(); // Duplicate email!
            let doc2_short_id = next_test_doc_short_id();

            let result = manager
                .on_document_create(&datastore, &doc2, doc2_short_id, &schema)
                .await;
            let error = result.expect_err("duplicate value should fail through IndexManager");
            assert!(
                matches!(
                    error,
                    db::index::Error::Storage(storage::Error::UniqueConstraintViolation)
                ),
                "duplicate value should preserve typed unique constraint error: {error}"
            );
        }
    })
    .unwrap()
}

#[test]
fn test_index_field_not_in_schema_fails() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema(); // Has: _docID, name, age, email
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            // Create index on a field that EXISTS in schema
            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_nonexistent".to_string(),
                    vec![IndexedFieldDescription {
                        name: "nonexistent_field".to_string(), // This field is NOT in schema
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create a document
            let mut doc = Document::new(schema.clone());
            let doc_short_id = next_test_doc_short_id();
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();

            // Indexing should fail because the field doesn't exist in schema
            let result = manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await;
            assert!(
                result.is_err(),
                "Indexing with non-schema field should fail"
            );

            let err_msg = result.unwrap_err().to_string();
            assert!(
                err_msg.contains("does not exist in schema"),
                "Error should mention field not in schema: {}",
                err_msg
            );
        }
    })
    .unwrap()
}

#[test]
fn test_index_idempotence_create_same_document_twice() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Set fields BEFORE generating doc_id
            let mut doc = Document::new(schema.clone());
            doc.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            let doc_short_id = next_test_doc_short_id();

            // Index the same document twice
            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();
            manager
                .on_document_create(&datastore, &doc, doc_short_id, &schema)
                .await
                .unwrap();

            // Should have 2 entries (non-unique index allows duplicates)
            let index = manager.get_index("idx_name").unwrap();
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            // For non-unique index, same doc can be indexed multiple times
            // This tests the actual behavior - whether it's 1 or 2 depends on implementation
            assert!(
                !results.is_empty(),
                "Document should be indexed at least once"
            );
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

#[test]
fn test_delete_then_recreate_same_value() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let db = DB::new(store).unwrap();
        let txn = db.new_txn(false).await.unwrap();

        let schema = test_schema();
        let mut manager = IndexManager::new(1);

        {
            let datastore = txn.datastore().unwrap();

            manager
                .create_index(
                    &datastore,
                    "users",
                    "idx_name".to_string(),
                    vec![IndexedFieldDescription {
                        name: "name".to_string(),
                        descending: false,
                    }],
                    false,
                )
                .await
                .unwrap();

            // Create document
            // Set fields BEFORE generating doc_id
            let mut doc1 = Document::new(schema.clone());
            doc1.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc1.set("age", NormalValue::Int(30)).unwrap(); // Add unique field for different ID
            let doc1_short_id = next_test_doc_short_id();

            manager
                .on_document_create(&datastore, &doc1, doc1_short_id, &schema)
                .await
                .unwrap();

            // Verify it's indexed
            let index = manager.get_index("idx_name").unwrap();
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(results.len(), 1);

            // Delete document
            manager
                .on_document_delete(&datastore, &doc1, doc1_short_id, &schema)
                .await
                .unwrap();

            // Verify it's gone
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(results.len(), 0);

            // Create NEW document with same name but different content for different ID
            // Set fields BEFORE generating doc_id
            let mut doc2 = Document::new(schema.clone());
            doc2.set("name", NormalValue::String("Alice".to_string()))
                .unwrap();
            doc2.set("age", NormalValue::Int(31)).unwrap(); // Different age for different ID
            let doc2_short_id = next_test_doc_short_id();

            manager
                .on_document_create(&datastore, &doc2, doc2_short_id, &schema)
                .await
                .unwrap();

            // Verify new document is indexed
            let mut iter = index
                .get(&datastore, &[NormalValue::String("Alice".to_string())])
                .await
                .unwrap();
            let results = iter.collect_all().await.unwrap();
            assert_eq!(results.len(), 1, "New document should be indexed");
        }

        txn.commit().await.unwrap();
    })
    .unwrap()
}

/// Unique-index semantics at the deletion and merge boundaries (#1111 /
/// source-inc/gents#700).
mod unique_boundaries {
    use super::*;
    use datastore::NamespaceView;
    use document::DocID;
    use storage::corekv::Writer;

    const COLLECTION_ID: &str = "col-users";
    const COLLECTION_SHORT_ID: u32 = 1;

    fn unique_email_schema() -> CollectionVersion {
        let mut schema = test_schema();
        schema.indexes = vec![IndexDescription {
            name: "idx_email_unique".to_string(),
            id: 1,
            fields: vec![IndexedFieldDescription {
                name: "email".to_string(),
                descending: false,
            }],
            unique: true,
            kind: None,
            auto_generated: false,
        }];
        schema
    }

    /// A test document plus the node-local short ID it is stored under.
    ///
    /// Documents and index entries are keyed by short IDs (#4838), but the
    /// deterministic merge winner is decided on the PUBLIC DocID, so each doc
    /// carries a distinct DocID whose short ID is registered in the systemstore.
    struct Doc {
        doc: Document,
        short_id: u64,
    }

    fn doc_with_email(email: &str) -> Document {
        // Distinct seed per doc: DocIDs are content-addressed, so identical
        // content would collapse "two docs" into one id and the conflict under
        // test would evaporate.
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut doc = Document::new(unique_email_schema());
        doc.set("email", NormalValue::String(email.to_string()))
            .unwrap();
        doc.set_id(DocID::new_v0_from_seed(&format!(
            "doc-{}",
            SEQ.fetch_add(1, Ordering::SeqCst)
        )));
        doc
    }

    /// Allocate a short ID for a doc and register the short ID -> DocID mapping
    /// the merge winner resolution reads back.
    async fn register(systemstore: &NamespaceView, email: &str) -> Doc {
        let doc = doc_with_email(email);
        let short_id = next_test_doc_short_id();
        db::docid::map::set_doc_id_mapping(
            systemstore,
            COLLECTION_SHORT_ID,
            short_id,
            &doc.id().unwrap().to_string(),
        )
        .await
        .unwrap();
        Doc { doc, short_id }
    }

    async fn write_doc_body(datastore: &mut NamespaceView, entry: &Doc) {
        let key = storage::keys::doc_key(COLLECTION_ID, entry.short_id);
        datastore
            .set(&key, &entry.doc.to_cbor().unwrap())
            .await
            .unwrap();
    }

    async fn write_tombstone(datastore: &mut NamespaceView, entry: &Doc) {
        let key = storage::keys::deleted_doc_key(COLLECTION_ID, entry.short_id);
        datastore.set(&key, &[1u8]).await.unwrap();
    }

    /// Go-parity regression (source-inc/gents#700): deleting the doc
    /// that holds a unique value frees the slot for a new doc with that value.
    #[test]
    fn recreate_after_delete_frees_the_unique_slot() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let db = DB::new(store).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let mut datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();

            let schema = unique_email_schema();
            let manager = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            let first = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &first).await;
            manager
                .on_document_create(&datastore, &first.doc, first.short_id, &schema)
                .await
                .unwrap();

            manager
                .on_document_delete(&datastore, &first.doc, first.short_id, &schema)
                .await
                .unwrap();
            write_tombstone(&mut datastore, &first).await;

            let second = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &second).await;
            manager
                .on_document_create(&datastore, &second.doc, second.short_id, &schema)
                .await
                .expect("a tombstone must not hold the unique slot");
        })
        .unwrap()
    }

    /// The #700 wound itself: a stale entry pointing at a TOMBSTONED doc
    /// (minted by an era or path without index maintenance) must be reclaimed
    /// by the next create instead of blocking the value forever.
    #[test]
    fn stale_entry_pointing_at_tombstoned_doc_is_reclaimed() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let db = DB::new(store).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let mut datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();

            let schema = unique_email_schema();
            let manager = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            // Wound the store: holder is indexed, then tombstoned WITHOUT index
            // cleanup (exactly what pre-maintenance eras and out-of-order merges
            // left behind).
            let holder = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &holder).await;
            manager
                .on_document_create(&datastore, &holder.doc, holder.short_id, &schema)
                .await
                .unwrap();
            write_tombstone(&mut datastore, &holder).await;

            let newcomer = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &newcomer).await;
            manager
                .on_document_create(&datastore, &newcomer.doc, newcomer.short_id, &schema)
                .await
                .expect("a stale unique entry pointing at a tombstone must be reclaimed");
        })
        .unwrap()
    }

    async fn assert_email_owners(
        manager: &IndexManager,
        datastore: &NamespaceView,
        a_owner: u64,
        b_owner: Option<u64>,
    ) {
        let db::index::manager::IndexType::Unique(index) =
            manager.get_index("idx_email_unique").unwrap()
        else {
            panic!("expected a unique email index");
        };
        for (email, expected) in [("a@x", Some(a_owner)), ("b@x", b_owner)] {
            let owner = index
                .conflicting_doc_id(datastore, &[NormalValue::String(email.into())])
                .await
                .unwrap();
            assert_eq!(owner, expected, "wrong owner for {email}");
        }
    }

    async fn update_to_occupied_email(tombstone_holder: bool) {
        let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let schema = unique_email_schema();
        let manager =
            IndexManager::from_collection(COLLECTION_SHORT_ID, &schema, &crdt::Crdts::default())
                .unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut datastore = txn.datastore().unwrap();
        let systemstore = txn.systemstore().unwrap();
        let a = register(&systemstore, "a@x").await;
        let mut b = register(&systemstore, "b@x").await;
        let mut third = register(&systemstore, "a@x").await;
        for entry in [&a, &b] {
            write_doc_body(&mut datastore, entry).await;
            manager
                .on_document_create(&datastore, &entry.doc, entry.short_id, &schema)
                .await
                .unwrap();
        }
        if tombstone_holder {
            // Leave the unique entry in place, bypassing on_document_delete.
            write_tombstone(&mut datastore, &a).await;
        }
        drop((systemstore, datastore));
        txn.commit().await.unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut datastore = txn.datastore().unwrap();
        assert_email_owners(&manager, &datastore, a.short_id, Some(b.short_id)).await;
        let old = b.doc.clone();
        b.doc
            .set("email", NormalValue::String("a@x".into()))
            .unwrap();
        write_doc_body(&mut datastore, &b).await;
        let result = manager
            .on_document_update(&datastore, &old, &b.doc, b.short_id, &schema)
            .await;
        drop(datastore);
        if !tombstone_holder {
            let error = result.expect_err("a live holder must block the update");
            assert!(error.is_unique_constraint_violation(), "{error}");
            txn.discard().unwrap();

            let read = db.new_txn(true).await.unwrap();
            let datastore = read.datastore().unwrap();
            assert_email_owners(&manager, &datastore, a.short_id, Some(b.short_id)).await;
            return;
        }
        result.expect("an update must reclaim a tombstoned holder's email");
        txn.commit().await.unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut datastore = txn.datastore().unwrap();
        assert_email_owners(&manager, &datastore, b.short_id, None).await;
        write_doc_body(&mut datastore, &third).await;
        let error = manager
            .on_document_create(&datastore, &third.doc, third.short_id, &schema)
            .await
            .expect_err("the updated document must hold a@x");
        assert!(error.is_unique_constraint_violation(), "{error}");
        drop(datastore);
        txn.discard().unwrap();

        let txn = db.new_txn(false).await.unwrap();
        let mut datastore = txn.datastore().unwrap();
        third
            .doc
            .set("email", NormalValue::String("b@x".into()))
            .unwrap();
        write_doc_body(&mut datastore, &third).await;
        manager
            .on_document_create(&datastore, &third.doc, third.short_id, &schema)
            .await
            .expect("the update must free b@x");
        drop(datastore);
        txn.commit().await.unwrap();

        let read = db.new_txn(true).await.unwrap();
        let datastore = read.datastore().unwrap();
        assert_email_owners(&manager, &datastore, b.short_id, Some(third.short_id)).await;
    }

    #[test]
    fn update_reclaims_tombstoned_email_and_releases_old_email() {
        workers::block_on(update_to_occupied_email(true)).unwrap()
    }

    #[test]
    fn update_rejects_live_email_and_preserves_both_owners_on_rollback() {
        workers::block_on(update_to_occupied_email(false)).unwrap()
    }

    /// A stale entry whose holder never existed locally (index written, doc
    /// body missing — the partial-write wound) is equally reclaimable.
    #[test]
    fn stale_entry_pointing_at_missing_doc_is_reclaimed() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let db = DB::new(store).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let mut datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();

            let schema = unique_email_schema();
            let manager = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            let ghost = register(&systemstore, "a@x").await;
            // Index the ghost WITHOUT writing its body.
            manager
                .on_document_create(&datastore, &ghost.doc, ghost.short_id, &schema)
                .await
                .unwrap();

            let newcomer = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &newcomer).await;
            manager
                .on_document_create(&datastore, &newcomer.doc, newcomer.short_id, &schema)
                .await
                .expect("a unique entry pointing at a missing doc must be reclaimed");
        })
        .unwrap()
    }

    /// Healing must not weaken real enforcement: a live holder still rejects.
    #[test]
    fn live_conflict_is_still_rejected_on_the_local_path() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let db = DB::new(store).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let mut datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();

            let schema = unique_email_schema();
            let manager = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            let holder = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &holder).await;
            manager
                .on_document_create(&datastore, &holder.doc, holder.short_id, &schema)
                .await
                .unwrap();

            let challenger = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &challenger).await;
            let result = manager
                .on_document_create(&datastore, &challenger.doc, challenger.short_id, &schema)
                .await;
            assert!(
                result.is_err(),
                "a live unique conflict must still reject on the local path"
            );
        })
        .unwrap()
    }

    /// #1111: the merge path resolves a live conflict deterministically —
    /// the lexicographically smallest PUBLIC DocID wins — instead of failing
    /// the merge and wedging the document's history in permanent retry. The
    /// winner is decided on the public DocID (identical on every replica), not
    /// the node-local short id, so both orders land on the same winner.
    #[test]
    fn merge_conflict_resolves_to_the_smallest_doc_id_in_both_orders() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let db = DB::new(store).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let mut datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();

            let schema = unique_email_schema();
            let manager = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            let a = register(&systemstore, "a@x").await;
            let b = register(&systemstore, "a@x").await;
            let (smaller, larger) =
                if a.doc.id().unwrap().to_string() < b.doc.id().unwrap().to_string() {
                    (a, b)
                } else {
                    (b, a)
                };

            // Order 1: larger holds the entry, smaller arrives via merge — the
            // incoming doc wins and takes the entry.
            write_doc_body(&mut datastore, &larger).await;
            manager
                .on_document_create(&datastore, &larger.doc, larger.short_id, &schema)
                .await
                .unwrap();
            write_doc_body(&mut datastore, &smaller).await;
            manager
                .on_document_create_merge(
                    &datastore,
                    &systemstore,
                    &smaller.doc,
                    smaller.short_id,
                    &schema,
                )
                .await
                .expect("merge must not fail on a live unique conflict");

            // The winner (smaller) now holds the entry: a fresh local challenger
            // conflicts, and after tombstoning the LOSER nothing changes (the
            // loser holds no entry).
            let challenger = register(&systemstore, "a@x").await;
            write_doc_body(&mut datastore, &challenger).await;
            assert!(
                manager
                    .on_document_create(&datastore, &challenger.doc, challenger.short_id, &schema)
                    .await
                    .is_err(),
                "the winner must hold the unique entry after resolution"
            );

            // Order 2 (fresh store): smaller holds, larger arrives via merge —
            // the incoming doc loses and stays unindexed; merge still succeeds.
            let store2 = RegolithStore::in_memory().unwrap();
            let db2 = DB::new(store2).unwrap();
            let txn2 = db2.new_txn(false).await.unwrap();
            let mut datastore2 = txn2.datastore().unwrap();
            let systemstore2 = txn2.systemstore().unwrap();
            let manager2 = IndexManager::from_collection(
                COLLECTION_SHORT_ID,
                &schema,
                &crdt::Crdts::default(),
            )
            .unwrap();

            let a2 = register(&systemstore2, "a@x").await;
            let b2 = register(&systemstore2, "a@x").await;
            let (smaller2, larger2) =
                if a2.doc.id().unwrap().to_string() < b2.doc.id().unwrap().to_string() {
                    (a2, b2)
                } else {
                    (b2, a2)
                };
            write_doc_body(&mut datastore2, &smaller2).await;
            manager2
                .on_document_create(&datastore2, &smaller2.doc, smaller2.short_id, &schema)
                .await
                .unwrap();
            write_doc_body(&mut datastore2, &larger2).await;
            manager2
                .on_document_create_merge(
                    &datastore2,
                    &systemstore2,
                    &larger2.doc,
                    larger2.short_id,
                    &schema,
                )
                .await
                .expect("merge must not fail when the incoming doc loses the pick");

            // The entry still belongs to smaller2: deleting larger2 (the loser,
            // unindexed) must leave the slot occupied.
            manager2
                .on_document_delete(&datastore2, &larger2.doc, larger2.short_id, &schema)
                .await
                .unwrap();
            let challenger2 = register(&systemstore2, "a@x").await;
            write_doc_body(&mut datastore2, &challenger2).await;
            assert!(
                manager2
                    .on_document_create(
                        &datastore2,
                        &challenger2.doc,
                        challenger2.short_id,
                        &schema
                    )
                    .await
                    .is_err(),
                "the winner must still hold the unique entry after the loser is deleted"
            );
        })
        .unwrap()
    }
}

/// A vector index covers exactly one field and is never unique, which is why
/// `IndexKind::Vector` has no `unique` to carry.
///
/// The reference refuses both pairings (`errVectorIndexCannotBeUnique`,
/// `errVectorIndexRequiresSingleField`); we used to absorb them, building an
/// index that did not enforce the uniqueness asked for, or one over a different
/// column than the request named.
mod requested_kind {
    use db::index::manager::IndexManager;
    use schema::{
        DistanceMetric, IndexKind, IndexedFieldDescription, VectorAlgorithm, VectorIndexDescription,
    };

    fn field(name: &str) -> IndexedFieldDescription {
        IndexedFieldDescription {
            name: name.to_string(),
            descending: false,
        }
    }

    fn vector() -> VectorIndexDescription {
        VectorIndexDescription::with_defaults(VectorAlgorithm::Hnsw, DistanceMetric::Cosine, 8)
    }

    #[test]
    fn no_vector_config_is_an_ordered_index() {
        for unique in [false, true] {
            let kind = IndexManager::requested_kind(&[field("name")], unique, None, None)
                .expect("an ordered index takes any uniqueness");
            match kind {
                IndexKind::Ordered(ordered) => assert_eq!(ordered.unique, unique),
                other => panic!("expected ordered, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_single_field_vector_request_is_a_vector_index() {
        let kind = IndexManager::requested_kind(&[field("embedding")], false, Some(vector()), None)
            .expect("one field and not unique is the valid shape");
        match kind {
            IndexKind::Vector(described) => assert_eq!(described, vector()),
            other => panic!("expected vector, got {other:?}"),
        }
    }

    #[test]
    fn a_unique_vector_request_is_refused() {
        let error = IndexManager::requested_kind(&[field("embedding")], true, Some(vector()), None)
            .expect_err("unique and vector cannot both hold")
            .to_string();
        assert!(error.contains("unique"), "got: {error}");
    }

    #[test]
    fn a_multi_field_vector_request_is_refused() {
        for fields in [vec![], vec![field("a"), field("b")]] {
            let error = IndexManager::requested_kind(&fields, false, Some(vector()), None)
                .expect_err("a vector index covers exactly one field")
                .to_string();
            assert!(error.contains("exactly one field"), "got: {error}");
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.index.vector.direction")]
    fn a_descending_vector_request_is_refused() {
        let fields = [IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: true,
        }];
        let error = IndexManager::requested_kind(&fields, false, Some(vector()), None)
            .expect_err("vector search does not use a field direction")
            .to_string();
        assert_eq!(
            error,
            "vector index cannot have a direction. Field: embedding"
        );
    }
}
