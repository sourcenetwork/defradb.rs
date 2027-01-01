//! Settles the Blob selections of a request, and refuses the wrong ones, before it runs.

use schema::CollectionVersion;

use crate::blob_select::{names_blob_members, settled};
use crate::error::Result;
use crate::mapper::{Mutation, MutationType, Requestable, Select};

use super::{plan, QueryRunner};

impl QueryRunner {
    /// `select` with its Blob selections settled, or `None` when it stands as it is.
    pub(super) async fn settled_select(&self, select: &Select) -> Result<Option<Select>> {
        // A read at a commit has no plan, so nothing else checks its selections.
        let at_commit = select.cid.is_some();
        if !at_commit && !names_blob_members(&select.fields) {
            return Ok(None);
        }
        let collection = self.get_collection(&select.collection_name).await?;
        let collections = self.collections_under(&select.fields).await?;
        let settled = settled(select, &collection, &collections[..]);
        if at_commit {
            let select = settled.as_ref().unwrap_or(select);
            plan::blob_checks_in(select, &collection, &collections)?;
        }
        Ok(settled)
    }

    /// `mutations` with the Blob selections of their answers settled. A wrong one is
    /// refused here, before anything is written.
    pub(super) async fn settled_mutations(
        &self,
        mut mutations: Vec<Mutation>,
    ) -> Result<Vec<Mutation>> {
        for mutation in &mut mutations {
            if mutation.mutation_type == MutationType::Truncate {
                continue;
            }
            let Some(collection) = self
                .effective_provider()
                .get_collection(&mutation.collection_name)
                .await?
            else {
                continue;
            };
            let mut answer = Select::new(mutation.collection_name.clone());
            answer.fields = std::mem::take(&mut mutation.fields);
            let collections = self.collections_under(&answer.fields).await?;
            let answer = settled(&answer, &collection, &collections[..]).unwrap_or(answer);
            plan::blob_checks_in(&answer, &collection, &collections)?;
            mutation.fields = answer.fields;
        }
        Ok(mutations)
    }

    /// The collections that related documents in `fields` may come from.
    async fn collections_under(&self, fields: &[Requestable]) -> Result<Vec<CollectionVersion>> {
        let has_related = fields.iter().any(
            |field| matches!(field, Requestable::Select(nested) if nested.field.name != "_version"),
        );
        if !has_related {
            return Ok(Vec::new());
        }
        let collections = self.collections_map().await?;
        Ok(collections
            .values()
            .map(|collection| (**collection).clone())
            .collect())
    }
}
