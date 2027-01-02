//! What the join tests ask of a peer: calls asked again while the provider
//! cannot answer, what a reader sees, and what the provider holds.

use std::time::Instant;

use acp::DocumentACP as _;
use defra_node::{QueryRequest, QueryResponse};
use identity::Did;
use schema::IfExists;

use super::super::documents::transient;
use super::super::peer::Peer;
use super::super::wait::{eventually, pause, PollCheck, PATIENCE};

/// A branchable collection under the deployment's policy.
pub(super) fn branchable(name: &str, policy: &str) -> String {
    format!(
        "type {name} @branchable @policy(id: \"{policy}\", resource: \"users\") {{ \
         name: String points: Int @crdt(type: pcounter) }}"
    )
}

/// `call`, asked again while the provider could not answer. A refusal, and
/// an error that outlasts the wait, come back as the node's own typed error.
pub(super) async fn settled<T, F, Fut>(mut call: F) -> defra_node::Result<T>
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
                    return Err(error);
                }
                pause().await;
            }
        }
    }
}

/// `request` on `peer`, asked again while the provider could not answer.
pub(super) async fn answered(peer: &Peer, request: QueryRequest) -> QueryResponse {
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
pub(super) async fn rows(peer: &Peer, collection: &str, reader: &Did) -> Vec<(String, i64)> {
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
pub(super) async fn commit_subjects(peer: &Peer, reader: &Did, filter: &str) -> Vec<String> {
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
pub(super) async fn owned_collection(peer: &Peer, sdl: &str) -> String {
    let scope = peer.node.with_identity(peer.owner().did.clone());
    settled(|| scope.add_collection(sdl))
        .await
        .expect("the owner's collection")
        .remove(0)
        .collection_id
}

/// What `peer`'s provider holds for the object `id`, once it answers.
pub(super) async fn observed(peer: &Peer, id: &str) -> acp::RegistrationObservation {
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
pub(super) async fn certified(peer: &Peer, id: &str, owner: &Did) {
    let expected = peer.node.vera_acp().unwrap().canonical_actor(owner);
    eventually("the owner's registration is certified", || async {
        let observation = observed(peer, id).await;
        observation.state == acp::DocumentRegistration::Live
            && observation.owner.as_ref() == Some(&expected)
    })
    .await;
}

/// `joiner` joining `sdl` on `peer` under `owner`, outside a transaction.
pub(super) async fn join(
    peer: &Peer,
    joiner: &Did,
    owner: &Did,
    sdl: &str,
    if_exists: IfExists,
) -> defra_node::Result<Vec<schema::CollectionVersion>> {
    let scope = peer.node.with_identity(joiner.clone());
    settled(|| scope.join_collections(sdl, owner, if_exists)).await
}

pub(super) fn not_verified(name: &str, owner: &Did, policy: &str) -> String {
    format!(
        "cannot join collection {name}: no live collection object owned by {owner} under policy {policy}, resource users"
    )
}

pub(super) fn add(collection: &str, name: &str) -> String {
    format!("mutation {{ add_{collection}(input: {{name: \"{name}\", points: 0}}) {{ _docID }} }}")
}
