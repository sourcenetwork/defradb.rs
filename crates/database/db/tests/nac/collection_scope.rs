//! Collection-scoped NAC enforcement across schema operations, document reads
//! and writes, explicit transactions, relations, migrations, and `reader` grants.
//!
//! Requirements: `defra.acp.nac_collection_scope` (`owner_permissions`,
//! `reader_permissions`, `node_grant`, `isolation`, `delete`, `batches`,
//! `owner_vs_admin`, `set_migration`).

use std::sync::Arc;

use acp::nac::{
    NodePermission, COLLECTION_OWNER_RELATION, COLLECTION_READER_RELATION,
    COLLECTION_RESOURCE_NAME, NODE_POLICY_ID,
};
use acp::{PersistentZanzibarStore, Relationship, ZanzibarStore};
use db::nac::NacConfig;
use db::txn::registry::DbTransactionRegistry;
use db::{NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use query::rest::{RestOperations, RestOperationsImpl};
use query::txn::TransactionRegistry;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::{CollectionSelector, IndexKind, IndexedFieldDescription, OrderedIndexDescription};
use serde_json::json;
use storage::corekv::Key;
use storage::RegolithStore;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const ALICE: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const BOB: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const CHARLIE: &str = "did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp";

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}

fn field(name: &str) -> IndexedFieldDescription {
    IndexedFieldDescription {
        name: name.to_owned(),
        descending: false,
    }
}

fn ordered_index() -> IndexKind {
    IndexKind::Ordered(OrderedIndexDescription { unique: false })
}

fn assert_refused<T, E>(result: Result<T, E>, expected_perm: &str)
where
    E: std::fmt::Display,
{
    let err = match result {
        Ok(_) => panic!("expected refusal naming {expected_perm}, but operation succeeded"),
        Err(err) => err.to_string(),
    };
    let expected = format!("not authorized to perform operation. Permission: {expected_perm}");
    assert!(
        err.contains(&expected),
        "expected refusal containing `{expected}`, got `{err}`"
    );
}

fn assert_gql_refused(response: &query::QueryResponse, expected_perm: &str) {
    assert!(
        response.has_errors(),
        "expected GraphQL refusal naming {expected_perm}, got data: {:?}",
        response.data
    );
    // A refusal is decided before the runner executes anything, so a response
    // that also carries rows is a partial answer, not a refusal
    // (`defra.acp.nac_collection_scope.isolation`).
    assert!(
        response.data.is_none(),
        "expected an error-only refusal naming {expected_perm}, got data: {:?}",
        response.data
    );
    let expected = format!("not authorized to perform operation. Permission: {expected_perm}");
    let combined: String = response
        .errors
        .iter()
        .map(|e| e.message.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    assert!(
        combined.contains(&expected),
        "expected GraphQL refusal containing `{expected}`, got `{combined}`"
    );
}

struct ScopedHarness {
    db: Arc<DB>,
    nac: Arc<NacManager>,
    registry: Arc<DbTransactionRegistry>,
    runner: Arc<QueryRunner>,
    rest: RestOperationsImpl,
    /// The store the node's DAC policies are held in.
    policy_store: Arc<PersistentZanzibarStore>,
}

async fn harness() -> ScopedHarness {
    harness_with(false).await
}

/// A harness whose `DacPolicies` read a store of their own, empty and apart
/// from the database's, when `split`: a policy read that is not made in the
/// binding's transaction finds nothing there.
async fn harness_with(split: bool) -> ScopedHarness {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let zstore = Arc::new(PersistentZanzibarStore::from_store(store));
    let nac = Arc::new(NacManager::new_bound(
        zstore.clone(),
        NacConfig::new().with_enabled(),
    ));
    nac.initialize(Some(&did(OWNER))).await.unwrap();
    db.set_nac_manager(nac.clone());

    let dac: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(zstore.clone()));
    db.set_document_acp(dac.clone());
    let dac_store = if split {
        Arc::new(PersistentZanzibarStore::from_store(Arc::new(
            RegolithStore::in_memory().unwrap(),
        )))
    } else {
        zstore.clone()
    };
    db.set_dac_policies(Arc::new(db::DacPolicies::local(dac_store)));

    let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
    let runner = Arc::new(
        QueryRunner::with_arc_registry_and_provider(
            db::LensedAutoCommitFetcher::new(db.clone()),
            db::DbCollectionProvider::new_arc(db.clone()),
            registry.clone(),
        )
        .with_mutator(Arc::new(db::AutoCommitMutator::new(db.clone())))
        .with_acp(dac),
    );
    let rest = RestOperationsImpl::new(runner.clone());

    ScopedHarness {
        db,
        nac,
        registry,
        runner,
        rest,
        policy_store: zstore,
    }
}

impl ScopedHarness {
    async fn grant_node(&self, target: &str, perm: NodePermission) {
        self.nac
            .add_permission_grant(&did(OWNER), &did(target), perm)
            .await
            .unwrap();
    }

    async fn revoke_node(&self, target: &str, perm: NodePermission) {
        self.nac
            .remove_permission_grant(&did(OWNER), &did(target), perm)
            .await
            .unwrap();
    }

    /// Seed `collection:<collection_id>#reader` directly in storage (the
    /// relationship endpoint itself is #3884).
    async fn seed_reader(&self, collection_id: &str, target: &str) {
        self.seed_relation(collection_id, COLLECTION_READER_RELATION, target)
            .await;
    }

    async fn seed_relation(&self, collection_id: &str, relation: &str, target: &str) {
        let txn = self.db.new_txn(false).await.unwrap();
        let zstore = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        let rel = Relationship::with_entity(
            COLLECTION_RESOURCE_NAME,
            collection_id,
            relation,
            did(target),
        );
        zstore
            .store_relationship(NODE_POLICY_ID, &rel)
            .await
            .unwrap();
        drop(zstore);
        txn.commit().await.unwrap();
    }

    async fn remove_reader(&self, collection_id: &str, target: &str) {
        let txn = self.db.new_txn(false).await.unwrap();
        let zstore = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        let rel = Relationship::with_entity(
            COLLECTION_RESOURCE_NAME,
            collection_id,
            COLLECTION_READER_RELATION,
            did(target),
        );
        zstore
            .delete_relationship(NODE_POLICY_ID, &rel)
            .await
            .unwrap();
        drop(zstore);
        txn.commit().await.unwrap();
    }

    /// Delete `collection:<collection_id>#owner` from storage, leaving the rest
    /// of the ownership graph alone (the collection's create writes it, and
    /// only `admin` revoke removes it).
    async fn remove_owner(&self, collection_id: &str, target: &str) {
        let txn = self.db.new_txn(false).await.unwrap();
        let zstore = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        let rel = Relationship::with_entity(
            COLLECTION_RESOURCE_NAME,
            collection_id,
            COLLECTION_OWNER_RELATION,
            did(target),
        );
        zstore
            .delete_relationship(NODE_POLICY_ID, &rel)
            .await
            .unwrap();
        drop(zstore);
        txn.commit().await.unwrap();
    }

    async fn gql(&self, actor: &str, query: &str) -> query::QueryResponse {
        let req = QueryRequest::new(query)
            .with_identity(Some(did(actor)))
            .with_context(acting(actor));
        self.runner.execute(req).await
    }

    async fn gql_in_txn(
        &self,
        actor: &str,
        txn_id: &query::txn::TransactionHandle,
        query: &str,
    ) -> query::QueryResponse {
        let req = QueryRequest::new(query)
            .with_identity(Some(did(actor)))
            .with_context(acting(actor));
        self.runner.execute_in_txn(req, txn_id).await
    }

    async fn begin_txn(&self, actor: &str, readonly: bool) -> query::txn::TransactionHandle {
        self.registry
            .begin_as(&acting(actor), readonly)
            .await
            .unwrap()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn owner_performs_all_schema_and_document_ops_autocommit_and_in_txn() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        // 1. Create collection holding ONLY `create-collection`.
        let added = h
            .db
            .add_collection(
                &acting(ALICE),
                "type AliceNotes { title: String, score: Int }",
            )
            .await
            .unwrap();
        let col_v1 = added[0].clone();
        let cid = col_v1.collection_id.clone();

        // 2. Collection lookups (by name, collection_id, version_id, has_collection).
        assert!(h
            .db
            .get_collection_by_name_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap()
            .is_some());
        assert!(h
            .db
            .has_collection_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap());
        assert_eq!(
            h.db
                .get_collections_as(
                    &acting(ALICE),
                    &CollectionSelector::with_names(vec!["AliceNotes".into()]),
                )
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            h.db
                .get_collections_as(
                    &acting(ALICE),
                    &CollectionSelector {
                        collection_id: Some(cid.clone()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            h.db
                .get_collections_as(
                    &acting(ALICE),
                    &CollectionSelector {
                        version_id: Some(col_v1.version_id.clone()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .len(),
            1
        );

        // 3. Document CRUD autocommit: create, query, aggregate, REST read, update, delete.
        let created = h
            .gql(
                ALICE,
                r#"mutation { create_AliceNotes(input: {title: "hello", score: 10}) { _docID title score } }"#,
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc_id = created.data.as_ref().unwrap()["create_AliceNotes"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        let queried = h.gql(ALICE, "{ AliceNotes { _docID title score } }").await;
        assert!(!queried.has_errors(), "{:?}", queried.errors);
        assert_eq!(
            queried.data.unwrap()["AliceNotes"].as_array().unwrap().len(),
            1
        );

        let counted = h.gql(ALICE, "{ COUNT(AliceNotes: {}) }").await;
        assert!(!counted.has_errors(), "{:?}", counted.errors);
        assert_eq!(counted.data.unwrap()["COUNT"], json!(1));

        let rest_doc = h
            .rest
            .get_document("AliceNotes", &doc_id, Some(&did(ALICE)))
            .await
            .unwrap();
        assert!(rest_doc.is_some());

        let updated = h
            .gql(
                ALICE,
                &format!(
                    r#"mutation {{ update_AliceNotes(docID: "{doc_id}", input: {{score: 20}}) {{ _docID score }} }}"#
                ),
            )
            .await;
        assert!(!updated.has_errors(), "{:?}", updated.errors);
        assert_eq!(updated.data.unwrap()["update_AliceNotes"][0]["score"], json!(20));

        // 4. Plain & encrypted indexes (autocommit).
        h.db.create_index_as(
            &acting(ALICE),
            "AliceNotes",
            Some("idx_title"),
            vec![field("title")],
            false,
            None,
            None,
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            h.db.list_indexes_as(&acting(ALICE), Some("AliceNotes"))
                .await
                .unwrap()
                .len(),
            1
        );
        h.db.drop_index_as(&acting(ALICE), "AliceNotes", "idx_title")
            .await
            .unwrap();

        h.db.add_encrypted_index_as(&acting(ALICE), "AliceNotes", "title")
            .await
            .unwrap();
        assert_eq!(
            h.db.encrypted_indexes_as(&acting(ALICE), "AliceNotes")
                .await
                .unwrap(),
            vec!["title".to_owned()]
        );
        h.db.delete_encrypted_index_as(&acting(ALICE), "AliceNotes", "title")
            .await
            .unwrap();

        // 5. Patch, set_active_collection_version, materialize, set_migration.
        let patch = r#"[{"op": "add", "path": "/AliceNotes/Fields/-", "value": {"Name": "tag", "Kind": 11}}]"#;
        h.db.patch_collection(&acting(ALICE), patch, None)
            .await
            .unwrap();
        let col_v2 = h
            .db
            .get_collection_by_name_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(col_v1.version_id, col_v2.version_id);

        h.db.set_active_collection_version_as(&acting(ALICE), &col_v1.version_id)
            .await
            .unwrap();
        h.db.set_active_collection_version_as(&acting(ALICE), &col_v2.version_id)
            .await
            .unwrap();

        let _ = h
            .db
            .materialize_collection_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap();

        let empty_lens = lens::LensConfig {
            source_collection_version_id: col_v1.version_id.clone(),
            destination_collection_version_id: col_v2.version_id.clone(),
            lenses: vec![],
        };
        h.db.set_migration_as(&acting(ALICE), empty_lens)
            .await
            .unwrap();

        // 6. Explicit transaction: doc CRUD + schema lookup + plain & encrypted index + patch.
        let tx = h.begin_txn(ALICE, false).await;
        let tx_created = h
            .gql_in_txn(
                ALICE,
                &tx,
                r#"mutation { create_AliceNotes(input: {title: "in-txn", score: 99}) { _docID } }"#,
            )
            .await;
        assert!(!tx_created.has_errors(), "{:?}", tx_created.errors);
        let tx_doc_id = tx_created.data.as_ref().unwrap()["create_AliceNotes"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let tx_read = h
            .gql_in_txn(ALICE, &tx, "{ AliceNotes { _docID title } }")
            .await;
        assert!(!tx_read.has_errors(), "{:?}", tx_read.errors);
        assert_eq!(
            tx_read.data.unwrap()["AliceNotes"].as_array().unwrap().len(),
            2
        );
        let tx_upd = h
            .gql_in_txn(
                ALICE,
                &tx,
                &format!(
                    r#"mutation {{ update_AliceNotes(docID: "{tx_doc_id}", input: {{score: 100}}) {{ score }} }}"#
                ),
            )
            .await;
        assert!(!tx_upd.has_errors(), "{:?}", tx_upd.errors);
        let tx_del = h
            .gql_in_txn(
                ALICE,
                &tx,
                &format!(r#"mutation {{ delete_AliceNotes(docID: "{tx_doc_id}") {{ _docID }} }}"#),
            )
            .await;
        assert!(!tx_del.has_errors(), "{:?}", tx_del.errors);

        h.registry
            .create_index_in_txn(
                &acting(ALICE),
                tx.as_str(),
                "AliceNotes",
                Some("idx_tx"),
                vec![field("score")],
                ordered_index(),
            )
            .await
            .unwrap();
        h.registry
            .indexes_in_txn(&acting(ALICE), tx.as_str(), "AliceNotes")
            .await
            .unwrap();
        h.registry
            .drop_index_in_txn(&acting(ALICE), tx.as_str(), "AliceNotes", "idx_tx")
            .await
            .unwrap();
        h.registry
            .add_encrypted_index_in_txn(&acting(ALICE), tx.as_str(), "AliceNotes", "title")
            .await
            .unwrap();
        h.registry
            .encrypted_indexes_in_txn(&acting(ALICE), tx.as_str(), "AliceNotes")
            .await
            .unwrap();
        h.registry
            .delete_encrypted_index_in_txn(&acting(ALICE), tx.as_str(), "AliceNotes", "title")
            .await
            .unwrap();
        h.registry
            .commit_as(&acting(ALICE), &tx)
            .await
            .unwrap();

        // 7. Prune history, purge, truncate, and delete own collection.
        h.db.prune_history_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap();
        let parsed_doc_id = document::DocID::from_string(&doc_id).unwrap();
        assert_eq!(
            h.db.purge_by_doc_ids_as(&acting(ALICE), "AliceNotes", &[parsed_doc_id])
                .await
                .unwrap(),
            1
        );
        h.db.truncate_collection_as(&acting(ALICE), "AliceNotes", None)
            .await
            .unwrap();
        h.db.delete_collections_as(&acting(ALICE), vec!["AliceNotes".into()], false)
            .await
            .unwrap();
        assert!(!h.db.has_collection("AliceNotes").unwrap());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn another_owner_is_isolated_across_schema_and_document_ops() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        let bob_added = h
            .db
            .add_collection(&acting(BOB), "type BobSecret { secret: String, code: Int }")
            .await
            .unwrap();
        let bob_v1 = bob_added[0].clone();
        // Patch BobSecret once so there is an inactive version too.
        h.db.patch_collection(
            &acting(BOB),
            r#"[{"op": "add", "path": "/BobSecret/Fields/-", "value": {"Name": "note", "Kind": 11}}]"#,
            None,
        )
        .await
        .unwrap();
        let bob_doc = h
            .gql(
                BOB,
                r#"mutation { create_BobSecret(input: {secret: "top", code: 7}) { _docID } }"#,
            )
            .await;
        assert!(!bob_doc.has_errors(), "{:?}", bob_doc.errors);
        let bob_doc_id = bob_doc.data.as_ref().unwrap()["create_BobSecret"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        // Alice owns AliceNotes (with a relation pointing to BobSecret so we
        // test relation select & relation filter isolation too!).
        h.db.add_collection(
            &acting(ALICE),
            "type AliceNotes { title: String, bob: BobSecret }",
        )
        .await
        .unwrap();
        let alice_doc = h
            .gql(
                ALICE,
                &format!(
                    r#"mutation {{ create_AliceNotes(input: {{title: "mine", _bobID: "{bob_doc_id}"}}) {{ _docID }} }}"#
                ),
            )
            .await;
        assert!(!alice_doc.has_errors(), "{:?}", alice_doc.errors);

        // Lookups on BobSecret & unfiltered listing -> refused.
        assert_refused(
            h.db.get_collection_by_name_as(&acting(ALICE), "BobSecret").await,
            "get-collection",
        );
        assert_refused(
            h.db.has_collection_as(&acting(ALICE), "BobSecret").await,
            "get-collection",
        );
        assert_refused(
            h.db.get_collections_as(
                &acting(ALICE),
                &CollectionSelector::with_names(vec!["BobSecret".into()]),
            )
            .await,
            "get-collection",
        );
        assert_refused(
            h.db.get_collections_as(
                &acting(ALICE),
                &CollectionSelector {
                    collection_id: Some(bob_v1.collection_id.clone()),
                    ..Default::default()
                },
            )
            .await,
            "get-collection",
        );
        assert_refused(
            h.db.get_collections_as(
                &acting(ALICE),
                &CollectionSelector {
                    version_id: Some(bob_v1.version_id.clone()),
                    ..Default::default()
                },
            )
            .await,
            "get-collection",
        );
        assert_refused(
            h.db.get_collections_as(&acting(ALICE), &CollectionSelector::all())
                .await,
            "get-collection",
        );

        // GraphQL reads on BobSecret (direct, multi-collection, aggregate,
        // nested relation select, relation filter, _join) -> refused.
        assert_gql_refused(&h.gql(ALICE, "{ BobSecret { secret } }").await, "get-collection");
        assert_gql_refused(
            &h.gql(ALICE, "{ AliceNotes { title } BobSecret { secret } }")
                .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(ALICE, "{ COUNT(BobSecret: {}) }").await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(ALICE, "{ AliceNotes { title bob { secret } } }").await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(
                ALICE,
                r#"{ AliceNotes(filter: { bob: { secret: { _eq: "top" } } }) { title } }"#,
            )
            .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(
                ALICE,
                r#"{ AliceNotes { title _join(collection: "BobSecret", on: {title: "secret"}) { secret } } }"#,
            )
            .await,
            "get-collection",
        );

        // REST reads on BobSecret -> refused.
        assert_refused(
            h.rest
                .get_document("BobSecret", &bob_doc_id, Some(&did(ALICE)))
                .await,
            "get-collection",
        );
        assert_refused(
            h.rest
                .get_collection_doc_ids("BobSecret", Some(&did(ALICE)))
                .await,
            "get-collection",
        );

        // GraphQL writes on BobSecret (autocommit) -> refused.
        assert_gql_refused(
            &h.gql(
                ALICE,
                r#"mutation { create_BobSecret(input: {secret: "x"}) { _docID } }"#,
            )
            .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(
                ALICE,
                &format!(
                    r#"mutation {{ update_BobSecret(docID: "{bob_doc_id}", input: {{secret: "pwn"}}) {{ _docID }} }}"#
                ),
            )
            .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(
                ALICE,
                &format!(r#"mutation {{ delete_BobSecret(docID: "{bob_doc_id}") {{ _docID }} }}"#),
            )
            .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(ALICE, "mutation { truncate_BobSecret }").await,
            "get-collection",
        );

        // Explicit transaction writes & reads & indexes & patches on BobSecret -> refused.
        let tx = h.begin_txn(ALICE, false).await;
        assert_gql_refused(
            &h.gql_in_txn(ALICE, &tx, "{ BobSecret { secret } }").await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql_in_txn(
                ALICE,
                &tx,
                r#"mutation { create_BobSecret(input: {secret: "tx"}) { _docID } }"#,
            )
            .await,
            "get-collection",
        );
        assert_refused(
            h.registry
                .patch_collection_in_txn_as(
                    &acting(ALICE),
                    tx.as_str(),
                    r#"[{"op": "add", "path": "/BobSecret/Fields/-", "value": {"Name": "leak", "Kind": 11}}]"#,
                    None,
                )
                .await,
            "patch-collection",
        );
        assert_refused(
            h.registry
                .create_index_in_txn(
                    &acting(ALICE),
                    tx.as_str(),
                    "BobSecret",
                    Some("idx_b"),
                    vec![field("secret")],
                    ordered_index(),
                )
                .await,
            "get-collection",
        );
        assert_refused(
            h.registry
                .add_encrypted_index_in_txn(&acting(ALICE), tx.as_str(), "BobSecret", "secret")
                .await,
            "get-collection",
        );
        assert_refused(
            h.registry
                .delete_collections_in_txn_as(
                    &acting(ALICE),
                    tx.as_str(),
                    vec!["AliceNotes".into(), "BobSecret".into()],
                    false,
                )
                .await,
            "patch-collection",
        );
        // The refused batch is all-or-nothing: Alice's own AliceNotes is still
        // selected by the same transaction, so it was not staged for deletion
        // (`defra.acp.nac_collection_scope.batches`).
        let alice_notes_in_txn = h
            .registry
            .select_collections_in_txn_as(
                &acting(ALICE),
                tx.as_str(),
                &CollectionSelector::with_names(vec!["AliceNotes".into()]),
            )
            .await
            .unwrap();
        assert_eq!(
            alice_notes_in_txn.len(),
            1,
            "a refused batch delete must leave AliceNotes in the transaction"
        );
        assert_eq!(alice_notes_in_txn[0].name, "AliceNotes");
        h.registry
            .discard_as(&acting(ALICE), &tx)
            .await
            .unwrap();

        // Schema ops on BobSecret (autocommit): patch, test/copy probe,
        // multi-collection patch, batch delete, set_active_version, indexes,
        // encrypted indexes, truncate, prune, purge, materialize -> all refused!
        assert_refused(
            h.db.patch_collection(
                &acting(ALICE),
                r#"[{"op": "add", "path": "/BobSecret/Fields/-", "value": {"Name": "x", "Kind": 11}}]"#,
                None,
            )
            .await,
            "patch-collection",
        );
        // Probing BobSecret with `test` or `copy` must be refused too!
        assert_refused(
            h.db.patch_collection(
                &acting(ALICE),
                r#"[{"op": "test", "path": "/BobSecret/Name", "value": "BobSecret"}]"#,
                None,
            )
            .await,
            "patch-collection",
        );
        assert_refused(
            h.db.patch_collection(
                &acting(ALICE),
                r#"[{"op": "copy", "from": "/BobSecret/Fields/1", "path": "/AliceNotes/Fields/-"}]"#,
                None,
            )
            .await,
            "patch-collection",
        );
        // Multi-collection patch touching AliceNotes (owned) + BobSecret (not owned)
        // must be refused whole and leave AliceNotes unchanged.
        let alice_before = h
            .db
            .get_collection_by_name_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap()
            .unwrap()
            .version_id;
        assert_refused(
            h.db.patch_collection(
                &acting(ALICE),
                r#"[
                    {"op": "add", "path": "/AliceNotes/Fields/-", "value": {"Name": "extra", "Kind": 11}},
                    {"op": "add", "path": "/BobSecret/Fields/-", "value": {"Name": "extra", "Kind": 11}}
                ]"#,
                None,
            )
            .await,
            "patch-collection",
        );
        let alice_after = h
            .db
            .get_collection_by_name_as(&acting(ALICE), "AliceNotes")
            .await
            .unwrap()
            .unwrap()
            .version_id;
        assert_eq!(alice_before, alice_after, "failed batch patch must change nothing");

        // Multi-collection delete touching AliceNotes + BobSecret must leave AliceNotes intact.
        assert_refused(
            h.db.delete_collections_as(
                &acting(ALICE),
                vec!["AliceNotes".into(), "BobSecret".into()],
                false,
            )
            .await,
            "patch-collection",
        );
        assert!(h.db.has_collection("AliceNotes").unwrap());

        assert_refused(
            h.db.delete_collection_as(&acting(ALICE), "BobSecret").await,
            "patch-collection",
        );
        assert_refused(
            h.db.set_active_collection_version_as(&acting(ALICE), &bob_v1.version_id)
                .await,
            "patch-collection",
        );
        assert_refused(
            h.db.create_index_as(
                &acting(ALICE),
                "BobSecret",
                Some("idx_b"),
                vec![field("secret")],
                false,
                None,
                None,
                true,
            )
            .await,
            "get-collection",
        );
        assert_refused(
            h.db.list_indexes_as(&acting(ALICE), Some("BobSecret")).await,
            "get-collection",
        );
        assert_refused(
            h.db.list_indexes_as(&acting(ALICE), None).await,
            "list-index",
        );
        assert_refused(
            h.db.drop_index_as(&acting(ALICE), "BobSecret", "idx_b").await,
            "get-collection",
        );
        assert_refused(
            h.db.add_encrypted_index_as(&acting(ALICE), "BobSecret", "secret")
                .await,
            "get-collection",
        );
        assert_refused(
            h.db.encrypted_indexes_as(&acting(ALICE), "BobSecret").await,
            "get-collection",
        );
        assert_refused(
            h.db.all_encrypted_indexes_as(&acting(ALICE)).await,
            "list-all-encrypted-index",
        );
        assert_refused(
            h.db.delete_encrypted_index_as(&acting(ALICE), "BobSecret", "secret")
                .await,
            "get-collection",
        );
        assert_refused(
            h.db.truncate_collection_as(&acting(ALICE), "BobSecret", None)
                .await,
            "get-collection",
        );
        assert_refused(
            h.db.prune_history_as(&acting(ALICE), "BobSecret").await,
            "get-collection",
        );
        let parsed_bob_doc = document::DocID::from_string(&bob_doc_id).unwrap();
        assert_refused(
            h.db.purge_by_doc_ids_as(&acting(ALICE), "BobSecret", &[parsed_bob_doc])
                .await,
            "get-collection",
        );
        assert_refused(
            h.db.materialize_collection_as(&acting(ALICE), "BobSecret")
                .await,
            "patch-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn owner_of_dac_policy_collection_does_not_bypass_dac() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        let added = h
            .db
            .add_collection(&acting(ALICE), "type Shared { title: String }")
            .await
            .unwrap();
        let col_v1 = added[0].clone();
        let cid = col_v1.collection_id.clone();

        let created = h
            .gql(
                ALICE,
                r#"mutation { create_Shared(input: {title: "readable"}) { _docID } }"#,
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc_id = created.data.as_ref().unwrap()["create_Shared"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        // Seed `collection:<cid>#reader` for Bob (who holds ZERO node grants).
        h.seed_reader(&cid, BOB).await;

        // Bob CAN look up Shared and read its documents (GraphQL, aggregate, REST, explicit txn).
        assert!(h
            .db
            .get_collection_by_name_as(&acting(BOB), "Shared")
            .await
            .unwrap()
            .is_some());
        assert!(h.db.has_collection_as(&acting(BOB), "Shared").await.unwrap());
        assert_eq!(
            h.db
                .get_collections_as(
                    &acting(BOB),
                    &CollectionSelector::with_names(vec!["Shared".into()]),
                )
                .await
                .unwrap()
                .len(),
            1
        );
        let queried = h.gql(BOB, "{ Shared { _docID title } }").await;
        assert!(!queried.has_errors(), "{:?}", queried.errors);
        assert_eq!(queried.data.unwrap()["Shared"][0]["title"], json!("readable"));

        let counted = h.gql(BOB, "{ COUNT(Shared: {}) }").await;
        assert!(!counted.has_errors(), "{:?}", counted.errors);
        assert_eq!(counted.data.unwrap()["COUNT"], json!(1));

        assert!(h
            .rest
            .get_document("Shared", &doc_id, Some(&did(BOB)))
            .await
            .unwrap()
            .is_some());
        assert_eq!(
            h.rest
                .get_collection_doc_ids("Shared", Some(&did(BOB)))
                .await
                .unwrap(),
            vec![doc_id.clone()]
        );

        let tx = h.begin_txn(BOB, false).await;
        let tx_read = h.gql_in_txn(BOB, &tx, "{ Shared { title } }").await;
        assert!(!tx_read.has_errors(), "{:?}", tx_read.errors);

        // Bob is REFUSED on every write / schema / index / migration / truncate / delete
        // naming the operation's OWN permission (NOT get-collection, since reader holds it).
        assert_gql_refused(
            &h.gql(BOB, r#"mutation { create_Shared(input: {title: "no"}) { _docID } }"#)
                .await,
            "update-document",
        );
        assert_gql_refused(
            &h.gql(
                BOB,
                &format!(
                    r#"mutation {{ update_Shared(docID: "{doc_id}", input: {{title: "no"}}) {{ _docID }} }}"#
                ),
            )
            .await,
            "update-document",
        );
        assert_gql_refused(
            &h.gql(
                BOB,
                &format!(r#"mutation {{ delete_Shared(docID: "{doc_id}") {{ _docID }} }}"#),
            )
            .await,
            "delete-document",
        );
        assert_gql_refused(
            &h.gql(BOB, "mutation { truncate_Shared }").await,
            "truncate-collection",
        );
        assert_gql_refused(
            &h.gql_in_txn(
                BOB,
                &tx,
                r#"mutation { create_Shared(input: {title: "no"}) { _docID } }"#,
            )
            .await,
            "update-document",
        );
        assert_gql_refused(
            &h.gql_in_txn(
                BOB,
                &tx,
                &format!(r#"mutation {{ delete_Shared(docID: "{doc_id}") {{ _docID }} }}"#),
            )
            .await,
            "delete-document",
        );
        assert_refused(
            h.registry
                .create_index_in_txn(
                    &acting(BOB),
                    tx.as_str(),
                    "Shared",
                    Some("idx"),
                    vec![field("title")],
                    ordered_index(),
                )
                .await,
            "new-index",
        );
        assert_refused(
            h.registry
                .indexes_in_txn(&acting(BOB), tx.as_str(), "Shared")
                .await,
            "list-index",
        );
        assert_refused(
            h.registry
                .all_indexes_in_txn(&acting(BOB), tx.as_str())
                .await,
            "list-index",
        );
        assert_refused(
            h.registry
                .drop_index_in_txn(&acting(BOB), tx.as_str(), "Shared", "idx")
                .await,
            "delete-index",
        );
        assert_refused(
            h.registry
                .add_encrypted_index_in_txn(&acting(BOB), tx.as_str(), "Shared", "title")
                .await,
            "new-encrypted-index",
        );
        assert_refused(
            h.registry
                .encrypted_indexes_in_txn(&acting(BOB), tx.as_str(), "Shared")
                .await,
            "list-encrypted-index",
        );
        assert_refused(
            h.registry
                .delete_encrypted_index_in_txn(&acting(BOB), tx.as_str(), "Shared", "title")
                .await,
            "delete-encrypted-index",
        );
        h.registry.discard_as(&acting(BOB), &tx).await.unwrap();

        assert_refused(
            h.db.patch_collection(
                &acting(BOB),
                r#"[{"op": "add", "path": "/Shared/Fields/-", "value": {"Name": "x", "Kind": 11}}]"#,
                None,
            )
            .await,
            "patch-collection",
        );
        assert_refused(
            h.db.delete_collection_as(&acting(BOB), "Shared").await,
            "patch-collection",
        );
        assert_refused(
            h.db.delete_collections_as(&acting(BOB), vec!["Shared".into()], false)
                .await,
            "patch-collection",
        );
        assert_refused(
            h.db.set_active_collection_version_as(&acting(BOB), &col_v1.version_id)
                .await,
            "patch-collection",
        );
        assert_refused(
            h.db.create_index_as(
                &acting(BOB),
                "Shared",
                Some("idx"),
                vec![field("title")],
                false,
                None,
                None,
                true,
            )
            .await,
            "new-index",
        );
        assert_refused(
            h.db.list_indexes_as(&acting(BOB), Some("Shared")).await,
            "list-index",
        );
        assert_refused(
            h.db.drop_index_as(&acting(BOB), "Shared", "idx").await,
            "delete-index",
        );
        assert_refused(
            h.db.add_encrypted_index_as(&acting(BOB), "Shared", "title")
                .await,
            "new-encrypted-index",
        );
        assert_refused(
            h.db.encrypted_indexes_as(&acting(BOB), "Shared").await,
            "list-encrypted-index",
        );
        assert_refused(
            h.db.delete_encrypted_index_as(&acting(BOB), "Shared", "title")
                .await,
            "delete-encrypted-index",
        );
        assert_refused(
            h.db.truncate_collection_as(&acting(BOB), "Shared", None).await,
            "truncate-collection",
        );
        assert_refused(
            h.db.prune_history_as(&acting(BOB), "Shared").await,
            "truncate-collection",
        );
        let parsed_id = document::DocID::from_string(&doc_id).unwrap();
        assert_refused(
            h.db.purge_by_doc_ids_as(&acting(BOB), "Shared", &[parsed_id])
                .await,
            "truncate-collection",
        );
        assert_refused(
            h.db.set_migration_as(
                &acting(BOB),
                lens::LensConfig {
                    source_collection_version_id: col_v1.version_id.clone(),
                    destination_collection_version_id: "unknown-dst".into(),
                    lenses: vec![],
                },
            )
            .await,
            "set-migration",
        );

        // Revoking `reader` immediately cuts off reads again (naming get-collection).
        h.remove_reader(&cid, BOB).await;
        assert_gql_refused(&h.gql(BOB, "{ Shared { title } }").await, "get-collection");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.delete")]
fn a_legacy_name_binding_is_recognized_and_refuses_the_activation() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // Alice owns one collection, Bob another; Bob patches his so he has a
        // second version of his own to activate.
        let mut alice = h
            .db
            .add_collection(&acting(ALICE), "type AliceOther { a: String }")
            .await
            .unwrap()
            .remove(0);
        let bob_v1 = h
            .db
            .add_collection(&acting(BOB), "type LegacyName { b: String }")
            .await
            .unwrap()
            .remove(0);
        h.db.patch_collection(
            &acting(BOB),
            r#"[{"op": "add", "path": "/LegacyName/Fields/-", "value": {"Name": "tag", "Kind": 11}}]"#,
            None,
        )
        .await
        .unwrap();
        let bob_v2 = h
            .db
            .get_collection_by_name_as(&acting(BOB), "LegacyName")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(bob_v1.version_id, bob_v2.version_id);

        // Rewrite `LegacyName`'s binding in the legacy form — the holder's
        // serialized schema — pointing it at Alice's collection, as a binding
        // written before it held a version ID did.
        alice.version_id = "legacy-alice-v1".into();
        let txn = h.db.new_txn(false).await.unwrap();
        let sys = txn.systemstore().unwrap();
        sys.set(
            &storage::keys::systemstore::CollectionNameKey::new("LegacyName").bytes(),
            &serde_json::to_vec(&alice).unwrap(),
        )
        .await
        .unwrap();
        sys.set(
            &storage::keys::systemstore::CollectionKey::new(&alice.version_id).bytes(),
            &serde_json::to_vec(&alice).unwrap(),
        )
        .await
        .unwrap();
        drop(sys);
        txn.commit().await.unwrap();

        // Activating Bob's version would replace the binding that belongs to
        // Alice's collection. It is refused (Alice's `patch-collection`) and
        // the binding still names Alice's collection.
        assert_refused(
            h.db.set_active_collection_version_as(&acting(BOB), &bob_v2.version_id)
                .await,
            "patch-collection",
        );
        let txn = h.db.new_txn(true).await.unwrap();
        let sys = txn.systemstore().unwrap();
        let binding = sys
            .get(
                &storage::keys::systemstore::CollectionNameKey::new("LegacyName").bytes(),
            )
            .await
            .unwrap()
            .expect("the binding is still there");
        drop(sys);
        txn.discard().unwrap();
        let binding: schema::CollectionVersion = serde_json::from_slice(&binding).unwrap();
        assert_eq!(binding.collection_id, alice.collection_id);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.set_migration")]
fn set_migration_checks_source_destination_and_placeholder_adoption() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;
        // Charlie holds ONLY node-wide `patch-collection`, NOT `set-migration`.
        h.grant_node(CHARLIE, NodePermission::CollectionPatch).await;

        let col_a =
            h.db.add_collection(&acting(ALICE), "type ColA { name: String }")
                .await
                .unwrap()[0]
                .clone();
        let col_b =
            h.db.add_collection(&acting(BOB), "type ColB { name: String }")
                .await
                .unwrap()[0]
                .clone();

        // Cross-collection migration refused on destination (Alice owns ColA, not ColB).
        assert_refused(
            h.db.set_migration_as(
                &acting(ALICE),
                lens::LensConfig {
                    source_collection_version_id: col_a.version_id.clone(),
                    destination_collection_version_id: col_b.version_id.clone(),
                    lenses: vec![],
                },
            )
            .await,
            "set-migration",
        );
        // Cross-collection migration refused on source (Alice does not own ColB).
        assert_refused(
            h.db.set_migration_as(
                &acting(ALICE),
                lens::LensConfig {
                    source_collection_version_id: col_b.version_id.clone(),
                    destination_collection_version_id: col_a.version_id.clone(),
                    lenses: vec![],
                },
            )
            .await,
            "set-migration",
        );
        // Unknown-to-unknown requires node-wide `set-migration`.
        assert_refused(
            h.db.set_migration_as(
                &acting(ALICE),
                lens::LensConfig {
                    source_collection_version_id: "unknown-src-1".into(),
                    destination_collection_version_id: "unknown-dst-1".into(),
                    lenses: vec![],
                },
            )
            .await,
            "set-migration",
        );
        // Owning the one known side does not carry the unknown side: the
        // unknown side needs `set-migration` node-wide (`...isolation`,
        // `...set_migration`), so Alice owning ColA is refused for an unknown
        // destination and for an unknown source alike.
        for (source, destination) in [
            (col_a.version_id.clone(), "unknown-dst-mixed".to_owned()),
            ("unknown-src-mixed".to_owned(), col_a.version_id.clone()),
        ] {
            assert_refused(
                h.db.set_migration_as(
                    &acting(ALICE),
                    lens::LensConfig {
                        source_collection_version_id: source,
                        destination_collection_version_id: destination,
                        lenses: vec![],
                    },
                )
                .await,
                "set-migration",
            );
        }

        // Compute the exact version ID that patching ColA with field `tag: String`
        // produces by doing it on a dry-run harness, then pre-registering a
        // placeholder for that destination version ID on the real harness.
        let patch =
            r#"[{"op": "add", "path": "/ColA/Fields/-", "value": {"Name": "tag", "Kind": 11}}]"#;
        let expected_v2_id = {
            let probe = harness().await;
            probe
                .db
                .add_collection(&acting(OWNER), "type ColA { name: String }")
                .await
                .unwrap();
            probe
                .db
                .patch_collection(&acting(OWNER), patch, None)
                .await
                .unwrap();
            probe
                .db
                .get_collection_by_name_as(&acting(OWNER), "ColA")
                .await
                .unwrap()
                .unwrap()
                .version_id
        };

        // Alice (owner of ColA) pre-registers a migration from ColA.v1 -> expected_v2_id
        // (destination unknown locally -> writes a placeholder!). The unknown
        // side fails closed onto the node arm, so she is granted
        // `set-migration` node-wide for it
        // (`defra.acp.nac_collection_scope.set_migration`).
        h.grant_node(ALICE, NodePermission::MigrationSet).await;
        h.db.set_migration_as(
            &acting(ALICE),
            lens::LensConfig {
                source_collection_version_id: col_a.version_id.clone(),
                destination_collection_version_id: expected_v2_id.clone(),
                lenses: vec![],
            },
        )
        .await
        .unwrap();

        // Charlie holds node-wide `patch-collection`, NOT `set-migration`:
        // trying to patch ColA into `expected_v2_id` would adopt the placeholder
        // lens onto ColA's edge, so it MUST be refused naming `set-migration`,
        // leaving ColA still at v1!
        assert_refused(
            h.db.patch_collection(&acting(CHARLIE), patch, None).await,
            "set-migration",
        );
        let still_v1 =
            h.db.get_collection_by_name_as(&acting(OWNER), "ColA")
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            still_v1.version_id, col_a.version_id,
            "refused placeholder adoption must write no version"
        );

        // Alice (owner of ColA, holding both patch-collection and set-migration on ColA)
        // succeeds and adopts the placeholder transform.
        h.db.patch_collection(&acting(ALICE), patch, None)
            .await
            .unwrap();
        let now_v2 =
            h.db.get_collection_by_name_as(&acting(ALICE), "ColA")
                .await
                .unwrap()
                .unwrap();
        assert_eq!(now_v2.version_id, expected_v2_id);
        assert!(
            now_v2
                .previous_version
                .as_ref()
                .and_then(|pv| pv.transform.as_ref())
                .is_some(),
            "placeholder lens should be adopted onto v2"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn revoking_admin_clears_ownership_and_refuses_former_owner() {
    workers::block_on(async {
        let h = harness().await;
        h.nac.add_admin(&did(OWNER), &did(ALICE)).await.unwrap();

        let added = h
            .db
            .add_collection(&acting(ALICE), "type AdminOwned { name: String }")
            .await
            .unwrap();
        let cid = added[0].collection_id.clone();

        // Alice can write & read while admin/owner.
        let res = h
            .gql(
                ALICE,
                r#"mutation { create_AdminOwned(input: {name: "ok"}) { _docID } }"#,
            )
            .await;
        assert!(!res.has_errors(), "{:?}", res.errors);

        // Revoking `admin` clears Alice's `owner` relation atomically.
        h.nac.remove_admin(&did(OWNER), &did(ALICE)).await.unwrap();

        assert_gql_refused(
            &h.gql(ALICE, "{ AdminOwned { name } }").await,
            "get-collection",
        );
        assert_refused(
            h.db.patch_collection(
                &acting(ALICE),
                r#"[{"op": "add", "path": "/AdminOwned/Fields/-", "value": {"Name": "x", "Kind": 11}}]"#,
                None,
            )
            .await,
            "patch-collection",
        );

        // Granting `reader` restores reads while keeping writes/patches refused.
        h.seed_reader(&cid, ALICE).await;
        let read = h.gql(ALICE, "{ AdminOwned { name } }").await;
        assert!(!read.has_errors(), "{:?}", read.errors);
        assert_gql_refused(
            &h.gql(
                ALICE,
                r#"mutation { create_AdminOwned(input: {name: "nope"}) { _docID } }"#,
            )
            .await,
            "update-document",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.node_grant")]
fn node_grant_works_across_owned_collections_and_revocation_takes_effect() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.db.add_collection(&acting(ALICE), "type OwnedByAlice { title: String }")
            .await
            .unwrap();

        // Charlie has no access initially.
        assert_gql_refused(
            &h.gql(CHARLIE, "{ OwnedByAlice { title } }").await,
            "get-collection",
        );

        // Grant Charlie node-wide `get-collection` + `update-document`.
        h.grant_node(CHARLIE, NodePermission::CollectionGet).await;
        h.grant_node(CHARLIE, NodePermission::DocumentUpdate).await;

        let created = h
            .gql(
                CHARLIE,
                r#"mutation { create_OwnedByAlice(input: {title: "via-node-grant"}) { _docID title } }"#,
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let tx = h.begin_txn(CHARLIE, false).await;
        let tx_read = h
            .gql_in_txn(CHARLIE, &tx, "{ OwnedByAlice { title } }")
            .await;
        assert!(!tx_read.has_errors(), "{:?}", tx_read.errors);
        // The node-wide `get-collection` returns the document Charlie created,
        // not merely the absence of an error
        // (`defra.acp.nac_collection_scope.node_grant`).
        assert_eq!(
            tx_read.data.as_ref().unwrap()["OwnedByAlice"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "node-wide get-collection must return the created document: {:?}",
            tx_read.data
        );
        assert_eq!(
            tx_read.data.as_ref().unwrap()["OwnedByAlice"][0]["title"],
            serde_json::json!("via-node-grant")
        );
        h.registry
            .commit_as(&acting(CHARLIE), &tx)
            .await
            .unwrap();

        // Revoking Charlie's node grant immediately refuses again.
        h.revoke_node(CHARLIE, NodePermission::DocumentUpdate).await;
        assert_gql_refused(
            &h.gql(
                CHARLIE,
                r#"mutation { create_OwnedByAlice(input: {title: "after-revoke"}) { _docID } }"#,
            )
            .await,
            "update-document",
        );
        h.revoke_node(CHARLIE, NodePermission::CollectionGet).await;
        assert_gql_refused(
            &h.gql(CHARLIE, "{ OwnedByAlice { title } }").await,
            "get-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.reader_permissions")]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn reader_holds_only_get_collection_and_document_reads() {
    workers::block_on(async {
        let h = harness().await;

        let policy_yaml = r#"
name: private_notes
description: Private notes policy
resources:
  - name: note
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"#;
        let policy_id = h
            .db
            .add_dac_policy_as(&acting(OWNER), policy_yaml)
            .await
            .unwrap();

        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.grant_node(CHARLIE, NodePermission::CollectionGet).await;
        h.grant_node(CHARLIE, NodePermission::DocumentRead).await;
        h.grant_node(CHARLIE, NodePermission::DocumentUpdate).await;

        let sdl = format!(
            r#"type PrivateNotes @policy(id: "{policy_id}", resource: "note") {{ title: String }}"#
        );
        h.db.add_collection(&acting(ALICE), &sdl).await.unwrap();

        // Charlie creates a private note (DAC owner = Charlie).
        let charlie_create = h
            .gql(
                CHARLIE,
                r#"mutation { create_PrivateNotes(input: {title: "charlie-secret"}) { _docID title } }"#,
            )
            .await;
        assert!(!charlie_create.has_errors(), "{:?}", charlie_create.errors);

        // Alice owns the collection (passes NAC) but does NOT hold `bypass-dac`:
        // DAC must still hide Charlie's private document.
        let alice_before = h.gql(ALICE, "{ PrivateNotes { title } }").await;
        assert!(!alice_before.has_errors(), "{:?}", alice_before.errors);
        assert_eq!(
            alice_before.data.as_ref().unwrap()["PrivateNotes"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "collection owner must not bypass DAC on another user's private document"
        );

        // Alice creates her own note and sees only hers.
        let alice_create = h
            .gql(
                ALICE,
                r#"mutation { create_PrivateNotes(input: {title: "alice-own"}) { _docID title } }"#,
            )
            .await;
        assert!(!alice_create.has_errors(), "{:?}", alice_create.errors);

        let alice_after = h.gql(ALICE, "{ PrivateNotes { title } }").await;
        assert!(!alice_after.has_errors(), "{:?}", alice_after.errors);
        let alice_titles: Vec<&str> = alice_after.data.as_ref().unwrap()["PrivateNotes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["title"].as_str().unwrap())
            .collect();
        assert_eq!(alice_titles, vec!["alice-own"]);

        // Node admin holds `bypass-dac` and sees both documents.
        let admin_read = h.gql(OWNER, "{ PrivateNotes { title } }").await;
        assert!(!admin_read.has_errors(), "{:?}", admin_read.errors);
        assert_eq!(
            admin_read.data.as_ref().unwrap()["PrivateNotes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.node_grant")]
fn node_grant_fast_path_skips_storage_reads_in_nac_manager() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use acp::nac::{NodeDecision, COLLECTION_OWNER_RELATION};
    use acp::{Policy, Subject};

    struct CountingStore {
        inner: PersistentZanzibarStore,
        scopes: AtomicUsize,
        reads: AtomicUsize,
    }

    impl CountingStore {
        fn new(store: Arc<RegolithStore>) -> Self {
            Self {
                inner: PersistentZanzibarStore::from_store(store),
                scopes: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
            }
        }

        fn reset(&self) {
            self.scopes.store(0, Ordering::SeqCst);
            self.reads.store(0, Ordering::SeqCst);
        }

        fn counts(&self) -> (usize, usize) {
            (
                self.scopes.load(Ordering::SeqCst),
                self.reads.load(Ordering::SeqCst),
            )
        }
    }

    #[async_trait::async_trait]
    impl ZanzibarStore for CountingStore {
        fn supports_transactions(&self) -> bool {
            self.inner.supports_transactions()
        }
        async fn begin_scope(
            &self,
            readonly: bool,
        ) -> zanzibar::Result<Option<Box<dyn zanzibar::store::ZanzibarScope>>> {
            self.scopes.fetch_add(1, Ordering::SeqCst);
            self.inner.begin_scope(readonly).await
        }
        async fn transact(
            &self,
            max_attempts: u32,
            attempt: zanzibar::store::ScopeAttempt,
        ) -> zanzibar::Result<Option<zanzibar::store::ScopeOutcome>> {
            self.scopes.fetch_add(1, Ordering::SeqCst);
            self.inner.transact(max_attempts, attempt).await
        }
        async fn store_policy(&self, policy: &Policy) -> zanzibar::Result<()> {
            self.inner.store_policy(policy).await
        }
        async fn replace_policy(&self, policy: &Policy) -> zanzibar::Result<bool> {
            self.inner.replace_policy(policy).await
        }
        async fn get_policy(&self, policy_id: &str) -> zanzibar::Result<Option<Policy>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.get_policy(policy_id).await
        }
        async fn delete_policy(&self, policy_id: &str) -> zanzibar::Result<bool> {
            self.inner.delete_policy(policy_id).await
        }
        async fn list_policies(&self) -> zanzibar::Result<Vec<Policy>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.list_policies().await
        }
        async fn next_policy_counter(&self) -> zanzibar::Result<u64> {
            self.inner.next_policy_counter().await
        }
        async fn store_relationship(
            &self,
            policy_id: &str,
            relationship: &Relationship,
        ) -> zanzibar::Result<()> {
            self.inner.store_relationship(policy_id, relationship).await
        }
        async fn delete_relationship(
            &self,
            policy_id: &str,
            relationship: &Relationship,
        ) -> zanzibar::Result<bool> {
            self.inner
                .delete_relationship(policy_id, relationship)
                .await
        }
        async fn has_relationship(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
            subject: &Subject,
        ) -> zanzibar::Result<bool> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner
                .has_relationship(policy_id, resource, object_id, relation, subject)
                .await
        }
        async fn get_relation_targets(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
        ) -> zanzibar::Result<Vec<zanzibar::ObjectRef>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner
                .get_relation_targets(policy_id, resource, object_id, relation)
                .await
        }
        async fn get_relation_subjects(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
        ) -> zanzibar::Result<Vec<Subject>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner
                .get_relation_subjects(policy_id, resource, object_id, relation)
                .await
        }
        async fn delete_object_relationships(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
        ) -> zanzibar::Result<()> {
            self.inner
                .delete_object_relationships(policy_id, resource, object_id)
                .await
        }
        async fn check_permission_direct(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
            subject: &Did,
        ) -> zanzibar::Result<bool> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner
                .check_permission_direct(policy_id, resource, object_id, relation, subject)
                .await
        }
    }

    workers::block_on(async {
        let regolith = Arc::new(RegolithStore::in_memory().unwrap());
        let store = Arc::new(CountingStore::new(regolith));
        let nac = NacManager::new_bound(store.clone(), NacConfig::new().with_enabled());
        nac.initialize(Some(&did(OWNER))).await.unwrap();
        nac.add_permission_grant(&did(OWNER), &did(CHARLIE), NodePermission::CollectionGet)
            .await
            .unwrap();
        nac.add_permission_grant(&did(OWNER), &did(CHARLIE), NodePermission::DocumentRead)
            .await
            .unwrap();
        assert!(
            nac.edge_generation() > 0,
            "edge snapshot must be published after NAC initialization and grants"
        );

        // Seed Alice as collection owner for `col-1`.
        store
            .store_relationship(
                NODE_POLICY_ID,
                &Relationship::with_entity(
                    COLLECTION_RESOURCE_NAME,
                    "col-1",
                    COLLECTION_OWNER_RELATION,
                    did(ALICE),
                ),
            )
            .await
            .unwrap();

        // Node-grant holder (Charlie) and Admin (OWNER) resolve purely from the
        // in-memory EdgeSnapshot with ZERO storage scopes and ZERO direct reads.
        store.reset();
        let admin_dec = nac
            .decide_collection(
                "col-1",
                &did(OWNER),
                &[NodePermission::CollectionGet, NodePermission::DocumentRead],
            )
            .await
            .unwrap();
        assert_eq!(admin_dec, NodeDecision::Granted);
        assert_eq!(
            store.counts(),
            (0, 0),
            "node admin must fast-path via EdgeSnapshot with zero storage scopes/reads"
        );

        let charlie_dec = nac
            .decide_collection(
                "col-1",
                &did(CHARLIE),
                &[NodePermission::CollectionGet, NodePermission::DocumentRead],
            )
            .await
            .unwrap();
        assert_eq!(charlie_dec, NodeDecision::Granted);
        assert_eq!(
            store.counts(),
            (0, 0),
            "node-grant holder must fast-path via EdgeSnapshot with zero storage scopes/reads"
        );

        // Collection owner (Alice) has no node grant, so evaluation opens
        // exactly ONE read scope against collection:<id> and grants.
        store.reset();
        let alice_dec = nac
            .decide_collection(
                "col-1",
                &did(ALICE),
                &[NodePermission::CollectionGet, NodePermission::DocumentRead],
            )
            .await
            .unwrap();
        assert_eq!(alice_dec, NodeDecision::Granted);
        assert_eq!(
            store.counts().0,
            1,
            "collection owner check must open exactly one read scope"
        );

        // Stranger (Bob) opens one read scope and is refused with the first missing permission.
        store.reset();
        let bob_dec = nac
            .decide_collection(
                "col-1",
                &did(BOB),
                &[NodePermission::CollectionGet, NodePermission::DocumentRead],
            )
            .await
            .unwrap();
        assert_eq!(
            bob_dec,
            NodeDecision::Refused(NodePermission::CollectionGet)
        );
        assert_eq!(store.counts().0, 1);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn nested_aggregate_relation_order_and_version_reactivation_are_guarded() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // 1. Relation ordering and sole nested aggregates must authorize both
        //    the enclosing collection AND the related collection.
        h.db.add_collection(&acting(BOB), "type BobAuthor { secret: String }")
            .await
            .unwrap();
        h.db.add_collection(
            &acting(ALICE),
            "type AliceBook { title: String, author: BobAuthor }",
        )
        .await
        .unwrap();
        h.db.add_collection(
            &acting(ALICE),
            "type AliceChild { name: String, parent: AliceParent } type AliceParent { label: String, children: [AliceChild] }",
        )
        .await
        .unwrap();

        // Alice owns AliceBook, NOT BobAuthor:
        // - ordering by BobAuthor.secret -> refused
        // - sole nested aggregate over BobAuthor -> refused
        assert_gql_refused(
            &h.gql(
                ALICE,
                "{ AliceBook(order: { author: { secret: ASC } }) { title } }",
            )
            .await,
            "get-collection",
        );
        assert_gql_refused(
            &h.gql(ALICE, "{ AliceBook { COUNT(author: {}) } }").await,
            "get-collection",
        );

        // Stranger Charlie owns neither AliceParent nor AliceChild, even if
        // querying a sole nested aggregate over children -> refused.
        assert_gql_refused(
            &h.gql(CHARLIE, "{ AliceParent { COUNT(children: {}) } }")
                .await,
            "get-collection",
        );
        // Alice owns both AliceParent and AliceChild -> sole nested aggregate succeeds!
        let ok_agg = h
            .gql(ALICE, "{ AliceParent { COUNT(children: {}) } }")
            .await;
        assert!(!ok_agg.has_errors(), "{:?}", ok_agg.errors);

        // 2. Reactivating a deactivated version cannot hijack another owner's
        //    collection that now holds the freed name.
        let alice_shared = h
            .db
            .add_collection(&acting(ALICE), "type Contested { a: String }")
            .await
            .unwrap()
            .remove(0);
        // Deactivate Alice's collection via patch so the name `Contested` is freed.
        h.db.patch_collection(
            &acting(ALICE),
            r#"[{"op": "replace", "path": "/Contested/IsActive", "value": false}]"#,
            None,
        )
        .await
        .unwrap();
        // Bob creates a distinct collection under the freed name `Contested`.
        let bob_shared = h
            .db
            .add_collection(&acting(BOB), "type Contested { b: String }")
            .await
            .unwrap()
            .remove(0);
        assert_ne!(alice_shared.collection_id, bob_shared.collection_id);

        // Alice tries to reactivate her old version -> MUST be refused with
        // `patch-collection`, leaving Bob's active collection untouched!
        assert_refused(
            h.db.set_active_collection_version_as(&acting(ALICE), &alice_shared.version_id)
                .await,
            "patch-collection",
        );
        let active = h
            .db
            .get_collection_by_name_as(&acting(BOB), "Contested")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            active.collection_id, bob_shared.collection_id,
            "Bob's Contested binding must not be hijacked by Alice's reactivation"
        );

        // 3. Circular collection-set schemas (`SelfRef`): a reader granted ONLY
        //    CycleA cannot read CycleB through the circular `peer` relation.
        let cycle = h
            .db
            .add_collection(
                &acting(OWNER),
                "type CycleA { label: String, peer: CycleB @primary } type CycleB { secret: String, back: CycleA }",
            )
            .await
            .unwrap();
        let cycle_a = cycle.iter().find(|c| c.name == "CycleA").unwrap();
        h.seed_reader(&cycle_a.collection_id, CHARLIE).await;

        let charlie_a = h.gql(CHARLIE, "{ CycleA { label } }").await;
        assert!(!charlie_a.has_errors(), "{:?}", charlie_a.errors);
        assert_gql_refused(
            &h.gql(CHARLIE, "{ CycleA { label peer { secret } } }").await,
            "get-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn selector_precedence_and_inactive_same_name_authorization() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // Alice creates `SharedName` and deactivates it so the name is free.
        let alice_col =
            h.db.add_collection(&acting(ALICE), "type SharedName { a: String }")
                .await
                .unwrap()
                .remove(0);
        h.db.patch_collection(
            &acting(ALICE),
            r#"[{"op": "replace", "path": "/SharedName/IsActive", "value": false}]"#,
            None,
        )
        .await
        .unwrap();

        // Bob creates active `SharedName` (distinct collection_id) and `BobBooks`.
        let bob_col =
            h.db.add_collection(&acting(BOB), "type SharedName { b: String }")
                .await
                .unwrap()
                .remove(0);
        assert_ne!(alice_col.collection_id, bob_col.collection_id);
        let bob_books =
            h.db.add_collection(&acting(BOB), "type BobBooks { title: String }")
                .await
                .unwrap()
                .remove(0);

        // Bob owns active `SharedName` but NOT Alice's inactive `SharedName`.
        // Selecting `names=["SharedName"]` with `get_inactive=true` would match
        // both collections, so Bob MUST be refused both outside and inside an
        // explicit transaction.
        let inactive_selector = schema::CollectionSelector {
            names: Some(vec!["SharedName".to_string()]),
            get_inactive: true,
            ..Default::default()
        };
        assert_refused(
            h.db.get_collections_as(&acting(BOB), &inactive_selector)
                .await,
            "get-collection",
        );
        let txn_id = h.begin_txn(BOB, true).await;
        assert_refused(
            h.registry
                .select_collections_in_txn_as(&acting(BOB), &txn_id, &inactive_selector)
                .await,
            "get-collection",
        );
        h.registry.discard_as(&acting(BOB), &txn_id).await.unwrap();

        // Narrowing by Bob's own collection_id excludes Alice's inactive version,
        // so Bob succeeds and receives only his own collection.
        let narrowed_selector = schema::CollectionSelector {
            names: Some(vec!["SharedName".to_string()]),
            collection_id: Some(bob_col.collection_id.clone()),
            get_inactive: true,
            ..Default::default()
        };
        let bob_only =
            h.db.get_collections_as(&acting(BOB), &narrowed_selector)
                .await
                .unwrap();
        assert_eq!(bob_only.len(), 1);
        assert_eq!(bob_only[0].collection_id, bob_col.collection_id);

        // Selector precedence: when `names` is set and `get_inactive=false`,
        // `CollectionSelector` ignores `collection_id`. Alice (owning `AliceOnly`
        // but NOT `BobBooks`) must succeed both outside and inside a txn.
        let alice_only =
            h.db.add_collection(&acting(ALICE), "type AliceOnly { x: String }")
                .await
                .unwrap()
                .remove(0);
        let precedence_selector = schema::CollectionSelector {
            names: Some(vec!["AliceOnly".to_string()]),
            collection_id: Some(bob_books.collection_id.clone()),
            get_inactive: false,
            ..Default::default()
        };
        let got =
            h.db.get_collections_as(&acting(ALICE), &precedence_selector)
                .await
                .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].collection_id, alice_only.collection_id);

        let txn_id = h.begin_txn(ALICE, true).await;
        let got_txn = h
            .registry
            .select_collections_in_txn_as(&acting(ALICE), &txn_id, &precedence_selector)
            .await
            .unwrap();
        assert_eq!(got_txn.len(), 1);
        assert_eq!(got_txn[0].collection_id, alice_only.collection_id);
        h.registry
            .discard_as(&acting(ALICE), &txn_id)
            .await
            .unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn single_version_delete_with_also_deleting_preserves_surviving_relations() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        let v1 =
            h.db.add_collection(&acting(ALICE), "type MultiVer { name: String }")
                .await
                .unwrap()
                .remove(0);
        h.db.patch_collection(
            &acting(ALICE),
            r#"[{"op":"add","path":"/MultiVer/Fields/-","value":{"Name":"note","Kind":11}}]"#,
            None,
        )
        .await
        .unwrap();
        let v2 =
            h.db.get_collection_by_name_as(&acting(ALICE), "MultiVer")
                .await
                .unwrap()
                .unwrap();
        assert_ne!(v1.version_id, v2.version_id);

        // Single-version delete of v2 passing surviving v1 in `also_deleting`
        // only removes v2; v1 survives, so Alice's owner relation must remain.
        h.db.delete_collection_version_as(
            &acting(ALICE),
            &v2.version_id,
            std::slice::from_ref(&v1.version_id),
        )
        .await
        .unwrap();

        let remaining =
            h.db.get_collections_as(
                &acting(ALICE),
                &schema::CollectionSelector {
                    version_id: Some(v1.version_id.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].version_id, v1.version_id);

        // Alice still owns MultiVer and can delete its final version.
        h.db.delete_collection_version_as(&acting(ALICE), &v1.version_id, &[])
            .await
            .unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn patch_automatic_one_to_one_index_requires_authority_on_target_collection() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // Alice creates TargetA; Bob creates PrimaryB with an unpaired primary
        // relation targeting TargetA (so PrimaryB has no unique index yet).
        h.db.add_collection(&acting(ALICE), "type TargetA { title: String }")
            .await
            .unwrap();
        let primary_b = h
            .db
            .add_collection(
                &acting(BOB),
                r#"type PrimaryB { name: String, a: TargetA @primary @relation(name: "ab_link") }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let initial_indexes = primary_b.indexes.len();

        // Alice patches TargetA to add the opposite scalar secondary relation to
        // PrimaryB. That would implicitly create a unique index on Bob's PrimaryB,
        // so Alice (without patch-collection on PrimaryB) MUST be refused.
        let patch = format!(
            r#"[{{"op":"add","path":"/TargetA/Fields/-","value":{{"Name":"b","Kind":{{"CollectionID":"{}","Array":false}},"RelationName":"ab_link","IsPrimary":false}}}}]"#,
            primary_b.collection_id
        );
        assert_refused(
            h.db.patch_collection(&acting(ALICE), &patch, None).await,
            "patch-collection",
        );

        let b_after_refusal = h
            .db
            .get_collection_by_name_as(&acting(BOB), "PrimaryB")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            b_after_refusal.indexes.len(),
            initial_indexes,
            "refused cross-collection relation patch must not add an index to PrimaryB"
        );

        // A caller with node-wide authority succeeds and creates the unique index.
        h.db.patch_collection(&acting(OWNER), &patch, None)
            .await
            .unwrap();
        let b_after_owner = h
            .db
            .get_collection_by_name_as(&acting(BOB), "PrimaryB")
            .await
            .unwrap()
            .unwrap();
        assert!(
            b_after_owner.indexes.iter().any(|idx| idx.unique),
            "authorized patch should create the automatic unique index on PrimaryB"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.set_migration")]
fn patch_with_inline_lens_requires_set_migration() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(CHARLIE, NodePermission::CollectionPatch).await;

        let v1 =
            h.db.add_collection(&acting(ALICE), "type InlineLensCol { name: String }")
                .await
                .unwrap()
                .remove(0);

        let patch =
            r#"[{"op":"add","path":"/InlineLensCol/Fields/-","value":{"Name":"note","Kind":11}}]"#;
        let inline_migration = lens::LensConfig {
            source_collection_version_id: String::new(),
            destination_collection_version_id: String::new(),
            lenses: vec![],
        };

        // Charlie holds ONLY node-wide `patch-collection`, NOT `set-migration`:
        // attaching an inline lens must be refused naming `set-migration`.
        assert_refused(
            h.db.patch_collection(&acting(CHARLIE), patch, Some(inline_migration.clone()))
                .await,
            "set-migration",
        );
        let still_v1 =
            h.db.get_collection_by_name_as(&acting(ALICE), "InlineLensCol")
                .await
                .unwrap()
                .unwrap();
        assert_eq!(still_v1.version_id, v1.version_id);

        // Alice (owner of InlineLensCol) holds both patch-collection and
        // set-migration on her collection, so the inline lens patch succeeds.
        h.db.patch_collection(&acting(ALICE), patch, Some(inline_migration))
            .await
            .unwrap();
        let now_v2 =
            h.db.get_collection_by_name_as(&acting(ALICE), "InlineLensCol")
                .await
                .unwrap()
                .unwrap();
        assert_ne!(now_v2.version_id, v1.version_id);
        assert!(now_v2
            .previous_version
            .as_ref()
            .and_then(|pv| pv.transform.as_ref())
            .is_some());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn circular_self_ref_pairs_sharing_relation_name_stay_isolated() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // Two separate circular collection-set pairs reusing the same relation name.
        h.db.add_collection(
            &acting(ALICE),
            r#"
            type Pair1A { label: String, partner: Pair1B @primary @relation(name: "shared_cycle") }
            type Pair1B { secret: String, back: Pair1A @relation(name: "shared_cycle") }
            "#,
        )
        .await
        .unwrap();
        h.db.add_collection(
            &acting(BOB),
            r#"
            type Pair2A { label: String, partner: Pair2B @primary @relation(name: "shared_cycle") }
            type Pair2B { secret: String, back: Pair2A @relation(name: "shared_cycle") }
            "#,
        )
        .await
        .unwrap();

        let b1 = h
            .gql(
                ALICE,
                r#"mutation { create_Pair1B(input: {secret: "alice-secret"}) { _docID } }"#,
            )
            .await;
        assert!(!b1.has_errors(), "{:?}", b1.errors);
        let b1_id = b1.data.as_ref().unwrap()["create_Pair1B"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let a1 = h
            .gql(
                ALICE,
                &format!(
                    r#"mutation {{ create_Pair1A(input: {{label: "a1", _partnerID: "{b1_id}"}}) {{ _docID }} }}"#
                ),
            )
            .await;
        assert!(!a1.has_errors(), "{:?}", a1.errors);

        let b2 = h
            .gql(
                BOB,
                r#"mutation { create_Pair2B(input: {secret: "bob-secret"}) { _docID } }"#,
            )
            .await;
        assert!(!b2.has_errors(), "{:?}", b2.errors);
        let b2_id = b2.data.as_ref().unwrap()["create_Pair2B"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let a2 = h
            .gql(
                BOB,
                &format!(
                    r#"mutation {{ create_Pair2A(input: {{label: "a2", _partnerID: "{b2_id}"}}) {{ _docID }} }}"#
                ),
            )
            .await;
        assert!(!a2.has_errors(), "{:?}", a2.errors);

        // Alice joins Pair1A -> partner: planner and NAC must both resolve to
        // Pair1B (via collection_set_id + relative_id), never Bob's Pair2B.
        let res = h
            .gql(ALICE, "{ Pair1A { label partner { secret } } }")
            .await;
        assert!(!res.has_errors(), "{:?}", res.errors);
        assert_eq!(
            res.data.as_ref().unwrap()["Pair1A"][0]["partner"]["secret"],
            serde_json::json!("alice-secret")
        );

        // Bob joins Pair2A -> partner: resolves to Pair2B, never Alice's Pair1B.
        let res_bob = h
            .gql(BOB, "{ Pair2A { label partner { secret } } }")
            .await;
        assert!(!res_bob.has_errors(), "{:?}", res_bob.errors);
        assert_eq!(
            res_bob.data.as_ref().unwrap()["Pair2A"][0]["partner"]["secret"],
            serde_json::json!("bob-secret")
        );

        // Charlie granted reader on Pair1A only is refused on the join to Pair1B.
        let pair1_a = h
            .db
            .get_collection_by_name_as(&acting(ALICE), "Pair1A")
            .await
            .unwrap()
            .unwrap();
        h.seed_reader(&pair1_a.collection_id, CHARLIE).await;
        assert_gql_refused(
            &h.gql(CHARLIE, "{ Pair1A { label partner { secret } } }").await,
            "get-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn inactive_listing_targets_a_placeholders_real_collection() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        let col_a =
            h.db.add_collection(&acting(ALICE), "type AlicePlaceholder { a: String }")
                .await
                .unwrap()
                .remove(0);

        // The node owner registers a migration from Alice's version to a
        // version no build has produced yet. That writes a destination
        // placeholder whose `collection_id` is Alice's: it belongs to her
        // collection (`defra.acp.nac_collection_scope.isolation`).
        h.db.set_migration_as(
            &acting(OWNER),
            lens::LensConfig {
                source_collection_version_id: col_a.version_id.clone(),
                destination_collection_version_id: "unknown-destination-version".into(),
                lenses: vec![],
            },
        )
        .await
        .unwrap();

        // Alice owns the placeholder's collection, so an unfiltered inactive
        // listing is hers to read: the placeholder must not cost her the node
        // arm. Before placeholders were targeted at their collection she was
        // refused naming `get-collection`.
        let listed =
            h.db.get_collections_as(
                &acting(ALICE),
                &schema::CollectionSelector {
                    get_inactive: true,
                    ..Default::default()
                },
            )
            .await
            .expect("an owner may list the inactive versions of its own collection");
        assert!(
            listed
                .iter()
                .any(|v| v.is_placeholder && v.collection_id == col_a.collection_id),
            "the owner's inactive listing includes its collection's placeholder: {listed:?}"
        );

        // A stranger with no node grant is still refused the same listing.
        assert_refused(
            h.db.get_collections_as(
                &acting(CHARLIE),
                &schema::CollectionSelector {
                    get_inactive: true,
                    ..Default::default()
                },
            )
            .await,
            "get-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn explicit_delete_resolves_migration_placeholders_only_to_real_collections() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        let alice = acting(ALICE);
        let created =
            h.db.add_collection(&alice, "type Owned { value: String }")
                .await
                .unwrap();
        for (source, destination) in [
            (created[0].version_id.as_str(), "owned-destination"),
            (created[0].version_id.as_str(), "direct-destination"),
            ("orphan-source", "orphan-destination"),
        ] {
            h.db.set_migration_as(
                &acting(OWNER),
                lens::LensConfig {
                    source_collection_version_id: source.into(),
                    destination_collection_version_id: destination.into(),
                    lenses: vec![],
                },
            )
            .await
            .unwrap();
        }
        // Even a tuple on the orphan sentinel cannot confer collection authority.
        h.seed_relation(
            schema::ORPHAN_COLLECTION_ID,
            COLLECTION_OWNER_RELATION,
            ALICE,
        )
        .await;
        let tx = h.begin_txn(ALICE, false).await;
        assert_refused(
            h.registry
                .delete_collections_in_txn_as(
                    &alice,
                    tx.as_str(),
                    vec!["orphan-destination".into()],
                    false,
                )
                .await,
            "patch-collection",
        );
        h.registry
            .delete_collections_in_txn_as(
                &alice,
                tx.as_str(),
                vec!["direct-destination".into()],
                false,
            )
            .await
            .unwrap();
        h.registry
            .delete_collections_in_txn_as(&alice, tx.as_str(), vec!["Owned".into()], false)
            .await
            .unwrap();
        h.registry.commit_as(&alice, &tx).await.unwrap();
        let versions =
            h.db.get_collections_as(
                &acting(OWNER),
                &schema::CollectionSelector {
                    get_inactive: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(versions
            .iter()
            .all(|v| v.collection_id != created[0].collection_id));
        assert!(versions
            .iter()
            .any(|v| v.version_id == "orphan-destination"));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn batch_version_delete_authorizes_expanded_chunk_versions() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        // Alice creates a parent whose `@chunk` field synthesizes a chunk
        // collection of its own, owned by her like the parent.
        let parent =
            h.db.add_collection(
                &acting(ALICE),
                r#"type AliceChunked {
                     title: String
                     body: String @chunk(maxChars: 64)
                   }"#,
            )
            .await
            .unwrap();
        let chunk_collection_id = parent
            .iter()
            .find(|v| v.name == "AliceChunked__body_chunk")
            .expect("the @chunk field synthesizes its chunk collection")
            .collection_id
            .clone();

        // Take Alice's ownership of the chunk collection only: ownership is per
        // collection ID, so the parent stays hers while the chunk collection's
        // `patch-collection` is not.
        h.remove_owner(&chunk_collection_id, ALICE).await;

        // Deleting the parent by name expands to its chunk versions
        // (`chunk_versions_to_add`). The whole set is authorized before
        // anything is deleted, so the request is refused and both collections
        // survive (`defra.acp.nac_collection_scope.batches`).
        assert_refused(
            h.db.delete_collections_as(&acting(ALICE), vec!["AliceChunked".to_string()], false)
                .await,
            "patch-collection",
        );
        let chunk_still_there =
            h.db.get_collection_by_name_as(&acting(OWNER), "AliceChunked__body_chunk")
                .await
                .unwrap();
        assert!(
            chunk_still_there.is_some(),
            "a refused batch delete must not remove the chunk collection"
        );
        let parent_still_there =
            h.db.get_collection_by_name_as(&acting(ALICE), "AliceChunked")
                .await
                .unwrap();
        assert!(
            parent_still_there.is_some(),
            "a refused batch delete must not remove the parent collection"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn embedding_switch_checks_the_parent_collection_not_only_the_chunk_collection() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        // Alice creates a parent whose `@chunk` field synthesizes a chunk
        // collection she owns like the parent.
        let created = h
            .db
            .add_collection(
                &acting(ALICE),
                r#"type AliceSwitch {
                     title: String
                     body: String @chunk(maxChars: 64)
                     body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "http://127.0.0.1:1")
                   }"#,
            )
            .await
            .unwrap();
        let chunk_collection_id = created
            .iter()
            .find(|v| v.name == "AliceSwitch__body_chunk")
            .expect("the @chunk field synthesizes its chunk collection")
            .collection_id
            .clone();

        // Take Alice's ownership of the PARENT only: she still owns the chunk
        // collection the patch names, so the patch's own gate passes and only
        // the embedding switch's parent check stands between her and it.
        let parent_collection_id = created
            .iter()
            .find(|v| v.name == "AliceSwitch")
            .unwrap()
            .collection_id
            .clone();
        h.remove_owner(&parent_collection_id, ALICE).await;

        // Switching the chunk collection's embedding reads every chunk of the
        // parent and re-embeds it, so it needs `patch-collection` and
        // `read-document` on the parent, not only on the chunk collection
        // (`authorize_embedding_switch`).
        let patch = r#"[{"op":"replace","path":"/AliceSwitch__body_chunk/VectorEmbeddings/0/Model","value":"m2"}]"#;
        assert_refused(
            h.db.patch_collection(&acting(ALICE), patch, None).await,
            "patch-collection",
        );

        // The chunk collection still carries its original embedding model, so
        // the refused switch left it untouched rather than publishing `m2`
        // under the same collection ID.
        let chunk_still = h
            .db
            .get_collection_by_name_as(&acting(OWNER), "AliceSwitch__body_chunk")
            .await
            .unwrap()
            .expect("a refused embedding switch must not remove the chunk collection");
        assert_eq!(
            &chunk_still.collection_id, &chunk_collection_id,
            "the chunk collection is untouched by the refusal"
        );
        assert_eq!(
            chunk_still
                .vector_embeddings
                .first()
                .map(|embedding| embedding.model.as_str()),
            Some("m1"),
            "a refused switch must not publish the new model"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn single_name_delete_authorizes_generated_chunk_collections() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        let created =
            h.db.add_collection(
                &acting(ALICE),
                r#"type AliceNamedChunked {
                     title: String
                     body: String @chunk(maxChars: 64)
                   }"#,
            )
            .await
            .unwrap();
        let chunk_collection_id = created
            .iter()
            .find(|v| v.name == "AliceNamedChunked__body_chunk")
            .expect("the @chunk field synthesizes its chunk collection")
            .collection_id
            .clone();
        h.remove_owner(&chunk_collection_id, ALICE).await;

        // `DELETE ...?name=` deletes the parent and its chunk collections, so
        // both are authorized before either is deleted: a caller that may
        // patch the parent but not its chunk collection is refused and both
        // survive (`defra.acp.nac_collection_scope.batches`).
        assert_refused(
            h.db.delete_collection_as(&acting(ALICE), "AliceNamedChunked")
                .await,
            "patch-collection",
        );
        let parent =
            h.db.get_collection_by_name_as(&acting(OWNER), "AliceNamedChunked")
                .await
                .unwrap();
        assert!(
            parent.is_some(),
            "a refused delete must not remove the parent collection"
        );
        let chunk =
            h.db.get_collection_by_name_as(&acting(OWNER), "AliceNamedChunked__body_chunk")
                .await
                .unwrap();
        assert!(
            chunk.is_some(),
            "a refused delete must not remove the chunk collection"
        );

        // A replicated parent may arrive before its generated collection.
        let txn = h.db.new_txn(false).await.unwrap();
        let sys = txn.systemstore().unwrap();
        let name = "AliceNamedChunked__body_chunk";
        sys.delete(&storage::keys::systemstore::CollectionNameKey::new(name).bytes())
            .await
            .unwrap();
        sys.delete(
            &storage::keys::systemstore::CollectionKey::new(&chunk.unwrap().version_id).bytes(),
        )
        .await
        .unwrap();
        drop(sys);
        txn.commit().await.unwrap();
        h.db.delete_collection_as(&acting(ALICE), "AliceNamedChunked")
            .await
            .unwrap();
        assert!(h
            .db
            .get_collection_by_name_as(&acting(OWNER), "AliceNamedChunked")
            .await
            .unwrap()
            .is_none());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_direct_placeholder_lookup_is_checked_on_its_own_collection() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        // Alice's collection, plus a migration to a version no build has
        // produced: the destination placeholder belongs to her collection, the
        // only case where a placeholder has a collection arm.
        let created =
            h.db.add_collection(&acting(ALICE), "type AliceLookedUp { name: String }")
                .await
                .unwrap();
        let version = created.first().unwrap().clone();
        h.db.set_migration_as(
            &acting(OWNER),
            lens::LensConfig {
                source_collection_version_id: version.version_id.clone(),
                destination_collection_version_id: "alice-unknown-destination".into(),
                lenses: vec![],
            },
        )
        .await
        .unwrap();
        let placeholder =
            h.db.get_collections_as(
                &acting(OWNER),
                &schema::CollectionSelector {
                    version_id: Some("alice-unknown-destination".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            placeholder.iter().all(|v| v.is_placeholder),
            "the migration wrote the destination placeholder this test needs"
        );

        // An owner retrieves its own version by ID: the lookup is checked on
        // that version's collection, not on the node arm, so a collection-only
        // owner is allowed.
        let found =
            h.db.get_collections_as(
                &acting(ALICE),
                &schema::CollectionSelector {
                    version_id: Some(version.version_id.clone()),
                    ..Default::default()
                },
            )
            .await;
        assert!(
            found.is_ok(),
            "an owner may retrieve its own version by ID: {:?}",
            found.err()
        );

        // A stranger asking for the same version is refused, so the check is
        // load-bearing rather than skipped.
        assert_refused(
            h.db.get_collections_as(
                &acting(BOB),
                &schema::CollectionSelector {
                    version_id: Some(version.version_id.clone()),
                    ..Default::default()
                },
            )
            .await,
            "get-collection",
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_listing_filtered_to_one_collection_does_not_authorize_another() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        let alice_notes =
            h.db.add_collection(&acting(ALICE), "type AliceFiltered { name: String }")
                .await
                .unwrap()
                .remove(0);
        let bob_books =
            h.db.add_collection(&acting(BOB), "type BobFiltered { name: String }")
                .await
                .unwrap()
                .remove(0);

        // Naming both collections but filtering to Bob's selects Bob's alone,
        // so Alice's collection adds no target and Alice is allowed her own
        // filtered listing rather than refused for a collection it cannot
        // return.
        let selected =
            h.db.get_collections_as(
                &acting(ALICE),
                &schema::CollectionSelector {
                    names: Some(vec!["AliceFiltered".to_string(), "BobFiltered".to_string()]),
                    collection_id: Some(alice_notes.collection_id.clone()),
                    get_inactive: true,
                    ..Default::default()
                },
            )
            .await;
        assert!(
            selected.is_ok(),
            "a listing filtered to the caller's own collection is allowed: {:?}",
            selected.err()
        );
        assert_eq!(selected.unwrap().len(), 1);
        let _ = bob_books;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn an_owner_aggregates_over_its_own_inline_array_without_a_node_grant() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        // Alice owns the collection; `favouriteIntegers` is a plain inline
        // array, not a relation and not another collection.
        h.db.add_collection(
            &acting(ALICE),
            "type OwnerCounts { favouriteIntegers: [Int!] }",
        )
        .await
        .unwrap();

        // Counting her own array needs `get-collection` on her collection and
        // nothing node-wide: a non-relation aggregate target belongs to the
        // collection it is read from
        // (`defra.acp.nac_collection_scope.owner_permissions`).
        let counted = h
            .gql(ALICE, "{ OwnerCounts { COUNT(favouriteIntegers: {}) } }")
            .await;
        assert!(
            !counted.has_errors(),
            "an owner counts its own inline array without a node grant: {:?}",
            counted.errors
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn bm25_over_a_dotted_relation_path_is_refused_without_the_reached_collection() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(BOB, NodePermission::CollectionCreate).await;

        // Alpha belongs to Alice and points at Bob's Beta through `beta`; the
        // BM25 below follows that path and would score Bob's documents.
        h.db.add_collection(
            &acting(BOB),
            r#"type Beta { secret: String @fulltext(language: "english") }"#,
        )
        .await
        .unwrap();
        h.db.add_collection(&acting(ALICE), "type Alpha { name: String, beta: Beta }")
            .await
            .unwrap();

        // Alice owns Alpha and holds nothing on Beta, so the score would be
        // Beta's data read on Alpha's authority
        // (`compute_fulltext_path_scores`). The dotted path is authorized the
        // way execution follows it, so the query is refused on Beta
        // (`defra.acp.nac_collection_scope.isolation`).
        let query = r#"{ Alpha { name score: BM25(query: "s", fields: ["beta.secret"]) } }"#;
        assert_gql_refused(&h.gql(ALICE, query).await, "get-collection");
    })
    .unwrap();
}

/// A policy whose `note` resource documents can use.
const POLICY_YAML: &str = r#"
name: policy_author
resources:
  - name: note
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"#;

fn assert_txn_conflict(result: query::Result<()>) {
    let error = result.expect_err("the transaction must lose to the revoke");
    assert!(
        error.to_string().contains("transaction conflict"),
        "expected a transaction conflict, got: {error}"
    );
}

/// A non-author ALICE may stage an add holding `add-dac-policy`; revoking that
/// grant before the transaction commits conflicts the commit, so no
/// collection binds the policy.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_explicit_collection_add_rechecks_the_policy_attachment_grant_in_its_transaction() {
    workers::block_on(async {
        let h = harness().await;
        let policy_id =
            h.db.add_dac_policy_as(&acting(OWNER), POLICY_YAML)
                .await
                .unwrap();
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;

        let tx = h.begin_txn(ALICE, false).await;
        let sdl = format!(
            r#"type Granted @policy(id: "{policy_id}", resource: "note") {{ title: String }}"#
        );
        h.registry
            .add_collection(&acting(ALICE), tx.as_str(), &sdl, schema::IfExists::Refuse)
            .await
            .unwrap();
        h.revoke_node(ALICE, NodePermission::DacPolicyAdd).await;
        assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &tx).await);
        assert!(
            h.db.get_collection("Granted").unwrap().is_none(),
            "the commit conflicted with the revoked grant"
        );
    })
    .unwrap();
}

/// The same rule for a patch that binds a policy to an existing collection.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_explicit_patch_rechecks_the_policy_attachment_grant_in_its_transaction() {
    workers::block_on(async {
        let h = harness().await;
        let policy_id = h
            .db
            .add_dac_policy_as(&acting(OWNER), POLICY_YAML)
            .await
            .unwrap();
        h.db.add_collection(
            &acting(OWNER),
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        h.grant_node(ALICE, NodePermission::CollectionPatch).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;

        let tx = h.begin_txn(ALICE, false).await;
        let patch = format!(
            r#"[{{"op":"add","path":"/Users/Policy","value":{{"ID":"{policy_id}","ResourceName":"note"}}}}]"#
        );
        h.registry
            .patch_collection_in_txn_as(&acting(ALICE), tx.as_str(), &patch, None)
            .await
            .unwrap();
        h.revoke_node(ALICE, NodePermission::DacPolicyAdd).await;
        assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &tx).await);
        assert!(
            h.db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .is_none(),
            "the conflicted patch bound no policy"
        );
    })
    .unwrap();
}

/// A patch that copies a collection to a version under a new ID and binds a
/// policy on the copy is a binding too: a caller holding only
/// `patch-collection`, who did not add the policy, is refused, and the grant
/// opens it.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_patch_adding_a_version_that_binds_a_policy_needs_the_attachment_grant() {
    workers::block_on(async {
        let h = harness().await;
        let policy_id =
            h.db.add_dac_policy_as(&acting(OWNER), POLICY_YAML)
                .await
                .unwrap();
        let users =
            h.db.add_collection(
                &acting(OWNER),
                r#"type Users @governed(root: "users-root") { name: String }"#,
            )
            .await
            .unwrap()
            .remove(0);
        h.grant_node(ALICE, NodePermission::CollectionPatch).await;

        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[users.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = h.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let patch = json!([
            {"op": "copy", "from": "/Users", "path": "/NewUsers"},
            {"op": "replace", "path": "/NewUsers/VersionID", "value": block.cid.to_string()},
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": "/NewUsers/Policy",
             "value": {"ID": policy_id, "ResourceName": "note"}},
        ])
        .to_string();
        let refused =
            h.db.patch_collection(&acting(ALICE), &patch, None)
                .await
                .unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("not authorized to attach policy"),
            "{refused}"
        );
        assert!(
            h.db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .is_none(),
            "the refused patch bound no policy"
        );

        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        assert_eq!(
            h.db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .as_ref()
                .map(|policy| policy.id.as_str()),
            Some(policy_id.as_str()),
            "the grant lets the added version bind the policy"
        );
    })
    .unwrap();
}

/// The author a binding is checked against is the one the binding's own
/// transaction reads, not one a separate read of the policy store reports: a
/// caller holding only `patch-collection` cannot bind a policy another
/// identity added because a read made outside the transaction missed it.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn the_author_is_read_in_the_binding_transaction() {
    workers::block_on(async {
        // The policies the database reads are held apart from the store the
        // transaction sees, so only a read in the transaction finds this one.
        let h = harness_with(true).await;
        let mut policy = acp::policy_yaml::build_policy(
            &acp::policy_yaml::parse_policy_yaml(POLICY_YAML).unwrap(),
            1,
        )
        .unwrap();
        policy.author = Some(OWNER.to_owned());
        h.policy_store.store_policy(&policy).await.unwrap();
        h.db.add_collection(
            &acting(OWNER),
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        h.grant_node(ALICE, NodePermission::CollectionPatch).await;

        let patch = json!([{
            "op": "add",
            "path": "/Users/Policy",
            "value": {"ID": policy.id, "ResourceName": "note"},
        }])
        .to_string();
        let refused =
            h.db.patch_collection(&acting(ALICE), &patch, None)
                .await
                .unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("not authorized to attach policy"),
            "{refused}"
        );
        assert!(h
            .db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());

        // The author the transaction reads is the one that counts: a policy
        // ALICE added, held where only the transaction sees it, is hers to
        // bind with no grant.
        let mut hers = acp::policy_yaml::build_policy(
            &acp::policy_yaml::parse_policy_yaml(POLICY_YAML).unwrap(),
            2,
        )
        .unwrap();
        hers.author = Some(ALICE.to_owned());
        assert_ne!(hers.id, policy.id);
        h.policy_store.store_policy(&hers).await.unwrap();
        let patch = json!([{
            "op": "add",
            "path": "/Users/Policy",
            "value": {"ID": hers.id, "ResourceName": "note"},
        }])
        .to_string();
        h.db.patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
    })
    .unwrap();
}

/// A governed collection with no policy, holding the document `secret`, and a
/// policy OWNER added: what a later binding has to protect.
async fn users_holding_a_secret(h: &ScopedHarness) -> (String, schema::CollectionVersion, String) {
    let policy_id =
        h.db.add_dac_policy_as(&acting(OWNER), POLICY_YAML)
            .await
            .unwrap();
    let users =
        h.db.add_collection(
            &acting(OWNER),
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap()
        .remove(0);
    let created = h
        .gql(
            OWNER,
            r#"mutation { create_Users(input: {name: "secret"}) { _docID } }"#,
        )
        .await;
    assert!(!created.has_errors(), "{:?}", created.errors);
    let doc_id = created.data.as_ref().unwrap()["create_Users"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    h.grant_node(ALICE, NodePermission::CollectionPatch).await;
    h.grant_node(BOB, NodePermission::CollectionGet).await;
    (policy_id, users, doc_id)
}

/// Store `version` of a collection without activating it, as a store from
/// before the rule or an import leaves it.
async fn store_inactive(h: &ScopedHarness, version: &schema::CollectionVersion) {
    assert!(!version.is_active);
    let txn = h.db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    systemstore
        .set(
            &storage::keys::systemstore::CollectionKey::new(&version.version_id).bytes(),
            &serde_json::to_vec(version).unwrap(),
        )
        .await
        .unwrap();
    systemstore
        .set(
            &storage::keys::systemstore::CollectionVersionKey::new(
                &version.collection_id,
                &version.version_id,
            )
            .bytes(),
            b"1",
        )
        .await
        .unwrap();
    drop(systemstore);
    txn.commit().await.unwrap();
}

/// The names of the `Users` documents `actor` reads.
async fn users_read_by(h: &ScopedHarness, actor: &str) -> serde_json::Value {
    let response = h.gql(actor, "{ Users { name } }").await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.unwrap()["Users"].clone()
}

/// A version that binds a policy and becomes active owes the same as a patch
/// that binds it to the active version: its author, and the retained documents
/// registered under the policy, so no reader sees them unprotected. One a
/// patch added under a new ID is such a version.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_added_active_version_binding_a_policy_registers_the_retained_documents() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[users.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = h.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let patch = json!([
            {"op": "copy", "from": "/Users", "path": "/NewUsers"},
            {"op": "replace", "path": "/NewUsers/VersionID", "value": block.cid.to_string()},
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": "/Users/Fields/-", "value": {"Name": "note", "Kind": 11}},
            {"op": "add", "path": "/NewUsers/Policy",
             "value": {"ID": policy_id, "ResourceName": "note"}},
        ])
        .to_string();
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        assert_eq!(
            h.db.get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .as_ref()
                .map(|policy| policy.id.as_str()),
            Some(policy_id.as_str()),
            "the added version is the active one and binds the policy"
        );
        assert_eq!(users_read_by(&h, OWNER).await, json!([{"name": "secret"}]));
        assert_eq!(users_read_by(&h, BOB).await, json!([]));
    })
    .unwrap();
}

/// A stored inactive version that carries a policy, as an older node or an
/// import left, binds it when activated: the activation needs the policy's
/// author or the attachment grant, and registers the retained documents.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn activating_a_stored_version_that_binds_a_policy_needs_the_grant_and_protects_documents() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let mut stored = users.clone();
        stored.version_id = "stored-users-with-policy".to_owned();
        stored.is_active = false;
        stored.policy = Some(schema::PolicyDescription::new(&policy_id, "note"));
        stored.policy_cid = None;
        store_inactive(&h, &stored).await;

        let refused =
            h.db.set_active_collection_version_as(&acting(ALICE), &stored.version_id)
                .await
                .unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("not authorized to attach policy"),
            "{refused}"
        );
        assert!(h
            .db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());

        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.set_active_collection_version_as(&acting(ALICE), &stored.version_id)
            .await
            .unwrap();
        assert_eq!(users_read_by(&h, OWNER).await, json!([{"name": "secret"}]));
        assert_eq!(users_read_by(&h, BOB).await, json!([]));
    })
    .unwrap();
}

/// A patch that adds an active version leaves that version the only active
/// one, even when the version it changes in the same patch is stored inactive.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_added_active_version_is_the_only_active_version() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[users.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = h.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        let patch = json!([
            {"op": "copy", "from": "/Users", "path": "/NewUsers"},
            {"op": "replace", "path": "/NewUsers/VersionID", "value": block.cid.to_string()},
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": "/Users/Fields/-", "value": {"Name": "note", "Kind": 11}},
            {"op": "add", "path": "/NewUsers/Policy",
             "value": {"ID": policy_id, "ResourceName": "note"}},
        ])
        .to_string();
        h.db.patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        let active: Vec<_> =
            h.db.get_all_collection_versions()
                .await
                .unwrap()
                .into_iter()
                .filter(|version| version.name == "Users" && version.is_active)
                .map(|version| version.version_id)
                .collect();
        assert_eq!(active, [block.cid.to_string()]);
        // The collection can be patched again.
        h.db.patch_collection(
            &acting(ALICE),
            r#"[{"op": "add", "path": "/Users/Fields/-", "value": {"Name": "more", "Kind": 11}}]"#,
            None,
        )
        .await
        .unwrap();
    })
    .unwrap();
}

/// A patch that makes a stored inactive version active, policy included, binds
/// that policy as the activation of a stored version does: its caller needs the
/// attachment grant, and the retained documents are registered, so the version
/// does not open them to readers it was never granted to.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_activating_a_stored_version_that_binds_a_policy_needs_the_grant_and_protects_documents()
{
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let mut stored = users.clone();
        stored.version_id = "stored-users-with-policy".to_owned();
        stored.is_active = false;
        stored.policy = Some(schema::PolicyDescription::new(&policy_id, "note"));
        stored.policy_cid = None;
        store_inactive(&h, &stored).await;
        let patch = json!([
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": "/Users/Fields/-", "value": {"Name": "note", "Kind": 11}},
            {"op": "replace", "path": "/stored-users-with-policy/IsActive", "value": true},
        ])
        .to_string();

        let refused =
            h.db.patch_collection(&acting(ALICE), &patch, None)
                .await
                .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("not authorized to attach policy"),
            "{refused}"
        );
        assert_eq!(users_read_by(&h, OWNER).await, json!([{"name": "secret"}]));

        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        assert_eq!(users_read_by(&h, OWNER).await, json!([{"name": "secret"}]));
        assert_eq!(users_read_by(&h, BOB).await, json!([]));
    })
    .unwrap();
}

/// A patch cannot make active a stored version whose policy is not the one the
/// collection's other versions carry: that would change who may read the
/// retained history, as it does through `SetActiveCollectionVersion`.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_cannot_activate_a_stored_version_without_the_policy_the_collection_is_bound_to() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let mut bound = users.clone();
        bound.version_id = "stored-users-with-policy".to_owned();
        bound.is_active = false;
        bound.policy = Some(schema::PolicyDescription::new(&policy_id, "note"));
        bound.policy_cid = None;
        store_inactive(&h, &bound).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.set_active_collection_version_as(&acting(ALICE), &bound.version_id)
            .await
            .unwrap();
        let mut open = users.clone();
        open.version_id = "stored-users-without-policy".to_owned();
        open.is_active = false;
        store_inactive(&h, &open).await;

        let patch = json!([
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": "/Users/Fields/-", "value": {"Name": "note", "Kind": 11}},
            {"op": "replace", "path": "/stored-users-without-policy/IsActive", "value": true},
        ])
        .to_string();
        let refused =
            h.db.patch_collection(&acting(ALICE), &patch, None)
                .await
                .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("collection policy cannot be mutated"),
            "{refused}"
        );
        assert_eq!(users_read_by(&h, BOB).await, json!([]));
    })
    .unwrap();
}

/// A version that is made active again keeps the collection under one name
/// through the patches that follow: when another added version retires it, no
/// pointer left on it serves it after a reload, and the added version's
/// name serves the collection.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_retired_version_serves_no_name_after_it_was_made_active_again() {
    workers::block_on(async {
        let h = harness().await;
        let users =
            h.db.add_collection(&acting(OWNER), "type Users { name: String }")
                .await
                .unwrap()
                .remove(0);
        h.grant_node(ALICE, NodePermission::CollectionPatch).await;
        let mut blocks = Vec::new();
        for height in [2, 3] {
            let block = schema::generate_collection_block_full(
                None,
                &[],
                height,
                &[users.version_id.parse().unwrap()],
            )
            .unwrap();
            let txn = h.db.new_txn(false).await.unwrap();
            txn.blockstore()
                .unwrap()
                .set(&block.cid.to_bytes(), &block.bytes)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            blocks.push(block.cid.to_string());
        }
        let adds = |id: &str, name: &str, retire: bool| {
            let mut ops = vec![
                json!({"op": "copy", "from": format!("/{}", users.version_id), "path": "/Added"}),
                json!({"op": "replace", "path": "/Added/VersionID", "value": id}),
                json!({"op": "replace", "path": "/Added/Name", "value": name}),
            ];
            if retire {
                ops.push(json!({
                    "op": "replace",
                    "path": format!("/{}/IsActive", users.version_id),
                    "value": false
                }));
                ops.push(json!({
                    "op": "add",
                    "path": format!("/{}/Fields/-", users.version_id),
                    "value": {"Name": "note", "Kind": 11}
                }));
            }
            serde_json::Value::Array(ops).to_string()
        };
        h.db.patch_collection(&acting(ALICE), &adds(&blocks[0], "Members", true), None)
            .await
            .unwrap();
        // The first version serves again, under the name the collection
        // already had.
        h.db.set_active_collection_version_as(&acting(ALICE), &users.version_id)
            .await
            .unwrap();
        // The next version it is retired by names the collection anew.
        h.db.patch_collection(&acting(ALICE), &adds(&blocks[1], "Staff", true), None)
            .await
            .unwrap();

        for reloaded in [false, true] {
            if reloaded {
                h.db.load_collections().await.unwrap();
            }
            let served = h.db.get_collection("Staff").unwrap().unwrap();
            assert_eq!(served.version_id(), blocks[1], "reloaded: {reloaded}");
            for gone in ["Users", "Members"] {
                assert!(
                    h.db.get_collection(gone).unwrap().is_none(),
                    "{gone} serves no version (reloaded: {reloaded})"
                );
            }
        }
    })
    .unwrap();
}

/// A binding is durable when its transaction commits and reaches the readers'
/// collection cache when the commit publishes. A document created in between
/// is registered under the binding's policy, and its history stays with its
/// creator after the publication: a reader the policy never granted reads
/// neither the retained document nor the new one, in the window or after it.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_document_created_while_a_binding_waits_to_publish_is_protected() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        let patch = json!([{
            "op": "add",
            "path": "/Users/Policy",
            "value": {"ID": policy_id, "ResourceName": "note"},
        }])
        .to_string();

        let entered = Arc::new(regolith::sync::Event::new());
        let release = Arc::new(regolith::sync::Event::new());
        let earlier = h.db.new_txn(false).await.unwrap();
        earlier
            .systemstore()
            .unwrap()
            .set(b"earlier", b"commit")
            .await
            .unwrap();
        let (hook_entered, hook_release) = (Arc::clone(&entered), Arc::clone(&release));
        earlier
            .on_commit(storage::corekv::OnCommit::OrderedAsync(Box::new(
                move || {
                    Box::pin(async move {
                        hook_entered.set();
                        hook_release.wait().await;
                        Ok(())
                    })
                },
            )))
            .unwrap();

        let window = async {
            entered.wait().await;
            let alice = acting(ALICE);
            let binding = h.db.patch_collection(&alice, &patch, None);
            futures::pin_mut!(binding);
            loop {
                assert!(futures::poll!(&mut binding).is_pending());
                let reader = h.db.new_txn(true).await.unwrap();
                let named = reader
                    .systemstore()
                    .unwrap()
                    .get(&storage::keys::systemstore::CollectionNameKey::new("Users").bytes())
                    .await
                    .unwrap();
                if named.is_some_and(|id| id != users.version_id.as_bytes()) {
                    break;
                }
                futures_lite::future::yield_now().await;
            }
            assert!(
                h.db.get_collection("Users")
                    .unwrap()
                    .unwrap()
                    .schema()
                    .policy
                    .is_none(),
                "the cache still holds the version before the binding"
            );

            // A reader the policy never granted reads nothing in the window.
            assert_eq!(users_read_by(&h, BOB).await, json!([]));
            assert_eq!(users_read_by(&h, OWNER).await, json!([{"name": "secret"}]));
            // The owner's write meets the window: it either waits for the
            // publication or is refused, and a document it does create is
            // registered under the policy.
            let owner = acting(OWNER).with_creator(Some(OWNER.to_owned()));
            let mutator = db::AutoCommitMutator::new(h.db.clone());
            let mut doc = document::Document::new(Arc::new(users.clone()));
            doc.set("name", "window").unwrap();
            let create = query::mutator::DocMutator::create_as(&mutator, &owner, "Users", doc);
            futures::pin_mut!(create);
            let mut created = None;
            for _ in 0..50 {
                if let std::task::Poll::Ready(result) = futures::poll!(&mut create) {
                    created = Some(result);
                    break;
                }
                futures_lite::future::yield_now().await;
            }
            release.set();
            let (bound, created) = match created {
                Some(created) => (binding.await, created),
                None => futures::join!(binding, create),
            };
            bound.unwrap();
            created.is_ok()
        };
        let (committed, created) = futures::join!(earlier.commit(), window);
        committed.unwrap();

        assert_eq!(users_read_by(&h, BOB).await, json!([]));
        let mut owner = users_read_by(&h, OWNER).await.as_array().unwrap().clone();
        owner.sort_by_key(|doc| doc["name"].as_str().unwrap().to_owned());
        let mut expected = vec![json!({"name": "secret"})];
        if created {
            expected.push(json!({"name": "window"}));
        }
        assert_eq!(owner, expected);
    })
    .unwrap();
}

/// A stored version whose retained documents are already registered under its
/// policy, as a restore leaves them, activates: their registration stands.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn activating_a_stored_version_keeps_the_registration_of_documents_already_registered() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, doc_id) = users_holding_a_secret(&h).await;
        let mut stored = users.clone();
        stored.version_id = "stored-users-with-policy".to_owned();
        stored.is_active = false;
        stored.policy = Some(schema::PolicyDescription::new(&policy_id, "note"));
        stored.policy_cid = None;
        store_inactive(&h, &stored).await;
        let registered: Arc<dyn acp::DocumentACP> =
            Arc::new(acp::ZanzibarDocumentACP::new(h.policy_store.clone()));
        // A registration that is not the NAC owner's, so reading it proves
        // the activation kept it and did not register the caller instead.
        registered
            .register_doc_object(&did(CHARLIE), &policy_id, "note", &doc_id, &[])
            .await
            .unwrap();
        h.grant_node(CHARLIE, NodePermission::CollectionGet).await;
        h.grant_node(ALICE, NodePermission::CollectionGet).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;

        h.db.set_active_collection_version_as(&acting(ALICE), &stored.version_id)
            .await
            .unwrap();
        assert_eq!(
            users_read_by(&h, CHARLIE).await,
            json!([{"name": "secret"}])
        );
        assert_eq!(users_read_by(&h, BOB).await, json!([]));
        assert_eq!(users_read_by(&h, ALICE).await, json!([]));
    })
    .unwrap();
}

/// What decides whether a version binds is read in the transaction that
/// commits it: a policy-bearing version stored after the activation began
/// conflicts the activation, which would otherwise commit past it.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_version_stored_during_an_activation_conflicts_it() {
    workers::block_on(async {
        let h = harness().await;
        let (policy_id, users, _) = users_holding_a_secret(&h).await;
        let mut stored = users.clone();
        stored.version_id = "stored-users-policy-less".to_owned();
        stored.is_active = false;
        store_inactive(&h, &stored).await;

        let tx = h.begin_txn(ALICE, false).await;
        h.registry
            .set_collection_active_in_txn_as(&acting(ALICE), tx.as_str(), &stored.version_id, true)
            .await
            .unwrap();
        let mut concurrent = users.clone();
        concurrent.version_id = "stored-users-with-policy".to_owned();
        concurrent.is_active = false;
        concurrent.policy = Some(schema::PolicyDescription::new(&policy_id, "note"));
        concurrent.policy_cid = None;
        store_inactive(&h, &concurrent).await;

        assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &tx).await);
    })
    .unwrap();
}

/// A second policy the node holds, so two transactions can bind different
/// ones to the same collection.
const OTHER_POLICY_YAML: &str = r#"
name: policy_author_other
resources:
  - name: note
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"#;

/// Two transactions each bind a policy to the same collection. Nothing a
/// transaction has not committed reaches a reader, whichever commits first:
/// the first commit's policy governs the collection, the second conflicts and
/// leaves it as the first left it.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn concurrent_bindings_publish_only_the_commit_that_lands() {
    workers::block_on(async {
        for first_commit in [0usize, 1] {
            let h = harness().await;
            let (first_policy, users, _) = users_holding_a_secret(&h).await;
            let second_policy =
                h.db.add_dac_policy_as(&acting(OWNER), OTHER_POLICY_YAML)
                    .await
                    .unwrap();
            h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
            let policies = [first_policy, second_policy];
            let mut txns = Vec::new();
            for policy in &policies {
                let tx = h.begin_txn(ALICE, false).await;
                let patch = json!([{
                    "op": "add",
                    "path": "/Users/Policy",
                    "value": {"ID": policy, "ResourceName": "note"},
                }])
                .to_string();
                h.registry
                    .patch_collection_in_txn_as(&acting(ALICE), tx.as_str(), &patch, None)
                    .await
                    .unwrap();
                txns.push(tx);
            }
            assert_eq!(
                h.db.effective_policy_for_version(&users).unwrap(),
                None,
                "no staged binding reaches a reader"
            );

            let (winner, loser) = (first_commit, 1 - first_commit);
            h.registry
                .commit_as(&acting(ALICE), &txns[winner])
                .await
                .unwrap();
            let held = |h: &ScopedHarness| {
                h.db.effective_policy_for_version(&users)
                    .unwrap()
                    .map(|policy| policy.id)
            };
            assert_eq!(held(&h), Some(policies[winner].clone()));
            assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &txns[loser]).await);
            assert_eq!(
                held(&h),
                Some(policies[winner].clone()),
                "the loser leaves the winner's binding"
            );
        }
    })
    .unwrap();
}

/// The author a binding is read against is held to the commit: a change to
/// it after the patch is staged aborts the commit rather than binding on the
/// author the patch saw.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_change_to_the_policy_author_aborts_the_binding_commit() {
    workers::block_on(async {
        let h = harness().await;
        h.db.add_collection(
            &acting(OWNER),
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        h.grant_node(ALICE, NodePermission::CollectionPatch).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        let policy_id =
            h.db.add_dac_policy_as(&acting(ALICE), POLICY_YAML)
                .await
                .unwrap();
        h.revoke_node(ALICE, NodePermission::DacPolicyAdd).await;

        let tx = h.begin_txn(ALICE, false).await;
        let patch = format!(
            r#"[{{"op":"add","path":"/Users/Policy","value":{{"ID":"{policy_id}","ResourceName":"note"}}}}]"#
        );
        h.registry
            .patch_collection_in_txn_as(&acting(ALICE), tx.as_str(), &patch, None)
            .await
            .unwrap();
        let mut held = h
            .policy_store
            .get_policy(&policy_id)
            .await
            .unwrap()
            .unwrap();
        held.author = Some(OWNER.to_owned());
        assert!(h.policy_store.replace_policy(&held).await.unwrap());
        assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &tx).await);
        assert!(h
            .db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());
    })
    .unwrap();
}

/// A policy the node holds with no recorded author, as one added before
/// authors were recorded, is attached only by a caller holding
/// `add-dac-policy`.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_policy_with_no_recorded_author_needs_the_attachment_grant() {
    workers::block_on(async {
        let h = harness().await;
        let policy_id =
            h.db.add_dac_policy_as(&acting(OWNER), POLICY_YAML)
                .await
                .unwrap();
        let mut held = h
            .policy_store
            .get_policy(&policy_id)
            .await
            .unwrap()
            .unwrap();
        held.author = None;
        assert!(h.policy_store.replace_policy(&held).await.unwrap());
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;

        let sdl = format!(
            r#"type Orphaned @policy(id: "{policy_id}", resource: "note") {{ title: String }}"#
        );
        let refused = h.db.add_collection(&acting(ALICE), &sdl).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("not authorized to attach policy"),
            "{refused}"
        );

        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.db.add_collection(&acting(ALICE), &sdl).await.unwrap();
        assert!(h.db.get_collection("Orphaned").unwrap().is_some());
    })
    .unwrap();
}

/// The same rule for a view with `@policy` committed in an explicit
/// transaction.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn an_explicit_view_rechecks_the_policy_attachment_grant_in_its_transaction() {
    workers::block_on(async {
        let h = harness().await;
        let policy_id = h
            .db
            .add_dac_policy_as(&acting(OWNER), POLICY_YAML)
            .await
            .unwrap();
        h.db.add_collection(&acting(OWNER), "type Users { name: String }")
            .await
            .unwrap();
        h.grant_node(ALICE, NodePermission::ViewAdd).await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;

        let tx = h.begin_txn(ALICE, false).await;
        let context = acting(ALICE).with_txn(Some(tx.as_str().parse().unwrap()));
        let sdl = format!(
            r#"type UserView @policy(id: "{policy_id}", resource: "note") @materialized(if: false) {{ name: String }}"#
        );
        h.registry
            .add_view(&context, "Users { name }", &sdl, None, Default::default())
            .await
            .unwrap();
        h.revoke_node(ALICE, NodePermission::DacPolicyAdd).await;
        assert_txn_conflict(h.registry.commit_as(&acting(ALICE), &tx).await);
        assert!(
            h.db.get_collection("UserView").unwrap().is_none(),
            "the conflicted view was not created"
        );
    })
    .unwrap();
}

/// A policy's recorded author attaches it after its `add-dac-policy` grant is
/// revoked: the author path needs no grant in the committing transaction.
#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn the_recorded_policy_author_attaches_after_its_grant_is_revoked() {
    workers::block_on(async {
        let h = harness().await;
        h.grant_node(ALICE, NodePermission::DacPolicyAdd).await;
        h.grant_node(ALICE, NodePermission::CollectionCreate).await;
        let policy_id =
            h.db.add_dac_policy_as(&acting(ALICE), POLICY_YAML)
                .await
                .unwrap();
        h.revoke_node(ALICE, NodePermission::DacPolicyAdd).await;

        let sdl = format!(
            r#"type Authored @policy(id: "{policy_id}", resource: "note") {{ title: String }}"#
        );
        h.db.add_collection(&acting(ALICE), &sdl).await.unwrap();
        assert!(
            h.db.get_collection("Authored").unwrap().is_some(),
            "the recorded author attaches without the revoked grant"
        );
    })
    .unwrap();
}
