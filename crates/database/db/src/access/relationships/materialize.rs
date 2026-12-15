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

use relationship_log::{Added, LogState};

use super::body::ActionBody;
use super::error::{RelationshipError, Result};
use super::judge::Fresh;
use super::store::Stores;
use super::HeldOperation;
use crate::collection::identity::{AcpDomain, PolicyLookup};

/// The log as the view is written from it.
pub(super) struct Judged<'j> {
    lookup: &'j PolicyLookup,
    state: &'j LogState<AcpDomain>,
    held: &'j [(Cid, HeldOperation)],
}

impl Judged<'_> {
    fn valid(&self, cid: &Cid) -> bool {
        self.state.valid(cid)
    }
}

/// The collection each object the log creates is in: the one a counting
/// create names, else the one its first create names, by CID.
fn homes(judgement: &Judged<'_>) -> BTreeMap<String, String> {
    let mut homes: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for (cid, held) in judgement.held.iter() {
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

/// [`in_force`] of a judgement that read the whole log.
pub(super) fn in_force_of(judgement: &super::judge::Judgement) -> BTreeMap<String, Cid> {
    in_force(&Judged {
        lookup: &judgement.lookup,
        state: judgement.log_state(),
        held: &judgement.held,
    })
}

/// The revision in force for each collection: the furthest of its start and
/// what its counting bumps name.
fn in_force(judgement: &Judged<'_>) -> BTreeMap<String, Cid> {
    let lookup = judgement.lookup;
    let chain: Vec<Cid> = lookup.policy.chain.in_force().to_vec();
    let mut positions: BTreeMap<String, usize> = lookup
        .collections
        .iter()
        .map(|(id, collection)| (id.clone(), collection.start))
        .collect();
    for (cid, held) in judgement.held.iter() {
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

fn subject(policy_id: &str, did: &str) -> Result<Subject> {
    if did == "*" {
        return Ok(Subject::Wildcard);
    }
    Did::new(did)
        .map(Subject::Entity)
        .map_err(|e| RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: format!("actor {did} is not a DID: {e}"),
        })
}

/// What one operation added to the log adds to the view: the tuple a valid
/// grant gives, and for a create the document's home, and when it counts
/// its owner and links. Nothing is removed: the operation withdraws
/// nothing.
pub(super) async fn materialize_one(
    stores: &Stores,
    policy_id: &str,
    lookup: &PolicyLookup,
    state: &LogState<AcpDomain>,
    fresh: &Fresh,
    added: &Added<AcpDomain>,
) -> Result<()> {
    let Added::One {
        admitted,
        tuple,
        owner,
        ..
    } = added
    else {
        return Ok(());
    };
    if !admitted {
        super::store::mark_refused(stores, policy_id, &fresh.cid, true).await?;
    }
    let resource_of = |object: &str| -> Option<String> {
        let home = state.home(&object.to_owned())?;
        Some(lookup.collections.get(&home)?.resource.clone())
    };
    let mut wanted = ViewEntries::default();
    if let Some(tuple) = tuple {
        if let Some(resource) = resource_of(&tuple.object) {
            let subject = match &tuple.subject {
                LogSubject::Actor(did) => Some(subject(policy_id, did)?),
                LogSubject::Userset { object, relation } => resource_of(object)
                    .map(|group| Subject::entity_set(group, object.clone(), relation.clone())),
            };
            if let Some(subject) = subject {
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
        }
    }
    if let ActionBody::Create(create) = &fresh.held.action {
        if let Some(resource) = resource_of(&create.object) {
            wanted.home(&resource, &create.object, &create.collection);
            if let Some((object, actor)) = owner {
                wanted.tuple(
                    policy_id,
                    Relationship::new(
                        resource.clone(),
                        object.clone(),
                        acp::OWNER_RELATION,
                        subject(policy_id, actor)?,
                    ),
                );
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
        }
    }
    TransactionZanzibarStore::new(stores.acpstore.clone())
        .write_view(policy_id, &ViewEntries::default(), &wanted)
        .await
        .map_err(|e| RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: e.to_string(),
        })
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
    lookup: &PolicyLookup,
    state: &LogState<AcpDomain>,
    held: &[(Cid, HeldOperation)],
) -> Result<()> {
    let failed = |reason: String| RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason,
    };
    let judgement = &Judged {
        lookup,
        state,
        held,
    };
    let evaluation = state.evaluation().map_err(|e| failed(e.to_string()))?;
    let homes = homes(judgement);
    let resource_of = |object: &str| -> Option<String> {
        let collection = match lookup.collections.get(object) {
            Some(_) => object,
            None => homes.get(object)?.as_str(),
        };
        Some(lookup.collections.get(collection)?.resource.clone())
    };
    let actor = |did: &str| subject(policy_id, did);

    let mut wanted = ViewEntries::default();
    for tuple in &evaluation.tuples {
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
    for (object, owner) in &evaluation.owners {
        let Some(resource) = resource_of(object) else {
            continue;
        };
        wanted.tuple(
            policy_id,
            Relationship::new(resource, object.clone(), acp::OWNER_RELATION, actor(owner)?),
        );
    }
    for (cid, held) in judgement.held.iter() {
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
