//! The create gate of a document in a collection whose policy restricts who
//! may add documents to it (the `create` of its resource's `collection`
//! section).
//!
//! The relationships a document carries through its `@policy(relation:)`
//! fields are derived here, in any collection with a policy. Whether a create
//! counts is decided in its own transaction by the policy's relationship log
//! (`record_create`), with the derived relationships as its links; a create
//! without an identity is the node's own, judged as any other. Only a node
//! whose relationships are not a log refuses a create without an identity in
//! a gated collection here, since nothing else would judge it.

use defra_core::RequestContext;
use document::Document;
use storage::corekv::Store;

use crate::collection::create_gate::CreateGate;
use crate::collection::Collection;
use crate::database::DB;

/// The create gate of `doc`: the relationships it is
/// registered with and whether its collection gates creates, or the refusal
/// of its create.
pub(super) async fn create_gate<S>(
    db: &DB<S>,
    collection: &Collection,
    doc: &Document,
    context: &RequestContext,
) -> query::error::Result<CreateGate>
where
    S: Store + 'static,
{
    let schema = collection.schema();
    let (Some(described), Some(_)) = (schema.policy.as_ref(), db.document_acp()) else {
        return Ok(CreateGate::default());
    };
    // On a node whose relationships are a log only the links matter here,
    // and a collection that binds no field derives none.
    let logged = db.relationships_logged();
    if logged && schema.policy_bindings().next().is_none() {
        return Ok(CreateGate::default());
    }
    let Some(policies) = db.dac_policies() else {
        return Ok(CreateGate::default());
    };
    let policy = policies
        .get(&described.id)
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let gate = crate::collection::create_gate::create_gate(schema, doc, policy.as_ref())
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    if !gate.gated || context.dac_bypass() || logged {
        return Ok(gate);
    }
    if context.creator().is_none() {
        return Err(query::error::QueryError::from_acp(
            acp::Error::AnonymousCreate {
                collection: schema.name.clone(),
            },
        ));
    }
    Ok(gate)
}
