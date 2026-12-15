//! The view the permission engine reads, written from a judgement: the
//! tuples of the valid set, an `owner` tuple for each collection and for each
//! document whose create counts, the links a counting create carries, the
//! collection of every object the log creates (so an object nobody owns is
//! still under access control), the revision in force for each collection,
//! and the policy text of each such revision.
//!
//! The view is compared with what the store holds and only the difference is
//! written, so a judge that changes nothing writes nothing to it.

use std::collections::BTreeMap;

use acp::zanzibar::store::{TransactionZanzibarStore, ViewEntries};
use acp::{Relationship, Subject};
use cid::Cid;
use identity::Did;
use relationship_log::Subject as LogSubject;

use super::body::ActionBody;
use super::error::{RelationshipError, Result};
use super::judge::Judgement;
use super::store::Stores;

/// The collection each object the log creates is in: the one a counting
/// create names, else the one its first create names, by CID.
fn homes(judgement: &Judgement) -> BTreeMap<String, String> {
    let mut homes: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for (cid, held) in &judgement.held {
        let ActionBody::Create(create) = &held.action else {
            continue;
        };
        let valid = judgement.valid(cid);
        let better = match homes.get(&create.object) {
            None => true,
            Some((counted, _)) => valid && !counted,
        };
        if better {
            homes.insert(create.object.clone(), (valid, create.collection.clone()));
        }
    }
    homes
        .into_iter()
        .map(|(object, (_, collection))| (object, collection))
        .collect()
}

/// The revision in force for each collection: the furthest of its start and
/// what its counting bumps name.
pub(super) fn in_force(judgement: &Judgement) -> BTreeMap<String, Cid> {
    let lookup = &judgement.lookup;
    let chain: Vec<Cid> = lookup.policy.chain.in_force().to_vec();
    let mut positions: BTreeMap<String, usize> = lookup
        .collections
        .iter()
        .map(|(id, collection)| (id.clone(), collection.start))
        .collect();
    for (cid, held) in &judgement.held {
        let ActionBody::Bump(bump) = &held.action else {
            continue;
        };
        if !judgement.valid(cid) {
            continue;
        }
        let (Some(target), Some(position)) = (
            lookup.versions.get(&bump.version),
            positions.get_mut(&bump.collection),
        ) else {
            continue;
        };
        *position = (*position).max(*target);
    }
    positions
        .into_iter()
        .filter_map(|(id, position)| Some((id, *chain.get(position)?)))
        .collect()
}

/// The policy the permission engine reads for `revision` of `policy_id`.
pub(crate) fn engine_policy(
    policy_id: &str,
    definition: &str,
) -> std::result::Result<acp::Policy, String> {
    let parsed = crate::access::dac::parse(definition)?;
    let mut policy =
        acp::policy_yaml::build_policy(&parsed, 0).map_err(|e| format!("invalid policy: {e}"))?;
    policy.id = policy_id.to_owned();
    Ok(policy)
}

pub(super) async fn materialize(
    stores: &Stores,
    policy_id: &str,
    judgement: &Judgement,
) -> Result<()> {
    let failed = |reason: String| RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason,
    };
    let lookup = &judgement.lookup;
    let homes = homes(judgement);
    let resource_of = |object: &str| -> Option<String> {
        let collection = match lookup.collections.get(object) {
            Some(_) => object,
            None => homes.get(object)?.as_str(),
        };
        Some(lookup.collections.get(collection)?.resource.clone())
    };
    let actor = |did: &str| -> Result<Subject> {
        if did == "*" {
            return Ok(Subject::Wildcard);
        }
        Did::new(did)
            .map(Subject::Entity)
            .map_err(|e| failed(format!("actor {did} is not a DID: {e}")))
    };

    let mut wanted = ViewEntries::default();
    for tuple in &judgement.evaluation.tuples {
        let Some(resource) = resource_of(&tuple.object) else {
            continue;
        };
        let subject = match &tuple.subject {
            LogSubject::Actor(did) => actor(did)?,
            LogSubject::Userset { object, relation } => {
                let Some(group) = resource_of(object) else {
                    continue;
                };
                Subject::entity_set(group, object.clone(), relation.clone())
            }
        };
        wanted.tuple(
            policy_id,
            Relationship::new(
                resource,
                tuple.object.clone(),
                tuple.relation.clone(),
                subject,
            ),
        );
    }
    for (object, owner) in &judgement.evaluation.owners {
        let Some(resource) = resource_of(object) else {
            continue;
        };
        wanted.tuple(
            policy_id,
            Relationship::new(resource, object.clone(), acp::OWNER_RELATION, actor(owner)?),
        );
    }
    for (cid, held) in &judgement.held {
        let ActionBody::Create(create) = &held.action else {
            continue;
        };
        if !judgement.valid(cid) {
            continue;
        }
        let Some(resource) = resource_of(&create.object) else {
            continue;
        };
        for link in &create.links {
            wanted.tuple(
                policy_id,
                Relationship::new(
                    resource.clone(),
                    create.object.clone(),
                    link.relation.clone(),
                    Subject::entity_set(link.resource.clone(), link.object.clone(), ""),
                ),
            );
        }
    }
    for (object, collection) in &homes {
        if let Some(resource) = resource_of(object) {
            wanted.home(&resource, object, collection);
        }
    }
    for (id, collection) in &lookup.collections {
        wanted.home(&collection.resource, id, id);
    }
    let in_force = in_force(judgement);
    let view = TransactionZanzibarStore::new(stores.acpstore.clone());
    for (collection, revision) in &in_force {
        let text = revision.to_string();
        wanted.in_force(collection, &text);
        if view
            .has_revision_policy(policy_id, &text)
            .await
            .map_err(|e| failed(e.to_string()))?
        {
            continue;
        }
        let definition = &lookup
            .policy
            .revisions
            .get(revision)
            .ok_or_else(|| failed(format!("revision {revision} is not held")))?
            .body
            .definition;
        let policy = engine_policy(policy_id, definition).map_err(failed)?;
        view.keep_revision_policy(&policy, &text)
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    let stored = view
        .read_view(policy_id)
        .await
        .map_err(|e| failed(e.to_string()))?;
    if stored != wanted {
        view.write_view(policy_id, &stored, &wanted)
            .await
            .map_err(|e| failed(e.to_string()))?;
    }
    Ok(())
}
