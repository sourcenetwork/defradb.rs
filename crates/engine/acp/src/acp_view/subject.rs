//! Who a stored grant names and who asks, in acp.rs's terms.
//!
//! The relationship log of every DefraDB policy reads `*` as everyone, so a
//! grant to `*` is acp.rs's [`Subject::AllActors`]. An anonymous caller is
//! [`ANONYMOUS`], an actor only such grants reach. A link a create carries
//! is [`Subject::Object`], which `link->permission` follows; a grant of a
//! relation to a bare object (`parent@note:x`) is no subject acp.rs reads:
//! the log never follows one, and the model admits on a link relation only
//! the links themselves.

use acp_rs::domain::{Actor, ActorSet, Did, Object, RelationName, Subject};
use zanzibar::types::Subject as TupleSubject;

use crate::error::{Error, Result};
use crate::identity::Identity;

/// The DID an anonymous caller is checked as. `identity::Did` takes
/// `did:key` and `did:opk` DIDs only, so no grant names it but a grant to
/// everyone reaches it.
pub const ANONYMOUS: &str = "did:defra:anonymous";

fn anonymous() -> Result<Actor> {
    Did::parse(ANONYMOUS)
        .map(Actor::new)
        .map_err(|error| Error::UnsupportedSubject(format!("{ANONYMOUS}: {error}")))
}

/// The actor `did` is checked as: [`ANONYMOUS`] for `*`.
///
/// # Errors
/// [`Error::UnsupportedSubject`] for a DID acp.rs does not read.
pub fn actor(did: &identity::Did) -> Result<Actor> {
    if did.is_wildcard() {
        return anonymous();
    }
    Did::parse(did.as_str())
        .map(Actor::new)
        .map_err(|error| Error::UnsupportedSubject(format!("{did}: {error}")))
}

/// The actor `identity` is checked as.
///
/// # Errors
/// As [`actor`].
pub fn caller(identity: &Identity) -> Result<Actor> {
    match identity {
        Identity::Authenticated(did) => actor(did),
        Identity::Anonymous => anonymous(),
    }
}

/// How a tuple of the zanzibar view reads in acp.rs: `link` when it is a
/// link a create carries. `None` for what acp.rs reads nothing from.
pub(crate) fn subject(subject: &TupleSubject, link: bool) -> Option<Subject> {
    match subject {
        TupleSubject::Wildcard => Some(Subject::AllActors),
        TupleSubject::Entity(did) => Did::parse(did.as_str())
            .ok()
            .map(|did| Subject::Actor(Actor::new(did))),
        TupleSubject::EntitySet {
            resource,
            object_id,
            relation,
        } => match (relation.is_empty(), link) {
            (true, true) => Some(Subject::Object(Object::new(
                resource.as_str(),
                object_id.as_str(),
            ))),
            (true, false) => None,
            (false, _) => Some(Subject::ActorSet(ActorSet {
                object: Object::new(resource.as_str(), object_id.as_str()),
                relation: RelationName::new(relation.as_str()),
            })),
        },
        _ => None,
    }
}
