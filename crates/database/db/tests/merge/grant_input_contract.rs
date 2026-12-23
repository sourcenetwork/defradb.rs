use super::super::hook::CompositeMergeHook;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use storage::RegolithStore;

struct CountingHook(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl CompositeMergeHook for CountingHook {
    async fn on_protected_composite(
        &self,
        _doc: &str,
        _collection: &CollectionVersion,
        _metadata: &BlockMetadata<'_>,
        _no_owner: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(None)
    }
}

#[test]
fn a_fallback_miss_ends_the_attempt_without_calling_the_remote_hook() {
    workers::block_on(async {
        let db = Arc::new(crate::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let blocks = Arc::new(blockstore::DefraBlockstore::new(db.store().clone(), true));
        let calls = Arc::new(AtomicUsize::new(0));
        let handler = DbMergeHandler::new(db, blocks).with_grant_inputs(inputs());
        handler.set_composite_merge_hook(Arc::new(CountingHook(calls.clone())));
        let collection = query::parse_sdl("type Users { name: String }")
            .unwrap()
            .remove(0);
        let metadata = BlockMetadata::normal(
            "doc",
            &collection.collection_id,
            "creator",
            Some("peer"),
            false,
        );
        let missing = handler
            .prepare_grant_fallback(&collection, "doc", &metadata, false)
            .await
            .unwrap_err();
        assert!(
            missing.needs_merge_input(),
            "collection walks must return the request"
        );
        let MergeError::NeedsGrantInput(request) = missing else {
            panic!("expected a typed input request");
        };
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        handler
            .answer_grant_input(handler.grant_inputs.as_ref().unwrap(), *request)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(handler
            .prepare_grant_fallback(&collection, "doc", &metadata, false)
            .await
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(matches!(
            handler
                .prepare_grant_fallback(&collection, "another-doc", &metadata, false)
                .await,
            Err(MergeError::NeedsGrantInput(_))
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    })
    .unwrap();
}
