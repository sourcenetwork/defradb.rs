//! The definition of a collection with a policy, received as a peer sends it:
//! the receiver derives the collection ID its author derived and rebuilds the
//! policy reference, owner, nonce and revision included, from the block.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use db::DB;
use defra_core::block::{Block, CrdtDelta};
use defra_core::merge::{BlockMetadata, MergeOutcome};
use storage::RegolithStore;

use super::relationships::node;

/// The definition block of `Users` on `from`, with its field blocks put in
/// `to`'s blockstore.
async fn handed(
    from: &DefraBlockstore<RegolithStore>,
    to: &DefraBlockstore<RegolithStore>,
    version: &Cid,
) -> Block {
    let bytes = from.get(version).await.unwrap().unwrap();
    let block = Block::from_dag_cbor(&bytes).unwrap();
    for link in block.links.iter().flatten() {
        let field = from.get(&link.link).await.unwrap().unwrap();
        to.put(&link.link, &field).await.unwrap();
    }
    block
}

async fn merge(
    db: &Arc<DB<RegolithStore>>,
    blocks: &Arc<DefraBlockstore<RegolithStore>>,
    version: &Cid,
    block: &Block,
) -> MergeOutcome {
    let bytes = block.to_dag_cbor().unwrap();
    blocks.put(version, &bytes).await.unwrap();
    let CrdtDelta::CollectionDefinition(payload) = &block.delta else {
        panic!("not a collection definition");
    };
    DbMergeHandler::new(db.clone(), blocks.clone())
        .process_collection_definition_delta(
            version,
            block,
            payload,
            &BlockMetadata::normal("", "", "peer", None, false),
        )
        .await
        .unwrap()
}

#[test]
fn a_received_policy_collection_keeps_its_id_and_policy() {
    workers::block_on(async {
        let author = node().await;
        let defined = author.db.get_collection("Users").unwrap().unwrap();
        let defined = defined.schema().clone();
        let policy = defined.policy.clone().unwrap();
        assert!(policy.owner.is_some() && policy.revision.is_some());
        assert_ne!(defined.collection_id, defined.version_id);
        let version: Cid = defined.version_id.parse().unwrap();

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let receiver = Arc::new(DB::from_arc(store.clone()).unwrap());
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let from = DefraBlockstore::new(author.store.clone(), false);
        let block = handed(&from, &blocks, &version).await;
        let outcome = merge(&receiver, &blocks, &version, &block).await;
        assert!(outcome.is_merged(), "{outcome:?}");

        let synced = receiver
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .find(|held| held.version_id == defined.version_id)
            .unwrap();
        assert_eq!(synced.collection_id, defined.collection_id);
        assert_eq!(synced.policy, Some(policy));
    })
    .unwrap()
}

#[test]
fn a_policy_reference_its_commitments_do_not_name_is_rejected() {
    workers::block_on(async {
        let author = node().await;
        let defined = author.db.get_collection("Users").unwrap().unwrap();
        let version: Cid = defined.schema().version_id.parse().unwrap();

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let receiver = Arc::new(DB::from_arc(store.clone()).unwrap());
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let from = DefraBlockstore::new(author.store.clone(), false);
        let mut block = handed(&from, &blocks, &version).await;
        if let CrdtDelta::CollectionDefinition(payload) = &mut block.delta {
            payload.policy_reference.as_mut().unwrap().owner = "did:key:someone-else".into();
        }
        let forged = block.generate_cid().unwrap();
        assert!(matches!(
            merge(&receiver, &blocks, &forged, &block).await,
            MergeOutcome::Rejected { .. }
        ));
    })
    .unwrap()
}
