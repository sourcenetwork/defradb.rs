//! Compare the raw email part as well as the row: a clear has a priority but
//! no materialized value. Use a request pin without changing the active schema.
use crdt::stored::{StoredDocument, StoredField};
use db::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use defra_node::{Node, NodeBuilder, StoreProfile};
use document::{DocID, Document};
use query::{DocMutator, QueryRequest};
use serde_json::{json, Value};
use std::path::Path;

async fn open(path: &Path) -> Node {
    NodeBuilder::default()
        .data_path(path)
        .with_store_profile(StoreProfile::Embedded)
        .build()
        .await
        .unwrap()
}

async fn request(node: &Node, query: &str, pin: Option<&str>) -> Value {
    let mut req = QueryRequest::new(query);
    req.context = RequestContext::ambient().with_collection_version(pin.map(str::to_owned));
    let answer = node.runner().execute(req).await;
    assert!(answer.errors.is_empty(), "{query}: {:?}", answer.errors);
    answer.data.unwrap()
}

async fn add(node: &Node, fields: Value) -> DocID {
    let db = node.database();
    let schema = db.require_collection("Users").unwrap().schema_arc();
    let doc = Document::from_json_str(&fields.to_string(), schema).unwrap();
    AutoCommitMutator::new(db.clone())
        .create("Users", doc)
        .await
        .unwrap()
        .doc_id
}

async fn email(db: &DB, id: &DocID) -> Option<(u32, StoredField)> {
    let txn = db.new_txn(true).await.unwrap();
    let users = db.require_collection("Users").unwrap();
    let short = users
        .resolve_doc_short_id(&txn.systemstore().unwrap(), id)
        .await
        .unwrap()
        .unwrap();
    let bytes = txn
        .datastore()
        .unwrap()
        .get(&users.doc_key(short))
        .await
        .unwrap()
        .unwrap();
    txn.discard().unwrap();
    StoredDocument::decode(&bytes)
        .unwrap()
        .fields
        .into_iter()
        .find(|(_, part)| part.name == "email")
}

async fn edit(pinned: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store");
    let node = open(&path).await;
    let db = node.database();
    let ctx = RequestContext::ambient();
    db.add_collection(&ctx, "type Users @branchable { name: String }")
        .await
        .unwrap();
    let old = db
        .require_collection("Users")
        .unwrap()
        .version_id()
        .to_owned();
    let untouched = add(&node, json!({"name":"Original"})).await;
    db.patch_collection(
        &ctx,
        r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
        None,
    )
    .await
    .unwrap();
    let new = db
        .require_collection("Users")
        .unwrap()
        .version_id()
        .to_owned();
    assert_ne!(old, new);
    let andy = add(&node, json!({"name":"Andy Jr","email":"a@example.org"})).await;
    let bea = add(&node, json!({"name":"Bea","email":"b@example.org"})).await;
    let before = email(db, &andy).await.unwrap();
    request(
        &node,
        &format!(r#"mutation {{ update_Users(docIDs:["{andy}"],input:{{name:"Andy"}}){{name}} }}"#),
        None,
    )
    .await;
    assert_eq!(email(db, &andy).await.as_ref(), Some(&before));
    request(
        &node,
        &format!(r#"mutation {{ update_Users(docIDs:["{bea}"],input:{{email:null}}){{email}} }}"#),
        None,
    )
    .await;
    let cleared = email(db, &bea).await.unwrap();
    assert_eq!(cleared.1.priority, 2);
    assert!(cleared.1.value.is_empty());

    if !pinned {
        db.set_active_collection_version(&old).await.unwrap();
    }
    let batch = format!(
        r#"mutation {{
        renamed:update_Users(docIDs:["{andy}"],input:{{name:"Andrew"}}){{name}}
        other:update_Users(docIDs:["{bea}"],input:{{name:"Beth"}}){{name}}
    }}"#
    );
    let updated = request(&node, &batch, pinned.then_some(old.as_str())).await;
    assert_eq!(
        updated,
        json!({"renamed":[{"name":"Andrew"}],"other":[{"name":"Beth"}]})
    );
    let txn = db.new_txn(true).await.unwrap();
    let users = db.require_collection("Users").unwrap();
    let stored = users
        .get_by_doc_id(
            &txn.datastore().unwrap(),
            &txn.systemstore().unwrap(),
            &andy,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.collection_version_id(), Some(old.as_str()));
    txn.discard().unwrap();
    assert_eq!(email(db, &andy).await.as_ref(), Some(&before));
    assert_eq!(email(db, &bea).await.as_ref(), Some(&cleared));
    if !pinned {
        db.set_active_collection_version(&new).await.unwrap();
    }
    let query = "{ Users(order:{name:ASC}) { name email } }";
    let expected = json!({"Users":[{"name":"Andrew","email":"a@example.org"},{"name":"Beth","email":null},{"name":"Original","email":null}]});
    assert_eq!(request(&node, query, None).await, expected);
    node.shutdown().await.unwrap();
    drop(node);
    let node = open(&path).await;
    assert_eq!(request(&node, query, None).await, expected);
    assert_eq!(email(node.database(), &andy).await, Some(before));
    assert_eq!(email(node.database(), &bea).await, Some(cleared));
    assert_eq!(email(node.database(), &untouched).await, None);
    node.shutdown().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.older_write")]
fn a_name_edit_at_the_old_version_keeps_the_newer_email() {
    workers::block_on(edit(false)).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.older_write")]
fn a_pinned_batch_keeps_both_the_email_and_its_clear() {
    workers::block_on(edit(true)).unwrap();
}
