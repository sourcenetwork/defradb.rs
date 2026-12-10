//! What a confirmed submission did, read back from the request as it was
//! signed.
//!
//! Every policy command the provider sends is a `bearerPolicyCmd` call (the
//! actor's delegation, the policy and the command as JSON) or a
//! `bearerPolicyCmds` list of them under one delegation, which Vera applies
//! all or none, as `batchCalls` keeps its calls together. A registration or
//! a relationship change read from one can be owed again through the outbox,
//! under the actor that issued the delegation, and so can an archive (its
//! document was deleted) or a transfer of a document's ownership, which the
//! outbox owes as any change. A created
//! policy widens nothing; one that is lost leaves the documents under it
//! unreadable.

use alloy_sol_types::SolCall;
use serde::{Deserialize, Serialize};
use vera_domain::{NativeRequest, NativeTx};
use vera_modules::acp::types::{PolicyCmd, Relationship, Subject};

use super::super::abi::{IAcp, ACP_ADDRESS};
use super::super::did_spelling;

/// A registration or relationship change a term voided, to be owed again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Lost {
    Registration {
        policy_id: String,
        resource: String,
        object: String,
        /// The relationships it was registered with
        /// (`RegisterObjectWithRelationships`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relationships: Vec<acp::DerivedRelationship>,
        /// The delegation it was sent under.
        token: String,
    },
    Relationship {
        add: bool,
        policy_id: String,
        resource: String,
        object: String,
        relation: String,
        subject: LostSubject,
        token: String,
    },
    Archive {
        policy_id: String,
        resource: String,
        object: String,
        token: String,
    },
    /// A transfer of the object to `new_owner`, in DefraDB's spelling.
    Transfer {
        policy_id: String,
        resource: String,
        object: String,
        new_owner: String,
        token: String,
    },
}

/// A relationship's subject, as the outbox records one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum LostSubject {
    Actor {
        did: String,
    },
    Wildcard,
    EntitySet {
        resource: String,
        object: String,
        relation: String,
    },
    TypedWildcard {
        resource: String,
    },
}

/// What one signed request did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// A change the outbox can owe again.
    Owed(Lost),
    /// A policy creation, named by the ID its definition, creator and nonce
    /// derive. It widens nothing by itself, but a lost one cannot be
    /// restored from the node's record.
    PolicyCreation { policy_id: String, creator: String },
    /// A checked decision, or anything else that changes no document's
    /// access.
    Other,
    /// The commands of one `batchCalls` or `bearerPolicyCmds` list, in
    /// order, and how many of them were not changes the outbox can owe again.
    Batched(Vec<Lost>, usize),
}

impl Lost {
    /// The object the change is on: changes after a lost one on the same
    /// object are owed again too, so none overtakes it.
    pub(crate) fn object(&self) -> (&str, &str, &str) {
        match self {
            Self::Registration {
                policy_id,
                resource,
                object,
                ..
            }
            | Self::Relationship {
                policy_id,
                resource,
                object,
                ..
            }
            | Self::Archive {
                policy_id,
                resource,
                object,
                ..
            }
            | Self::Transfer {
                policy_id,
                resource,
                object,
                ..
            } => (policy_id, resource, object),
        }
    }

    pub(crate) fn token(&self) -> &str {
        match self {
            Self::Registration { token, .. }
            | Self::Relationship { token, .. }
            | Self::Archive { token, .. }
            | Self::Transfer { token, .. } => token,
        }
    }
}

impl Effect {
    /// What one policy command did, when it is a command the provider sends.
    fn from_call(calldata: &[u8]) -> Option<Effect> {
        let call = IAcp::bearerPolicyCmdCall::abi_decode(calldata).ok()?;
        let command = serde_json::from_slice::<PolicyCmd>(&call.cmd).ok()?;
        Self::from_command(hex::encode(call.policyId), command, call.bearerToken)
    }

    /// What a `bearerPolicyCmds` list did: each of its commands, in order,
    /// under the list's one delegation.
    fn from_list(calldata: &[u8]) -> Option<Effect> {
        let call = IAcp::bearerPolicyCmdsCall::abi_decode(calldata).ok()?;
        let commands = serde_json::from_slice::<Vec<(String, PolicyCmd)>>(&call.commands).ok()?;
        Some(Effect::join(commands.into_iter().map(
            |(policy, command)| {
                let policy_id = policy.trim_start_matches("0x").to_ascii_lowercase();
                Self::from_command(policy_id, command, call.bearerToken.clone())
                    .unwrap_or(Effect::Other)
            },
        )))
    }

    /// What `command` on `policy_id` did, sent under `token`.
    fn from_command(policy_id: String, command: PolicyCmd, token: String) -> Option<Effect> {
        let (add, relationship) = match command {
            PolicyCmd::RegisterObject(object) => {
                return Some(Effect::Owed(Lost::Registration {
                    policy_id,
                    resource: object.resource,
                    object: object.id,
                    relationships: Vec::new(),
                    token,
                }))
            }
            PolicyCmd::RegisterObjectWithRelationships {
                object,
                relationships,
            } => {
                let relationships = relationships.iter().map(derived).collect::<Option<_>>()?;
                return Some(Effect::Owed(Lost::Registration {
                    policy_id,
                    resource: object.resource,
                    object: object.id,
                    relationships,
                    token,
                }));
            }
            PolicyCmd::ArchiveObject(object) => {
                return Some(Effect::Owed(Lost::Archive {
                    policy_id,
                    resource: object.resource,
                    object: object.id,
                    token,
                }))
            }
            PolicyCmd::TransferObject { object, new_owner } => {
                return Some(Effect::Owed(Lost::Transfer {
                    policy_id,
                    resource: object.resource,
                    object: object.id,
                    new_owner: did_spelling::defra(new_owner.0.as_str()).into_owned(),
                    token,
                }))
            }
            PolicyCmd::SetRelationship(relationship) => (true, relationship),
            PolicyCmd::DeleteRelationship(relationship) => (false, relationship),
            _ => return None,
        };
        let subject = subject(&relationship.subject)?;
        Some(Effect::Owed(Lost::Relationship {
            add,
            policy_id,
            resource: relationship.object.resource.to_string(),
            object: relationship.object.id.to_string(),
            relation: relationship.relation.to_string(),
            subject,
            token,
        }))
    }

    /// What `batchCalls` or a list did. Each command the provider sends stays owed;
    /// anything else in the same batch contributes only to the batch's
    /// refused count, so it cannot hide a lost archive.
    fn join(effects: impl IntoIterator<Item = Effect>) -> Effect {
        let mut owed = Vec::new();
        let mut other = 0;
        for effect in effects {
            match effect {
                Effect::Owed(lost) => owed.push(lost),
                Effect::PolicyCreation { .. } | Effect::Other | Effect::Batched(_, _) => other += 1,
            }
        }
        Effect::Batched(owed, other)
    }

    /// The object an effect is on, when it is on one.
    pub(crate) fn object(&self) -> Option<(String, String, String)> {
        match self {
            Self::Owed(lost) => {
                let (policy, resource, object) = lost.object();
                Some((policy.into(), resource.into(), object.into()))
            }
            Self::PolicyCreation { .. } | Self::Batched(_, _) | Self::Other => None,
        }
    }
}

/// What the signed request `wire` did. A request that is not a policy
/// command the provider sends does nothing a term could take away from a
/// document.
pub(crate) fn effect_of(wire: &[u8]) -> Effect {
    let Ok(tx) = NativeRequest::decode_wire(wire).map(NativeRequest::into_native) else {
        return Effect::Other;
    };
    if tx.target != ACP_ADDRESS {
        return Effect::Other;
    }
    if let Some(creation) = policy_creation_of(&tx) {
        return creation;
    }
    if tx
        .calldata
        .as_ref()
        .starts_with(<IAcp::batchCallsCall as SolCall>::SELECTOR.as_slice())
    {
        return IAcp::batchCallsCall::abi_decode(&tx.calldata)
            .ok()
            .map(|batch| {
                batch
                    .calls
                    .into_iter()
                    .map(|calldata| Effect::from_call(calldata.as_ref()).unwrap_or(Effect::Other))
            })
            .map(Effect::join)
            .unwrap_or(Effect::Other);
    }
    if tx
        .calldata
        .as_ref()
        .starts_with(<IAcp::bearerPolicyCmdsCall as SolCall>::SELECTOR.as_slice())
    {
        return Effect::from_list(&tx.calldata).unwrap_or(Effect::Other);
    }
    Effect::from_call(&tx.calldata).unwrap_or(Effect::Other)
}

/// A relationship a registration carried, as the registration is owed again
/// with it: on another object (`<target_resource>:<target_doc_id>`).
fn derived(relationship: &Relationship) -> Option<acp::DerivedRelationship> {
    match &relationship.subject {
        Subject::Object(target) => Some(acp::DerivedRelationship {
            relation: relationship.relation.to_string(),
            target_resource: target.resource.to_string(),
            target_doc_id: target.id.to_string(),
        }),
        _ => None,
    }
}

fn subject(subject: &Subject) -> Option<LostSubject> {
    Some(match subject {
        Subject::Actor(actor) => LostSubject::Actor {
            did: did_spelling::defra(actor.id.as_str()).into_owned(),
        },
        Subject::AllActors => LostSubject::Wildcard,
        Subject::ActorSet(set) => LostSubject::EntitySet {
            resource: set.object.resource.to_string(),
            object: set.object.id.to_string(),
            relation: set.relation.to_string(),
        },
        Subject::Object(object) => LostSubject::EntitySet {
            resource: object.resource.to_string(),
            object: object.id.to_string(),
            relation: String::new(),
        },
    })
}

/// The bearer create-policy call, if `wire` is one.
fn policy_creation_of(tx: &NativeTx) -> Option<Effect> {
    let call = super::super::abi::IAcp::bearerCreatePolicyCall::abi_decode(&tx.calldata).ok()?;
    let policy = String::from_utf8_lossy(&call.policy);
    let creator = super::owed::token_actor(&call.bearerToken)?;
    let policy_id =
        crate::vera_rs::predict_policy_id(&policy, crate::PolicyNonce(call.nonce.0), &creator)
            .ok()?;
    Some(Effect::PolicyCreation { policy_id, creator })
}

#[cfg(test)]
#[path = "effect_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "policy_creation_tests.rs"]
mod policy_creation_tests;
