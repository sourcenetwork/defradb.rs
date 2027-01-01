//! A missing data directory is part of the on-disk rewrite protocol.
use std::{fs, path::Path};

use defra_core::RequestContext;
use defra_node::{NodeBuilder, StoreProfile};
use serde_json::json;
use storage::corekv::{IterOptions, Store};
use storage::{RegolithStore, RegolithStoreOptions};

fn builder(path: &Path) -> NodeBuilder {
    integration_test::node_builder()
        .with_store_profile(StoreProfile::Embedded)
        .data_path(path)
}

// Start with a fresh nested path. Use a real store so that opening an empty
// replacement can't be mistaken for restoring the original.
async fn seed(path: &Path) {
    let node = builder(path).build().await.unwrap();
    node.database()
        .add_collection(&RequestContext::ambient(), "type Entry { value: String }")
        .await
        .unwrap();
    let result = node
        .execute(r#"mutation { add_Entry(input: {value: "intact"}) { value } }"#)
        .await;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(
        result.data,
        Some(json!({"add_Entry": [{"value": "intact"}]}))
    );
    node.shutdown().await.unwrap();
}

async fn entries(path: &Path) -> Vec<(Vec<u8>, Vec<u8>)> {
    let store = RegolithStore::open_with_options(path, RegolithStoreOptions::embedded()).unwrap();
    let txn = store.new_txn(true).await.unwrap();
    let mut iter = txn.iterator(IterOptions::new()).await.unwrap();
    let mut entries = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        entries.push((pair.key.to_vec(), pair.value.to_vec()));
    }
    iter.close().await.unwrap();
    drop(iter);
    txn.discard();
    store.close().await.unwrap();
    entries
}

#[test]
#[mantra_macros::req_test("defra.storage.rewrite.recovery")]
fn a_missing_root_restores_the_original_store_before_cleanup() {
    workers::block_on(async {
        for with_copy in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("fresh/nested/store");
            let legacy = root.with_extension("legacy");
            let copy = root.with_extension("rewrite");
            seed(&root).await;
            let before = entries(&root).await;
            fs::rename(&root, &legacy).unwrap();
            if with_copy {
                fs::create_dir(&copy).unwrap();
                fs::write(copy.join("unfinished"), b"partial").unwrap();
            }

            let node = builder(&root).build().await.unwrap();
            let result = node.execute("{ Entry { value } }").await;
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.data, Some(json!({"Entry": [{"value": "intact"}]})));
            node.shutdown().await.unwrap();
            drop(node);
            assert!(!legacy.try_exists().unwrap());
            assert!(!copy.try_exists().unwrap());
            assert_eq!(entries(&root).await, before);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.storage.rewrite.recovery")]
fn a_lone_rewrite_is_refused_and_preserved() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("fresh/nested/store");
        let copy = root.with_extension("rewrite");
        seed(&root).await;
        let before = entries(&root).await;
        fs::rename(&root, &copy).unwrap();

        let Err(error) = builder(&root).build().await else {
            panic!("opened a new store over an unfinished rewrite");
        };
        let message = error.to_string();
        assert!(message.contains("found an unfinished rewrite"), "{message}");
        assert!(
            message.contains("restore the store and open it again"),
            "{message}"
        );
        assert!(!root.try_exists().unwrap());
        assert!(copy.is_dir());
        assert_eq!(entries(&copy).await, before);
    })
    .unwrap();
}
