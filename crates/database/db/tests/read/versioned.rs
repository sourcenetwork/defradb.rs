use db::read::versioned::*;
use std::sync::Arc;

#[test]
fn test_looks_like_cidv1() {
    assert!(VersionedFetcher::looks_like_cidv1(
        "bafyreiajq6jmyblg2b6vupjdapzkaodbt7kkwqp4fijekdvydnyxvr4y7q"
    ));
    assert!(VersionedFetcher::looks_like_cidv1(
        "bafybeid57gpbwi4i6bg7g35hhhhhhhhhhhhhhhhhhhhhhhdoesnotexist"
    ));
    assert!(!VersionedFetcher::looks_like_cidv1("fhbnjfahfhfhanfhga"));
    assert!(!VersionedFetcher::looks_like_cidv1("short"));
}
#[test]
fn kms_identity_prefers_caller_then_task_then_thread() {
    workers::block_on(async {
        let caller = identity::Did::new("did:key:caller").unwrap();
        let fetcher = VersionedFetcher::with_kms(None, None, Some(caller.clone()));
        let ambient = VersionedFetcher::with_kms(None, None, None);
        let _thread =
            defra_core::current_identity::scoped_current_identity(Some("did:key:thread".into()));

        defra_core::current_identity::with_scoped_identity(Some("did:key:task".into()), async {
            assert_eq!(fetcher.kms_request_context().user_identity(), Some(&caller));
            assert_eq!(
                ambient.kms_request_context().user_identity(),
                Some(&identity::Did::new("did:key:task").unwrap())
            );
        })
        .await;

        assert_eq!(
            ambient.kms_request_context().user_identity(),
            Some(&identity::Did::new("did:key:thread").unwrap())
        );
    })
    .unwrap()
}

#[test]
fn collection_cid_doc_id_filter_accepts_an_alias() {
    workers::block_on(async {
        use defra_core::{
            Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink,
        };
        use storage::RegolithStore;

        const COLLECTION_SHORT_ID: u32 = 7;

        let genesis = |priority| {
            Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: format!("v{priority}"),
                    priority: 1,
                    status: 1,
                }),
                vec![],
                vec![],
            )
        };
        let (wanted, other) = (genesis(1), genesis(2));
        let (wanted_cid, other_cid) = (
            wanted.generate_cid().unwrap(),
            other.generate_cid().unwrap(),
        );
        let collection = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: "v1".to_string(),
                priority: 1,
            }),
            vec![],
            vec![
                DAGLink::new("_C", wanted_cid),
                DAGLink::new("_C", other_cid),
            ],
        );
        let collection_cid = collection.generate_cid().unwrap();

        let wanted_doc_id = document::DocID::new_v0(wanted_cid).to_string();
        let alias = document::DocID::new_v0(
            defra_core::block::generate_cid_from_bytes(b"legacy-short-id").unwrap(),
        )
        .to_string();

        let db = db::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        {
            let blockstore = txn.blockstore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            for (cid, block) in [
                (wanted_cid, &wanted),
                (other_cid, &other),
                (collection_cid, &collection),
            ] {
                blockstore
                    .set(&cid.to_bytes(), &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
            }
            for (short_id, doc_id) in [
                (1u64, &wanted_doc_id),
                (2, &document::DocID::new_v0(other_cid).to_string()),
            ] {
                db::docid::map::set_doc_id_mapping(
                    &systemstore,
                    COLLECTION_SHORT_ID,
                    short_id,
                    doc_id,
                )
                .await
                .unwrap();
            }
            db::docid::map::set_doc_id_alias(&systemstore, COLLECTION_SHORT_ID, 1, &alias)
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let version_txn = db.new_txn(true).await.unwrap();
        let fetcher = VersionedFetcher::new(Arc::new(version_txn));
        let expected = ["unmapped".to_owned(), alias, wanted_doc_id.clone()];
        let schema = Arc::new(crate::common::schema::version("v1"));
        for cid in [collection_cid, wanted_cid] {
            let cid = cid.to_string();
            for ids in [&expected[1..2], &expected[..2], &expected[1..]] {
                let documents = fetcher
                    .get_documents_at_cid(
                        &cid,
                        Some(ids),
                        Some(COLLECTION_SHORT_ID),
                        schema.clone(),
                    )
                    .await
                    .unwrap();
                assert_eq!(documents.len(), 1);
                assert_eq!(documents[0].id().unwrap().to_string(), wanted_doc_id);
            }
            let empty = fetcher
                .get_documents_at_cid(&cid, Some(&[]), Some(COLLECTION_SHORT_ID), schema.clone())
                .await
                .unwrap();
            assert!(empty.is_empty());
        }
    })
    .unwrap()
}
