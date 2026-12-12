use super::super::hook::CompositeMergeHook;
use super::*;
use blockstore::{Blockstore as _, DefraBlockstore};
use defra_core::block::{CollectionDeltaPayload, CompositeDeltaPayload, DAGLink};
use schema::CollectionVersion;
use storage::RegolithStore;

const USERS_SDL: &str = "type Users { name: String }";

fn users_collection() -> schema::CollectionVersion {
    query::parse_sdl(USERS_SDL).unwrap().remove(0)
}

fn users_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().version_id);
    &ID
}

fn users_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().collection_id);
    &ID
}

struct DriverFailure {
    kind: u8,
    root: Cid,
}

#[async_trait::async_trait]
impl CompositeMergeHook for DriverFailure {
    async fn on_protected_composite(
        &self,
        argument_0: &str,
        argument_1: &CollectionVersion,
        argument_2: &BlockMetadata<'_>,
        argument_3: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        self.on_protected_composite_merge(argument_0, argument_1, argument_2, argument_3)
            .await
            .map_err(crate::Error::from)
    }
}
impl DriverFailure {
    pub(crate) async fn on_protected_composite_merge(
        &self,
        _: &str,
        _: &CollectionVersion,
        _: &BlockMetadata<'_>,
        _: bool,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        Err(match self.kind {
            0 => MergeError::HistoryRequired,
            1 => MergeError::HistoryAborted(Box::new(HistoryRejection {
                root: self.root,
                context: [3; 32],
                generation: [4; 16],
                reason: "bad ancestor".into(),
                refusal: None,
            })),
            2 => MergeError::NeedsDecryptionKey(self.root),
            _ => MergeError::DepthExceeded {
                cid: self.root,
                depth: 99,
            },
        })
    }
}

#[test]
fn standalone_collection_preserves_linked_driver_errors() {
    workers::block_on(async {
        for kind in [1, 0, 2, 3] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::from_arc(store.clone()).unwrap());
            db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
                .await
                .unwrap();
            let blocks = Arc::new(DefraBlockstore::new(store, true));
            let handler = DbMergeHandler::new(db, blocks.clone());
            let composite = Block::new(
                CrdtDelta::Composite(CompositeDeltaPayload {
                    collection_version_id: users_version_id().to_string(),
                    priority: 1,
                    status: 1,
                }),
                vec![],
                vec![],
            );
            let root = composite.generate_cid().unwrap();
            blocks
                .put(&root, &composite.to_dag_cbor().unwrap())
                .await
                .unwrap();
            handler.set_composite_merge_hook(Arc::new(DriverFailure { kind, root }));
            let payload = CollectionDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
            };
            let carrier = Block::new(
                CrdtDelta::Collection(payload.clone()),
                vec![],
                vec![DAGLink::new("_head", root)],
            );
            let cid = carrier.generate_cid().unwrap();
            let doc = crate::block::builder::derive_doc_id(&root);
            let metadata =
                BlockMetadata::normal(&doc, users_collection_id(), "peer", Some("peer"), false);
            let error = handler
                .process_collection_delta(&cid, &carrier, &payload, &metadata, 0)
                .await
                .unwrap_err();
            let crate::Error::Merge(error) = error else {
                panic!("expected the owning merge error, got {error:?}");
            };
            match (kind, *error) {
                (0, MergeError::HistoryRequired) => {}
                (1, MergeError::HistoryAborted(rejection)) => {
                    assert_eq!(rejection.root, root);
                    assert_eq!(rejection.context, [3; 32]);
                    assert_eq!(rejection.generation, [4; 16]);
                    assert_eq!(rejection.reason, "bad ancestor");
                }
                (2, MergeError::NeedsDecryptionKey(cid)) => assert_eq!(cid, root),
                (3, MergeError::DepthExceeded { cid, depth: 99 }) => assert_eq!(cid, root),
                (_, error) => panic!("driver error {kind} was replaced: {error}"),
            }
        }
    })
    .unwrap();
}
