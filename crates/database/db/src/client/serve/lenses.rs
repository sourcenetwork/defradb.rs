use defra_core::RequestContext;
use query::executor::QueryExecutor;

use super::{answer, query_answer, Served};
use crate::client::wire::{lens_config, LensIdAnswer, LensesAnswer};

/// Sets the migration between two collection versions: Go's `LensConfig`, as
/// its JSON text.
pub async fn set_migration(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    config: &str,
) -> Served<LensIdAnswer> {
    lens_config(config).map_err(answer)?;
    executor
        .set_migration_as(context, config)
        .await
        .map(|lens_id| LensIdAnswer { lens_id })
        .map_err(query_answer)
}

/// Stores a lens: Go's `model.Lens`.
pub async fn add_lens(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    lens: &serde_json::Value,
) -> Served<LensIdAnswer> {
    let config = lens_config(&lens.to_string()).map_err(answer)?;
    executor
        .add_lens_as(context, config)
        .await
        .map(|lens_id| LensIdAnswer { lens_id })
        .map_err(query_answer)
}

/// Every stored lens, by content ID.
pub async fn list_lenses(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<LensesAnswer> {
    let listed = executor
        .list_lenses_as(context)
        .await
        .map_err(query_answer)?;
    LensesAnswer::of_listing(&listed).map_err(answer)
}
