//! Schema and migration mutations inside a transaction.

use super::*;
use storage::corekv::OnCommit;

impl<S> DbTransactionRegistry<S>
where
    S: Store + 'static,
{
    /// [`Self::set_migration_in_txn_as`] for `identity`, or for the identity
    /// acting in [`RequestContext::ambient`] when there is none.
    pub async fn set_migration_in_txn(
        &self,
        txn_id: &str,
        config: lens::LensConfig,
        identity: Option<&identity::Did>,
    ) -> Result<lens::TransformId> {
        self.set_migration_in_txn_as(&crate::access::nac::ambient_as(identity), txn_id, config)
            .await
    }

    /// Set a migration within an existing transaction.
    ///
    /// This registers a lens migration configuration within the specified transaction.
    /// The migration will only be visible after the transaction is committed.
    ///
    /// # Arguments
    ///
    /// * `txn_id` - The transaction ID from `begin_txn`
    /// * `config` - The lens configuration
    ///
    /// # Returns
    ///
    /// The transform ID that was registered.
    pub async fn set_migration_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        config: lens::LensConfig,
    ) -> Result<lens::TransformId> {
        let db = self.db.clone();
        let request = context.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn_lens_store = owned.lens_store();
                let lens_registrations = owned.lens_registrations();
                let caches = owned.caches();
                let txn = owned.alone()?;
                let outcome = db
                    .set_migration_in_txn_with_store(
                        txn,
                        &request,
                        txn_lens_store.clone(),
                        config.clone(),
                    )
                    .await?;
                let transform_id = outcome.transform_id.clone();
                let config = outcome.config;
                let updated_destination = outcome.updated_destination.clone();
                let updated_collection = Collection::load_index_actions(
                    updated_destination.clone(),
                    &txn.systemstore()?,
                )
                .await?;
                // The migration changed what this transaction's fetchers
                // derived from its schema.
                caches.invalidate();

                db.owe_lens_on_commit(
                    txn,
                    transform_id.clone(),
                    config.clone(),
                    lens_registrations,
                )?;
                let db = db.clone();
                let cache_db = db.clone();
                let cache_destination = updated_destination;
                let cache_collection = updated_collection.clone();
                txn.on_commit(OnCommit::Ordered(Box::new(move || {
                    if cache_destination.name.is_empty() {
                        return;
                    }
                    cache_db.collections.rcu(|old| {
                        let mut cache = old.clone();
                        let matches_destination =
                            cache.get(&cache_destination.name).is_some_and(|cached| {
                                cached.schema().version_id == cache_destination.version_id
                            });
                        if matches_destination {
                            cache.put_named(
                                &cache_destination.name,
                                cache_collection.with_current_index_actions(
                                    old.by_id(cache_collection.collection_id()),
                                    &[],
                                ),
                            );
                        }
                        cache
                    });
                })))?;
                let transform_id_for_commit = transform_id.clone();
                let commit_token = txn.commit_token();
                txn.on_commit(OnCommit::Async(Box::new(move || {
                    let db = db.clone();
                    let config = config.clone();
                    let transform_id = transform_id_for_commit.clone();
                    let commit = commit_token.load_clone();
                    Box::pin(async move {
                        if let Some(commit) = &commit {
                            commit.landed();
                        }
                        db.bump_migration_generation();
                        db.register_committed_lens(transform_id, config).await;
                        db.settle_owed_reindexes_with_commit(commit.as_ref()).await;
                    })
                })))?;

                Ok(transform_id)
            })
        })
        .await
    }

    /// Add a schema within an existing transaction, through the same checks
    /// as [`crate::database::DB::add_collection`]. The collections are only
    /// visible after the transaction commits, but queries within it can use
    /// them. Branchable collection ACP objects are registered before the
    /// storage commit when document ACP is installed.
    pub async fn add_collection(
        &self,
        context: &RequestContext,
        txn_id: &str,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> Result<Vec<schema::CollectionVersion>> {
        let identity = Arc::new(self.db.policy_identity(context).await?);
        // The first version of a collection with a policy is signed outside
        // the transaction: an attempt that lacks the signature ends before it
        // writes anything, the signature is made here, and it runs again.
        let signatures = query::prepared::PreparedInputMemo::default();
        loop {
            let attempt = self
                .add_collection_attempt(context, txn_id, sdl, if_exists, &identity, &signatures)
                .await;
            match attempt {
                Err(Error::Query(query::error::QueryError::NeedsInput(request))) => {
                    signatures
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(&self.db, context, wave)
                        })
                        .await?;
                }
                outcome => return outcome,
            }
        }
    }

    /// One attempt of [`Self::add_collection`], signing with what
    /// `signatures` holds.
    async fn add_collection_attempt(
        &self,
        context: &RequestContext,
        txn_id: &str,
        sdl: &str,
        if_exists: schema::IfExists,
        identity: &Arc<crate::collection::identity::PolicyIdentity>,
        signatures: &query::prepared::PreparedInputMemo,
    ) -> Result<Vec<schema::CollectionVersion>> {
        let to_error = Error::AddCollection;
        let creator = DB::<S>::creator_of(context).map_err(to_error)?;
        let identity = Arc::clone(identity);
        let signatures = signatures.clone();
        let db = self.db.clone();
        let request = context.clone();
        let sdl = sdl.to_owned();
        self.in_txn(context, txn_id, move |owned| {
            let identity = Arc::clone(&identity);
            let signatures = signatures.clone();
            Box::pin(async move {
                let txn = owned.alone()?;
                let allowed = db
                    .check_any_node_permission_in_txn(
                        &request,
                        txn.acpstore()?,
                        &[
                            acp::nac::NodePermission::CollectionCreate,
                            acp::nac::NodePermission::CollectionPatch,
                        ],
                    )
                    .await?;
                if !allowed {
                    return Err(Error::NotAuthorized {
                        permission: acp::nac::NodePermission::CollectionPatch
                            .as_str()
                            .to_owned(),
                    });
                }

                let existing = db.get_all_collection_versions_with_txn(txn).await?;
                let known_collections = db.known_beside(&existing);
                let kept = match if_exists {
                    schema::IfExists::Refuse => schema::KeptCollections::default(),
                    schema::IfExists::KeepSame => schema::KeptCollections::of(&existing),
                };
                let collections = db
                    .prepare_new_collections(&sdl, known_collections, kept, &identity)
                    .await
                    .map_err(to_error)?;
                let versions = identity
                    .sign_first_versions_prepared(&collections, &signatures)
                    .map_err(to_error)?
                    .map_err(|request| {
                        Error::Query(query::error::QueryError::NeedsInput(request))
                    })?;
                let mut sorted = crate::collection::ops::add::existing::Sorted::new(
                    collections,
                    &existing,
                    if_exists,
                )
                .map_err(to_error)?;
                let collections = std::mem::take(&mut sorted.create);
                schema::definition_validation::validate_new_collections_with_existing(
                    &collections,
                    &existing,
                )
                .map_err(Error::SchemaValidation)?;

                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let mut finalized = Vec::new();
                for collection in collections {
                    let schema = db.create_collection_with_txn(txn, collection).await?;
                    finalized.push(schema);
                }
                for signed in &versions {
                    if !finalized
                        .iter()
                        .any(|c| c.collection_id == signed.record.body.collection)
                    {
                        continue;
                    }
                    crate::collection::identity::put_version(
                        &txn.systemstore()?,
                        &txn.blockstore()?,
                        &signed.record,
                        &signed.cid,
                        &signed.bytes,
                    )
                    .await?;
                    crate::collection::identity::enter_view(
                        txn,
                        signed,
                        db.dac_policies().map(|p| p.as_ref()),
                    )
                    .await?;
                }

                if let (Some(document_acp), Some(registration_creator)) =
                    (db.document_acp().cloned(), creator.clone())
                {
                    txn.stage_collection_acp_registration(
                        document_acp,
                        registration_creator,
                        finalized.clone(),
                    );
                }

                // The creator owns what it adds, in this transaction, as the
                // autocommit add records it; a P2P definition merge does not
                // come through here, so it records no owner.
                if let Some(creator) = &creator {
                    if db.node_did().as_ref() != Some(creator) && !creator.is_wildcard() {
                        let ids: Vec<String> = finalized
                            .iter()
                            .map(|schema| schema.collection_id.clone())
                            .collect();
                        db.record_collection_owners_in_txn(txn.acpstore()?, &ids, creator)
                            .await?;
                    }
                }

                // Register on_success callback to update the process-wide cache after commit
                let db = db.clone();
                let schemas_for_cache = finalized.clone();
                let mut collections_for_cache = Vec::with_capacity(finalized.len());
                for schema in &finalized {
                    collections_for_cache.push(
                        Collection::load_index_actions(schema.clone(), &txn.systemstore()?).await?,
                    );
                }
                txn.on_commit(OnCommit::Ordered(Box::new(move || {
                    for schema in &schemas_for_cache {
                        let _ = db.unforbid_collection_id(&schema.collection_id);
                    }
                    db.collections.publish_many(collections_for_cache);
                })))?;

                // The statement is kept only when every write above landed:
                // a failure part way leaves none of them in the transaction.
                finish_statement(owned, Ok(sorted.answer(finalized)))
            })
        })
        .await
    }
}
