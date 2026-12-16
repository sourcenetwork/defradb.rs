//! A relationship change on a node whose relationships are a view of its
//! policies' logs: the change is a grant or revoke operation, built and
//! signed before the transaction over the heads the caller had seen, and
//! recorded in the transaction that decides it.

use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::{DocAcpError, DocRelationship, DocumentRelationships};
use crate::access::relationships::{
    prepare, record, writing_heads, ActionBody, Prepared, RelationshipError, Stores, SubjectBody,
    TupleBody,
};

/// The operation a change records, or why it could not be built; reported
/// only if the change gets as far as recording it, after Go's checks.
pub(super) type PreparedChange = Option<Result<Prepared, String>>;

/// The log's form of a relationship target.
pub(super) fn subject_body(target: &acp::Subject) -> Result<SubjectBody, String> {
    match target {
        acp::Subject::Entity(did) => Ok(SubjectBody::Actor(did.to_string())),
        acp::Subject::Wildcard => Ok(SubjectBody::Actor("*".to_owned())),
        acp::Subject::EntitySet {
            object_id,
            relation,
            ..
        } => Ok(SubjectBody::Userset {
            object: object_id.clone(),
            relation: relation.clone(),
        }),
        other => Err(RelationshipError::UnsupportedSubject(other.to_string()).to_string()),
    }
}

fn action(relationship: &DocRelationship<'_>, delete: bool) -> Result<ActionBody, String> {
    let subject = acp::parse_target_subject(relationship.target)
        .map_err(|e| e.to_string())
        .and_then(|target| subject_body(&target))?;
    let tuple = TupleBody {
        object: relationship.doc_id.to_owned(),
        relation: relationship.relation.to_owned(),
        subject,
    };
    Ok(if delete {
        ActionBody::Revoke(tuple)
    } else {
        ActionBody::Grant(tuple)
    })
}

impl<S> DocumentRelationships<S>
where
    S: Store + 'static,
{
    /// Whether this node records relationship changes in its policies' logs:
    /// its document ACP joins the database's transactions.
    pub(super) fn logged(&self) -> bool {
        self.provider.supports_transactions()
            && self
                .registry
                .db()
                .dac_policies()
                .is_some_and(|policies| policies.joins_transactions())
    }

    /// Whether a change by `identity` in `context` is signed by the node for
    /// a caller whose key it does not hold.
    pub(super) fn attests(&self, context: &RequestContext, identity: &str) -> bool {
        self.registry
            .db()
            .relationship_signer(context)
            .is_ok_and(|signer| signer.did() != identity)
    }

    /// Build and sign, outside any transaction, the operation the change
    /// records, by `identity`, having seen `heads` of the log of `policy_id`.
    pub(super) fn prepare_change(
        &self,
        context: &RequestContext,
        identity: &str,
        policy_id: &str,
        relationship: &DocRelationship<'_>,
        delete: bool,
        heads: Vec<Cid>,
    ) -> Result<Prepared, String> {
        let action = action(relationship, delete)?;
        let signer = self
            .registry
            .db()
            .relationship_signer(context)
            .map_err(|e| e.to_string())?;
        prepare(policy_id, identity, action, heads, &signer).map_err(|e| e.to_string())
    }

    /// [`Self::prepare_change`] over the heads committed now, for an
    /// autocommit change. Nothing when the node does not log changes.
    pub(super) async fn prepare_autocommit(
        &self,
        context: &RequestContext,
        identity: &str,
        relationship: &DocRelationship<'_>,
        delete: bool,
    ) -> PreparedChange {
        if !self.logged() {
            return None;
        }
        let prepared = async {
            let (_, policy) = self
                .collection_policy(relationship.collection)
                .map_err(|e| e.to_string())?;
            let attested = self.attests(context, identity);
            let heads = self
                .registry
                .db()
                .relationship_heads(&policy.id, attested)
                .await
                .map_err(|e| e.to_string())?;
            self.prepare_change(context, identity, &policy.id, relationship, delete, heads)
        };
        Some(prepared.await)
    }
}

/// Record `prepared` in the transaction `systemstore` belongs to, as the
/// change of `actor` on `doc_id`; refused when the log does not count it.
pub(super) async fn record_change(
    systemstore: &datastore::NamespaceView,
    policy_id: &str,
    prepared: &Prepared,
    node: Option<&str>,
    requests: Option<&crate::owed::Requests>,
) -> Result<(), DocAcpError> {
    let stores = Stores::of(systemstore);
    let recorded = record(
        &stores,
        policy_id,
        std::slice::from_ref(&prepared.blocks),
        node,
        requests,
    )
    .await
    .map_err(DocAcpError::from)?;
    if recorded.judgement.refused(&prepared.cid) {
        return Err(RelationshipError::Refused {
            policy_id: policy_id.to_owned(),
            author: prepared.author.clone(),
        }
        .into());
    }
    if !recorded.judgement.valid(&prepared.cid) {
        return Err(RelationshipError::Void {
            policy_id: policy_id.to_owned(),
            author: prepared.author.clone(),
        }
        .into());
    }
    Ok(())
}

/// The heads of `policy_id`'s log as the transaction of `systemstore` sees
/// them: an explicit transaction's own earlier operations included.
pub(super) async fn heads_in(
    systemstore: &datastore::NamespaceView,
    policy_id: &str,
    attested: bool,
) -> Result<Vec<Cid>, DocAcpError> {
    Ok(writing_heads(&Stores::of(systemstore), policy_id, attested).await?)
}
