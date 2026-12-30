use std::sync::Arc;

use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::DocMutator;
use storage::RegolithStore;

#[test]
#[mantra_macros::req_test("go.collection_version.patch.copy_field")]
fn a_copy_with_the_original_id_gets_independent_storage() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let users = || db.get_collection("Users").unwrap().unwrap().schema_arc();
        let original = users();
        let mut ada = Document::new(original.clone());
        ada.set("name", "Ada").unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let id = mutator.create("Users", ada).await.unwrap().doc_id;

        // Leave the copied FieldID in place. The patch must replace only the copy's ID.
        db.patch_collection(
            &context,
            r#"[
            {"op":"copy", "from":"/Users/Fields/1", "path":"/Users/Fields/2"},
            {"op":"replace", "path":"/Users/Fields/2/Name", "value":"fax"}
        ]"#,
            None,
        )
        .await
        .unwrap();
        let patched = users();
        let name = &original.field_by_name("name").unwrap().id;
        assert_eq!(&patched.field_by_name("name").unwrap().id, name);
        let fax = &patched.field_by_name("fax").unwrap().id;
        assert!(!fax.is_empty());
        assert_ne!(fax, name);

        let mut doc = mutator.get_for_update("Users", &id).await.unwrap().unwrap();
        let ada = NormalValue::String("Ada".into());
        assert_eq!(doc.get("name"), Some(&ada));
        assert!(doc.get("fax").is_none_or(NormalValue::is_nil));
        doc.set("fax", "123").unwrap();
        mutator
            .update("Users", doc, ["fax".to_string()].into_iter().collect())
            .await
            .unwrap();
        let saved = mutator.get_for_update("Users", &id).await.unwrap().unwrap();
        assert_eq!(saved.get("name"), Some(&ada));
        assert_eq!(saved.get("fax"), Some(&NormalValue::String("123".into())));
    })
    .unwrap();
}
