//! A patch that rewrites another collection is refused for the names of that
//! collection as it is for the names of the ones it patches.

use db::database::DB;
use db::Error;
use storage::corekv::Key as _;
use storage::RegolithStore;

/// Another collection holds a field whose name is not a GraphQL name. Patching
/// the collection it points to completes a one-to-one relation, which rewrites
/// the other collection: the patch is refused as an invalid patch, the status
/// the names of the collections it patches get.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_that_rewrites_a_collection_holding_a_bad_name_is_an_invalid_patch() {
    workers::block_on(async {
        let context = defra_core::RequestContext::ambient();
        let db = std::sync::Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, "type TargetA { title: String }")
            .await
            .unwrap();
        let primary_b = db
            .add_collection(
                &context,
                r#"type PrimaryB { name: String, a: TargetA @primary @relation(name: "ab_link") }"#,
            )
            .await
            .unwrap()
            .remove(0);

        let mut tampered = primary_b.clone();
        tampered.fields.push(schema::FieldDescription::new(
            tampered.fields.len().to_string(),
            "bad field } { _docID",
            schema::FieldKind::string(),
            schema::CType::LwwRegister,
        ));
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(
                &storage::keys::systemstore::CollectionKey::new(&tampered.version_id).bytes(),
                &serde_json::to_vec(&tampered).unwrap(),
            )
            .await
            .unwrap();
        txn.force_commit().await.unwrap();
        db.reload_cache().await.unwrap();

        let patch = format!(
            r#"[{{"op":"add","path":"/TargetA/Fields/-","value":{{"Name":"b","Kind":{{"CollectionID":"{}","Array":false}},"RelationName":"ab_link","IsPrimary":false}}}}]"#,
            primary_b.collection_id
        );
        let error = db
            .patch_collection(&context, &patch, None)
            .await
            .expect_err("the rewrite of a collection holding a bad name is refused");
        assert!(matches!(error, Error::InvalidSchemaPatch(_)), "{error:?}");
        assert!(
            error
                .to_string()
                .contains(&schema::name_refusal("bad field } { _docID")),
            "{error}"
        );
    })
    .unwrap();
}
