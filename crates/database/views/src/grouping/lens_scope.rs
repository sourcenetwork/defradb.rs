//! The lens's net scope, read from each module's `shared_state` declaration
//! (`defra.view.grouping.lens_scope`), when a view is added and when its
//! definition is received from a peer.

use lens::{PipelineScope, SharedState, TransformId, TransformStore};
use schema::CollectionVersion;

use crate::error::{Error, Result};

/// A lens whose `Fn` modules make it All scope, for the warning it owes
/// (`defra.view.grouping.fn_mix_warning`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnMix {
    /// The view's name.
    pub view: String,
    /// The pipeline positions, counted from 0, of the modules declaring `Fn`.
    pub positions: Vec<usize>,
}

/// The net scope of lens `transform`, from `lenses`, refusing a module that
/// declares an unknown scope or `Fn` without a `group` export. No lens is
/// Single.
pub async fn lens_scope(
    transform: Option<&str>,
    lenses: &dyn TransformStore,
) -> Result<PipelineScope> {
    let Some(transform) = transform else {
        return Ok(PipelineScope {
            net: SharedState::Single,
            fn_mix: Vec::new(),
        });
    };
    let id = TransformId::new(transform);
    let modules = lenses.module_scopes(&id).await.map_err(Error::LensScope)?;
    lens::pipeline_scope(&id, &modules).map_err(Error::LensScope)
}

/// Checks the lens of every view in `views`, its query's and its downsample
/// source's, refusing an invalid declaration, and returns the views whose
/// lens mixes `Fn` into All scope.
pub async fn check_view_lenses(
    views: &[CollectionVersion],
    lenses: &dyn TransformStore,
) -> Result<Vec<FnMix>> {
    let mut mixes = Vec::new();
    for view in views {
        let transforms = [&view.query, &view.downsample_source]
            .into_iter()
            .filter_map(|source| source.as_ref()?.transform.as_deref());
        for transform in transforms {
            let scope = lens_scope(Some(transform), lenses).await?;
            if !scope.fn_mix.is_empty() {
                mixes.push(FnMix {
                    view: view.name.clone(),
                    positions: scope.fn_mix,
                });
            }
        }
    }
    Ok(mixes)
}

/// Logs that `mix`'s view is refreshed in full.
pub fn warn_fn_mix(mix: &FnMix) {
    let positions = mix
        .positions
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    tracing::warn!(
        "view {} is refreshed in full: lens modules {positions} declare Fn in a mix the view cannot group by, so it is All scope",
        mix.view
    );
}
