//! Adding collections from SDL: the one implementation every edge calls.

mod bindings;
mod error;
pub(crate) mod existing;
mod if_missing;
pub(crate) mod join;

pub use error::AddCollectionError;
pub use join::JoinCollectionError;

use super::*;
use defra_core::RequestContext;
use identity::Did;
use rapidhash::RapidHashMap;
use schema::KeptCollections;
use std::sync::Arc;

impl crate::database::DB {
    /// The collections a new one may relate to: every cached collection's
    /// name with its collection ID.
    ///
    /// A relation to one of them commits to that ID, so a collection added on
    /// its own has the identity it has when its target is declared beside it.
    /// The IDs are read outside the creating transaction, which checks every
    /// relation target again against the collections it sees.
    pub fn known_collections(&self) -> RapidHashMap<String, String> {
        self.collections.peek(|cache| {
            cache
                .names()
                .filter_map(|name| {
                    let collection = cache.get(name)?;
                    Some((name.clone(), collection.collection_id().to_owned()))
                })
                .collect()
        })
    }

    /// [`Self::known_collections`] with those a transaction sees: a name is the
    /// collection its active version names, then the cached one, then any other.
    pub(crate) fn known_beside(
        &self,
        stored: &[CollectionVersion],
    ) -> RapidHashMap<String, String> {
        let named = |active: bool| {
            stored
                .iter()
                .filter(move |version| version.is_active == active)
                .map(|version| (version.name.clone(), version.collection_id.clone()))
        };
        let mut known: RapidHashMap<String, String> = named(false).collect();
        known.extend(self.known_collections());
        known.extend(named(true));
        known
    }

    /// Parse `sdl` against `known_collections`, validate it and check each
    /// `@policy` directive, producing the collections to create. Relations to
    /// one of `kept` commit to the ID it has.
    pub(crate) async fn prepare_new_collections(
        &self,
        sdl: &str,
        known_collections: RapidHashMap<String, String>,
        kept: KeptCollections,
    ) -> std::result::Result<Vec<CollectionVersion>, AddCollectionError> {
        let collections = query::sdl_parse::SdlParser::new(sdl)
            .with_known_collections(known_collections)
            .with_kept_collections(kept.clone())
            .with_cutters(self.options().cutters().clone())
            .parse()
            .map_err(|e| match e {
                query::QueryError::Parse(message) => AddCollectionError::Parse(message),
                query::QueryError::UnsupportedFieldType(refusals) => {
                    AddCollectionError::UnsupportedFieldType(refusals)
                }
                other => AddCollectionError::Parse(other.to_string()),
            })?;
        schema::definition_validation::validate_new_collections_beside(&collections, &kept)
            .map_err(AddCollectionError::Validation)?;
        self.check_policies(&collections).await?;
        self.check_policy_bindings(&collections).await?;
        Ok(collections)
    }

    async fn check_policies(
        &self,
        collections: &[CollectionVersion],
    ) -> std::result::Result<(), AddCollectionError> {
        if self.dac_policies().is_none() {
            return Ok(());
        }
        for policy in collections.iter().filter_map(|c| c.policy.as_ref()) {
            self.validate_resource_interface(&policy.id, &policy.resource_name)
                .await
                .map_err(|e| AddCollectionError::Policy(e.to_string()))?;
        }
        Ok(())
    }

    /// The identity acting in `context`. A present but malformed identity
    /// fails, so a permissioned collection is never created unregistered.
    pub(crate) fn creator_of(
        context: &RequestContext,
    ) -> std::result::Result<Option<Did>, AddCollectionError> {
        context.identity().map(Did::new).transpose().map_err(|e| {
            AddCollectionError::InvalidIdentity(format!("malformed acting identity: {e}"))
        })
    }

    /// Adding a collection is checked as `create-collection`, and, for
    /// compatibility, as `patch-collection`: a caller holding either may add
    /// one, and a caller holding neither is refused naming `patch-collection`,
    /// the permission the add was checked against before
    /// `defra.acp.nac_collection_scope.create`.
    pub(crate) async fn check_collection_patch(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(), AddCollectionError> {
        self.check_any_node_access_as(
            context,
            &[
                acp::nac::NodePermission::CollectionCreate,
                acp::nac::NodePermission::CollectionPatch,
            ],
        )
        .await
        .map_err(|error| AddCollectionError::Storage(error.to_string()))?
        .then_some(())
        .ok_or_else(refused_add)
    }

    /// [`Self::check_collection_patch`] read in the transaction `txn` will
    /// create the collections in, so a revoke that commits first aborts the
    /// attempt and the engine runs it again on what committed. The core's
    /// earlier check, before the transaction opens, only refuses sooner. A
    /// node access control that cannot decide in the transaction keeps its
    /// typed cause, as the explicit-transaction add keeps it.
    pub(crate) async fn require_add_permission_in_txn(
        &self,
        context: &RequestContext,
        txn: &crate::txn::DbTxn,
    ) -> std::result::Result<(), AddCollectionError> {
        let view = txn
            .acpstore()
            .map_err(|error| AddCollectionError::Storage(error.to_string()))?;
        self.check_any_node_permission_in_txn(
            context,
            view,
            &[
                acp::nac::NodePermission::CollectionCreate,
                acp::nac::NodePermission::CollectionPatch,
            ],
        )
        .await
        .map_err(AddCollectionError::wrapping)?
        .then_some(())
        .ok_or_else(refused_add)
    }
}

/// The refusal an add without `create-collection` or `patch-collection`
/// carries: the patch permission, the one the add was checked against before
/// `defra.acp.nac_collection_scope.create`.
fn refused_add() -> AddCollectionError {
    AddCollectionError::NotAuthorized(
        Error::NotAuthorized {
            permission: acp::nac::NodePermission::CollectionPatch
                .as_str()
                .to_owned(),
        }
        .to_string(),
    )
}

impl crate::database::DB {
    /// Parse `sdl`, check it and create every collection it defines, or none.
    /// The one core function every edge calls.
    ///
    /// The permission and the creation are decided in one engine-retried
    /// transaction: a grant or revoke on the node object that commits first
    /// aborts the attempt, and the attempt runs again on what committed, so a
    /// revoke denies this add and a grant lets it through instead of either
    /// surfacing as a conflict.
    pub async fn add_collection(
        self: &Arc<Self>,
        context: &RequestContext,
        sdl: &str,
    ) -> crate::Result<Vec<CollectionVersion>> {
        self.add_collection_checked(context, sdl)
            .await
            .map_err(crate::Error::from)
    }

    pub(crate) async fn add_collection_checked(
        self: &Arc<Self>,
        context: &RequestContext,
        sdl: &str,
    ) -> std::result::Result<Vec<CollectionVersion>, AddCollectionError> {
        let (creator, join) = self.admit_add(context).await?;
        self.add_collections_prepared(context, sdl, creator, join, schema::IfExists::Refuse)
            .await
    }

    /// The acting identity and the join `context` asks for, before anything
    /// is prepared. A join's own arguments are refused in the order of
    /// `defra.acp.branchable.join_existing` (its owner, document access
    /// control, its identity) and before the node permission, as the
    /// explicit-transaction add refuses them. The permission is refused early
    /// here, then again in the creating transaction.
    async fn admit_add(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(Option<Did>, Option<Arc<join::Join>>), AddCollectionError> {
        let join = join::Join::of(context, self.document_acp())?.map(Arc::new);
        self.check_collection_patch(context).await?;
        Ok((Self::creator_of(context)?, join))
    }

    /// Refuse a join whose own arguments do not stand, before the caller is
    /// admitted anywhere else: the owner, then document access control, then
    /// the identity that asks. A request that is no join passes. For an
    /// embedder that would otherwise give a request without an identity the
    /// node's, so such a join is refused instead, and only once its owner and
    /// the node's document access control were checked.
    pub fn check_join_arguments(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(), AddCollectionError> {
        join::Join::of(context, self.document_acp()).map(drop)
    }

    /// [`Self::add_collection`], with `if_exists` deciding what a collection
    /// that already exists does.
    pub async fn add_collection_with(
        self: &Arc<Self>,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<CollectionVersion>> {
        if if_exists == schema::IfExists::Refuse {
            return self.add_collection(context, sdl).await;
        }
        // Admitted exactly as the refuse path admits it;
        // `add_collections_prepared` offers the retrying create transaction
        // for the permission's second read.
        let (creator, join) = self.admit_add(context).await?;
        Ok(self
            .add_collections_prepared(context, sdl, creator, join, if_exists)
            .await?)
    }
}
