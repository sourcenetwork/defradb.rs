use super::committed_lenses::{write_lens_config, PreparedLens};
use super::prepared_path::recover_path_modules;
use crate::DB;
use lens::{LensConfig, LensModule};
use storage::RegolithStore;
use storage::{corekv::Key, keys::systemstore::LensConfigKey};

fn config(path: &str) -> LensConfig {
    let mut module = LensModule::from_path(path);
    module.inverse = true;
    module.arguments = Some(serde_json::json!({"field": "name", "amount": 3}));
    LensConfig::new("before", "after", module)
}

#[test]
fn preparation_freezes_path_only_but_preserves_dual_source() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("module.wasm");
        let path = path.to_str().unwrap();
        std::fs::write(path, b"original").unwrap();
        let original = config(path);
        let prepared = PreparedLens::new(original.clone(), None).await.unwrap();
        std::fs::write(path, b"replacement").unwrap();
        let module = &prepared.config.lenses[0];
        assert_eq!(module.path, None);
        assert_eq!(module.module.as_deref(), Some(b"original".as_slice()));
        assert_eq!(module.inverse, original.lenses[0].inverse);
        assert_eq!(module.arguments, original.lenses[0].arguments);
        assert_eq!(prepared.config.source_collection_version_id, "before");
        assert_eq!(prepared.config.destination_collection_version_id, "after");
        let from_bytes = PreparedLens::new(prepared.config.clone(), None)
            .await
            .unwrap();
        assert_eq!(prepared.id, from_bytes.id);

        let mut dual = original;
        dual.lenses[0].module = Some(b"ignored".to_vec());
        let prepared = PreparedLens::new(dual.clone(), None).await.unwrap();
        assert_eq!(prepared.config, dual);
        let mut expected = dual;
        expected.lenses[0].path = None;
        expected.lenses[0].module = Some(b"replacement".to_vec());
        assert_eq!(
            prepared.id,
            PreparedLens::new(expected, None).await.unwrap().id
        );
    })
    .unwrap();
}

#[test]
fn legacy_recovery_checks_blocks_and_preserves_the_record() {
    workers::block_on(async {
        for size in [8, 1_048_577] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("module.wasm");
            let path = path.to_str().unwrap();
            let bytes = vec![42; size];
            std::fs::write(path, &bytes).unwrap();
            let original = config(path);
            let prepared = PreparedLens::new(original.clone(), None).await.unwrap();
            let db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            prepared
                .write(&txn.blockstore().unwrap(), &txn.systemstore().unwrap())
                .await
                .unwrap();
            write_lens_config(&txn.systemstore().unwrap(), &prepared.id, &original)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            std::fs::remove_file(path).unwrap();

            let txn = db.new_txn(true).await.unwrap();
            let blocks = txn.blockstore().unwrap();
            let mut recovered = original.clone();
            recover_path_modules(&blocks, &prepared.id, &mut recovered)
                .await
                .unwrap();
            assert_eq!(recovered, prepared.config);
            let key = LensConfigKey::new(prepared.id.to_string()).bytes();
            assert_eq!(
                txn.systemstore().unwrap().get(&key).await.unwrap().unwrap(),
                serde_json::to_vec(&original).unwrap()
            );
            let mut mismatched = original.clone();
            mismatched.lenses[0].inverse = false;
            assert!(recover_path_modules(&blocks, &prepared.id, &mut mismatched)
                .await
                .unwrap_err()
                .to_string()
                .contains("module metadata differs"));
            let mut mismatched = original.clone();
            mismatched.lenses.push(LensModule::default());
            assert!(recover_path_modules(&blocks, &prepared.id, &mut mismatched)
                .await
                .unwrap_err()
                .to_string()
                .contains("module count differs"));
            drop(blocks);
            txn.discard().unwrap();

            let txn = db.new_txn(false).await.unwrap();
            let root: cid::Cid = prepared.id.0.parse().unwrap();
            txn.blockstore()
                .unwrap()
                .set(&root.to_bytes(), b"corrupt")
                .await
                .unwrap();
            txn.commit().await.unwrap();
            let txn = db.new_txn(true).await.unwrap();
            let error = recover_path_modules(
                &txn.blockstore().unwrap(),
                &prepared.id,
                &mut original.clone(),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(error.contains("cannot recover path-only lens"), "{error}");
            assert!(
                error.contains("restore the lens blocks and configuration from a backup or peer"),
                "{error}"
            );
            txn.discard().unwrap();
            let txn = db.new_txn(false).await.unwrap();
            txn.blockstore()
                .unwrap()
                .delete(&root.to_bytes())
                .await
                .unwrap();
            txn.commit().await.unwrap();
            let txn = db.new_txn(true).await.unwrap();
            let error = recover_path_modules(
                &txn.blockstore().unwrap(),
                &prepared.id,
                &mut original.clone(),
            )
            .await
            .unwrap_err()
            .to_string();
            assert_eq!(
                error,
                format!(
                    "lens error: cannot recover path-only lens {} from stored blocks: missing block {root}; restore the lens blocks and configuration from a backup or peer",
                    prepared.id,
                ),
            );

            let mut dual = original.clone();
            dual.lenses[0].module = Some(b"inline fallback".to_vec());
            let expected = dual.clone();
            recover_path_modules(&txn.blockstore().unwrap(), &prepared.id, &mut dual)
                .await
                .unwrap();
            assert_eq!(dual, expected);
        }
    })
    .unwrap();
}
