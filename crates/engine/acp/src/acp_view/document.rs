//! What the view says about one object, read in the transaction or snapshot
//! the question belongs to: the collection it is in, its owner, and every
//! grant stored on it.

use acp_rs::domain::{Object, Relationship, Subject};
use storage::corekv::IterOptions;

use super::keys::{
    grant_key, grants_prefix, home_key, inert_key, inert_prefix, models_prefix, object_prefix,
    split_relation,
};
use crate::error::{Error, Result};
use crate::zanzibar::store::TransactionZanzibarStore;

fn read_failed(operation: &str, error: impl std::fmt::Display) -> Error {
    Error::StorageRead {
        operation: operation.to_owned(),
        details: error.to_string(),
    }
}

/// The collection `object` is in, when some create in the log names it or
/// it is a collection of the policy: such an object is under access control
/// even while nobody owns it.
pub async fn home(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    object: &Object,
) -> Result<Option<String>> {
    Ok(store
        .get_value(&home_key(policy_id, object))
        .await
        .map_err(|error| read_failed("acp view: home", error))?
        .map(|value| String::from_utf8_lossy(value.as_ref()).into_owned()))
}

async fn scan(
    store: &TransactionZanzibarStore,
    prefix: Vec<u8>,
    limit: Option<usize>,
) -> Result<Vec<Vec<u8>>> {
    let options = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(store.validated());
    let mut iter = store
        .namespace()
        .iterator(options)
        .await
        .map_err(|error| read_failed("acp view: scan", error))?;
    let mut keys = Vec::new();
    while let Some(entry) = iter
        .next()
        .await
        .map_err(|error| read_failed("acp view: scan", error))?
    {
        keys.push(entry.key.to_vec());
        if limit.is_some_and(|limit| keys.len() >= limit) {
            break;
        }
    }
    Ok(keys)
}

/// The grants stored on `object`, inert ones included: each relation and
/// subject, the subjects of one relation in acp.rs's canonical order.
pub async fn grants(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    object: &Object,
) -> Result<Vec<(String, Subject)>> {
    let mut found = Vec::new();
    for family in [grants_prefix(policy_id), inert_prefix(policy_id)] {
        let prefix = object_prefix(family, object);
        for key in scan(store, prefix.clone(), None).await? {
            let Some((relation, subject)) = key.get(prefix.len()..).and_then(split_relation) else {
                continue;
            };
            found.push((relation.to_owned(), serde_json::from_slice(subject)?));
        }
    }
    Ok(found)
}

/// The owner of `object`: the actor of its `owner` grant.
pub async fn owner(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    object: &Object,
) -> Result<Option<identity::Did>> {
    let prefix = super::keys::relation_prefix(
        policy_id,
        object,
        &acp_rs::domain::RelationName::new(crate::OWNER_RELATION),
    );
    for key in scan(store, prefix.clone(), Some(1)).await? {
        let subject: Subject = serde_json::from_slice(key.get(prefix.len()..).unwrap_or_default())?;
        if let Subject::Actor(actor) = subject {
            return identity::Did::new(actor.id.as_str())
                .map(Some)
                .map_err(|error| Error::UnsupportedSubject(format!("{}: {error}", actor.id)));
        }
    }
    Ok(None)
}

/// Whether `relationship` is stored, as a grant acp.rs reads or an inert one.
pub async fn has(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    relationship: &Relationship,
) -> Result<bool> {
    for key in [
        grant_key(policy_id, relationship),
        inert_key(policy_id, relationship),
    ] {
        if store
            .get_value(&key)
            .await
            .map_err(|error| read_failed("acp view: has", error))?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `policy_id` has a view of its log: every collection of a logged
/// policy names the model its objects are checked under.
pub async fn logs_objects(store: &TransactionZanzibarStore, policy_id: &str) -> Result<bool> {
    Ok(!scan(store, models_prefix(policy_id).into_bytes(), Some(1))
        .await?
        .is_empty())
}

/// The subject a relationship change names, in acp.rs's terms: a DID, `*`,
/// a userset `resource:object#relation`, or a bare object `resource:object`
/// (`resource:object#` too). `None` for what no grant can name.
pub fn change_subject(subject: &zanzibar::types::Subject) -> Option<Subject> {
    use zanzibar::types::Subject as Tuple;
    match subject {
        Tuple::EntitySet {
            resource,
            object_id,
            relation,
        } if relation.is_empty() => Some(Subject::Object(Object::new(
            resource.as_str(),
            object_id.as_str(),
        ))),
        other => super::subject(other, false),
    }
}

/// How a listing shows `subject`: a DID, `*`, `resource:object#relation`,
/// or `resource:object#` for an object.
pub fn shown(subject: &Subject) -> String {
    match subject {
        Subject::Actor(actor) => actor.id.to_string(),
        Subject::AllActors => "*".to_owned(),
        Subject::ActorSet(set) => format!("{}#{}", set.object, set.relation),
        Subject::Object(object) => format!("{object}#"),
    }
}

/// Whether `relation` on `resource:object_id` is granted to the actor `did`
/// itself.
pub async fn has_actor(
    store: &TransactionZanzibarStore,
    policy_id: &str,
    resource: &str,
    object_id: &str,
    relation: &str,
    did: &identity::Did,
) -> Result<bool> {
    let grant = Relationship::new(
        Object::new(resource, object_id),
        relation,
        Subject::Actor(super::actor(did)?),
    );
    has(store, policy_id, &grant).await
}
