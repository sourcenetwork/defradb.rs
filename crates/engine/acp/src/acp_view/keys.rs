//! Where the view keeps what acp.rs's evaluator reads, under
//! `/acpview/<policy ID>/`:
//!
//! - `rel/<resource><object><relation><subject>`: one stored grant, its
//!   value empty. Each of the first three is written as its length in
//!   decimal, `:`, then the name, so no name can run into the next; the
//!   subject is its canonical bytes (`acp_rs::encoding::canonical`). The
//!   subjects of one relation are therefore listed in acp.rs's canonical
//!   order (ADR 0024) by a plain scan, and no key depends on a hasher.
//! - `inert/<resource><object><relation><subject>`: a stored grant acp.rs's
//!   evaluator reads nothing from (a link relation granted to a bare object
//!   through the relationship API), kept so it is listed; keyed as `rel/`.
//! - `home/<resource><object>`: the collection the object belongs to, for
//!   every object some create in the log names and every collection.
//! - `model/<collection ID>`: which revision each resource is read under
//!   when an object of the collection is checked ([`super::ModelChoice`]).
//! - `text/<revision CID>`: the policy text of a revision the view names.
//!
//! The policy record of every DAC policy the node holds, its genesis text,
//! is `/acppolicy/<policy ID>`.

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

/// Every inert grant of `policy_id`.
pub(crate) fn inert_prefix(policy_id: &str) -> Vec<u8> {
    format!("{}inert/", root(policy_id)).into_bytes()
}

/// The key of one inert grant: a grant acp.rs's evaluator reads nothing from.
pub(crate) fn inert_key(policy_id: &str, relationship: &Relationship) -> Vec<u8> {
    let mut key = inert_prefix(policy_id);
    segment(&mut key, relationship.object.resource.as_str());
    segment(&mut key, relationship.object.id.as_str());
    segment(&mut key, relationship.relation.as_str());
    key.extend_from_slice(&canonical(&relationship.subject));
    key
}

/// Every grant, inert or not, on `object`, under `family` (`rel/` or `inert/`).
pub(crate) fn object_prefix(family: Vec<u8>, object: &Object) -> Vec<u8> {
    let mut key = family;
    segment(&mut key, object.resource.as_str());
    segment(&mut key, object.id.as_str());
    key
}

/// The relation and the subject bytes of a grant key after its object prefix.
pub(crate) fn split_relation(rest: &[u8]) -> Option<(&str, &[u8])> {
    let colon = rest.iter().position(|b| *b == b':')?;
    let len: usize = std::str::from_utf8(&rest[..colon]).ok()?.parse().ok()?;
    let name = rest.get(colon + 1..colon + 1 + len)?;
    Some((std::str::from_utf8(name).ok()?, &rest[colon + 1 + len..]))
}

/// Every home of `policy_id`.
pub(crate) fn homes_prefix(policy_id: &str) -> Vec<u8> {
    format!("{}home/", root(policy_id)).into_bytes()
}

/// Where the collection of `object` is kept.
pub(crate) fn home_key(policy_id: &str, object: &Object) -> Vec<u8> {
    object_prefix(homes_prefix(policy_id), object)
}

/// Every policy record.
pub const POLICY_RECORDS: &str = "/acppolicy/";

/// The record of policy `policy_id`: its genesis text.
pub(crate) fn policy_record_key(policy_id: &str) -> String {
    format!("{POLICY_RECORDS}{policy_id}")
}
