//! Adding the collections of an SDL that are missing, keeping the same ones.
//! `proofs/tla/AddCollectionIfMissing.tla` models it.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};
use schema::{FieldKind, IfExists, KeptCollections};

use super::existing::Sorted;
use super::*;
use crate::collection::identity::{
    pin_engine_revision, put_version, PolicyIdentity, SignedVersion,
};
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
    /// What a collection that already exists does: refuse the add, or keep the
    /// stored one when it is the same.
    if_exists: IfExists,
    /// The signed first version of each collection with a policy.
    versions: Vec<SignedVersion>,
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

    async fn prepare_beside(
        &self,
        sdl: &str,
        known: RapidHashMap<String, String>,
        kept: KeptCollections,
        if_exists: IfExists,
        identity: &PolicyIdentity,
    ) -> std::result::Result<Arc<Prepared>, AddCollectionError> {
        let collections = self
            .prepare_new_collections(sdl, known.clone(), kept.clone(), identity)
            .await?;
        let versions = identity.sign_first_versions(&collections)?;
        let names: Vec<_> = collections.iter().map(|c| c.name.clone()).collect();
        Ok(Arc::new(Prepared {
            versions,
            kept: kept.named(&names),
            targets: targets(known, &collections, &names),
            collections,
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
        let kept = match if_exists {
            IfExists::Refuse => KeptCollections::default(),
            IfExists::KeepSame => self.cached_kept(),
        };
        let identity = self
            .policy_identity(context)
            .await
            .map_err(AddCollectionError::wrapping)?;
        let mut prepared = self
            .prepare_beside(sdl, self.known_collections(), kept, if_exists, &identity)
            .await?;
        let mut preparations_left = self.options().retry_options().max_attempts;
        let mut registered = RapidHashSet::new();
        let mut registrations_failed: Vec<(Vec<String>, Error)> = Vec::new();
        loop {
            let attempt = self
                .attempt_beside(context, &prepared, &registered, creator.clone())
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
                            &identity,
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
    async fn attempt_beside(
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
                        std::mem::take(&mut sorted.create),
                        &stored,
                        db.document_acp().cloned(),
                        creator,
                    )
                    .await?;
                for signed in &prepared.versions {
                    if !created
                        .iter()
                        .any(|c| c.collection_id == signed.record.body.collection)
                    {
                        continue;
                    }
                    put_version(
                        &txn.systemstore()?,
                        &txn.blockstore()?,
                        &signed.record,
                        &signed.cid,
                        &signed.bytes,
                    )
                    .await?;
                    pin_engine_revision(txn, signed, db.dac_policies().map(|p| p.as_ref()))
                        .await
                        .map_err(|error| match error {
                            Error::AddCollection(refused) => Ended::Refused(refused),
                            other => Ended::Failed(other),
                        })?;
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
