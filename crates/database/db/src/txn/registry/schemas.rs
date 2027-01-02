//! Schema and migration mutations inside a transaction.

use super::*;
use crate::collection::ops::add::join::{
    Join, JoinCheck, JoinCollectionError, JoinEvidence, JoinRounds,
};
use storage::corekv::OnCommit;

impl DbTransactionRegistry {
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
                // Awaited by the commit: a write right after it reads the lens
                // from this cache.
                txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    cache_db.collections.rcu(|old| {
                        let mut cache = old.clone();
                        let matches_destination = !cache_destination.name.is_empty()
                            && cache.get(&cache_destination.name).is_some_and(|cached| {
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
                        // The destination may be an earlier version than the
                        // cached one: a transform anywhere in the history puts
                        // a lens in it.
                        cache.note_lens(cache_collection.collection_id());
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
        let to_error = Error::AddCollection;
        // A join's arguments first, its identity last among them: a
        // malformed identity never hides a refused owner.
        let join = Join::of(context, self.db.document_acp())
            .map_err(to_error)?
            .map(Arc::new);
        let creator = DB::creator_of(context).map_err(to_error)?;
        let mut evidence = JoinEvidence::default();
        // The first reading is no retry; a key that changed since is one.
        let mut rounds = JoinRounds::new(1, self.db.options().retry_options().max_attempts);
        loop {
            let joining = join
                .as_ref()
                .map(|join| (Arc::clone(join), Arc::new(evidence.clone())));
            let statement = self
                .add_collection_statement(context, txn_id, sdl, if_exists, creator.clone(), joining)
                .await?;
            let (requests, join) = match (statement, &join) {
                (AddStatement::Added(added), _) => return Ok(added),
                (AddStatement::JoinUnobserved(requests), Some(join)) => (requests, join),
                (AddStatement::JoinUnobserved(_), None) => {
                    return Err(to_error(crate::AddCollectionError::Join(
                        JoinCollectionError::Unsettled,
                    )))
                }
            };
            rounds
                .take()
                .map_err(|refused| to_error(crate::AddCollectionError::Join(refused)))?;
            // Read at the edge, with the statement rolled back to its
            // savepoint: the next run of the statement decides on these.
            evidence.observe(join, requests).await?;
        }
    }

    /// One run of the add statement in the transaction. A join whose remote
    /// provider has not answered for a collection ends it rolled back, with
    /// the requests to read.
    async fn add_collection_statement(
        &self,
        context: &RequestContext,
        txn_id: &str,
        sdl: &str,
        if_exists: schema::IfExists,
        creator: Option<identity::Did>,
        joining: Option<(Arc<Join>, Arc<JoinEvidence>)>,
    ) -> Result<AddStatement> {
        let to_error = Error::AddCollection;
        let db = self.db.clone();
        let request = context.clone();
        let sdl = sdl.to_owned();
        self.in_txn(context, txn_id, move |owned| {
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
                    .prepare_new_collections(&sdl, known_collections, kept)
                    .await
                    .map_err(to_error)?;
                if joining.is_some() {
                    Join::targets(&collections)
                        .map_err(|refused| to_error(crate::AddCollectionError::Join(refused)))?;
                }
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
                let staged = stage_added(
                    &db,
                    owned,
                    &request,
                    collections,
                    &sorted,
                    creator,
                    joining.as_ref(),
                )
                .await;
                match staged {
                    // The statement is kept only when every write landed: a
                    // failure part way leaves none of them in the transaction.
                    Ok(Staged::Added {
                        finalized,
                        observed,
                    }) => {
                        owned.end_operation_statement(true)?;
                        // Kept for the commit to confirm, once the statement stands.
                        if !observed.is_empty() {
                            let kept = owned.alone()?.observed_owners();
                            for (request, answer) in observed {
                                kept.record(request, answer);
                            }
                        }
                        Ok(AddStatement::Added(sorted.answer(finalized)))
                    }
                    // Nothing of a statement that waits for an answer stays.
                    Ok(Staged::JoinUnobserved(requests)) => {
                        owned.end_operation_statement(false)?;
                        Ok(AddStatement::JoinUnobserved(requests))
                    }
                    Err(error) => finish_statement(owned, Err(error)),
                }
            })
        })
        .await
    }
}

/// What one run of the add statement gave.
enum AddStatement {
    Added(Vec<schema::CollectionVersion>),
    /// A join needs these read from a provider that cannot join the
    /// transaction; the statement was rolled back.
    JoinUnobserved(Vec<query::prepared::PreparedInputRequest>),
}

/// What the add statement staged.
enum Staged {
    Added {
        finalized: Vec<schema::CollectionVersion>,
        /// The answers a remote provider gave a join, for the commit to confirm.
        observed: Vec<query::txn::OwnerAnswer>,
    },
    JoinUnobserved(Vec<query::prepared::PreparedInputRequest>),
}

/// The writes of the add statement: the collections, their ACP registration
/// or join, their node owner and their cache update at commit.
async fn stage_added(
    db: &Arc<DB>,
    owned: &mut OwnedTxn,
    request: &RequestContext,
    collections: Vec<schema::CollectionVersion>,
    sorted: &crate::collection::ops::add::existing::Sorted,
    creator: Option<identity::Did>,
    joining: Option<&(Arc<Join>, Arc<JoinEvidence>)>,
) -> Result<Staged> {
    let txn = owned.alone()?;
    let mut finalized = Vec::new();
    for collection in collections {
        let schema = db.create_collection_with_txn(txn, collection, None).await?;
        finalized.push(schema);
    }

    // A join decides every collection the SDL declares, a kept one included,
    // before the statement returns, and registers none of them.
    let mut observed = Vec::new();
    if let Some((join, evidence)) = joining {
        let targets = Join::targets(finalized.iter().chain(sorted.kept()))
            .map_err(|refused| Error::AddCollection(crate::AddCollectionError::Join(refused)))?;
        match join.verify_in(txn, &targets, evidence).await? {
            JoinCheck::Verified(answers) => observed = answers,
            JoinCheck::Missing(requests) => return Ok(Staged::JoinUnobserved(requests)),
        }
    } else if let (Some(document_acp), Some(registration_creator)) =
        (db.document_acp().cloned(), creator.clone())
    {
        txn.stage_collection_acp_registration(
            request,
            document_acp,
            registration_creator,
            finalized.clone(),
        );
    }

    // The creator owns what it adds, in this transaction, as the autocommit
    // add records it; a P2P definition merge does not come through here, so
    // it records no owner.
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
    let cache_db = db.clone();
    let schemas_for_cache = finalized.clone();
    let mut collections_for_cache = Vec::with_capacity(finalized.len());
    for schema in &finalized {
        collections_for_cache
            .push(Collection::load_index_actions(schema.clone(), &txn.systemstore()?).await?);
    }
    txn.on_commit(OnCommit::Ordered(Box::new(move || {
        for schema in &schemas_for_cache {
            let _ = cache_db.unforbid_collection_id(&schema.collection_id);
        }
        cache_db.collections.publish_many(collections_for_cache);
    })))?;
    Ok(Staged::Added {
        finalized,
        observed,
    })
}
