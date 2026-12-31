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
    /// or a `@dagless` collection: its rows, in order.
    Rows(Vec<Vec<u8>>),
    /// Any other: its groups, encrypted source documents left out.
    Groups(Vec<SourceGroup>),
}

impl crate::database::DB {
    /// Runs `view`'s query on `txn`'s snapshot and reads what its build
    /// writes, with the lenses `lenses` holds: as view blocks when `blocks`,
    /// else as plain rows. A Single view over a collection skips encrypted
    /// source documents either way (`defra.view.encrypted_skip`); its members'
    /// read heads come from the same snapshot as its outputs.
    pub(super) async fn build_output(
        &self,
        txn: &LentTxn,
        view: &CollectionVersion,
        collections: &[CollectionVersion],
        registered: &RapidHashSet<String>,
        lenses: Arc<dyn lens::TransformStore>,
        blocks: bool,
    ) -> Result<BuildOutput> {
        let fetcher = crate::read::doc::DbDocFetcher::lent(txn);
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
        let grouped = views::grouping::ungrouped_source(view, &held).is_none()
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
        let outputs = views::run_view_query_by_source(
            fetcher,
            view,
            collections,
            registered,
            lenses,
            !blocks,
        )
        .await?;
        let fields = views::single::read_fields(&source.query)?;
        let heads = StoreHeads {
            systemstore: txn.systemstore()?,
            headstore: txn.headstore()?,
            blockstore: txn.blockstore()?,
        };
        let groups = Box::pin(views::single::source_groups(&heads, &fields, outputs)).await?;
        Ok(if blocks {
            BuildOutput::Groups(groups)
        } else {
            BuildOutput::Rows(groups.into_iter().flat_map(|group| group.rows).collect())
        })
    }
}
