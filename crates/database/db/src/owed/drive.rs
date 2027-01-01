//! A kind as the drain task drives it, so one task runs every kind.

use std::sync::Arc;

use futures::future::LocalBoxFuture;

use super::turn::{turn, TurnReport};
use super::{Kind, Page, Target};
use crate::database::DB;

/// A kind with its errors turned into text for logs and status.
pub(crate) trait Drive: 'static {
    fn name(&self) -> &'static str;

    fn targets<'a>(
        &'a self,
        db: &'a DB,
    ) -> LocalBoxFuture<'a, Result<Vec<(String, Target)>, String>>;

    /// The label of `target` if it is there now.
    fn target<'a>(
        &'a self,
        db: &'a DB,
        target: Target,
    ) -> LocalBoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            Ok(self
                .targets(db)
                .await?
                .into_iter()
                .find(|(_, listed)| *listed == target)
                .map(|(label, _)| label))
        })
    }

    fn turn<'a>(
        &'a self,
        db: &'a DB,
        label: &'a str,
        target: Target,
        pages: usize,
        page: Page,
    ) -> LocalBoxFuture<'a, TurnReport<String>>;
}

/// The [`Drive`] of a [`Kind`].
pub(crate) struct Driven<K>(pub(crate) Arc<K>);

impl<K> Drive for Driven<K>
where
    K: Kind,
{
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn targets<'a>(
        &'a self,
        db: &'a DB,
    ) -> LocalBoxFuture<'a, Result<Vec<(String, Target)>, String>> {
        Box::pin(async move { self.0.targets(db).await.map_err(|error| error.to_string()) })
    }

    fn target<'a>(
        &'a self,
        db: &'a DB,
        target: Target,
    ) -> LocalBoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            self.0
                .target(db, target)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn turn<'a>(
        &'a self,
        db: &'a DB,
        label: &'a str,
        target: Target,
        pages: usize,
        page: Page,
    ) -> LocalBoxFuture<'a, TurnReport<String>> {
        Box::pin(async move {
            let report = turn(db, &self.0, label, target, pages, page).await;
            TurnReport {
                progress: report.progress,
                moved: report.moved,
                failed: report
                    .failed
                    .into_iter()
                    .map(|(item, error)| (item, error.to_string()))
                    .collect(),
                carried: report.carried,
                size: report.size,
                emptied: report.emptied,
                broke: report.broke.map(|error| error.to_string()),
            }
        })
    }
}
