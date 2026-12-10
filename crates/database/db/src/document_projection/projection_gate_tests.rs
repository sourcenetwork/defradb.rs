//! A projector that only answers the genesis hook binds no projection path,
//! and still answers inside a transaction.

use std::sync::Arc;

use acp::{LocalDocumentACP, MemoryAcpStore};
use async_trait::async_trait;
use datastore::multistore::GenesisReadAccess;
use identity::Did;
use storage::RegolithStore;

use crate::database::DB;
use crate::document_projection::{
    genesis_read_access, has_document_projector, project_document, project_host_source_change,
};

struct GenesisOnly;

#[async_trait]
impl crate::DocumentMutationProjector for GenesisOnly {
    fn genesis_read_access(
        &self,
        collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<GenesisReadAccess> {
        (collection == "Document").then_some(GenesisReadAccess::AddressedBy("addressee".to_owned()))
    }

    fn projects_documents(&self) -> bool {
        false
    }

    async fn reconcile(
        &self,
        _context: &crate::document_projection::DocumentMutationContext<'_>,
    ) -> crate::Result<()> {
        Ok(())
    }

    async fn project(
        &self,
        _context: &crate::document_projection::DocumentMutationContext<'_>,
        _collection: &str,
        _doc_id: &str,
    ) -> crate::Result<()> {
        panic!("a projector with nothing to project projected a document")
    }

    async fn source_changed(
        &self,
        _context: &crate::document_projection::DocumentMutationContext<'_>,
    ) -> crate::Result<()> {
        panic!("a projector with nothing to project projected a source change")
    }
}

#[test]
fn a_genesis_only_projector_answers_without_binding_the_projection_path() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.set_document_projector(
            Arc::new(GenesisOnly),
            Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()))),
            Did::new("did:key:projection-owner").unwrap(),
        )
        .unwrap();

        let txn = db.new_txn(false).await.unwrap();
        {
            let view = txn.datastore().unwrap();
            assert!(
                !has_document_projector(&view),
                "a projector with nothing to project bound the projection path"
            );
            assert_eq!(
                genesis_read_access(&view, "Document", "policy", "document").unwrap(),
                Some(GenesisReadAccess::AddressedBy("addressee".to_owned()))
            );
            project_document(&view, "Document", "id").await.unwrap();
            project_host_source_change(&view).await.unwrap();
        }
        txn.discard().unwrap();
    })
    .unwrap();
}
