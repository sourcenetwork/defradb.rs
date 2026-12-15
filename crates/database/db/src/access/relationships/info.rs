use acp::{OperationState, RelationshipOperationInfo};
use serde_json::{json, Value};

use super::body::{ActionBody, SubjectBody, TupleBody};
use super::judge::Judgement;

fn subject(subject: &SubjectBody) -> Value {
    match subject {
        SubjectBody::Actor(actor) => json!({ "Actor": actor }),
        SubjectBody::Userset { object, relation } => {
            json!({ "Userset": { "Object": object, "Relation": relation } })
        }
    }
}

fn tuple(body: &TupleBody) -> Value {
    json!({
        "Object": body.object,
        "Relation": body.relation,
        "Subject": subject(&body.subject),
    })
}

fn action(body: &ActionBody) -> Value {
    match body {
        ActionBody::Grant(body) => json!({ "Grant": tuple(body) }),
        ActionBody::Revoke(body) => json!({ "Revoke": tuple(body) }),
        ActionBody::Create(create) => json!({ "Create": {
            "Object": create.object,
            "Collection": create.collection,
            "Links": create.links.iter().map(|link| json!({
                "Relation": link.relation,
                "Object": link.object,
                "Resource": link.resource,
            })).collect::<Vec<_>>(),
        }}),
        ActionBody::Bump(bump) => json!({ "Bump": {
            "Collection": bump.collection,
            "Version": bump.version.to_string(),
        }}),
    }
}

/// Every held operation of a judged log, in CID order.
pub(super) fn infos(judgement: &Judgement) -> Vec<RelationshipOperationInfo> {
    let mut held: Vec<_> = judgement.held.iter().collect();
    held.sort_by_key(|(cid, _)| *cid);
    held.into_iter()
        .map(|(cid, op)| RelationshipOperationInfo {
            cid: cid.to_string(),
            author: op.author.clone(),
            parents: op.parents.iter().map(ToString::to_string).collect(),
            action: action(&op.action),
            state: if judgement.refused(cid) {
                OperationState::Refused
            } else if judgement.valid(cid) {
                OperationState::Valid
            } else {
                OperationState::Void
            },
            is_final: judgement.evaluation.finals.contains(cid),
        })
        .collect()
}
