//! A store written when position records kept whole entry keys still drains
//! and reads right, and each record it rewrites keeps field values alone.

use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::{index_position_prefix, IndexDataStoreKey};
use storage::RegolithStore;

use super::{Node, COLLECTION};

/// Every record of the index, key and value.
async fn records(node: &Node, short_id: u32) -> Vec<(Vec<u8>, Vec<u8>)> {
    let txn = node.db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(index_position_prefix(short_id, node.index_id)))
        .await
        .unwrap();
    let mut records = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        records.push((pair.key, pair.value.to_vec()));
    }
    iter.close().await.unwrap();
    records
}

/// Each legacy record names both documents' entries, one owned and one foreign.
async fn write_mixed_whole_keys(node: &Node, short_id: u32) {
    let records = records(node, short_id).await;
    assert_eq!(records.len(), 2, "both documents have a record");
    let txn = node.db.new_txn(false).await.unwrap();
    {
        let datastore = txn.datastore().unwrap();
        let mut iter = datastore
            .iterator(
                IterOptions::new()
                    .with_prefix(IndexDataStoreKey::index_prefix(short_id, node.index_id))
                    .with_keys_only(true),
            )
            .await
            .unwrap();
        let mut whole = Vec::new();
        let mut entries = 0;
        while let Some(pair) = iter.next().await.unwrap() {
            whole.extend_from_slice(&u32::try_from(pair.key.len()).unwrap().to_be_bytes());
            whole.extend_from_slice(&pair.key);
            entries += 1;
        }
        iter.close().await.unwrap();
        assert_eq!(entries, 2, "both documents have a stored entry");
        for (key, _) in &records {
            datastore.set(key, &whole).await.unwrap();
        }
    }
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn deleting_a_legacy_record_preserves_live_foreign_keys() {
    workers::block_on(async {
        let node = Node::open().await;
        node.create("a", 1).await;
        let b = node.create("b", 2).await;
        let short_id = node
            .db
            .require_collection(COLLECTION)
            .unwrap()
            .resolved_root_id();
        write_mixed_whole_keys(&node, short_id).await;

        // Both keys named in b's record still exist when its deletion drains.
        node.run(&format!(
            r#"mutation {{ delete_Tallies(docID: "{b}") {{ _docID }} }}"#
        ))
        .await;
        node.drain().await;
        assert_eq!(node.stored_at(2).await, 0);
        assert_eq!(node.stored_at(1).await, 1);
        assert_eq!(node.names("{count: {_eq: 1}}", "{count: ASC}").await, ["a"]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn records_of_whole_keys_still_move_their_entries() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, short_id) = {
            let node = Node::on(RegolithStore::open(dir.path()).unwrap(), true).await;
            let a = node.create("a", 1).await;
            let b = node.create("b", 2).await;
            let short_id = node
                .db
                .require_collection(COLLECTION)
                .unwrap()
                .resolved_root_id();
            write_mixed_whole_keys(&node, short_id).await;
            node.db.close().await.unwrap();
            (a, b, short_id)
        };
        let node = Node::on(RegolithStore::open(dir.path()).unwrap(), false).await;
        let whole: Vec<usize> = records(&node, short_id)
            .await
            .iter()
            .map(|(_, value)| value.len())
            .collect();

        node.increment(&a, 4).await;
        assert_eq!(
            node.names("{count: {_eq: 1}}", "{count: ASC}").await,
            Vec::<String>::new(),
            "the old count no longer matches after the increment"
        );
        assert_eq!(
            node.names("{count: {_eq: 2}}", "{count: ASC}").await,
            ["b"],
            "the same record must not hide the settled document's entry"
        );
        node.drain().await;
        assert_eq!(node.stored_at(1).await, 0);
        assert_eq!(node.stored_at(5).await, 1);
        assert_eq!(
            node.stored_at(2).await,
            1,
            "moving a must not remove b's entry from the stored index"
        );
        node.run(&format!(
            r#"mutation {{ delete_Tallies(docID: "{b}") {{ _docID }} }}"#
        ))
        .await;
        node.drain().await;
        assert_eq!(
            node.stored_at(2).await,
            0,
            "deleting b removes its own entry"
        );
        assert_eq!(node.stored_at(5).await, 1);
        assert_eq!(node.names("{count: {_eq: 5}}", "{count: ASC}").await, ["a"]);
        let rewritten = records(&node, short_id).await;
        assert_eq!(rewritten.len(), 1, "the deleted document lost its record");
        let (_, value) = &rewritten[0];
        assert_eq!(
            value[..4],
            [0; 4],
            "the rewritten record keeps field values"
        );
        assert!(
            whole.iter().all(|&len| value.len() < len),
            "{} bytes against {whole:?}",
            value.len()
        );
    })
    .unwrap();
}
