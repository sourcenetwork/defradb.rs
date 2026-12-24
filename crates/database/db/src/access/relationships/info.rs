use acp::{
    ObjectOwner, OperationState, RelationshipOperationInfo, RelationshipView, WaitingOperationInfo,
};
use cid::Cid;
use serde_json::{json, Value};

use super::body::{ActionBody, OperationBlock, OperationDocument, SubjectBody, TupleBody};
use super::error::Result;
use super::intake::OperationBlocks;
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
            is_final: judgement.is_final(cid),
            attested: op.signer != op.author,
        })
        .collect()
}

/// Each waiting operation as its blocks say, in CID order. Blocks that do
/// not decode were never stored as waiting, and are left out.
pub(super) fn waiting_infos(waiting: &[(Cid, OperationBlocks)]) -> Vec<WaitingOperationInfo> {
    let mut infos: Vec<WaitingOperationInfo> = waiting
        .iter()
        .filter_map(|(cid, blocks)| {
            let block = OperationBlock::decode(&blocks.block).ok()?;
            let document = OperationDocument::decode(&blocks.document).ok()?;
            Some(WaitingOperationInfo {
                cid: cid.to_string(),
                author: document.body.author,
                parents: block.body.parents.iter().map(ToString::to_string).collect(),
                action: action(&document.body.action),
            })
        })
        .collect();
    infos.sort_by(|a, b| a.cid.cmp(&b.cid));
    infos
}

/// The tuples and owners the valid operations of a judged log give.
pub(super) fn view(policy_id: &str, judgement: &Judgement) -> Result<RelationshipView> {
    let evaluation =
        judgement
            .log_state()
            .evaluation()
            .map_err(|e| super::RelationshipError::Judge {
                policy_id: policy_id.to_owned(),
                reason: e.to_string(),
            })?;
    let tuples = evaluation
        .tuples
        .iter()
        .map(|tuple| {
            let subject = match &tuple.subject {
                relationship_log::Subject::Actor(actor) => json!({ "Actor": actor }),
                relationship_log::Subject::Userset { object, relation } => {
                    json!({ "Userset": { "Object": object, "Relation": relation } })
                }
            };
            json!({ "Object": tuple.object, "Relation": tuple.relation, "Subject": subject })
        })
        .collect();
    let owners = evaluation
        .owners
        .into_iter()
        .map(|(object, owner)| ObjectOwner { object, owner })
        .collect();
    Ok(RelationshipView { tuples, owners })
}
