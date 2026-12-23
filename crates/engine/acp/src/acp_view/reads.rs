//! The reads acp.rs's evaluation asks for, answered from the view in the
//! transaction the decision belongs to: a point lookup of one grant, or one
//! page of a relation's subjects in canonical order.

use std::num::NonZeroUsize;

use acp_rs::domain::{Object, RelationName, Relationship, Subject};
use acp_rs::encoding::canonical;
use acp_rs::eval::{Answer, Page, Read};
use storage::corekv::IterOptions;

use super::keys::{grant_key, relation_prefix};
use crate::error::{Error, Result};
use crate::zanzibar::store::TransactionZanzibarStore;

/// The grants of one policy, as one store reads them.
pub(crate) struct ViewReads<'v> {
    pub(crate) store: &'v TransactionZanzibarStore,
    pub(crate) policy_id: &'v str,
}

fn read_failed(operation: &str, error: impl std::fmt::Display) -> Error {
    Error::StorageRead {
        operation: operation.to_owned(),
        details: error.to_string(),
    }
}

impl ViewReads<'_> {
    pub(crate) async fn answer(&self, read: &Read) -> Result<Answer> {
        match read {
            Read::Has(relationship) => self.has(relationship).await.map(Answer::Has),
            Read::Subjects {
                object,
                relation,
                after,
                limit,
            } => self
                .page(object, relation, after.as_ref(), *limit)
                .await
                .map(Answer::Subjects),
        }
    }

    async fn has(&self, relationship: &Relationship) -> Result<bool> {
        let key = grant_key(self.policy_id, relationship);
        Ok(self
            .store
            .get_value(&key)
            .await
            .map_err(|error| read_failed("acp view: has", error))?
            .is_some())
    }

    /// The first `limit` subjects of `object#relation` after `after`, and
    /// whether more follow: one scan from just after `after`, one key past
    /// the page.
    async fn page(
        &self,
        object: &Object,
        relation: &RelationName,
        after: Option<&Subject>,
        limit: NonZeroUsize,
    ) -> Result<Page> {
        let prefix = relation_prefix(self.policy_id, object, relation);
        let mut options = IterOptions::new()
            .with_prefix(prefix.clone())
            .with_keys_only(true)
            .with_validation(self.store.validated());
        if let Some(after) = after {
            let mut start = prefix.clone();
            start.extend_from_slice(&canonical(after));
            start.push(0);
            options = options.with_start(start);
        }
        let mut iter = self
            .store
            .namespace()
            .iterator(options)
            .await
            .map_err(|error| read_failed("acp view: list", error))?;
        let mut page = Page::default();
        while let Some(entry) = iter
            .next()
            .await
            .map_err(|error| read_failed("acp view: list", error))?
        {
            if page.subjects.len() == limit.get() {
                page.more = true;
                break;
            }
            let encoded = entry.key.get(prefix.len()..).unwrap_or_default();
            page.subjects.push(serde_json::from_slice(encoded)?);
        }
        Ok(page)
    }
}
