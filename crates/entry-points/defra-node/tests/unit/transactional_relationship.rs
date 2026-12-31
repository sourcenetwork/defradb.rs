use defra_core::RequestContext;
use identity::Did;

use super::acp_ops::AcpOps;
use super::Node;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const READER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
/// Owns node ACP where a test needs one: never the reader, as the NAC owner
/// holds `bypass-dac` and so reads past document ACP, as in Go.
const NAC_OWNER: &str = "did:key:z6MkiMqcDKMWsVCTvyyAuMKBpBERre9BJ4SAYdwpYb39rB2i";
const POLICY: &str = "name: Rows\nresources:\n  - name: rows\n    relations:\n      - name: reader\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n      - name: delete\n";

fn actor(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

async fn fixture() -> (Node, String) {
    let node = Node::builder().build().await.unwrap();
    let policy = node
        .with_identity(identity::Did::new(OWNER).unwrap())
        .add_dac_policy(POLICY, None)
        .await
        .unwrap();
    node.with_identity(identity::Did::new(OWNER).unwrap())
        .add_collection(&format!(
            "type Record @policy(id: \"{policy}\", resource: \"rows\") {{ pending: Boolean }}"
        ))
        .await
        .unwrap();
    let result = node
        .execute_request(
            query::QueryRequest::new("mutation { add_Record(input: {pending: true}) { _docID } }")
                .with_identity(Some(Did::new(OWNER).unwrap())),
        )
        .await;
    assert!(!result.has_errors(), "{:?}", result.errors);
    let doc = result.data.unwrap()["add_Record"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    (node, doc)
}

async fn visible(node: &Node) -> usize {
    let result = node
        .execute_request(
            query::QueryRequest::new("{ Record { pending } }")
                .with_identity(Some(Did::new(READER).unwrap())),
        )
        .await;
    assert!(!result.has_errors(), "{:?}", result.errors);
    result.data.unwrap()["Record"].as_array().unwrap().len()
}

#[test]
fn relationship_grant_and_revoke_obey_commit_and_discard() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let context = actor(OWNER);
        let handle = node.runner().begin_txn_as(&context, false).await.unwrap();
        let tx = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        assert!(!node
            .core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap());
        assert_eq!(visible(&node).await, 0);
        node.runner()
            .discard_txn_as(&context, &handle)
            .await
            .unwrap();
        assert_eq!(visible(&node).await, 0);

        let handle = node.runner().begin_txn_as(&context, false).await.unwrap();
        let tx = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        node.core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap();
        assert_eq!(visible(&node).await, 0);
        node.runner()
            .commit_txn_as(&context, &handle)
            .await
            .unwrap();
        assert_eq!(visible(&node).await, 1);

        let handle = node.runner().begin_txn_as(&context, false).await.unwrap();
        let tx = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        assert!(node
            .core()
            .delete_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap());
        assert_eq!(visible(&node).await, 1);
        node.runner()
            .commit_txn_as(&context, &handle)
            .await
            .unwrap();
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn stale_marker_cannot_restore_revoked_relationship() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let context = actor(OWNER);
        let handle = node.runner().begin_txn_as(&context, false).await.unwrap();
        let tx = context.clone().with_txn(Some(handle.as_str().parse().unwrap()));
        let mutation = format!(
            "mutation {{ update_Record(docID: \"{doc}\", filter: {{ pending: {{ _eq: true }} }}, input: {{ pending: false }}) {{ _docID }} }}"
        );
        let request = query::QueryRequest::new(mutation.clone())
            .with_identity(Some(Did::new(OWNER).unwrap()))
            .with_context(context.clone());
        let result = node.with_transaction(handle.parse::<defra_core::TxnId>().unwrap()).execute_request(request).await;
        assert!(!result.has_errors(), "{:?}", result.errors);
        assert_eq!(result.data.unwrap()["update_Record"].as_array().unwrap().len(), 1);
        node.core().add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER).await.unwrap();

        let other = node.execute_request(
            query::QueryRequest::new(mutation).with_identity(Some(Did::new(OWNER).unwrap()))
        ).await;
        assert!(!other.has_errors(), "{:?}", other.errors);
        node.with_identity(identity::Did::new(OWNER).unwrap()).add_dac_actor_relationship("Record", &doc, "reader", READER).await.unwrap();
        node.with_identity(identity::Did::new(OWNER).unwrap()).delete_dac_actor_relationship("Record", &doc, "reader", READER).await.unwrap();
        assert!(node.runner().commit_txn_as(&context, &handle).await.is_err());
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    }).unwrap();
}

#[test]
fn wrong_actor_and_readonly_transactions_cannot_mutate_relationships() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let owner = actor(OWNER);
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let wrong = actor(READER).with_txn(Some(handle.as_str().parse().unwrap()));
        assert!(node
            .core()
            .add_dac_actor_relationship(&wrong, "Record", &doc, "reader", READER)
            .await
            .is_err());
        node.runner().discard_txn_as(&owner, &handle).await.unwrap();
        let handle = node.runner().begin_txn_as(&owner, true).await.unwrap();
        let readonly = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        assert!(node
            .core()
            .add_dac_actor_relationship(&readonly, "Record", &doc, "reader", READER)
            .await
            .is_err());
        node.runner().discard_txn_as(&owner, &handle).await.unwrap();
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn unbound_document_authorization_fails_without_writing() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let unbound = std::sync::Arc::new(acp::LocalDocumentACP::new(std::sync::Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let ops = super::acp_ops::DbAcpOps::new(
            node.database().clone(),
            node.state().txn_registry.clone(),
            unbound,
        );
        let owner = actor(OWNER);
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        assert!(ops
            .add_dac_actor_relationship(&tx, OWNER, "Record", &doc, "reader", READER)
            .await
            .is_err());
        node.runner().commit_txn_as(&owner, &handle).await.unwrap();
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn revoking_node_relationship_authority_conflicts_with_pending_grant() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let nac = node.nac_manager().clone();
        let nac_owner = Did::new(NAC_OWNER).unwrap();
        let writer = Did::new(OWNER).unwrap();
        let manager = nac.clone();
        let nac_owner_copy = nac_owner.clone();
        let writer_copy = writer.clone();
        workers::run_on(
            node.acp_pool(),
            workers::Target::LeastLoaded,
            move || async move {
                manager
                    .enable(&nac_owner_copy)
                    .await
                    .map_err(crate::Error::NacInit)?;
                manager
                    .add_permission_grant(
                        &nac_owner_copy,
                        &writer_copy,
                        acp::NodePermission::DacRelationAdd,
                    )
                    .await
                    .map_err(crate::Error::NacInit)?;
                manager
                    .add_permission_grant(
                        &nac_owner_copy,
                        &writer_copy,
                        acp::NodePermission::CollectionGet,
                    )
                    .await
                    .map_err(crate::Error::NacInit)?;
                // The reader whose view the test checks queries the collection,
                // which needs `get-collection` as in Go, and reads documents.
                for permission in [
                    acp::NodePermission::CollectionGet,
                    acp::NodePermission::DocumentRead,
                ] {
                    manager
                        .add_permission_grant(
                            &nac_owner_copy,
                            &Did::new(READER).unwrap(),
                            permission,
                        )
                        .await
                        .map_err(crate::Error::NacInit)?;
                }
                Ok::<_, crate::Error>(())
            },
        )
        .await
        .unwrap()
        .unwrap();
        let owner = actor(OWNER);
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        node.core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap();
        workers::run_on(
            node.acp_pool(),
            workers::Target::LeastLoaded,
            move || async move {
                nac.remove_permission_grant(
                    &nac_owner,
                    &writer,
                    acp::NodePermission::DacRelationAdd,
                )
                .await
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(node.runner().commit_txn_as(&owner, &handle).await.is_err());
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_transaction_checks_get_collection_as_the_autocommit_route_does() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let nac = node.nac_manager().clone();
        let nac_owner = Did::new(NAC_OWNER).unwrap();
        let writer = Did::new(OWNER).unwrap();
        workers::run_on(
            node.acp_pool(),
            workers::Target::LeastLoaded,
            move || async move {
                nac.enable(&nac_owner)
                    .await
                    .map_err(crate::Error::NacInit)?;
                nac.add_permission_grant(&nac_owner, &writer, acp::NodePermission::DacRelationAdd)
                    .await
                    .map_err(crate::Error::NacInit)?;
                Ok::<_, crate::Error>(())
            },
        )
        .await
        .unwrap()
        .unwrap();

        let owner = actor(OWNER);
        let autocommit = node
            .with_identity(Did::new(OWNER).unwrap())
            .add_dac_actor_relationship("Record", &doc, "reader", READER)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            autocommit.contains("Permission: get-collection"),
            "autocommit refused for another reason: {autocommit}"
        );

        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        let in_txn = node
            .core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(in_txn, autocommit);
        node.runner().discard_txn_as(&owner, &handle).await.unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn revoking_a_manager_conflicts_with_its_pending_relationship_grant() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let policy = node.with_identity(identity::Did::new(OWNER).unwrap()).add_dac_policy("name: Rows\nresources:\n  - name: rows\n    relations:\n      - name: reader\n      - name: manager\n        manages: [reader]\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n      - name: delete\n", None).await.unwrap();
        node.with_identity(identity::Did::new(OWNER).unwrap()).add_collection(&format!("type Record @policy(id: \"{policy}\", resource: \"rows\") {{ pending: Boolean }}")).await.unwrap();
        let result = node.execute_request(
            query::QueryRequest::new("mutation { add_Record(input: {pending: true}) { _docID } }")
                .with_identity(Some(Did::new(OWNER).unwrap()))
        ).await;
        assert!(!result.has_errors(), "{:?}", result.errors);
        let doc = result.data.unwrap()["add_Record"][0]["_docID"].as_str().unwrap().to_owned();
        node.with_identity(identity::Did::new(OWNER).unwrap()).add_dac_actor_relationship("Record", &doc, "manager", READER).await.unwrap();
        let manager = actor(READER);
        let handle = node.runner().begin_txn_as(&manager, false).await.unwrap();
        let tx = manager.clone().with_txn(Some(handle.as_str().parse().unwrap()));
        node.core().add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER).await.unwrap();
        node.with_identity(identity::Did::new(OWNER).unwrap()).delete_dac_actor_relationship("Record", &doc, "manager", READER).await.unwrap();
        assert!(node.runner().commit_txn_as(&manager, &handle).await.is_err());
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    }).unwrap();
}

#[test]
fn failed_relationship_statement_does_not_leak_its_writes_or_events() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let mut updates = node.subscribe(&[events::EventName::Update]);
        let owner = actor(OWNER);
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        node.core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap();
        assert!(node
            .core()
            .add_dac_actor_relationship(&tx, "Record", &doc, "missing", READER)
            .await
            .is_err());
        assert!(updates.try_recv().is_err());
        node.runner().commit_txn_as(&owner, &handle).await.unwrap();
        assert_eq!(visible(&node).await, 1);
        let update = updates.try_recv().expect("committed grant publishes once");
        assert_eq!(update.as_update().unwrap().doc_id, doc);
        assert!(updates.try_recv().is_err());
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn queued_relationship_request_rechecks_expiration_at_its_turn() {
    use query::txn::{txn_job, TransactionRegistry};
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let owner = actor(OWNER);
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let registry = node.state().txn_registry.clone();
        let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
        let (release_tx, release_rx) = futures::channel::oneshot::channel();
        let blocker_context = owner.clone();
        let blocker_handle = handle.clone();
        let blocker = workers::spawn(None, "hold-transaction-turn", move || async move {
            registry
                .run_as(
                    &blocker_context,
                    &blocker_handle,
                    None,
                    txn_job(move |_| {
                        Box::pin(async move {
                            entered_tx.send(()).unwrap();
                            release_rx.await.unwrap();
                        })
                    }),
                )
                .await
        })
        .unwrap();
        entered_rx.await.unwrap();

        let expires = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 2;
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()))
            .with_authorization_expiration(Some(expires));
        let operation = node
            .state()
            .acp_ops
            .add_dac_actor_relationship(&tx, OWNER, "Record", &doc, "reader", READER);
        futures::pin_mut!(operation);
        assert!(matches!(
            futures::poll!(&mut operation),
            std::task::Poll::Pending
        ));
        workers::delay(std::time::Duration::from_secs(3))
            .unwrap()
            .await
            .unwrap();
        release_tx.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        assert!(operation.await.is_err());
        node.runner().commit_txn_as(&owner, &handle).await.unwrap();
        assert_eq!(visible(&node).await, 0);
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[ignore = "Requires Lean; run in the Lean Conformance job"]
fn transaction_admission_matches_executed_lean_model() {
    use serde_json::{json, Value};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cases = workers::block_on(async {
        let (node, doc) = fixture().await;
        let stages_owed = node.document_acp().stages_relationship_changes();
        let owner = actor(OWNER);
        let reader = actor(READER);
        let mut results = Vec::<Value>::new();
        for (transaction_actor, caller, writable, expired) in [
            (&owner, OWNER, true, false),
            (&reader, OWNER, true, false),
            (&owner, OWNER, false, false),
            (&reader, READER, true, false),
            (&owner, OWNER, true, true),
        ] {
            let handle = node
                .runner()
                .begin_txn_as(transaction_actor, !writable)
                .await
                .unwrap();
            let tx = actor(caller)
                .with_txn(Some(handle.as_str().parse().unwrap()))
                .with_authorization_expiration(expired.then_some(0));
            let accepted = node
                .core()
                .add_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
                .await
                .is_ok();
            results.push(json!({
                "input": {
                    "sameOwner": transaction_actor.identity() == Some(caller),
                    "writable": writable, "nodeAllowed": true,
                    "documentAllowed": caller == OWNER, "boundProvider": true,
                    "stagesOwed": stages_owed,
                    "authorizationFresh": !expired,
                    "transactionBackend": true,
                },
                "mayStage": accepted,
            }));
            node.runner()
                .discard_txn_as(transaction_actor, &handle)
                .await
                .unwrap();
        }
        let unbound = std::sync::Arc::new(acp::LocalDocumentACP::new(std::sync::Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let unbound_stages_owed = acp::DocumentACP::stages_relationship_changes(&*unbound);
        let ops = super::acp_ops::DbAcpOps::new(
            node.database().clone(),
            node.state().txn_registry.clone(),
            unbound,
        );
        let handle = node.runner().begin_txn_as(&owner, false).await.unwrap();
        let tx = owner
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        let accepted = ops
            .add_dac_actor_relationship(&tx, OWNER, "Record", &doc, "reader", READER)
            .await
            .is_ok();
        results.push(
            json!({"input":{"sameOwner":true, "writable":true, "nodeAllowed":true,
            "documentAllowed":true, "boundProvider":false,
            "stagesOwed":unbound_stages_owed, "authorizationFresh":true,
            "transactionBackend":true},
            "mayStage":accepted}),
        );
        node.runner().discard_txn_as(&owner, &handle).await.unwrap();
        node.shutdown().await.unwrap();
        results
    })
    .unwrap();
    #[cfg(feature = "vera")]
    let cases = [cases, owed_staging_cases()].concat();
    let inputs: Vec<_> = cases.iter().map(|case| case["input"].clone()).collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../proofs/lean");
    let mut child = Command::new("lake")
        .current_dir(root)
        .args(["env", "lean", "--run", "TransactionalRelationship.lean"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", json!(inputs)).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases, expected);
}

/// An exact observation in a transaction sees that transaction's own changes,
/// while one outside it sees only what is committed.
#[test]
fn an_observation_in_a_transaction_sees_its_own_relationship_changes() {
    workers::block_on(async {
        let (node, doc) = fixture().await;
        let context = actor(OWNER);
        node.with_identity(identity::Did::new(OWNER).unwrap())
            .add_dac_actor_relationship("Record", &doc, "reader", READER)
            .await
            .unwrap();
        let handle = node.runner().begin_txn_as(&context, false).await.unwrap();
        let tx = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));
        node.core()
            .delete_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap();

        assert!(!node
            .core()
            .observe_dac_actor_relationship(&tx, "Record", &doc, "reader", READER)
            .await
            .unwrap());
        assert!(node
            .with_identity(identity::Did::new(OWNER).unwrap())
            .observe_dac_actor_relationship("Record", &doc, "reader", READER)
            .await
            .unwrap());
        node.runner()
            .commit_txn_as(&context, &handle)
            .await
            .unwrap();
        assert!(!node
            .with_identity(identity::Did::new(OWNER).unwrap())
            .observe_dac_actor_relationship("Record", &doc, "reader", READER)
            .await
            .unwrap());
    })
    .unwrap();
}

/// The same call on a remote provider that cannot join the transaction and
/// stages the change in it as owed: accepted with every guard holding, and
/// refused by each guard as on a bound provider.
#[cfg(feature = "vera")]
fn owed_staging_cases() -> Vec<serde_json::Value> {
    use crate::staged_relationship_tests::{node_identity, provision, start, Remote};
    use serde_json::json;

    workers::block_on(async {
        let _serial = super::tests::SIGNING_STORE_GUARD.lock().await;
        let remote = Remote::new();
        // The node holds the reader's key too, so the reader's change is
        // refused by the provider's document check and not for want of
        // authority to send it.
        remote.keys.insert(READER.to_owned(), ());
        let node = start(&node_identity(), Some(&remote), None).await;
        provision(&node).await;
        let created = node
            .execute_request(
                query::QueryRequest::new(
                    "mutation { add_Record(input: {name: \"owed\"}) { _docID } }",
                )
                .with_identity(Some(Did::new(OWNER).unwrap())),
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc = created.data.unwrap()["add_Record"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let provider = node.document_acp();
        let bound = provider.supports_transactions();
        let stages_owed = provider.stages_relationship_changes();
        let owner = actor(OWNER);
        let reader = actor(READER);
        let mut results = Vec::new();
        for (transaction_actor, caller, writable, expired) in [
            (&owner, OWNER, true, false),
            (&reader, OWNER, true, false),
            (&owner, OWNER, false, false),
            (&reader, READER, true, false),
            (&owner, OWNER, true, true),
        ] {
            let handle = node
                .runner()
                .begin_txn_as(transaction_actor, !writable)
                .await
                .unwrap();
            let tx = actor(caller)
                .with_txn(Some(handle.as_str().parse().unwrap()))
                .with_authorization_expiration(expired.then_some(0));
            let change = node
                .state()
                .acp_ops
                .change_dac_actor_relationship(
                    &tx,
                    caller,
                    super::acp_ops::transactional::Relationship {
                        collection: "Record",
                        doc_id: &doc,
                        relation: "reader",
                        target: READER,
                    },
                    false,
                )
                .await;
            if let Ok(change) = &change {
                assert!(
                    matches!(change, super::RelationshipChange::Staged { .. }),
                    "{change:?}"
                );
            }
            results.push(json!({
                "input": {
                    "sameOwner": transaction_actor.identity() == Some(caller),
                    "writable": writable, "nodeAllowed": true,
                    "documentAllowed": caller == OWNER, "boundProvider": bound,
                    "stagesOwed": stages_owed,
                    "authorizationFresh": !expired,
                    "transactionBackend": true,
                },
                "mayStage": change.is_ok(),
            }));
            node.runner()
                .discard_txn_as(transaction_actor, &handle)
                .await
                .unwrap();
        }
        node.shutdown().await.unwrap();
        results
    })
    .unwrap()
}

#[test]
fn relationship_observation_uses_the_named_transactions_schema() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let owner = Did::new(OWNER).unwrap();
        let caller = node.with_identity(owner.clone());
        let policy = caller.add_dac_policy(POLICY, None).await.unwrap();
        let context = actor(OWNER);
        let handle = node.runner().begin_txn_as(&context, true).await.unwrap();
        let tx = context
            .clone()
            .with_txn(Some(handle.as_str().parse().unwrap()));

        caller
            .add_collection(&format!(
                "type Record @policy(id: \"{policy}\", resource: \"rows\") {{ pending: Boolean }}"
            ))
            .await
            .unwrap();
        let created = node
            .execute_request(
                query::QueryRequest::new(
                    "mutation { add_Record(input: {pending: true}) { _docID } }",
                )
                .with_identity(Some(owner)),
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let data = created.data.unwrap();
        let doc = data["add_Record"][0]["_docID"].as_str().unwrap();
        caller
            .add_dac_actor_relationship("Record", doc, "reader", READER)
            .await
            .unwrap();
        assert!(caller
            .observe_dac_actor_relationship("Record", doc, "reader", READER)
            .await
            .unwrap());

        let refused = node
            .core()
            .observe_dac_actor_relationship(&tx, "Record", doc, "reader", READER)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), "collection 'Record' does not exist");
        node.runner()
            .discard_txn_as(&context, &handle)
            .await
            .unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap();
}
