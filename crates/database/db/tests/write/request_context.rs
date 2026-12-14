//! Each write collects into the batch signing session its request's context
//! names, and a request outside that session collects nothing into it.

use crate::common::{
    fixture::make_test_db_with_bus,
    schema::{parsed, test_collection, TEST_COLLECTION_SDL},
};
use db::AutoCommitMutator;
use defra_core::{batch_signing, RequestContext};
use document::{Document, NormalValue};
use query::mutator::DocMutator;

#[test]
fn creates_updates_and_deletes_collect_into_their_requests_session() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(&defra_core::RequestContext::ambient(), TEST_COLLECTION_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db);
        let session = "every-write-collects";
        let context = RequestContext::default().with_batch_session(Some(session.to_string()));

        batch_signing::batch_start(session);
        let created = mutator
            .create_as(
                &context,
                "TestDoc",
                Document::from_json_str(r#"{"x":1}"#, test_collection()).unwrap(),
            )
            .await
            .unwrap();
        assert!(batch_signing::batch_take_cids(session)
            .unwrap()
            .contains(&created.commit_cid.unwrap()));

        batch_signing::batch_start(session);
        let mut doc = created.document;
        doc.set("x", NormalValue::Int(2)).unwrap();
        let updated = mutator
            .update_as(
                &context,
                "TestDoc",
                doc,
                ["x".to_string()].into_iter().collect(),
            )
            .await
            .unwrap();
        assert!(batch_signing::batch_take_cids(session)
            .unwrap()
            .contains(&updated.commit_cid.unwrap()));

        batch_signing::batch_start(session);
        let deleted = mutator
            .delete_as(&context, "TestDoc", &created.doc_id)
            .await
            .unwrap();
        assert!(batch_signing::batch_take_cids(session)
            .unwrap()
            .contains(&deleted.commit_cid.unwrap()));

        batch_signing::batch_start(session);
        mutator
            .create_as(
                &RequestContext::default(),
                "TestDoc",
                Document::from_json_str(r#"{"x":3}"#, test_collection()).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            batch_signing::batch_take_cids(session).unwrap(),
            Vec::new(),
            "a request outside the session collected into it"
        );
    })
    .unwrap()
}

const BEARER_DID: &str = "did:key:request-context-bearer-hook";

/// An external ACP provider that records the bearer each call presents: the
/// one of the request it is bound to.
#[derive(Default)]
struct BoundObserver {
    seen: std::sync::Arc<kovan_queue::seg_queue::SegQueue<Option<String>>>,
    bearer: Option<String>,
}

impl BoundObserver {
    fn record(&self) {
        self.seen.push(self.bearer.clone());
    }
}

#[async_trait::async_trait]
impl acp::DocumentACP for BoundObserver {
    async fn register_doc_object(
        &self,
        _identity: &identity::Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.record();
        Ok(())
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        self.record();
        Ok(false)
    }

    async fn check_doc_access(
        &self,
        _identity: &acp::Identity,
        _permission: acp::DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        Ok(true)
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &identity::Did,
        _target: &identity::Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &identity::Did,
        _target: &identity::Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<()> {
        self.record();
        Ok(())
    }
}
