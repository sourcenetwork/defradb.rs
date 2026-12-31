//! Reads the bodies an operation shares with HTTP as a call carries them, under
//! every name HTTP takes for a field: a field the body does not have is refused,
//! where HTTP, like Go, ignores it.

use db::client::wire::{
    hex_bytes, BatchVerifyBody, CollectionRelationshipBody, DocDecisionBody, DocRelationshipBody,
    NodeRelationshipBody,
};
use serde::{Deserialize, Deserializer};

use crate::{ExplicitReplayCapabilityInput, ReplicationFilter, ReplicationFilters};

#[derive(Deserialize)]
#[serde(remote = "ReplicationFilter", deny_unknown_fields)]
struct Filter {
    #[serde(rename = "Field", default)]
    field: String,
    #[serde(rename = "Value", default)]
    value: serde_json::Value,
    #[serde(rename = "Conditions", alias = "predicate", default)]
    conditions: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(remote = "ExplicitReplayCapabilityInput", deny_unknown_fields)]
struct ReplayCapability {
    #[serde(rename = "CollectionID")]
    collection_id: String,
    #[serde(rename = "Capability")]
    capability: String,
}

#[derive(Deserialize)]
#[serde(remote = "DocRelationshipBody", deny_unknown_fields)]
struct DocRelationship {
    #[serde(alias = "CollectionName")]
    collection: String,
    #[serde(alias = "DocID", alias = "docID")]
    doc_id: String,
    #[serde(alias = "Relation")]
    relation: String,
    #[serde(alias = "TargetActor", alias = "actor")]
    target_actor: String,
}

#[derive(Deserialize)]
#[serde(remote = "DocDecisionBody", deny_unknown_fields)]
struct DocDecision {
    actor: String,
    permission: String,
    #[serde(rename = "policyID", alias = "policy_id")]
    policy_id: String,
    #[serde(rename = "resourceName", alias = "resource_name")]
    resource_name: String,
    #[serde(rename = "docID", alias = "doc_id")]
    doc_id: String,
}

#[derive(Deserialize)]
#[serde(remote = "NodeRelationshipBody", deny_unknown_fields)]
struct NodeRelationship {
    #[serde(rename = "Relation")]
    relation: String,
    #[serde(rename = "TargetActor")]
    target_actor: String,
}

#[derive(Deserialize)]
#[serde(remote = "BatchVerifyBody", deny_unknown_fields)]
struct BatchVerify {
    sig_type: String,
    identity: String,
    #[serde(with = "hex_bytes")]
    value: Vec<u8>,
    #[serde(with = "hex_bytes")]
    merkle_root: Vec<u8>,
    cid_count: usize,
    cids: Vec<String>,
}

/// An omitted field reads as empty, as over HTTP.
#[derive(Deserialize)]
#[serde(remote = "CollectionRelationshipBody", deny_unknown_fields)]
struct CollectionRelationship {
    #[serde(default, rename = "Collection")]
    collection: String,
    #[serde(default, rename = "Relation")]
    relation: String,
    #[serde(default, rename = "TargetActor")]
    target_actor: String,
}

pub(super) fn decision<'de, D>(input: D) -> Result<DocDecisionBody, D::Error>
where
    D: Deserializer<'de>,
{
    DocDecision::deserialize(input)
}

pub(super) fn doc_relationship<'de, D>(input: D) -> Result<DocRelationshipBody, D::Error>
where
    D: Deserializer<'de>,
{
    DocRelationship::deserialize(input)
}

pub(super) fn doc_relationships<'de, D>(input: D) -> Result<Vec<DocRelationshipBody>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Entry(#[serde(with = "DocRelationship")] DocRelationshipBody);
    let entries = Vec::<Entry>::deserialize(input)?;
    Ok(entries.into_iter().map(|entry| entry.0).collect())
}

pub(super) fn node_relationship<'de, D>(input: D) -> Result<NodeRelationshipBody, D::Error>
where
    D: Deserializer<'de>,
{
    NodeRelationship::deserialize(input)
}

pub(super) fn node_relationships<'de, D>(input: D) -> Result<Vec<NodeRelationshipBody>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Entry(#[serde(with = "NodeRelationship")] NodeRelationshipBody);
    let entries = Vec::<Entry>::deserialize(input)?;
    Ok(entries.into_iter().map(|entry| entry.0).collect())
}

pub(super) fn collection_relationship<'de, D>(
    input: D,
) -> Result<CollectionRelationshipBody, D::Error>
where
    D: Deserializer<'de>,
{
    CollectionRelationship::deserialize(input)
}

pub(super) fn batch_verify<'de, D>(input: D) -> Result<BatchVerifyBody, D::Error>
where
    D: Deserializer<'de>,
{
    BatchVerify::deserialize(input)
}

pub(super) fn replication_filters<'de, D>(input: D) -> Result<ReplicationFilters, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Entry(#[serde(with = "Filter")] ReplicationFilter);
    let entries = std::collections::BTreeMap::<String, Entry>::deserialize(input)?;
    Ok(entries
        .into_iter()
        .map(|(name, entry)| (name, entry.0))
        .collect())
}

pub(super) fn replay_capabilities<'de, D>(
    input: D,
) -> Result<Vec<ExplicitReplayCapabilityInput>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Entry(#[serde(with = "ReplayCapability")] ExplicitReplayCapabilityInput);
    let entries = Vec::<Entry>::deserialize(input)?;
    Ok(entries.into_iter().map(|entry| entry.0).collect())
}
