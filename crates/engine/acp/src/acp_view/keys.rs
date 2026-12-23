//! Where the view keeps what acp.rs's evaluator reads, under
//! `/acpview/<policy ID>/`:
//!
//! - `rel/<resource><object><relation><subject>`: one stored grant, its
//!   value empty. Each of the first three is written as its length in
//!   decimal, `:`, then the name, so no name can run into the next; the
//!   subject is its canonical bytes (`acp_rs::encoding::canonical`). The
//!   subjects of one relation are therefore listed in acp.rs's canonical
//!   order (ADR 0024) by a plain scan, and no key depends on a hasher.
//! - `model/<collection ID>`: which revision each resource is read under
//!   when an object of the collection is checked ([`super::ModelChoice`]).
//! - `text/<revision CID>`: the policy text of a revision the view names.

use acp_rs::domain::{Object, RelationName, Relationship};
use acp_rs::encoding::canonical;

fn root(policy_id: &str) -> String {
    format!("/acpview/{policy_id}/")
}

/// Every grant of `policy_id`.
pub(crate) fn grants_prefix(policy_id: &str) -> Vec<u8> {
    format!("{}rel/", root(policy_id)).into_bytes()
}

fn segment(key: &mut Vec<u8>, name: &str) {
    key.extend_from_slice(name.len().to_string().as_bytes());
    key.push(b':');
    key.extend_from_slice(name.as_bytes());
}

/// Every subject of `object#relation`.
pub(crate) fn relation_prefix(
    policy_id: &str,
    object: &Object,
    relation: &RelationName,
) -> Vec<u8> {
    let mut key = grants_prefix(policy_id);
    segment(&mut key, object.resource.as_str());
    segment(&mut key, object.id.as_str());
    segment(&mut key, relation.as_str());
    key
}

/// The key of one stored grant.
pub(crate) fn grant_key(policy_id: &str, relationship: &Relationship) -> Vec<u8> {
    let mut key = relation_prefix(policy_id, &relationship.object, &relationship.relation);
    key.extend_from_slice(&canonical(&relationship.subject));
    key
}

/// Every collection's model choice under `policy_id`.
pub(crate) fn models_prefix(policy_id: &str) -> String {
    format!("{}model/", root(policy_id))
}

pub(crate) fn model_key(policy_id: &str, collection_id: &str) -> String {
    format!("{}{collection_id}", models_prefix(policy_id))
}

pub(crate) fn text_key(policy_id: &str, revision: &str) -> String {
    format!("{}text/{revision}", root(policy_id))
}
