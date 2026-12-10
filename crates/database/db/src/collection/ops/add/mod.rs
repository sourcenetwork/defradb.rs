//! Adding collections from SDL: the one implementation every edge calls.

mod bindings;
mod error;
pub(crate) mod existing;
mod if_missing;

pub use error::AddCollectionError;

use super::*;
use defra_core::RequestContext;
use identity::Did;
use rapidhash::RapidHashMap;
use schema::KeptCollections;
use std::sync::Arc;

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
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
    /// one of `kept` commit to the ID it has. `@policy` is checked against
    /// the identity acting in `context`, which must be the policy's author or
    /// hold the node `add-dac-policy` grant.
    pub(crate) async fn prepare_new_collections(
        &self,
        context: &RequestContext,
        sdl: &str,
        known_collections: RapidHashMap<String, String>,
        kept: KeptCollections,
    ) -> std::result::Result<Vec<CollectionVersion>, AddCollectionError> {
        let collections = query::sdl_parse::SdlParser::new(sdl)
            .with_known_collections(known_collections)
            .with_kept_collections(kept.clone())
            .parse()
            .map_err(|e| match e {
                query::QueryError::Parse(message) => AddCollectionError::Parse(message),
                query::QueryError::UnsupportedFieldType(refusals) => {
                    AddCollectionError::UnsupportedFieldType(refusals)
                }
                other => AddCollectionError::Parse(other.to_string()),
            })?;
        schema::definition_validation::validate_new_collections(&collections)
            .map_err(AddCollectionError::Validation)?;
        self.check_policies(context, &collections, &kept).await?;
        self.check_policy_bindings(&collections).await?;
        Ok(collections)
    }

    /// Check every `@policy` the SDL names: its author, unless the SDL keeps
    /// the collection it is already bound to, and its resource interface.
    async fn check_policies(
        &self,
        context: &RequestContext,
        collections: &[CollectionVersion],
        kept: &KeptCollections,
    ) -> std::result::Result<(), AddCollectionError> {
        if self.dac_policies().is_none() {
            return Ok(());
        }
        for version in collections {
            let Some(policy) = version.policy.as_ref() else {
                continue;
            };
            // A kept collection is answered with, not attached: the SDL's ID
            // matches the stored one, so its `@policy` is the one it already
            // has and the caller attaches nothing.
            let same =
                kept.id(&version.name).map(String::as_str) == Some(version.collection_id.as_str());
            if !same {
                self.validate_policy_attachment(context, &policy.id)
                    .await
                    .map_err(|e| AddCollectionError::Policy(e.to_string()))?;
            }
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

    pub(crate) async fn check_collection_patch(
        &self,
        context: &RequestContext,
    ) -> std::result::Result<(), AddCollectionError> {
        self.check_node_access_as(context, acp::nac::NodePermission::CollectionPatch)
            .await
            .map_err(|e| AddCollectionError::NotAuthorized(e.to_string()))
    }
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
    /// Parse `sdl`, check it and create every collection it defines, or none.
    /// The one core function every edge calls.
    pub async fn add_collection(
        &self,
        context: &RequestContext,
        sdl: &str,
    ) -> crate::Result<Vec<CollectionVersion>> {
        self.add_collection_checked(context, sdl)
            .await
            .map_err(crate::Error::from)
    }

    pub(crate) async fn add_collection_checked(
        &self,
        context: &RequestContext,
        sdl: &str,
    ) -> std::result::Result<Vec<CollectionVersion>, AddCollectionError> {
        self.check_collection_patch(context).await?;
        let creator = Self::creator_of(context)?;
        let collections = self
            .prepare_new_collections(
                context,
                sdl,
                self.known_collections(),
                KeptCollections::default(),
            )
            .await?;

        self.create_collections_atomic(context, collections, self.document_acp().cloned(), creator)
            .await
            .map_err(|e| AddCollectionError::Create(e.to_string()))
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
        self.check_collection_patch(context).await?;
        let creator = Self::creator_of(context)?;
        Ok(self.add_missing_collections(context, sdl, creator).await?)
    }
}
