use super::{prepare_changed, VersionWriteOptions};
use schema::{CType, FieldDescription, FieldKind};

#[test]
fn patch_commit_owes_prepared_migration_bytes() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copy.wasm");
        let original = b"original";
        std::fs::write(&path, original).unwrap();
        let options = crate::DbOptions::new().with_development(true);
        let mut raw =
            crate::DB::with_options(storage::RegolithStore::in_memory().unwrap(), options).unwrap();
        raw.set_lens_store(std::sync::Arc::new(lens::MemoryTransformStore::new()));
        let db = std::sync::Arc::new(raw);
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

/// A version whose placeholder names a lens the store no longer holds is not
/// taken for one with a lens that converts: the patch is refused.
#[test]
fn a_patch_whose_registered_lens_is_gone_is_refused() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copy.wasm");
        std::fs::write(&path, b"module").unwrap();
        let context = defra_core::RequestContext::ambient();
        let kind_to_string =
            r#"[ { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" } ]"#;
        let node = || {
            let options = crate::DbOptions::new().with_development(true);
            let mut raw =
                crate::DB::with_options(storage::RegolithStore::in_memory().unwrap(), options)
                    .unwrap();
            raw.set_lens_store(std::sync::Arc::new(lens::MemoryTransformStore::new()));
            std::sync::Arc::new(raw)
        };

        // Another node makes the patch first, which gives the version ID.
        let first = node();
        let version1 = first
            .add_collection(&context, "type Users { age: Int }")
            .await
            .unwrap()
            .remove(0)
            .version_id;
        let config =
            lens::LensConfig::new("", "", lens::LensModule::from_path(path.to_str().unwrap()));
        first
            .patch_collection(&context, kind_to_string, Some(config))
            .await
            .unwrap();
        let version2 = first
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .version_id
            .clone();
        assert_ne!(version1, version2);

        let db = node();
        db.add_collection(&context, "type Users { age: Int }")
            .await
            .unwrap();
        let registered = lens::LensConfig::new(
            &version1,
            &version2,
            lens::LensModule::from_path(path.to_str().unwrap()),
        );
        let id = db.set_migration(registered, None).await.unwrap();
        db.lens_store().remove(&id).await.unwrap();

        let error = db
            .patch_collection(&context, kind_to_string, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "invalid patch: existing field changes require a lens migration; the lens \
                 registered for this version was not found. Lens: {id}"
            ),
        );
    })
    .unwrap();
}

/// A rename carries the indexes over the field to its new name, so the patch
/// makes a new version instead of refusing an index over a field it dropped.
#[test]
fn a_rename_carries_an_index_to_the_new_name() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copy.wasm");
        std::fs::write(&path, b"module").unwrap();
        let options = crate::DbOptions::new().with_development(true);
        let mut raw =
            crate::DB::with_options(storage::RegolithStore::in_memory().unwrap(), options).unwrap();
        raw.set_lens_store(std::sync::Arc::new(lens::MemoryTransformStore::new()));
        let db = std::sync::Arc::new(raw);
        let context = defra_core::RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String @index }")
            .await
            .unwrap();
        let config =
            lens::LensConfig::new("", "", lens::LensModule::from_path(path.to_str().unwrap()));
        db.patch_collection(
            &context,
            r#"[ { "op": "replace", "path": "/Users/Fields/name/Name", "value": "fullName" } ]"#,
            Some(config),
        )
        .await
        .unwrap();

        let schema = db.get_collection("Users").unwrap().unwrap();
        let schema = schema.schema();
        assert!(schema.fields.iter().any(|field| field.name == "fullName"));
        assert!(schema.fields.iter().all(|field| field.name != "name"));
        let [index] = schema.indexes.as_slice() else {
            panic!("one index stays");
        };
        assert_eq!(index.fields[0].name, "fullName");
    })
    .unwrap()
}

/// A transaction that stages a binding and aborts before it publishes it
/// leaves the entry another transaction published for the collection.
#[test]
fn an_abort_before_publishing_leaves_another_transactions_binding() {
    workers::block_on(async {
        let db = std::sync::Arc::new(
            crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap(),
        );
        let users = db
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Users @governed(root: "users-root") { name: String }"#,
            )
            .await
            .unwrap()
            .remove(0);
        let foreign = schema::PolicyDescription::new("foreign", "users");
        db.binding_policies
            .insert(users.collection_id.clone(), foreign.clone());
        let mut binds = users.clone();
        binds.policy = Some(schema::PolicyDescription::new("mine", "users"));

        let txn = db.new_txn(false).await.unwrap();
        db.stage_pending_binding(&txn, &binds).unwrap();
        txn.discard().unwrap();

        assert_eq!(db.binding_policies.get(&users.collection_id), Some(foreign));
    })
    .unwrap();
}
