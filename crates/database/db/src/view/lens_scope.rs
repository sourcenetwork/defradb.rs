//! A view's lens declares its scope: `AddView` refuses a module that declares
//! an unknown scope, or `Fn` without a `group` export, and warns of a lens that
//! mixes `Fn` in a way the view cannot group by. The check is
//! [`views::grouping::check_view_lenses`]; this runs it in the view's
//! transaction and owes the warning to its commit.

use lens::TransformStore;
use schema::CollectionVersion;
use storage::corekv::OnCommit;

use crate::error::Result;
use crate::txn::DbTxn;
use crate::DB;

impl DB {
    /// Reads the declarations of every lens `views` name from `lenses`, which
    /// holds what this attempt sees, refusing an invalid one. A lens whose
    /// `Fn` modules make it `All` is reported at warn level once the views
    /// commit.
    pub(crate) async fn check_view_lens_scopes(
        &self,
        txn: &DbTxn,
        views: &[CollectionVersion],
        lenses: &dyn TransformStore,
    ) -> Result<()> {
        let mixes = views::grouping::check_view_lenses(views, lenses).await?;
        if !mixes.is_empty() {
            txn.on_commit(OnCommit::Sync(Box::new(move || {
                mixes.iter().for_each(views::grouping::warn_fn_mix);
            })))?;
        }
        Ok(())
    }

    /// Reads the scope of view `name`'s definition received from a peer, with
    /// stored select `query` and lens `transform`, once its lens is local, so
    /// that this node's lens store keeps each module's declaration.
    pub async fn read_received_view_scope(
        &self,
        name: &str,
        query: &serde_json::Value,
        transform: Option<&str>,
    ) -> Result<()> {
        views::grouping::read_received_view(name, query, transform, self.lens_store().as_ref())
            .await?;
        Ok(())
    }
}
