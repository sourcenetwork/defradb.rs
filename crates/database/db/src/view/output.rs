//! What a view's build writes: its output rows, or for a `Materialized`
//! Single view over a collection its outputs grouped by source document with each document's read heads, so
//! the build writes view blocks too (`views::single`).

use std::sync::Arc;

use rapidhash::RapidHashSet;
use schema::{CollectionVersion, ViewStorage};
use views::role::{view_role, ViewRole};
use views::single::SourceGroup;

use super::member_heads::StoreHeads;
use crate::error::Result;
use crate::txn::LentTxn;

/// A view's output, computed on one snapshot.
pub(super) enum BuildOutput {
    /// A view stored `Dagless`, of any scope but Single, or over another view
    /// or a `@dagless` collection: its rows, in order, of every source document.
    Rows(Vec<Vec<u8>>),
    /// Any other: its groups, encrypted source documents left out.
    Groups(Vec<SourceGroup>),
}

impl crate::database::DB {
    /// Runs `view`'s query on `txn`'s snapshot and reads what its build
    /// writes, with the lenses `lenses` holds: as view blocks when `blocks`,
    /// else as plain rows. Only view blocks sync, so only they leave encrypted
    /// source documents out (`defra.view.encrypted_skip`); a member's read heads
    /// come from the same snapshot as its outputs.
    pub(super) async fn build_output(
        self: &Arc<Self>,
        txn: &LentTxn,
        view: &CollectionVersion,
        collections: &[CollectionVersion],
        registered: &RapidHashSet<String>,
        lenses: Arc<dyn lens::TransformStore>,
        blocks: bool,
    ) -> Result<BuildOutput> {
        let fetcher = crate::read::lensed::fetcher::LensedDocFetcher::lent(
            self.clone(),
            txn,
            lenses.clone(),
            Default::default(),
        );
        let Some(source) = view.query.as_ref() else {
            return Ok(BuildOutput::Rows(Vec::new()));
        };
        let held: Vec<CollectionVersion> = collections
            .iter()
            .filter(|held| held.is_active && registered.contains(&held.version_id))
            .cloned()
            .collect();
        if view.view_storage == ViewStorage::Dagless
            && view_role(view, &held)? == ViewRole::ViewOnly
        {
            return Err(views::Error::SourcesNotHeld(view.name.clone()).into());
        }
        let grouped = blocks
            && views::grouping::ungrouped_source(view, &held).is_none()
            && views::grouping::view_scope(view, lenses.as_ref())
                .await?
                .is_single();
        if !grouped {
            return Ok(BuildOutput::Rows(
                Box::pin(views::run_view_query(
                    fetcher,
                    view,
                    collections,
                    registered,
                    lenses,
                ))
                .await?,
            ));
        }
        let outputs =
            views::run_view_query_by_source(fetcher, view, collections, registered, lenses).await?;
        let mut fields = views::single::read_fields(&source.query)?;
        if let Some(schema) = held
            .iter()
            .find(|c| Some(c.name.as_str()) == source.query.get("Name").and_then(|v| v.as_str()))
        {
            // A function can read the entire source document and has no heads of its own.
            if fields.iter().any(|name| {
                schema
                    .field_by_name(name)
                    .is_some_and(|f| f.function.is_some())
            }) {
                fields = schema
                    .fields
                    .iter()
                    .filter(|f| f.function.is_none() && !f.name.starts_with('_'))
                    .map(|f| f.name.clone())
                    .collect();
                fields.sort_unstable();
                fields.dedup();
            }
        }
        let heads = StoreHeads {
            systemstore: txn.systemstore()?,
            headstore: txn.headstore()?,
        };
        let groups = Box::pin(views::single::source_groups(&heads, &fields, outputs)).await?;
        Ok(BuildOutput::Groups(groups))
    }
}
