use super::{prepare_changed, VersionWriteOptions};
use schema::{CType, FieldDescription, FieldKind};

#[test]
fn patch_commit_owes_prepared_migration_bytes() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copy.wasm");
        let original = b"original";
        std::fs::write(&path, original).unwrap();
        let mut db = crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
        db.set_lens_store(std::sync::Arc::new(lens::MemoryTransformStore::new()));
        let context = defra_core::RequestContext::ambient();
        let old = db
            .add_collection(&context, "type Users { name: String }")
            .await
            .unwrap()
            .remove(0);
        let mut new = old.clone();
        new.fields.push(FieldDescription::new(
            "",
            "fullName",
            FieldKind::string(),
            CType::LwwRegister,
        ));
        prepare_changed(&mut new, &old).unwrap();
        let config =
            lens::LensConfig::new("", "", lens::LensModule::from_path(path.to_str().unwrap()));
        let mut txn = db.new_txn(false).await.unwrap();
        db.store_new_version(
            &mut txn,
            new,
            &old,
            &context,
            VersionWriteOptions {
                is_active_explicitly_set: false,
                policy_bound: false,
                lens_store: std::sync::Arc::new(crate::txn::lenses::TxnLensStore::new(
                    db.lens_store().clone(),
                )),
            },
            Some(config),
        )
        .await
        .unwrap();
        std::fs::remove_file(path).unwrap();
        txn.commit().await.unwrap();

        let listed = db.lens_store().list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed.values().next().unwrap(),
            &[lens::LensModule::from_bytes(original.to_vec())],
        );
    })
    .unwrap();
}
