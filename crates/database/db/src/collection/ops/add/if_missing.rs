//! Adding the collections of an SDL that are missing, keeping the same ones.
//! `proofs/tla/AddCollectionIfMissing.tla` models it.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};
use schema::{FieldKind, IfExists, KeptCollections};

use super::existing::Sorted;
use super::*;
use crate::txn::OwedAcpRegistration;

type Added = std::result::Result<Vec<CollectionVersion>, AddCollectionError>;

/// An SDL parsed with the stored collections it keeps.
struct Prepared {
    collections: Vec<CollectionVersion>,
    names: Vec<String>,
    kept: KeptCollections,
    /// The collections it relates to and does not define, each with the ID
    /// its relations name.
    targets: RapidHashMap<String, String>,
}

/// What an attempt committed.
struct Committed {
    answer: Vec<CollectionVersion>,
    created: Vec<String>,
}

/// Why an attempt ended without adding anything.
enum Ended {
    Failed(Error),
    /// What it read is not what the SDL was prepared with.
    Stale(Vec<CollectionVersion>),
    /// What it creates is owed to an ACP that cannot join the transaction.
    Unregistered(Vec<OwedAcpRegistration>),
}

impl From<Error> for Ended {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

/// The collections among `known` that `collections` relate to and do not define.
fn targets(
    known: RapidHashMap<String, String>,
    collections: &[CollectionVersion],
    names: &[String],
) -> RapidHashMap<String, String> {
    let related: RapidHashSet<&String> = collections
        .iter()
        .flat_map(|collection| &collection.fields)
        .filter_map(|field| match &field.kind {
            FieldKind::Relation { collection_id, .. } => Some(collection_id),
            _ => None,
        })
        .collect();
    let mut targets = known;
    targets.retain(|name, id| !names.contains(name) && related.contains(id));
    targets
}

fn refused(error: Error) -> AddCollectionError {
    match error {
        Error::AddCollection(refused) => refused,
        other => AddCollectionError::Create(other.to_string()),
    }
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
    /// The cached collections an SDL may keep.
    fn cached_kept(&self) -> KeptCollections {
        let cached: Vec<_> = self.collections.peek(|cache| {
            cache
                .names()
                .filter_map(|name| Some(cache.get(name)?.schema_arc()))
                .collect()
        });
        KeptCollections::of(&cached)
    }

    async fn prepare_missing(
        &self,
        context: &RequestContext,
        sdl: &str,
        known: RapidHashMap<String, String>,
        kept: KeptCollections,
    ) -> std::result::Result<Arc<Prepared>, AddCollectionError> {
        let collections = self
            .prepare_new_collections(context, sdl, known.clone(), kept.clone())
            .await?;
        let names: Vec<_> = collections.iter().map(|c| c.name.clone()).collect();
        Ok(Arc::new(Prepared {
            kept: kept.named(&names),
            targets: targets(known, &collections, &names),
            collections,
            names,
        }))
    }

    /// Add the collections of `sdl` that are missing and answer with all of
    /// them. A lost commit decides again against what beat it.
    pub(super) async fn add_missing_collections(
        self: &Arc<Self>,
        context: &RequestContext,
        sdl: &str,
        creator: Option<Did>,
    ) -> Added {
        self.ready_to_begin().await.map_err(refused)?;
        let mut prepared = self
            .prepare_missing(context, sdl, self.known_collections(), self.cached_kept())
            .await?;
        let mut preparations_left = self.options().retry_options().max_attempts;
        let mut registered = RapidHashSet::new();
        let mut registrations_failed: Vec<(Vec<String>, Error)> = Vec::new();
        loop {
            let attempt = self
                .attempt_missing(context, &prepared, &registered, creator.clone())
                .await;
            match attempt {
                Ok(committed) => {
                    // Not for a kept one: a deletion may have forbidden it since.
                    for id in &committed.created {
                        self.unforbid_collection_id(id).map_err(refused)?;
                    }
                    return Ok(committed.answer);
                }
                Err(Ended::Failed(error)) => return Err(refused(error)),
                Err(Ended::Stale(stored)) => {
                    preparations_left = preparations_left
                        .checked_sub(1)
                        .ok_or(AddCollectionError::KeptChanging)?;
                    prepared = self
                        .prepare_missing(
                            context,
                            sdl,
                            self.known_beside(&stored),
                            KeptCollections::of(&stored),
                        )
                        .await?;
                }
                Err(Ended::Unregistered(owed)) => {
                    for registration in owed {
                        let ids = registration.object_ids();
                        // The attempt after a failure finds whether another add beat this one.
                        let failed = registrations_failed
                            .iter()
                            .position(|(failed, _)| failed.iter().any(|id| ids.contains(id)));
                        if let Some(failed) = failed {
                            return Err(refused(registrations_failed.swap_remove(failed).1));
                        }
                        match registration.run().await {
                            Ok(()) => registered.extend(ids),
                            Err(error) => registrations_failed.push((ids, error)),
                        }
                    }
                }
            }
        }
    }

    /// One engine-retried transaction: it reads the stored collections, decides
    /// and stages, again after each lost commit.
    async fn attempt_missing(
        self: &Arc<Self>,
        context: &RequestContext,
        prepared: &Arc<Prepared>,
        registered: &RapidHashSet<String>,
        creator: Option<Did>,
    ) -> std::result::Result<Committed, Ended> {
        let (db, context, prepared, registered) = (
            Arc::clone(self),
            context.clone(),
            Arc::clone(prepared),
            Arc::new(registered.clone()),
        );
        self.transact_db_or_end(move |txn| {
            let (db, context, prepared, registered, creator) = (
                Arc::clone(&db),
                context.clone(),
                Arc::clone(&prepared),
                Arc::clone(&registered),
                creator.clone(),
            );
            Box::pin(async move {
                let stored = db.get_all_collection_versions_with_txn(txn).await?;
                let known = db.known_beside(&stored);
                let moved = |(name, id): (&String, &String)| known.get(name) != Some(id);
                if KeptCollections::of(&stored).named(&prepared.names) != prepared.kept
                    || prepared.targets.iter().any(moved)
                {
                    return Err(Ended::Stale(stored));
                }
                let mut sorted =
                    Sorted::new(prepared.collections.clone(), &stored, IfExists::KeepSame)
                        .map_err(Error::AddCollection)?;
                let created = db
                    .stage_beside(
                        txn,
                        &context,
                        std::mem::take(&mut sorted.create),
                        &stored,
                        db.document_acp().cloned(),
                        creator,
                    )
                    .await?;
                let mut owed = txn.join_collection_acp_registrations().await?;
                owed.retain(|owed| owed.object_ids().iter().any(|id| !registered.contains(id)));
                if !owed.is_empty() {
                    return Err(Ended::Unregistered(owed));
                }
                Ok(Committed {
                    created: created.iter().map(|c| c.collection_id.clone()).collect(),
                    answer: sorted.answer(created),
                })
            })
        })
        .await
    }
}
