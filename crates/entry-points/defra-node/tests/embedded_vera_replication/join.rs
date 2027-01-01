//! A node joins a branchable collection another node's actor owns on the
//! deployment they share, without registering it
//! (`defra.acp.branchable.join_existing`): the owner then shares single
//! documents with the joiner, and the collection object keeps deciding what
//! it decided.

use std::time::{Duration, Instant};

use acp::DocumentACP as _;
use defra_node::{DocumentPermission, QueryRequest, QueryResponse};
use identity::Did;
use schema::IfExists;

use super::actor::Actor;
use super::documents::transient;
use super::peer::Peer;
use super::wait::{eventually, pause, throughout, PollCheck, PATIENCE};

/// A branchable collection under the deployment's policy.
fn branchable(name: &str, policy: &str) -> String {
    format!(
        "type {name} @branchable @policy(id: \"{policy}\", resource: \"users\") {{ \
         name: String points: Int @crdt(type: pcounter) }}"
    )
}

/// `call`, asked again while the provider could not answer.
async fn settled<T, F, Fut>(mut call: F) -> Result<T, String>
where
    F: PollCheck<Fut>,
    Fut: std::future::Future<Output = defra_node::Result<T>>,
{
    let deadline = Instant::now() + PATIENCE;
    loop {
        match call().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                let message = error.to_string();
                let retry = transient(&message) || message.contains("Vera unavailable");
                if !retry || Instant::now() >= deadline {
                    return Err(message);
                }
                pause().await;
            }
        }
    }
}

/// `request` on `peer`, asked again while the provider could not answer.
async fn answered(peer: &Peer, request: QueryRequest) -> QueryResponse {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let response = peer.node.execute_request(request.clone()).await;
        let waits = response
            .errors
            .iter()
            .any(|error| transient(&error.message));
        if !waits || Instant::now() >= deadline {
            assert!(!response.has_errors(), "{:?}", response.errors);
            return response;
        }
        pause().await;
    }
}

/// The documents of `collection` that `reader` sees on `peer`, with their
/// points.
async fn rows(peer: &Peer, collection: &str, reader: &Did) -> Vec<(String, i64)> {
    let request = QueryRequest::new(format!("{{ {collection} {{ _docID points }} }}"))
        .with_identity(Some(reader.clone()));
    let response = answered(peer, request).await;
    let mut rows: Vec<(String, i64)> = response.data.expect("data")[collection]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            (
                row["_docID"].as_str().expect("document ID").to_owned(),
                row["points"].as_i64().unwrap_or_default(),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// The document each commit `reader` sees on `peer` belongs to; a commit of
/// the collection itself names none of its documents.
async fn commit_subjects(peer: &Peer, reader: &Did, filter: &str) -> Vec<String> {
    let request = QueryRequest::new(format!("{{ _commits{filter} {{ cid docID }} }}"))
        .with_identity(Some(reader.clone()));
    let response = answered(peer, request).await;
    response.data.expect("data")["_commits"]
        .as_array()
        .expect("commits")
        .iter()
        .map(|commit| commit["docID"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// Add `sdl` on `peer` as its owner, who registers its collection object,
/// and return the collection ID.
async fn owned_collection(peer: &Peer, sdl: &str) -> String {
    let scope = peer.node.with_identity(peer.owner().did.clone());
    settled(|| scope.add_collection(sdl))
        .await
        .expect("the owner's collection")
        .remove(0)
        .collection_id
}

/// What `peer`'s provider holds for the object `id`, once it answers.
async fn observed(peer: &Peer, id: &str) -> acp::RegistrationObservation {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match peer
            .node
            .vera_acp()
            .expect("vera.rs document ACP")
            .observe_registration(&peer.policy, "users", id)
            .await
        {
            Ok(observation) => return observation,
            Err(error) if transient(&error.to_string()) && Instant::now() < deadline => {
                pause().await
            }
            Err(error) => panic!("observation of {id}: {error}"),
        }
    }
}

/// Wait until `peer`'s provider holds `id` live under `owner`.
async fn certified(peer: &Peer, id: &str, owner: &Did) {
    let expected = peer.node.vera_acp().unwrap().canonical_actor(owner);
    eventually("the owner's registration is certified", || async {
        let observation = observed(peer, id).await;
        observation.state == acp::DocumentRegistration::Live
            && observation.owner.as_ref() == Some(&expected)
    })
    .await;
}

/// `joiner` joining `sdl` on `peer` under `owner`, outside a transaction.
async fn join(
    peer: &Peer,
    joiner: &Did,
    owner: &Did,
    sdl: &str,
    if_exists: IfExists,
) -> Result<Vec<schema::CollectionVersion>, String> {
    let scope = peer.node.with_identity(joiner.clone());
    settled(|| scope.join_collections(sdl, owner, if_exists)).await
}

fn not_verified(name: &str, owner: &Did, policy: &str) -> String {
    format!(
        "cannot join collection {name}: no live collection object owned by {owner} under policy {policy}, resource users"
    )
}

fn add(collection: &str, name: &str) -> String {
    format!("mutation {{ add_{collection}(input: {{name: \"{name}\", points: 0}}) {{ _docID }} }}")
}

/// The owner's node runs the deployment and owns a branchable `Ledger`; the
/// joiner's node shares the deployment. The default mode refuses the
/// joiner, a join under the wrong owner fails, and a join under the owner
/// adds the collection and changes nothing on the provider. The owner then
/// grants the joiner `reader` on one document: the joiner reads that document
/// and its history, and neither the other document, nor a document with no
/// owner, nor the collection's own history. A `writer` grant lets the joiner
/// update the document, which reaches the owner; a revocation takes the
/// document and its history away again.
#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_joiner_reads_and_writes_only_what_the_owner_shares_document_by_document() {
    super::on_large_stack(|| {
        workers::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let (owner, joiner) = (Actor::new(71), Actor::new(72));
            let a = Peer::start_serving(&directory.path().join("a"), 9471, &owner).await;
            let b = Peer::start_sharing(&directory.path().join("b"), &a, &joiner).await;
            assert_eq!(a.policy, b.policy);
            let sdl = branchable("Ledger", &a.policy);
            let ledger = owned_collection(&a, &sdl).await;
            certified(&b, &ledger, &owner.did).await;

            // The default mode never adopts another owner's collection.
            let refused = settled(|| async {
                b.node
                    .with_identity(joiner.did.clone())
                    .add_collection(&sdl)
                    .await
            })
                .await
                .unwrap_err();
            assert!(
                refused.contains("is already registered to a different owner"),
                "{refused}"
            );
            // A join names the owner: anybody else is refused, uniformly.
            let refused = join(&b, &joiner.did, &joiner.did, &sdl, IfExists::Refuse)
                .await
                .unwrap_err();
            assert_eq!(refused, not_verified("Ledger", &joiner.did, &a.policy));
            assert!(b.node.get_collection("Ledger").unwrap().is_none());

            let joined = join(&b, &joiner.did, &owner.did, &sdl, IfExists::Refuse)
                .await
                .expect("join");
            assert_eq!(joined[0].collection_id, ledger);
            assert!(b.node.get_collection("Ledger").unwrap().is_some());
            // Nothing changed on the provider: the owner still owns the
            // object, and the joiner holds nothing on it.
            certified(&b, &ledger, &owner.did).await;
            assert!(!b.answer(&joiner.did, DocumentPermission::Read, &ledger).await);
            // A kept collection is verified against the owner too.
            join(&b, &joiner.did, &owner.did, &sdl, IfExists::KeepSame)
                .await
                .expect("kept under its owner");
            let refused = join(&b, &joiner.did, &joiner.did, &sdl, IfExists::KeepSame)
                .await
                .unwrap_err();
            assert_eq!(refused, not_verified("Ledger", &joiner.did, &a.policy));

            a.replicate_collection_to(&b, "Ledger").await;
            b.replicate_collection_to(&a, "Ledger").await;
            let shared = a.write(owner.signed(add("Ledger", "shared")), "add_Ledger").await;
            let private = a.write(owner.signed(add("Ledger", "private")), "add_Ledger").await;
            let unowned = a
                .node
                .anonymous()
                .execute_request(QueryRequest::new(add("Ledger", "nobody")))
                .await;
            assert!(!unowned.has_errors(), "{:?}", unowned.errors);
            let unowned = unowned.data.expect("data")["add_Ledger"][0]["_docID"]
                .as_str()
                .expect("document ID")
                .to_owned();
            a.node
                .with_identity(owner.did.clone())
                .add_dac_actor_relationship("Ledger", &shared, "reader", joiner.did.as_str())
                .await
                .expect("reader grant");

            eventually("the joiner reads the shared document", || async {
                rows(&b, "Ledger", &joiner.did).await == [(shared.clone(), 0)]
            })
            .await;
            let by_document = format!("(docID: \"{shared}\")");
            eventually("the joiner reads the shared document's history", || async {
                !commit_subjects(&b, &joiner.did, &by_document).await.is_empty()
            })
            .await;
            // The owner reads the collection's own history; it names no document.
            // All three documents and the collection's own history, which
            // names no document, are on the joiner's node: its owner reads them there.
            let documents = [shared.clone(), private.clone(), unowned.clone()];
            eventually("every document reaches the joiner's node", || async {
                rows(&b, "Ledger", &owner.did).await.len() == documents.len()
            })
            .await;
            eventually("the collection's history reaches the joiner's node", || async {
                commit_subjects(&b, &owner.did, "")
                    .await
                    .iter()
                    .any(|subject| !documents.contains(subject))
            })
            .await;
            throughout(
                "the joiner reads one document and only its history",
                Duration::from_secs(5),
                || async {
                    rows(&b, "Ledger", &joiner.did).await == [(shared.clone(), 0)]
                        && commit_subjects(&b, &joiner.did, "")
                            .await
                            .iter()
                            .all(|subject| *subject == shared)
                },
            )
            .await;

            // A writer grant lets the joiner change the document, and the
            // change reaches the owner.
            a.node
                .with_identity(owner.did.clone())
                .add_dac_actor_relationship("Ledger", &shared, "writer", joiner.did.as_str())
                .await
                .expect("writer grant");
            eventually("the writer grant reaches the joiner's node", || async {
                matches!(
                    b.may(&joiner.did, DocumentPermission::Update, &shared).await,
                    Ok(true)
                )
            })
            .await;
            let update = format!(
                "mutation {{ update_Ledger(docID: \"{shared}\", input: {{points: 1}}) {{ _docID }} }}"
            );
            let updated = answered(&b, joiner.signed(update)).await;
            assert_eq!(
                updated.data.expect("data")["update_Ledger"][0]["_docID"],
                shared.as_str()
            );
            eventually("the joiner's change reaches the owner", || async {
                rows(&a, "Ledger", &owner.did)
                    .await
                    .contains(&(shared.clone(), 1))
            })
            .await;

            // A revocation takes the document and its history away again.
            for relation in ["writer", "reader"] {
                a.node
                    .with_identity(owner.did.clone())
                    .delete_dac_actor_relationship("Ledger", &shared, relation, joiner.did.as_str())
                    .await
                    .expect("revoke");
            }
            eventually("the revocation reaches the joiner's node", || async {
                matches!(
                    b.may(&joiner.did, DocumentPermission::Read, &shared).await,
                    Ok(false)
                )
            })
            .await;
            eventually("the joiner reads nothing any more", || async {
                rows(&b, "Ledger", &joiner.did).await.is_empty()
                    && commit_subjects(&b, &joiner.did, "").await.is_empty()
                    && commit_subjects(&b, &joiner.did, &by_document)
                        .await
                        .is_empty()
            })
            .await;

            b.stop().await;
            a.stop().await;
        })
        .unwrap();
    });
}

/// In an explicit transaction the join is verified before its statement
/// returns, a refused statement leaves the transaction usable, and the
/// provider's answer is confirmed again at the commit: a collection object
/// archived in between fails the commit, and nothing is added.
#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_in_a_transaction_is_confirmed_at_its_commit() {
    super::on_large_stack(|| {
        workers::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let (owner, joiner) = (Actor::new(73), Actor::new(74));
            let a = Peer::start_serving(&directory.path().join("a"), 9472, &owner).await;
            let b = Peer::start_sharing(&directory.path().join("b"), &a, &joiner).await;
            let (journal_sdl, diary_sdl) = (
                branchable("Journal", &a.policy),
                branchable("Diary", &a.policy),
            );
            let journal = owned_collection(&a, &journal_sdl).await;
            let diary = owned_collection(&a, &diary_sdl).await;
            certified(&b, &journal, &owner.did).await;
            certified(&b, &diary, &owner.did).await;

            // Unchanged at the commit: the join stands.
            let txn = b.node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
            let in_txn = || {
                b.node
                    .with_transaction(txn)
                    .with_identity(joiner.did.clone())
            };
            let refused = settled(|| async {
                in_txn()
                    .join_collections(&diary_sdl, &joiner.did, IfExists::Refuse)
                    .await
            })
            .await
            .unwrap_err();
            assert_eq!(refused, not_verified("Diary", &joiner.did, &a.policy));
            let joined = settled(|| async {
                in_txn()
                    .join_collections(&diary_sdl, &owner.did, IfExists::Refuse)
                    .await
            })
            .await
            .expect("join in the transaction");
            assert_eq!(joined[0].collection_id, diary);
            assert!(
                b.node.get_collection("Diary").unwrap().is_none(),
                "nothing is published before the commit"
            );
            settled(|| async { b.node.with_transaction(txn).commit().await })
                .await
                .expect("commit");
            assert!(b.node.get_collection("Diary").unwrap().is_some());
            certified(&b, &diary, &owner.did).await;

            // Archived between the statement and the commit: the commit fails.
            let txn = b.node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
            settled(|| async {
                b.node
                    .with_transaction(txn)
                    .with_identity(joiner.did.clone())
                    .join_collections(&journal_sdl, &owner.did, IfExists::Refuse)
                    .await
            })
            .await
            .expect("join in the transaction");
            a.node
                .vera_acp()
                .unwrap()
                .archive_doc_object(&owner.did, &a.policy, "users", &journal)
                .await
                .expect("archive");
            eventually("the archive reaches the joiner's node", || async {
                observed(&b, &journal).await.state != acp::DocumentRegistration::Live
            })
            .await;
            let error = b.node.with_transaction(txn).commit().await.unwrap_err();
            assert!(
                matches!(
                    error,
                    defra_node::Error::TransactionConflict(query::TransactionError::Conflict(
                        ref message
                    )) if message.contains("owner changed")
                ),
                "{error:?}"
            );
            assert!(b.node.get_collection("Journal").unwrap().is_none());

            // And a retired object is not joined afterwards either.
            let refused = join(&b, &joiner.did, &owner.did, &journal_sdl, IfExists::Refuse)
                .await
                .unwrap_err();
            assert_eq!(refused, not_verified("Journal", &owner.did, &a.policy));
            assert!(b.node.get_collection("Journal").unwrap().is_none());

            b.stop().await;
            a.stop().await;
        })
        .unwrap();
    });
}
