//! Adding, refreshing and collecting views: the one implementation HTTP, the
//! CLI, FFI and the embedded node call.

mod error;
mod manage;

pub use error::ViewError;

use defra_core::RequestContext;
use identity::Did;
use schema::{CollectionVersion, QuerySource};

use crate::DbTransactionRegistry;

type Result<T> = std::result::Result<T, ViewError>;

impl DbTransactionRegistry {
    /// Go's `AddView`: the views `target_sdl` defines over the one source
    /// `source_query` selects, read through lens `transform` when it names
    /// one. The definitions, caches and bootstrap windows are written in
    /// the same transaction, using the one in `context` when supplied.
    pub async fn add_view(
        &self,
        context: &RequestContext,
        source_query: &str,
        target_sdl: &str,
        transform: Option<&str>,
        limits: query::QueryLimits,
    ) -> crate::Result<Vec<CollectionVersion>> {
        // A join is verified only where a collection is added. A view made
        // under one would be neither registered nor verified, so it is refused.
        if context.join_expected_owner().is_some() {
            return Err(ViewError::JoinExisting.into());
        }
        let db = self.db();
        db.check_node_access_as(context, acp::nac::NodePermission::ViewAdd)
            .await?;
        let txn = context.txn().map(|txn| txn.to_string());

        let mut known_collections = db.known_collections();
        if let Some(txn) = &txn {
            let in_txn = self.get_collections_in_txn_as(context, txn).await?;
            known_collections.extend(
                in_txn
                    .into_iter()
                    .map(|version| (version.name, version.collection_id)),
            );
        }
        let mut collections =
            query::parse_sdl_with_known_collections(target_sdl, known_collections)
                .map_err(ViewError::SchemaParse)?;

        let source = view_source(source_query, transform, limits)?;
        for collection in &mut collections {
            if collection.downsample_interval.is_some() {
                collection.downsample_source = Some(source.clone());
            } else {
                collection.query = Some(source.clone());
            }
        }
        schema::definition_validation::validate_no_chunk_in_view(&collections)
            .map_err(|error| ViewError::Create(crate::Error::SchemaValidation(error)))?;
        schema::definition_validation::validate_new_vector_indexes(&collections)
            .map_err(|error| ViewError::Create(crate::Error::SchemaValidation(error)))?;
        // As for a collection, a node with no policy lookup checks no `@policy`.
        let policies = collections
            .iter()
            .filter_map(|c| c.policy.as_ref())
            .filter(|_| db.dac_policies().is_some());
        for policy in policies {
            db.validate_resource_interface(&policy.id, &policy.resource_name)
                .await
                .map_err(ViewError::policy)?;
        }
        let creator = context
            .identity()
            .map(Did::new)
            .transpose()
            .map_err(ViewError::InvalidIdentity)?;

        let created = self
            .add_view_collections(context, collections, creator)
            .await
            .map_err(ViewError::create)?;
        Ok(created)
    }
}

/// The query source of a view: the one type `source_query` selects, in
/// Go's JSON, with lens `transform` when it names one.
fn view_source(
    source_query: &str,
    transform: Option<&str>,
    limits: query::QueryLimits,
) -> Result<QuerySource> {
    let wrapped = format!("query {{ {} }}", source_query.trim());
    let mut selects = query::parse_query_with_limits(&wrapped, None, limits)
        .map_err(ViewError::QueryParse)?
        .into_iter();
    let select = selects.next().ok_or(ViewError::QueryEmpty)?;
    if selects.next().is_some() {
        return Err(ViewError::QueryMultipleSources);
    }
    let source = QuerySource::new(query::select_to_go_json(&select));
    match transform {
        Some("") => Err(ViewError::TransformCidEmpty),
        // The create transaction checks the lens config is committed.
        Some(cid) => Ok(source.with_transform(cid)),
        None => Ok(source),
    }
}
