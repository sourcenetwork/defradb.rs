//! A store migrated from v0.15 keeps each document's old DocID as an alias of
//! its new one. Access control files documents under the new one only.

use acp::DocumentACP;
use defra_node::{Node, NodeBuilder};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;

use crate::outcome::Result;
use crate::v015_store_migration::{materialize_fixture, REKEYED_TASKS, TASK_COLLECTION_ID};

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const POLICY: &str = "name: Tasks\nresources:\n  - name: tasks\n    relations:\n      - name: reader\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n      - name: delete\n";

/// What `request` answers `actor`, or an unnamed caller.
async fn answer(node: &Node, actor: Option<&str>, request: &str) -> Value {
    let mut request = query::QueryRequest::new(request);
    if let Some(actor) = actor {
        request = request.with_identity(Some(identity::Did::new(actor).unwrap()));
    }
    let response = node.execute_request(request).await;
    if response.errors.is_empty() {
        response.data.unwrap_or_default()
    } else {
        json!({ "errors": response.errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>() })
    }
}

/// Before the migration, as a v0.15 node left a store whose `Task` collection
/// has a policy: the definition names the policy, and every document is
/// registered to its owner under the DocID v0.15 gave it.
async fn put_tasks_under_a_policy(path: &Path) -> Result<()> {
    let store = Arc::new(storage::RegolithStore::open(
        path.to_str().expect("fixture path contains non-UTF-8"),
    )?);
    let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(Arc::clone(&store)));
    let access = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar.clone()));
    let database = db::DB::from_arc(Arc::clone(&store))?;
    database.set_document_acp(access.clone());
    database.set_dac_policies(Arc::new(db::DacPolicies::local(zanzibar)));
    let owner = identity::Did::new(OWNER).unwrap();
    let context = defra_core::RequestContext::ambient().with_identity(Some(OWNER.to_owned()));
    let policy = database
        .add_dac_policy_with_counter_as(&context, POLICY, 1)
        .await?;
    for (_, old_doc_id, _) in REKEYED_TASKS {
        access
            .register_doc_object(&owner, &policy, "tasks", old_doc_id, &[])
            .await?;
    }
    let txn = database.new_txn(false).await?;
    {
        let systemstore = txn.systemstore()?;
        let key = CollectionKey::new(TASK_COLLECTION_ID).bytes();
        let stored = systemstore.get(&key).await.map_err(db::Error::from)?;
        let mut definition: Value = serde_json::from_slice(&stored.expect("the Task definition"))?;
        definition["Policy"] = json!({ "ID": policy, "ResourceName": "tasks" });
        systemstore
            .set(&key, &serde_json::to_vec(&definition)?)
            .await
            .map_err(db::Error::from)?;
    }
    txn.commit().await?;
    database.close().await?;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
fn an_old_doc_id_is_decided_as_its_document() -> Result<()> {
    workers::block_on(async {
        let directory = tempfile::tempdir()?;
        let path = materialize_fixture(directory.path())?;
        put_tasks_under_a_policy(&path).await?;
        let node = NodeBuilder::default().data_path(&path).build().await?;

        let [(_, old_1, new_1), (_, old_2, new_2), _] = REKEYED_TASKS;
        let mut seen = Vec::new();
        for (actor, name) in [(Some(STRANGER), "stranger"), (None, "anonymous")] {
            for (what, request) in [
                ("read canonical", format!(r#"query {{ Task(docID: "{new_1}") {{ _docID note }} }}"#)),
                ("read old", format!(r#"query {{ Task(docID: "{old_1}") {{ _docID note }} }}"#)),
                ("update old", format!(r#"mutation {{ update_Task(docID: "{old_1}", input: {{note: "{name} was here"}}) {{ _docID note }} }}"#)),
                ("delete old", format!(r#"mutation {{ delete_Task(docID: "{old_2}") {{ _docID }} }}"#)),
            ] {
                seen.push(json!({ "by": name, "what": what, "answer": answer(&node, actor, &request).await }));
            }
        }
        let kept = answer(
            &node,
            Some(OWNER),
            &format!(r#"query {{ Task(docID: ["{new_1}", "{new_2}"], order: {{task_id: ASC}}) {{ _docID note }} }}"#),
        )
        .await;
        seen.push(json!({ "by": "owner", "what": "what is left", "answer": kept }));
        for (what, request) in [
            ("update old", format!(r#"mutation {{ update_Task(docID: "{old_1}", input: {{note: "by its owner"}}) {{ _docID note }} }}"#)),
            ("delete old", format!(r#"mutation {{ delete_Task(docID: "{old_2}") {{ _docID }} }}"#)),
        ] {
            seen.push(json!({ "by": "owner", "what": what, "answer": answer(&node, Some(OWNER), &request).await }));
        }

        let mut expected = Vec::new();
        for name in ["stranger", "anonymous"] {
            for (what, key) in [
                ("read canonical", "Task"),
                ("read old", "Task"),
                ("update old", "update_Task"),
                ("delete old", "delete_Task"),
            ] {
                expected.push(json!({ "by": name, "what": what, "answer": { key: [] } }));
            }
        }
        expected.push(json!({ "by": "owner", "what": "what is left", "answer": { "Task": [
            { "_docID": new_1, "note": "updated" },
            { "_docID": new_2, "note": "second" },
        ] } }));
        // The owner writes through an old DocID and is answered with the new.
        expected.push(json!({ "by": "owner", "what": "update old", "answer": { "update_Task": [
            { "_docID": new_1, "note": "by its owner" },
        ] } }));
        expected.push(json!({ "by": "owner", "what": "delete old", "answer": { "delete_Task": [
            { "_docID": new_2 },
        ] } }));
        assert_eq!(
            seen,
            expected,
            "{}",
            serde_json::to_string_pretty(&seen).unwrap()
        );
        node.shutdown().await.unwrap();
        Ok(())
    })
    .unwrap()
}
