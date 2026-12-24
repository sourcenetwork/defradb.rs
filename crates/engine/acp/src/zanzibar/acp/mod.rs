//! The node's document ACP: every answer read from the view of the policy's
//! relationship log that the judge writes (`crate::acp_view`), and every
//! permission decided by acp.rs's evaluator. It writes nothing: the log is
//! the only source of relationships, and the judge the only writer of its
//! view.

mod document_acp;

use std::sync::Arc;

use acp_rs::domain::{Object, ProcessedResource};
use acp_rs::policy::Compiled;
use zanzibar::store::ZanzibarStore;

use crate::error::{Error, Result};
use crate::zanzibar::store::TransactionZanzibarStore;

pub const OWNER_RELATION: &str = "owner";

/// The node's document ACP over `store`, the node's own store: a check
/// outside a transaction runs in a read transaction of its own.
pub struct ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    store: Arc<S>,
    /// The compiled models acp.rs's evaluator checks documents under.
    models: Arc<crate::acp_view::Models>,
}

impl<S> ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    pub fn new(store: Arc<S>) -> Self {
        Self {
            store,
            models: Arc::default(),
        }
    }

    /// An ACP over `store` (a transaction or a scope) that shares this one's
    /// compiled models.
    fn scoped<T>(&self, store: Arc<T>) -> ZanzibarDocumentACP<T>
    where
        T: ZanzibarStore + ?Sized + 'static,
    {
        ZanzibarDocumentACP {
            store,
            models: self.models.clone(),
        }
    }

    /// The view this ACP reads: its store's, once bound to a transaction.
    fn view(&self) -> Result<&TransactionZanzibarStore> {
        self.store
            .as_any()
            .and_then(|store| store.downcast_ref::<TransactionZanzibarStore>())
            .ok_or(Error::NoLogView)
    }

    /// The collection `object` is in and the model it is checked under;
    /// `None` for an object no create in the log names.
    async fn model(
        &self,
        policy_id: &str,
        object: &Object,
    ) -> Result<Option<(String, Arc<Compiled>)>> {
        let view = self.view()?;
        let Some(collection) = crate::acp_view::document::home(view, policy_id, object).await?
        else {
            return Ok(None);
        };
        let compiled = self
            .models
            .for_collection(view, policy_id, &collection)
            .await?
            .ok_or_else(|| {
                Error::InvalidPolicy(format!(
                    "the access view of policy {policy_id} names no model for collection {collection}"
                ))
            })?;
        Ok(Some((collection, compiled)))
    }
}

/// The resource `name` of `compiled`.
fn resource<'c>(compiled: &'c Compiled, name: &str) -> Result<&'c ProcessedResource> {
    compiled
        .policy
        .resources
        .iter()
        .find(|resource| resource.name.as_str() == name)
        .ok_or_else(|| Error::ResourceNotFound(name.to_owned()))
}
