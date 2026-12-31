use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, CollectionDeltaPayload, CrdtDelta, DAGLink};
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_node::Node;
use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

#[derive(Clone, Debug, Serialize)]
struct Recover;

impl Action for Recover {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(recover());
    }
}

#[test]
#[mantra_macros::req_test("defra.document.collection_link_recovery")]
fn redelivery_completes_an_ancestor_without_replacing_the_root() {
    testo::action::execute::<State, Recover, Recover>(
        State::default(),
        &[ActionInstance::Sync(Recover)],
    );
}

async fn heads(node: &Node) -> Vec<Cid> {
    let db = node.database();
    let ledger = db.get_collection("Ledger").unwrap().unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let heads = db::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        ledger.resolved_root_id(),
    )
    .await
    .unwrap();
    let _ = txn.discard();
    heads.live
}

async fn entries(node: &Node) -> Vec<String> {
    let result = node.execute("query { Ledger { entry } }").await;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mut entries: Vec<_> = result.data.unwrap()["Ledger"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["entry"].as_str().unwrap().to_owned())
        .collect();
    entries.sort_unstable();
    entries
}

async fn recover() {
    const SDL: &str = "type Ledger @branchable { entry: String }";
    let source = integration_test::node_builder().build().await.unwrap();
    let receiver = integration_test::node_builder().build().await.unwrap();
    source.add_collection(SDL).await.unwrap();
    receiver.add_collection(SDL).await.unwrap();
    let schema = query::parse_sdl(SDL).unwrap().remove(0);
    let source_blocks = DefraBlockstore::new(source.database().store().clone(), false)
        .placed_on(source.database().pool());
    let blocks = Arc::new(
        DefraBlockstore::new(receiver.database().store().clone(), false)
            .placed_on(receiver.database().pool()),
    );
    let handler = DbMergeHandler::new(receiver.database().clone(), blocks.clone());

    // Deliver ordinary document commits but withhold one historical field.
    let mut docs = Vec::new();
    for entry in ["late", "sibling", "current"] {
        let created = source
            .execute(&format!(
                r#"mutation {{ add_Ledger(input: {{entry: "{entry}"}}) {{ _version {{ cid }} }} }}"#
            ))
            .await;
        assert!(created.errors.is_empty(), "{:?}", created.errors);
        let doc: Cid = created.data.unwrap()["add_Ledger"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = source_blocks.get(&doc).await.unwrap().unwrap();
        blocks.put(&doc, &bytes).await.unwrap();
        let field = Block::from_dag_cbor(&bytes).unwrap().links.unwrap()[0].link;
        if entry != "late" {
            blocks
                .put(&field, &source_blocks.get(&field).await.unwrap().unwrap())
                .await
                .unwrap();
        }
        docs.push((doc, field));
    }
    let frame = |priority, parents, links: &[Cid]| {
        let block = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: schema.version_id.clone(),
                priority,
            }),
            parents,
            links
                .iter()
                .map(|cid| DAGLink::new("_head", *cid))
                .collect(),
        );
        (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
    };
    let (ancestor, earlier) = frame(1, vec![], &[docs[0].0, docs[1].0]);
    let (root, current) = frame(2, vec![ancestor], &[docs[2].0]);
    let metadata = || BlockMetadata::normal("", &schema.collection_id, "peer", Some("peer"), false);
    blocks.put(&ancestor, &earlier).await.unwrap();
    blocks.put(&root, &current).await.unwrap();
    handler
        .handle_block(&root, &current, metadata())
        .await
        .unwrap();
    assert_eq!(entries(&receiver).await, ["current", "sibling"]);
    assert_eq!(heads(&receiver).await, [root]);

    let late = docs[0].1;
    blocks
        .put(&late, &source_blocks.get(&late).await.unwrap().unwrap())
        .await
        .unwrap();
    handler
        .handle_block(&ancestor, &earlier, metadata())
        .await
        .unwrap();
    assert_eq!(entries(&receiver).await, ["current", "late", "sibling"]);
    assert_eq!(heads(&receiver).await, [root]);

    // A later collection frame can reference the applied document even
    // when the receiver no longer holds the field block.
    blocks.delete(&late).await.unwrap();
    let (next, data) = frame(3, vec![root], &[docs[0].0]);
    blocks.put(&next, &data).await.unwrap();
    handler
        .handle_block(&next, &data, metadata())
        .await
        .unwrap();
    assert_eq!(heads(&receiver).await, [next]);
    drop(handler);
    drop(blocks);
    drop(source_blocks);
    receiver.shutdown().await.unwrap();
    source.shutdown().await.unwrap();
}
