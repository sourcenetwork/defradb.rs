//! A document's create is an operation of its policy's log, recorded in the
//! transaction that writes the document's first block. The document is bound
//! to its creator there; a create of it by anyone else is refused.

use datastore::NamespaceView;
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use storage::corekv::Store;

use super::body::{ActionBody, CreateBody, LinkBody};
use super::error::{RelationshipError, Result};
use super::prepare::unsigned;
use super::record::record;
use super::store::{self, Stores};
use crate::database::DB;

/// The create of one document, as the write that makes it names it.
pub(crate) struct DocumentCreate<'a> {
    pub(crate) policy_id: &'a str,
    pub(crate) collection_id: &'a str,
    pub(crate) doc_id: &'a str,
    pub(crate) creator: &'a str,
    pub(crate) links: &'a [acp::DerivedRelationship],
}

/// What recording a create needs from outside its transaction first.
pub(crate) enum CreateOutcome {
    Recorded,
    /// The attempt ends; the request answers this and runs it again.
    NeedsInput(PreparedInputRequest),
}

/// The parents a create's attempts all name: the heads its first attempt
/// read, kept in the request's memo, so the signatures asked for in one
/// attempt are the ones the next attempt uses.
async fn parents(
    stores: &Stores,
    create: &DocumentCreate<'_>,
    memo: Option<&PreparedInputMemo>,
    attested: bool,
) -> Result<Vec<cid::Cid>> {
    let Some(memo) = memo else {
        return store::writing_heads(stores, create.policy_id, attested).await;
    };
    let request = PreparedInputRequest::new(
        PreparedInputKind::Allocation,
        format!(
            "acp.relationship.parents\0{}\0{}",
            create.policy_id, create.doc_id
        )
        .into_bytes(),
    );
    let encoded = match memo.get(&request) {
        Some(encoded) => encoded,
        None => {
            let heads = store::writing_heads(stores, create.policy_id, attested).await?;
            let text: Vec<String> = heads.iter().map(ToString::to_string).collect();
            memo.insert(request, text.join(",").into_bytes())
        }
    };
    Ok(String::from_utf8_lossy(&encoded)
        .split(',')
        .filter(|text| !text.is_empty())
        .filter_map(|text| text.parse().ok())
        .collect())
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Record `create` in the transaction of `systemstore`, made in `context`:
    /// bind the document to its creator, record the create operation and
    /// judge the log. Refused when the log does not count the create. With a
    /// memo the operation's signatures are prepared outside the transaction.
    pub(crate) async fn record_create(
        &self,
        context: &defra_core::RequestContext,
        systemstore: &NamespaceView,
        create: DocumentCreate<'_>,
        memo: Option<&PreparedInputMemo>,
    ) -> Result<CreateOutcome> {
        let stores = Stores::of(systemstore);
        super::created::bind_first_block(
            &stores,
            create.policy_id,
            create.doc_id,
            create.creator,
            &super::created::Created::new(create.collection_id, create.links),
        )
        .await?;
        let action = ActionBody::Create(CreateBody {
            object: create.doc_id.to_owned(),
            collection: create.collection_id.to_owned(),
            links: create
                .links
                .iter()
                .map(|link| LinkBody {
                    relation: link.relation.clone(),
                    object: link.target_doc_id.clone(),
                    resource: link.target_resource.clone(),
                })
                .collect(),
        });
        let signer = self
            .relationship_signer(context)
            .map_err(|_| RelationshipError::NoSigner(create.creator.to_owned()))?;
        let attested = signer.did() != create.creator;
        let parents = parents(&stores, &create, memo, attested).await?;
        let unsigned = unsigned(create.policy_id, create.creator, action, parents)?;
        let prepared = match memo {
            Some(memo) => match unsigned.sign_prepared(&signer, memo)? {
                Ok(prepared) => prepared,
                Err(request) => return Ok(CreateOutcome::NeedsInput(request)),
            },
            None => unsigned.sign(&signer)?,
        };
        let node = self.node_did().map(|did| did.to_string());
        let recorded = record(
            &stores,
            create.policy_id,
            std::slice::from_ref(&prepared.blocks),
            node.as_deref(),
            Some(&self.owed.requests),
        )
        .await?;
        if !recorded.judgement.valid(&prepared.cid) {
            return Err(RelationshipError::CreateRefused {
                doc_id: create.doc_id.to_owned(),
                policy_id: create.policy_id.to_owned(),
                author: create.creator.to_owned(),
            });
        }
        Ok(CreateOutcome::Recorded)
    }
}
