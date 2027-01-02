//! Collection definitions and lenses as the caller `context` names, in the
//! transaction it carries if it carries one.

use defra_core::RequestContext;
use query::documents::Filter;
use schema::{CollectionSelector, CollectionVersion};
use serde_json::{Map, Value};

use super::NodeCore;
use crate::ops::transaction_error;
use crate::{run_on_pool, Error, Result};

impl NodeCore<'_> {
    /// Add the collections an SDL document defines. Outside a transaction a
    /// call that names no identity acts as the node.
    pub(crate) async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
    ) -> Result<Vec<CollectionVersion>> {
        self.add_collection_with(context, sdl, schema::IfExists::Refuse)
            .await
    }

    /// [`Self::add_collection`], keeping a collection that exists with the
    /// same definition and refusing one that exists with another.
    pub(crate) async fn add_collection_if_missing(
        &self,
        context: &RequestContext,
        sdl: &str,
    ) -> Result<Vec<CollectionVersion>> {
        self.add_collection_with(context, sdl, schema::IfExists::KeepSame)
            .await
    }

    /// [`Self::add_collection`], treating the object of each branchable
    /// collection under a policy as `registration` says: registered to the
    /// caller, or joined under the owner it already has. A shared transport
    /// restoration has its own entry, which checks its device and its proof.
    pub(crate) async fn add_collections_with_registration(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
        registration: defra_core::CollectionRegistration,
    ) -> Result<Vec<CollectionVersion>> {
        if let defra_core::CollectionRegistration::SharedTransportSentinel(_) = registration {
            return Err(acp::Error::PermissionDenied(
                "a shared transport collection is restored through restore_shared_transport_collection".into(),
            )
            .into());
        }
        self.add_collection_with(
            &context.clone().with_collection_registration(registration),
            sdl,
            if_exists,
        )
        .await
    }

    /// Add the collections `sdl` defines, each a branchable collection whose
    /// object `expected_owner` already owns on the document ACP provider,
    /// without registering anything (`defra.acp.branchable.join_existing`).
    pub(crate) async fn join_collections(
        &self,
        context: &RequestContext,
        sdl: &str,
        expected_owner: &identity::Did,
        if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>> {
        self.add_collections_with_registration(
            context,
            sdl,
            if_exists,
            defra_core::CollectionRegistration::JoinExisting {
                expected_owner: expected_owner.to_string(),
            },
        )
        .await
    }

    async fn add_collection_with(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> Result<Vec<CollectionVersion>> {
        // A join is verified for the identity that asks. A caller that names
        // none is never given the node's: inside a transaction, and on the
        // pool, a request without one otherwise runs as the node's principal.
        // Its arguments are checked here, on the caller's own context and in
        // the requirement's order, so the refusal for no identity comes only
        // after the owner and document access control were checked.
        self.node
            .database()
            .check_join_arguments(context)
            .map_err(Error::AddCollection)?;
        let context = self.node.admitted_caller(context)?;
        if context.txn().is_some() {
            return self
                .node
                .runner()
                .add_collection_as(&context, sdl, if_exists)
                .await
                .map_err(transaction_error);
        }

        let (ops, sdl, context) = (
            self.node.state().schema_ops.clone(),
            sdl.to_owned(),
            self.node.txn_owner(&context),
        );
        run_on_pool!(self.node.pool(), async move {
            ops.add_collection(&context, &sdl, if_exists)
                .await
                .map_err(|error| match error {
                    db::Error::AddCollection(source) => Error::AddCollection(source),
                    source => Error::Db(source),
                })
        })
    }

    /// Apply the JSON patch `patch` to the collection definitions, with
    /// `migration`, a lens (Go's `model.Lens`), as the migration to the
    /// versions it adds. Go's `PatchCollection`.
    pub(crate) async fn patch_collection(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<&Value>,
    ) -> Result<()> {
        let migration = migration.map(lens_config).transpose()?;
        self.node
            .runner()
            .patch_collection_as(&self.node.admitted_caller(context)?, patch, migration)
            .await
            .map_err(transaction_error)
    }

    /// Make collection version `version_id` its collection's active one.
    /// Go's `SetActiveCollectionVersion`.
    pub(crate) async fn set_active_collection_version(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> Result<()> {
        self.node
            .runner()
            .set_active_collection_version_as(&self.node.admitted_caller(context)?, version_id)
            .await
            .map_err(transaction_error)
    }

    /// Remove the documents of collection `name` that `filter` matches, or
    /// all of them without one, keeping the collection. Go's
    /// `Collection.Truncate`.
    pub(crate) async fn truncate_collection(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&Filter>,
    ) -> Result<()> {
        self.node
            .runner()
            .truncate_collection_as(&self.node.admitted_caller(context)?, name, filter)
            .await
            .map_err(transaction_error)
    }

    /// Set the lens migration `config` (Go's `LensConfig`) between two
    /// collection versions and return its lens ID. Go's `SetMigration`.
    pub(crate) async fn set_migration(
        &self,
        context: &RequestContext,
        config: &Value,
    ) -> Result<String> {
        self.node
            .runner()
            .set_migration_as(&self.node.admitted_caller(context)?, &config.to_string())
            .await
            .map_err(transaction_error)
    }

    /// Store `lens` (Go's `model.Lens`) and return its content ID. Go's
    /// `AddLens`.
    pub(crate) async fn add_lens(&self, context: &RequestContext, lens: &Value) -> Result<String> {
        self.node
            .runner()
            .add_lens_as(&self.node.admitted_caller(context)?, lens_config(lens)?)
            .await
            .map_err(transaction_error)
    }

    /// Every stored lens, by content ID. Go's `ListLenses`.
    pub(crate) async fn list_lenses(&self, context: &RequestContext) -> Result<Map<String, Value>> {
        let listed = self
            .node
            .runner()
            .list_lenses_as(&self.node.admitted_caller(context)?)
            .await
            .map_err(transaction_error)?;
        serde_json::from_str(&listed).map_err(Error::LensJson)
    }

    /// The collection versions `selector` picks, ordered by name then
    /// version ID. Go's `GetCollections`.
    pub(crate) async fn get_collections(
        &self,
        context: &RequestContext,
        selector: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        self.node
            .runner()
            .get_collections_as(&self.node.admitted_caller(context)?, selector)
            .await
            .map_err(transaction_error)
    }

    /// Eagerly migrate and cache every known-version document in a
    /// collection; the number of documents advanced to the active version.
    /// A datastore-only operation: it creates and broadcasts no commits, and
    /// runs in no explicit transaction.
    pub(crate) async fn materialize_collection(
        &self,
        context: &RequestContext,
        collection_name: &str,
    ) -> Result<usize> {
        self.node.admit(context)?;
        let ops = self.node.state().schema_ops.clone();
        let context = context.clone();
        let name = collection_name.to_owned();
        run_on_pool!(self.node.pool(), async move {
            ops.materialize_collection(&context, &name).await
        })
    }
}

/// A lens or lens migration in Go's JSON shape.
fn lens_config(lens: &Value) -> Result<lens::LensConfig> {
    serde_json::from_value(lens.clone()).map_err(Error::LensJson)
}
