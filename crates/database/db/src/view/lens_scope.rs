//! A view's lens declares its scope: `AddView` refuses a module that declares
//! an unknown scope, or `Fn` without a `group` export, and warns of a lens that
//! mixes `Fn` in a way the view cannot group by.

use lens::{TransformId, TransformStore};
use schema::CollectionVersion;
use storage::corekv::OnCommit;

use crate::error::{Error, Result};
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
        let mut warnings = Vec::new();
        for view in views {
            let transforms = [&view.query, &view.downsample_source]
                .into_iter()
                .filter_map(|source| source.as_ref()?.transform.as_ref());
            for transform in transforms {
                let id = TransformId::new(transform.as_str());
                let modules = lenses
                    .module_scopes(&id)
                    .await
                    .map_err(Error::ViewLensScope)?;
                let scope = lens::pipeline_scope(&id, &modules).map_err(Error::ViewLensScope)?;
                if !scope.fn_mix.is_empty() {
                    warnings.push((view.name.clone(), scope.fn_mix));
                }
            }
        }
        if !warnings.is_empty() {
            txn.on_commit(OnCommit::Sync(Box::new(move || {
                for (view, positions) in &warnings {
                    warn_fn_mix(view, positions);
                }
            })))?;
        }
        Ok(())
    }
}

fn warn_fn_mix(view: &str, positions: &[usize]) {
    let positions = positions
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    tracing::warn!(
        "view {view} is refreshed in full: lens modules {positions} declare Fn in a mix the view cannot group by, so it is All scope"
    );
}
