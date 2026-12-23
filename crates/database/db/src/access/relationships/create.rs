//! A document's create is an operation of its policy's log, recorded in the
//! transaction that writes the document's first block. The document is bound
//! to its creator there; a create of it by anyone else is refused.

use datastore::NamespaceView;
use query::prepared::{PreparedInputMemo, PreparedInputRequest};
use storage::corekv::Store;

use super::body::{ActionBody, CreateBody, LinkBody};
use super::chain;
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

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Record `create` in the transaction of `systemstore`, made in `context`:
    /// bind the document to its creator, record the create operation and
    /// judge the log. Refused when the log does not count the create. With a
    /// memo the operation is signed outside the transaction, chained after the
    /// operation the request wrote before it; without one it is signed here,
    /// on the heads the transaction holds, its own earlier operations among
    /// them.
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
        let prepared = match memo {
            Some(memo) => {
                let request = chain::request(
                    &stores,
                    memo,
                    create.policy_id,
                    create.creator,
                    create.doc_id,
                    action,
                    &signer,
                    attested,
                )
                .await?;
                match memo.get_or_want(&request) {
                    Some(answer) => chain::prepared(&answer, create.creator)?,
                    None => return Ok(CreateOutcome::NeedsInput(request)),
                }
            }
            None => {
                let parents = store::writing_heads(&stores, create.policy_id, attested).await?;
                unsigned(create.policy_id, create.creator, action, parents)?.sign(&signer)?
            }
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
