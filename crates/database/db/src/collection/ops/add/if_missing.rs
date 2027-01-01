//! Adding the collections of an SDL that are missing, keeping the same ones.
//! `proofs/tla/AddCollectionIfMissing.tla` models it.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};
use schema::{FieldKind, IfExists, KeptCollections};

use super::existing::Sorted;
use super::join::{Join, JoinCheck, JoinCollectionError, JoinEvidence, JoinRounds};
use super::*;
use crate::collection::ops::create::NewCollections;
use crate::collection::CollectionRoots;
use crate::txn::OwedAcpRegistration;

type Added = std::result::Result<Vec<CollectionVersion>, AddCollectionError>;

/// An SDL parsed with the stored collections it keeps.
struct Prepared {
    collections: Vec<CollectionVersion>,
    roots: std::ops::Range<u64>,
    names: Vec<String>,
    kept: KeptCollections,
    /// The collections it relates to and does not define, each with the ID
    /// its relations name.
    targets: RapidHashMap<String, String>,
    /// What a collection that already exists does: refuse the add, or keep the
    /// stored one when it is the same.
    if_exists: IfExists,
}

/// What an attempt committed.
struct Committed {
    answer: Vec<CollectionVersion>,
    created: Vec<String>,
}

/// Why an attempt ended without adding anything.
enum Ended {
    Failed(Error),
    /// The attempt's transaction refused the add, so a fresh one cannot change
    /// the answer: a permission the caller lacks, or a definition that exists
    /// and differs.
    Refused(AddCollectionError),
    /// What it read is not what the SDL was prepared with.
    Stale(Vec<CollectionVersion>),
    /// What it creates is owed to an ACP that cannot join the transaction.
    Unregistered(Vec<OwedAcpRegistration>),
    /// A join needs these read from a provider that cannot join the
    /// transaction: the ones it lacks, or the ones to read once more before
    /// the commit.
    JoinUnobserved(Vec<query::prepared::PreparedInputRequest>),
}

impl From<Error> for Ended {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl From<AddCollectionError> for Ended {
    /// A refused permission is final: re-preparing the same SDL against the
    /// same stored collections cannot change the answer, so it does not end
    /// as a stale attempt.
    fn from(refused: AddCollectionError) -> Self {
        Self::Refused(refused)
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
        other => AddCollectionError::wrapping(other),
    }
}

impl crate::database::DB {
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

    async fn prepare_beside(
        &self,
        sdl: &str,
        known: RapidHashMap<String, String>,
        kept: KeptCollections,
        if_exists: IfExists,
    ) -> std::result::Result<Arc<Prepared>, AddCollectionError> {
        let collections = self
            .prepare_new_collections(sdl, known.clone(), kept.clone())
            .await?;
        let names: Vec<_> = collections.iter().map(|c| c.name.clone()).collect();
        let count = names.iter().filter(|name| kept.id(name).is_none()).count();
        let roots = self
            .reserve_collection_roots(count)
            .await
            .map_err(refused)?;
        Ok(Arc::new(Prepared {
            kept: kept.named(&names),
            targets: targets(known, &collections, &names),
            collections,
            roots,
            names,
            if_exists,
        }))
    }

    /// Add the collections `sdl` defines, or the ones missing beside the stored
    /// ones: `IfExists::Refuse` creates every collection an SDL defines and
    /// refuses one that exists, and `IfExists::KeepSame` keeps a stored one
    /// that is the same. Both run an attempt per engine try, so a lost commit
    /// decides again against what beat it, whether it read a collection's
    /// definition or a node permission.
    pub(super) async fn add_collections_prepared(
        self: &Arc<Self>,
        context: &RequestContext,
        sdl: &str,
        creator: Option<Did>,
        if_exists: IfExists,
    ) -> Added {
        self.ready_to_begin().await.map_err(refused)?;
        let join = Join::of(context, self.document_acp(), creator.as_ref())
            .map_err(AddCollectionError::Join)?
            .map(Arc::new);
        let mut evidence = Arc::new(JoinEvidence::default());
        let kept = match if_exists {
            IfExists::Refuse => KeptCollections::default(),
            IfExists::KeepSame => self.cached_kept(),
        };
        let mut prepared = self
            .prepare_beside(sdl, self.known_collections(), kept, if_exists)
            .await?;
        if join.is_some() {
            Join::targets(&prepared.collections).map_err(AddCollectionError::Join)?;
        }
        let mut preparations_left = self.options().retry_options().max_attempts;
        // A remote join reads each answer and reads it once more before the
        // commit: two rounds that are no retry. Each one past them is.
        let mut rounds = JoinRounds::new(2, preparations_left);
        let mut registered = RapidHashSet::new();
        let mut registrations_failed: Vec<(Vec<String>, Error)> = Vec::new();
        loop {
            let joining = join
                .as_ref()
                .map(|join| (Arc::clone(join), Arc::clone(&evidence)));
            let attempt = self
                .attempt_beside(context, &prepared, &registered, creator.clone(), joining)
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
                Err(Ended::Refused(refused)) => return Err(refused),
                Err(Ended::Stale(stored)) => {
                    preparations_left = preparations_left
                        .checked_sub(1)
                        .ok_or(AddCollectionError::KeptChanging)?;
                    prepared = self
                        .prepare_beside(
                            sdl,
                            self.known_beside(&stored),
                            KeptCollections::of(&stored),
                            if_exists,
                        )
                        .await?;
                    // What was confirmed for the attempt that ended stale
                    // is read again for the one that replaces it.
                    evidence = Arc::new(evidence.unconfirmed());
                }
                Err(Ended::JoinUnobserved(requests)) => {
                    let Some(join) = &join else {
                        return Err(AddCollectionError::Join(JoinCollectionError::Unsettled));
                    };
                    rounds.take().map_err(AddCollectionError::Join)?;
                    // Read at the edge, between attempts: the answers the
                    // next attempt decides on, each for its exact request.
                    let mut read = JoinEvidence::clone(&evidence);
                    read.observe(join, requests).await.map_err(refused)?;
                    evidence = Arc::new(read);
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
    async fn attempt_beside(
        self: &Arc<Self>,
        context: &RequestContext,
        prepared: &Arc<Prepared>,
        registered: &RapidHashSet<String>,
        creator: Option<Did>,
        joining: Option<(Arc<Join>, Arc<JoinEvidence>)>,
    ) -> std::result::Result<Committed, Ended> {
        let (db, context, prepared, registered) = (
            Arc::clone(self),
            context.clone(),
            Arc::clone(prepared),
            Arc::new(registered.clone()),
        );
        self.transact_db_or_end(move |txn| {
            let (db, context, prepared, registered, creator, joining) = (
                Arc::clone(&db),
                context.clone(),
                Arc::clone(&prepared),
                Arc::clone(&registered),
                creator.clone(),
                joining.clone(),
            );
            Box::pin(async move {
                let stored = db.get_all_collection_versions_with_txn(txn).await?;
                // What this attempt reads against what its SDL was prepared
                // with. Only a keep has anything to be stale against: a refuse
                // creates every definition it was given and overwrites nothing.
                if prepared.if_exists == IfExists::KeepSame {
                    let known = db.known_beside(&stored);
                    let moved = |(name, id): (&String, &String)| known.get(name) != Some(id);
                    if KeptCollections::of(&stored).named(&prepared.names) != prepared.kept
                        || prepared.targets.iter().any(moved)
                    {
                        return Err(Ended::Stale(stored));
                    }
                }
                // The add's permission read in this same transaction: a
                // revoke that commits after the early check aborts the attempt,
                // and the engine runs it again on what committed, so a revoke
                // denies the add and a grant lets it through.
                db.require_add_permission_in_txn(&context, txn)
                    .await
                    .map_err(Ended::Refused)?;
                let mut sorted =
                    Sorted::new(prepared.collections.clone(), &stored, prepared.if_exists)
                        .map_err(Error::AddCollection)?;
                let created = db
                    .stage_beside(
                        txn,
                        &context,
                        NewCollections {
                            roots: Some(CollectionRoots {
                                ids: prepared.roots.clone(),
                                count: sorted.create.len(),
                            }),
                            schemas: std::mem::take(&mut sorted.create),
                        },
                        &stored,
                        // A join registers nothing, so it stages no registration.
                        db.document_acp().filter(|_| joining.is_none()).cloned(),
                        creator,
                    )
                    .await?;
                // A join decides every collection the SDL declares, a kept
                // one included, and registers none of them.
                if let Some((join, evidence)) = &joining {
                    let targets = Join::targets(created.iter().chain(sorted.kept()))
                        .map_err(|refused| Ended::Refused(AddCollectionError::Join(refused)))?;
                    let unobserved = match join.verify_in(txn, &targets, evidence).await? {
                        JoinCheck::Missing(requests) => requests,
                        // A remote answer is read once more before the commit,
                        // and that reading serves this one run of the attempt:
                        // a run after a lost commit has them all read again.
                        JoinCheck::Verified(answers) if evidence.take_confirmation(&answers) => {
                            Vec::new()
                        }
                        JoinCheck::Verified(answers) => {
                            answers.into_iter().map(|(request, _)| request).collect()
                        }
                    };
                    if !unobserved.is_empty() {
                        return Err(Ended::JoinUnobserved(unobserved));
                    }
                }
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
