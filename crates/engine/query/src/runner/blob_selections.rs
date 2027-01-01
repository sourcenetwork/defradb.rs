//! Settles the Blob selections of a request, and refuses the wrong ones, before it runs.

use std::sync::Arc;

use rapidhash::RapidHashMap;
use schema::CollectionVersion;

use crate::blob_select::{is_blob_field, names_blob_members, settled};
use crate::error::Result;
use crate::mapper::{Mutation, MutationType, Requestable, Select};
use crate::view_source::Documents;

use super::{plan, QueryRunner};

impl QueryRunner {
    /// `select` with its Blob selections settled, or `None` when it stands as it is.
    pub(super) async fn settled_select(&self, select: &Select) -> Result<Option<Select>> {
        // Neither answers a collection's documents.
        if select.collection_name == "_commits" || select.is_encrypted {
            return Ok(None);
        }
        // Nothing else checks the selections of a read at a commit or with `_version`.
        let is_unchecked = select.cid.is_some()
            || select.fields.iter().any(
                |field| matches!(field, Requestable::Select(nested) if nested.field.name == "_version"),
            );
        if !is_unchecked && !names_blob_members(&select.fields) {
            return Ok(None);
        }
        let collection = self.get_collection(&select.collection_name).await?;
        let collections = self.collections_under(&select.fields, &collection).await?;
        let settled = settled(select, &collection, &collections);
        if is_unchecked {
            let select = settled.as_ref().unwrap_or(select);
            plan::blob_checks_in(select, &Documents::of(&collection), &collections)?;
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
            let collections = self.collections_under(&answer.fields, &collection).await?;
            let answer = settled(&answer, &collection, &collections).unwrap_or(answer);
            plan::blob_checks_in(&answer, &Documents::of(&collection), &collections)?;
            mutation.fields = answer.fields;
        }
        Ok(mutations)
    }

    /// The collections that related documents in `fields` of `collection` may come from.
    async fn collections_under(
        &self,
        fields: &[Requestable],
        collection: &CollectionVersion,
    ) -> Result<RapidHashMap<String, Arc<CollectionVersion>>> {
        let has_related = fields.iter().any(|field| match field {
            Requestable::Select(nested) => nested.field.name != "_version",
            Requestable::Blob(blob) => !is_blob_field(collection, &blob.field.name),
            _ => false,
        });
        if !has_related {
            return Ok(RapidHashMap::default());
        }
        self.collections_map().await
    }
}
