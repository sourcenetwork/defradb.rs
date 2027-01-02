//! A document migration keeps each document's old DocID as an alias of its new
//! one, and access control files documents under the new one only. The aliases
//! here are written as the v0.15 migration writes them; `v015_doc_id_alias`
//! migrates a store.

use defra_node::Node;
use identity::Did;
use query::owners::DocumentAccessMode;
use serde_json::{json, Value};

const OLD: &str = "bae-11111111-1111-5111-8111-111111111111";

/// The owner holds every permission; each other one has its own relation, and
/// `admin` manages who reads.
const NOTES: &str = "name: Notes\nresources:\n  - name: notes\n    relations:\n      - name: reader\n      - name: updater\n      - name: deleter\n      - name: admin\n        manages: [reader]\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n        expr: updater\n      - name: delete\n        expr: deleter\n";

const LIBRARY: &str = "name: Library\nresources:\n  - name: author\n    relations:\n      - name: publisher\n        types: [actor]\n    permissions:\n      - name: publish\n        expr: publisher\n      - name: read\n      - name: update\n      - name: delete\n  - name: book\n    relations:\n      - name: author\n        types: [author]\n    permissions:\n      - name: read\n        expr: author->publish\n      - name: update\n      - name: delete\n    collection:\n      create: author->publish\n";

fn actor() -> Did {
    use crypto::PrivateKey;
    let key = crypto::generate_ed25519().unwrap();
    Did::new(key.public_key().did().unwrap()).unwrap()
}

/// What `request` answers `actor`: its data, or its error messages.
async fn answer(node: &Node, actor: &Did, request: &str) -> Value {
    let request = query::QueryRequest::new(request).with_identity(Some(actor.clone()));
    let response = node.execute_request(request).await;
    if response.errors.is_empty() {
        response.data.unwrap_or_default()
    } else {
        json!({ "errors": response.errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>() })
    }
}

/// The DocID of the one document `request` adds as `actor`.
async fn added(node: &Node, actor: &Did, request: &str) -> String {
    let answer = answer(node, actor, request).await;
    answer
        .as_object()
        .and_then(|data| data.values().next())
        .and_then(|rows| rows[0]["_docID"].as_str())
        .unwrap_or_else(|| panic!("{request}: {answer}"))
        .to_owned()
}

/// Keep `old` as an alias of document `doc_id`, as the v0.15 migration does.
async fn keep_alias(node: &Node, doc_id: &str, old: &str) {
    let txn = node.database().new_txn(false).await.unwrap();
    {
        let systemstore = txn.systemstore().unwrap();
        let doc = db::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .unwrap()
            .expect("a stored document");
        db::docid::map::set_doc_id_alias(
            &systemstore,
            doc.collection_short_id,
            doc.doc_short_id,
            old,
        )
        .await
        .unwrap();
    }
    txn.commit().await.unwrap();
}

/// A node with one `Note`, which `OLD` is an alias of.
async fn notes(owner: &Did) -> (Node, String) {
    let node = Node::builder().build().await.unwrap();
    let doc_id = add_note(&node, owner).await;
    (node, doc_id)
}

/// Add one `Note` of `owner`'s to `node` and keep `OLD` as its alias.
async fn add_note(node: &Node, owner: &Did) -> String {
    let policy = node
        .with_identity(owner.clone())
        .add_dac_policy(NOTES, None)
        .await
        .unwrap();
    node.with_identity(owner.clone())
        .add_collection(&format!(
            "type Note @policy(id: \"{policy}\", resource: \"notes\") {{ text: String }}"
        ))
        .await
        .unwrap();
    let doc_id = added(
        node,
        owner,
        r#"mutation { add_Note(input: {text: "kept"}) { _docID } }"#,
    )
    .await;
    keep_alias(node, &doc_id, OLD).await;
    doc_id
}

fn check(seen: &[Value], expected: &[Value]) {
    assert_eq!(
        seen,
        expected,
        "{}",
        serde_json::to_string_pretty(&seen).unwrap()
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
fn an_old_doc_id_is_written_as_its_document() {
    workers::block_on(async {
        let (owner, stranger) = (actor(), actor());
        let (node, doc_id) = notes(&owner).await;
        let update = format!(
            r#"mutation {{ update_Note(docID: "{OLD}", input: {{text: "taken"}}) {{ _docID }} }}"#
        );
        let delete = format!(r#"mutation {{ delete_Note(docID: "{OLD}") {{ _docID }} }}"#);
        let two = format!(
            r#"mutation {{ first: update_Note(docID: "{OLD}", input: {{text: "taken"}}) {{ _docID }} second: delete_Note(docID: "{OLD}") {{ _docID }} }}"#
        );
        let mut seen = vec![
            answer(&node, &stranger, &update).await,
            answer(&node, &stranger, &two).await,
        ];
        let txn = node.new_txn(false).await.unwrap();
        let response = txn
            .execute_request(
                query::QueryRequest::new(&update).with_identity(Some(stranger.clone())),
            )
            .await;
        seen.push(json!(response.data));
        txn.commit().await.unwrap();
        let batch = |who: &Did, id: &str| {
            let scope = node.with_identity(who.clone());
            let docs = [json!({ "_docID": id, "text": "saved" })];
            async move {
                let saved = scope.save_docs("Note", &docs, &Default::default()).await;
                json!(saved.map_err(|error| error.to_string()))
            }
        };
        let by_new = batch(&stranger, &doc_id).await;
        seen.push(batch(&stranger, OLD).await);
        seen.push(answer(&node, &stranger, &delete).await);
        seen.push(answer(&node, &owner, "query { Note { _docID text } }").await);

        // The owner writes through the old DocID, and is answered with the new.
        seen.push(answer(&node, &owner, &update).await);
        seen.push(batch(&owner, OLD).await);
        seen.push(answer(&node, &owner, &delete).await);
        seen.push(answer(&node, &owner, "query { Note { _docID text } }").await);
        // A save of the deleted document is refused naming the DocID the
        // caller gave, so a caller with an old one is not told the new one.
        seen.push(batch(&owner, &doc_id).await);
        seen.push(batch(&owner, OLD).await);
        seen.push(batch(&stranger, OLD).await);

        assert_eq!(
            by_new,
            json!({ "Err": "document not found or not authorized to access" })
        );
        let deleted = |named: &str| {
            json!({ "Err": format!("a document with the given ID has been deleted. DocID: {named}") })
        };
        check(
            &seen,
            &[
                json!({ "update_Note": [] }),
                json!({ "first": [], "second": [] }),
                json!({ "update_Note": [] }),
                by_new,
                json!({ "delete_Note": [] }),
                json!({ "Note": [{ "_docID": doc_id, "text": "kept" }] }),
                json!({ "update_Note": [{ "_docID": doc_id }] }),
                json!({ "Ok": [doc_id] }),
                json!({ "delete_Note": [{ "_docID": doc_id }] }),
                json!({ "Note": [] }),
                deleted(&doc_id),
                deleted(OLD),
                deleted(OLD),
            ],
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// Grant `relation` on `Note` `doc_id` to `actor`, as `owner`.
async fn grant(node: &Node, owner: &Did, doc_id: &str, relation: &str, actor: &Did) {
    node.with_identity(owner.clone())
        .add_dac_actor_relationship("Note", doc_id, relation, actor.as_str())
        .await
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
fn a_granted_actor_writes_through_an_old_doc_id() {
    workers::block_on(async {
        let (owner, editor) = (actor(), actor());
        let (node, doc_id) = notes(&owner).await;
        for relation in ["reader", "updater", "deleter"] {
            grant(&node, &owner, &doc_id, relation, &editor).await;
        }
        let update = |text: &str| {
            format!(
                r#"mutation {{ update_Note(docID: "{OLD}", input: {{text: "{text}"}}) {{ _docID text }} }}"#
            )
        };
        let delete = format!(r#"mutation {{ delete_Note(docID: "{OLD}") {{ _docID }} }}"#);
        let save = || {
            let scope = node.with_identity(editor.clone());
            let docs = [json!({ "_docID": OLD, "text": "saved" })];
            async move {
                let saved = scope.save_docs("Note", &docs, &Default::default()).await;
                json!(saved.map_err(|error| error.to_string()))
            }
        };
        let read = "query { Note { text } }";

        let mut seen = vec![answer(&node, &editor, &update("edited")).await];
        let txn = node.new_txn(false).await.unwrap();
        let response = txn
            .execute_request(
                query::QueryRequest::new(update("in a transaction"))
                    .with_identity(Some(editor.clone())),
            )
            .await;
        seen.push(json!(response.data));
        txn.commit().await.unwrap();
        seen.push(answer(&node, &owner, read).await);
        seen.push(save().await);
        seen.push(answer(&node, &owner, read).await);
        seen.push(answer(&node, &editor, &delete).await);
        seen.push(answer(&node, &owner, read).await);
        seen.push(save().await);

        let updated = |text: &str| json!({ "update_Note": [{ "_docID": doc_id, "text": text }] });
        check(
            &seen,
            &[
                updated("edited"),
                updated("in a transaction"),
                json!({ "Note": [{ "text": "in a transaction" }] }),
                json!({ "Ok": [doc_id] }),
                json!({ "Note": [{ "text": "saved" }] }),
                json!({ "delete_Note": [{ "_docID": doc_id }] }),
                json!({ "Note": [] }),
                json!({ "Err": format!("a document with the given ID has been deleted. DocID: {OLD}") }),
            ],
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.read")]
fn an_old_doc_id_is_read_as_its_document() {
    workers::block_on(async {
        let (owner, stranger, granted) = (actor(), actor(), actor());
        let node = Node::builder().build().await.unwrap();
        let policy = node
            .with_identity(owner.clone())
            .add_dac_policy(NOTES, None)
            .await
            .unwrap();
        node.add_collection(&format!(
            "type Author @policy(id: \"{policy}\", resource: \"notes\") {{ name: String written: [Book] }} type Book {{ title: String author: Author }}"
        ))
        .await
        .unwrap();
        let author = added(
            &node,
            &owner,
            r#"mutation { add_Author(input: {name: "Mike"}) { _docID } }"#,
        )
        .await;
        keep_alias(&node, &author, OLD).await;
        node.with_identity(owner.clone())
            .add_dac_actor_relationship("Author", &author, "reader", granted.as_str())
            .await
            .unwrap();
        // A relation stored before the migration holds the old DocID.
        added(
            &node,
            &owner,
            &format!(
                r#"mutation {{ add_Book(input: {{title: "Dune", author: "{OLD}"}}) {{ _docID }} }}"#
            ),
        )
        .await;
        let version = answer(&node, &owner, "query { Book { _version { cid } } }").await;
        let cid = version["Book"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap_or_else(|| panic!("{version}"))
            .to_owned();

        let history = format!(r#"query {{ Book(cid: "{cid}") {{ author {{ _docID name }} }} }}"#);
        let mut seen = Vec::new();
        for who in [&stranger, &owner, &granted] {
            seen.push(answer(&node, who, &history).await["Book"][0]["author"].take());
            seen.push(
                answer(
                    &node,
                    who,
                    &format!(r#"query {{ Author(docID: "{OLD}") {{ _docID name }} }}"#),
                )
                .await,
            );
            seen.push(answer(&node, who, "query { Book { author { name } } }").await);
            let commits = answer(
                &node,
                who,
                &format!(r#"query {{ _commits(docID: "{OLD}") {{ docID }} }}"#),
            )
            .await;
            let mut documents = commits["_commits"]
                .as_array()
                .unwrap_or_else(|| panic!("{commits}"))
                .iter()
                .map(|commit| commit["docID"].clone())
                .collect::<Vec<_>>();
            documents.dedup();
            seen.push(json!(documents));
        }

        let mike = json!({ "_docID": author, "name": "Mike" });
        // The join matches the stored value against canonical DocIDs, so a
        // stored alias joins nothing, for the owner too.
        let unjoined = json!({ "Book": [{ "author": null }] });
        let readers = [
            mike.clone(),
            json!({ "Author": [mike] }),
            unjoined.clone(),
            json!([author]),
        ];
        let mut expected = vec![json!(null), json!({ "Author": [] }), unjoined, json!([])];
        // The owner's answers, then the granted reader's.
        expected.extend(readers.clone());
        expected.extend(readers);
        check(&seen, &expected);
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.observe")]
fn an_old_doc_id_is_observed_as_its_document() {
    workers::block_on(async {
        use crypto::{Key, PrivateKey};
        // Only with node access control on does a node decide the observations.
        let key = crypto::generate_ed25519().unwrap();
        let public = key.public_key().raw_owned();
        let owner = Did::new(key.public_key().did().unwrap()).unwrap();
        defra_core::signing::store_identity(
            owner.as_str(),
            defra_core::signing::SigningConfig {
                key_type: defra_core::signing::SigningKeyType::Ed25519,
                private_key_bytes: key.raw_owned(),
                public_key_hex: hex::encode(&public),
                public_key_bytes: public,
                remote_signer: None,
                signing_authorization: None,
            },
        )
        .unwrap();
        let node = Node::builder()
            .with_node_identity_did(owner.as_str())
            .with_node_acp_enabled()
            .build()
            .await
            .unwrap();
        let doc_id = add_note(&node, &owner).await;
        let (stranger, granted) = (actor(), actor());
        for reader in [&stranger, &granted] {
            node.nac_manager()
                .add_permission_grant(&owner, reader, acp::nac::NodePermission::DocumentRead)
                .await
                .unwrap();
        }
        grant(&node, &owner, &doc_id, "reader", &granted).await;
        let txn = node.new_txn(false).await.unwrap();
        let node_permission = acp::nac::NodePermission::DocumentRead;
        let permission = acp::DocumentPermission::Read;
        let modes = [
            DocumentAccessMode::Named {
                permission: "read".to_owned(),
                node_permission,
            },
            DocumentAccessMode::Document {
                permission,
                node_permission,
            },
            DocumentAccessMode::AuthoritativeDocument {
                permission,
                node_permission,
            },
        ];
        for mode in modes {
            let observe = |who: Did, id: String| {
                let (txn, mode) = (&txn, mode.clone());
                async move {
                    let ids = [id];
                    let access = txn
                        .observe_document_access("Note", &ids, who, mode)
                        .await
                        .map_err(|error| error.to_string());
                    json!(format!("{access:?}"))
                }
            };
            let mut seen = Vec::new();
            let mut expected = Vec::new();
            for who in [&stranger, &owner, &granted] {
                seen.push(observe(who.clone(), OLD.to_owned()).await);
                expected.push(observe(who.clone(), doc_id.clone()).await);
            }

            for reader in [&expected[1], &expected[2]] {
                let reader = reader.as_str().unwrap();
                assert!(reader.contains("Visible"), "{mode:?}: {expected:?}");
            }
            assert_ne!(expected[0], expected[1], "{mode:?}");
            check(&seen, &expected);
        }
        txn.discard().await.unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.decide")]
fn an_old_doc_id_is_decided_as_its_document() {
    workers::block_on(async {
        let (owner, stranger, reader) = (actor(), actor(), actor());
        let (node, doc_id) = notes(&owner).await;
        grant(&node, &owner, &doc_id, "reader", &reader).await;
        let relationships =
            db::DocumentRelationships::new(node.txn_registry().clone(), node.document_acp());
        let definition = node.database().get_collection("Note").unwrap().unwrap();
        let policy = definition.schema().policy.clone().unwrap();
        let context = defra_core::RequestContext::ambient().with_identity(Some(owner.to_string()));

        for (who, allowed) in [(&stranger, false), (&owner, true), (&reader, true)] {
            let decided = relationships
                .check_doc_access_as(
                    &context,
                    who,
                    acp::DocumentPermission::Read,
                    &policy.id,
                    &policy.resource_name,
                    OLD,
                )
                .await
                .unwrap();
            assert_eq!(decided, allowed, "{who}");
        }
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.create")]
fn an_old_doc_id_binds_a_create_to_its_document() {
    workers::block_on(async {
        let (owner, writer, stranger) = (actor(), actor(), actor());
        let node = Node::builder().build().await.unwrap();
        let policy = node
            .with_identity(owner.clone())
            .add_dac_policy(LIBRARY, None)
            .await
            .unwrap();
        node.add_collection(&format!(
            "type Book @governed(root: \"root-a\") @policy(id: \"{policy}\", resource: \"book\") {{ title: String author: Author @immutable @policy(relation: \"author\") }} type Author @policy(id: \"{policy}\", resource: \"author\") {{ name: String written: [Book] }}"
        ))
        .await
        .unwrap();
        let author = added(
            &node,
            &owner,
            r#"mutation { add_Author(input: {name: "Mike"}) { _docID } }"#,
        )
        .await;
        node.with_identity(owner.clone())
            .add_dac_actor_relationship("Author", &author, "publisher", writer.as_str())
            .await
            .unwrap();
        keep_alias(&node, &author, OLD).await;

        let add = |title: &str| {
            format!(
                r#"mutation {{ add_Book(input: {{title: "{title}", author: "{OLD}"}}) {{ title }} }}"#
            )
        };
        let refused = answer(&node, &stranger, &add("Taken")).await;
        let seen = vec![
            json!(refused.get("errors").is_some()),
            answer(&node, &writer, &add("Dune")).await,
            answer(&node, &writer, "query { Book { title } }").await,
            answer(&node, &stranger, "query { Book { title } }").await,
        ];
        // The document's owner creates under it by the old DocID too.
        assert_eq!(
            answer(&node, &owner, &add("Owned")).await,
            json!({ "add_Book": [{ "title": "Owned" }] })
        );

        check(
            &seen,
            &[
                json!(true),
                json!({ "add_Book": [{ "title": "Dune" }] }),
                json!({ "Book": [{ "title": "Dune" }] }),
                json!({ "Book": [] }),
            ],
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// An application's hooks need the `p2p` feature.
#[cfg(feature = "p2p")]
mod write_validator {
    use super::*;
    use async_trait::async_trait;
    use defra_node::{AccessHooks, PincConfig};
    use query::access_hooks::{WriteRequest, WriteValidator};
    use regolith::sync::SegQueue;
    use std::sync::Arc;

    /// A write validator that keeps the DocIDs each write asked it about, and
    /// refuses the writes of `refused`, naming them.
    #[derive(Default)]
    struct Asked {
        about: SegQueue<Vec<String>>,
        refused: Option<Did>,
    }

    #[async_trait]
    impl WriteValidator for Asked {
        async fn validate_write(&self, request: &WriteRequest<'_>) -> query::Result<()> {
            if !request.doc_ids.is_empty() {
                self.about.push(request.doc_ids.to_vec());
            }
            if self.refused.is_some() && request.identity == self.refused.as_ref() {
                return Err(query::error::QueryError::execution(format!(
                    "no write to {}",
                    request.doc_ids.join(", ")
                )));
            }
            Ok(())
        }
    }

    async fn a_write_by_an_old_doc_id() {
        let stranger = actor();
        let asked = Arc::new(Asked {
            refused: Some(stranger.clone()),
            ..Default::default()
        });
        // Hooks come with the node's peer transport.
        let pinc = PincConfig {
            bind: (std::net::Ipv4Addr::LOCALHOST, 0).into(),
            peer_key: defra_node::PeerKeySource::Store,
            ..Default::default()
        };
        let node = Node::builder()
            .with_pinc(pinc)
            .with_access_hooks(
                AccessHooks::new(Vec::<String>::new()).with_write_validator(asked.clone()),
            )
            .build()
            .await
            .unwrap();
        node.add_collection("type Note { text: String }")
            .await
            .unwrap();
        let anyone = actor();
        let doc_id = added(
            &node,
            &anyone,
            r#"mutation { add_Note(input: {text: "kept"}) { _docID } }"#,
        )
        .await;
        keep_alias(&node, &doc_id, OLD).await;

        let update = format!(
            r#"mutation {{ update_Note(docID: "{OLD}", input: {{text: "new"}}) {{ _docID }} }}"#
        );
        let delete = format!(r#"mutation {{ delete_Note(docID: "{OLD}") {{ _docID }} }}"#);
        // The refusal names the DocID the caller gave, not the one asked about.
        let refusal = json!({ "errors": [format!("no write to {OLD}")] });
        for write in [&update, &delete] {
            assert_eq!(answer(&node, &stranger, write).await, refusal);
            assert_eq!(asked.about.pop(), Some(vec![doc_id.clone()]));

            let txn = node.new_txn(false).await.unwrap();
            let response = txn
                .execute_request(
                    query::QueryRequest::new(write.as_str()).with_identity(Some(stranger.clone())),
                )
                .await;
            let errors: Vec<_> = response.errors.iter().map(|e| e.message.as_str()).collect();
            assert_eq!(errors, [format!("no write to {OLD}")]);
            txn.discard().await.unwrap();
            assert_eq!(asked.about.pop(), Some(vec![doc_id.clone()]));
        }
        assert_eq!(
            answer(&node, &anyone, "query { Note { text } }").await,
            json!({ "Note": [{ "text": "kept" }] })
        );
        assert_eq!(
            answer(&node, &anyone, &update).await,
            json!({ "update_Note": [{ "_docID": doc_id }] })
        );
        assert_eq!(asked.about.pop(), Some(vec![doc_id]));
        node.shutdown().await.unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
    fn a_write_validator_is_asked_about_the_document_an_old_doc_id_names() {
        edge::testing::edge()
            .block_on(a_write_by_an_old_doc_id())
            .unwrap()
    }
}
