//! One page of a reindex, in its own engine transaction.
//!
//! A page first checks that the reindex it runs is still the one owed (and,
//! on the first page that tries a failed rebuild again, removes the failure,
//! so writers maintain the failed index while it walks), then
//! carries the stage on from where the last committed page left it, at most
//! `size` items: index keys removed while clearing, documents indexed again
//! while walking. The page that walks past the last document trains what
//! must be trained and clears the owed record with its progress.

use std::sync::Arc;

use async_trait::async_trait;
use datastore::{BasicTxn, NamespaceView};
use lens::TransformStore;
use rapidhash::{HashMapExt, RapidHashMap};

use super::owed;
use super::progress::{self, Stage};
use crate::collection::epoch::EpochedCollections;
use crate::collection::Collection;
use crate::definition::lens::build_collection_history;
use crate::definition::loader::get_collections_by_collection_id;
use crate::definition::migration::helpers::{cache_migrated_document, migrate_to_active, ToActive};
use crate::error::{Error, Result};
use crate::index::manager::DocumentSource;
use crate::index::pages::Page;
use crate::index::IndexManager;
use crate::BackfillSource;

/// What a committed page did.
pub(super) enum Step {
    /// More is left. `needs_fence`: the walk has begun and the next page
    /// needs a fence taken after the clear committed.
    More {
        materialized: usize,
        needs_fence: bool,
    },
    /// The last page committed and cleared the owed record.
    Done { materialized: usize },
    /// The failed rebuild now covers the format change; settlement retries it.
    Deferred,
    /// A later schema change owes the collection a newer reindex, which its
    /// own settle runs.
    Superseded,
}

pub(super) struct ReindexPage {
    pub(super) collection: Collection,
    pub(super) token: u64,
    /// Whether this page records the owed reindex itself, for a rebuild
    /// asked for directly while none was owed.
    pub(super) owe: bool,
    /// On the first page, the scope of a new reindex (`None` for all), or
    /// indexes to add to a failed one and leave for settlement. Subsequent
    /// pages read their scope from the owed record.
    pub(super) indexes: Option<Vec<u32>>,
    /// A fence taken after the clear committed, for a walk that has none.
    pub(super) fence: Option<u64>,
    /// Also move the version of documents whose path runs no transform.
    pub(super) restamp_identity: bool,
    /// Also write transformed values back to the datastore, for a reindex
    /// this page records; one it resumes keeps the mode its record holds. A
    /// patch settlement may index migrated values while leaving their source
    /// values for reads.
    pub(super) persist_migrations: bool,
    pub(super) lens_store: Arc<dyn TransformStore>,
    pub(super) collections: Arc<EpochedCollections>,
    pub(super) auth: Option<crate::access::nac::CollectionTxnAuth>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for ReindexPage {
    type Output = Step;

    async fn run(&mut self, txn: &mut BasicTxn, size: usize) -> Result<Step> {
        if let Some(auth) = &self.auth {
            auth.check_in_txn(txn.acpstore(), self.collection.collection_id())
                .await?;
        }
        self.step(&txn.datastore(), &txn.systemstore(), size).await
    }
}

impl ReindexPage {
    async fn step(
        &self,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        size: usize,
    ) -> Result<Step> {
        let collection_id = self.collection.collection_id();
        let (rebuilt, persists) = if self.owe {
            owed::owe_full_reindex(
                systemstore,
                &self.collections,
                collection_id,
                self.token,
                self.indexes.clone(),
                self.persist_migrations,
            )
            .await?;
            (self.indexes.clone(), self.persist_migrations)
        } else {
            match owed::owed_under(systemstore, collection_id, self.token).await? {
                Some(mut owed) => {
                    if let Some(indexes) = &self.indexes {
                        owed.include_format_rebuild(indexes);
                        owed::write_owed(systemstore, &self.collections, collection_id, &owed)
                            .await?;
                        return Ok(Step::Deferred);
                    }
                    let resumed = (owed.indexes.clone(), owed.persists_migrations);
                    owed::retry_failed(systemstore, &self.collections, collection_id, owed).await?;
                    resumed
                }
                None => return Ok(Step::Superseded),
            }
        };
        let collection = crate::collection::loader::load_collection_for_write_attempt(
            systemstore,
            self.collection.name(),
            &self.collection,
            true,
        )
        .await?;
        let indexes: Vec<_> = collection
            .rebuilt_indexes()
            .iter()
            .filter(|index| rebuilt.as_ref().is_none_or(|ids| ids.contains(&index.id)))
            .cloned()
            .collect();
        let manager = IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            &indexes,
            collection.crdts(),
        )?
        .over_collection(&collection);
        let mut deferred: Vec<u32> = indexes
            .iter()
            .filter(|index| manager.is_deferred(index, collection.schema()))
            .map(|index| index.id)
            .collect();
        deferred.sort_unstable();

        let mut stage = progress::read(systemstore, collection_id, self.token, &deferred).await?;
        let mut budget = size;
        let clearing = matches!(stage, Stage::Clear { .. });
        clear(
            &manager,
            collection.resolved_root_id(),
            &deferred,
            datastore,
            &mut stage,
            &mut budget,
        )
        .await?;
        let Stage::Walk { fence, last } = stage else {
            progress::write(systemstore, collection_id, self.token, &deferred, stage).await?;
            return Ok(Step::More {
                materialized: 0,
                needs_fence: false,
            });
        };
        // The page that finished the clear walks what its snapshot holds; the
        // pages after it stop at a fence taken once that page committed, so a
        // document created since is its writer's to index.
        let fence = match (fence, self.fence) {
            (Some(fence), _) => Some(fence),
            (None, _) if clearing => None,
            (None, Some(fence)) => Some(fence),
            (None, None) => {
                return Ok(Step::More {
                    materialized: 0,
                    needs_fence: true,
                })
            }
        };
        let walked = self
            .walk(
                &collection,
                &manager,
                datastore,
                systemstore,
                fence,
                last,
                budget,
                persists,
            )
            .await?;
        if walked.exhausted {
            for index in manager.get_indexes() {
                manager.build_index(datastore, &index.name).await?;
            }
            owed::clear_owed_reindex(systemstore, &self.collections, collection_id, self.token)
                .await?;
            return Ok(Step::Done {
                materialized: walked.materialized,
            });
        }
        progress::write(
            systemstore,
            collection_id,
            self.token,
            &deferred,
            Stage::Walk {
                fence,
                last: walked.last,
            },
        )
        .await?;
        Ok(Step::More {
            materialized: walked.materialized,
            needs_fence: fence.is_none(),
        })
    }

    /// Indexes again, in every index that takes writes, up to `budget`
    /// documents after `last` and below `fence`, each migrated to the active
    /// version, and persisted first when `persists` holds.
    #[allow(clippy::too_many_arguments)]
    async fn walk(
        &self,
        collection: &Collection,
        manager: &IndexManager,
        datastore: &NamespaceView,
        systemstore: &NamespaceView,
        fence: Option<u64>,
        mut last: u64,
        budget: usize,
        persists: bool,
    ) -> Result<Walked> {
        let versions =
            get_collections_by_collection_id(systemstore, collection.collection_id()).await?;
        let history =
            build_collection_history(&versions, collection.version_id()).ok_or_else(|| {
                Error::Lens(format!(
                    "failed to build migration history for collection '{}'",
                    collection.name()
                ))
            })?;
        // The history holds only transforms a stored version still names; a
        // removed one left the history with its version. One that is named but
        // not loaded must not be read as identity.
        if let Some(transform) = history
            .values()
            .filter_map(|link| link.transform.as_deref())
            .find(|transform| {
                !self
                    .lens_store
                    .has_transform(&lens::TransformId::new(*transform))
            })
        {
            return Err(Error::Lens(format!(
                "required reindex transform '{transform}' is not held"
            )));
        }
        let mut source = BackfillSource::open_range(
            collection.clone(),
            datastore.clone(),
            systemstore.clone(),
            (last > 0).then_some(last),
            fence,
        )
        .await?;
        // The unique keys each document this page migrated held before, so a
        // unique value a migration gave a document is told from one it had.
        let mut original_keys = RapidHashMap::new();
        let mut materialized = 0;
        for _ in 0..budget {
            let Some((doc_short_id, doc)) = source.next().await? else {
                return Ok(Walked {
                    materialized,
                    last,
                    exhausted: true,
                });
            };
            if doc_short_id == 0 {
                continue;
            }
            last = doc_short_id;
            // The active version alone cannot distinguish a document created
            // there from one materialized through the removed transform.
            // Reversing the transform would corrupt documents created there.
            let doc = match migrate_to_active(&doc, collection, &history, &self.lens_store).await? {
                ToActive::Current => doc,
                ToActive::Identity if self.restamp_identity => {
                    if cache_migrated_document(datastore, systemstore, collection, &doc).await? {
                        materialized += 1;
                    }
                    let mut restamped = doc;
                    restamped.set_collection_version_id(collection.version_id());
                    restamped
                }
                ToActive::Identity => doc,
                ToActive::Migrated {
                    document: migrated,
                    complete,
                } => {
                    original_keys.insert(
                        doc_short_id,
                        manager.unique_index_keys(&doc, collection.schema())?,
                    );
                    if complete
                        && persists
                        && cache_migrated_document(datastore, systemstore, collection, &migrated)
                            .await?
                    {
                        materialized += 1;
                    }
                    migrated
                }
            };
            manager
                .reindex_document(
                    datastore,
                    systemstore,
                    doc_short_id,
                    &doc,
                    collection.schema(),
                    &original_keys,
                )
                .await?;
        }
        Ok(Walked {
            materialized,
            last,
            exhausted: false,
        })
    }
}

struct Walked {
    materialized: usize,
    last: u64,
    exhausted: bool,
}

/// Removes the entries of the indexes in `manager`, in index ID order, up to
/// `budget` keys, and moves `stage` to the walk once none is left. An index
/// not in `deferred` loses its position records and log too, which a start
/// that kept it deferred left.
async fn clear(
    manager: &IndexManager,
    short_id: u32,
    deferred: &[u32],
    datastore: &NamespaceView,
    stage: &mut Stage,
    budget: &mut usize,
) -> Result<()> {
    let mut indexes = manager.get_indexes();
    indexes.sort_by_key(|index| index.id);
    while let Stage::Clear { next_index, after } = stage {
        let Some(index) = indexes
            .iter()
            .find(|index| u64::from(index.id) >= *next_index)
        else {
            *stage = Stage::Walk {
                fence: None,
                last: 0,
            };
            break;
        };
        if *budget == 0 {
            break;
        }
        let id = u64::from(index.id);
        let from = if id == *next_index {
            after.take()
        } else {
            None
        };
        let limit = *budget;
        let past = from
            .as_deref()
            .is_some_and(|key| crate::index::deferred::past_entries(short_id, index.id, key));
        let (mut used, mut last, mut done) = (0, None, true);
        if !past {
            let (removed, at) = manager
                .get_index(&index.name)
                .ok_or_else(|| Error::Other(format!("index '{}' not found", index.name)))?
                .remove_page(&mut datastore.clone(), from.as_deref(), limit)
                .await?;
            (used, last, done) = (removed.min(limit), at, removed < limit);
        }
        if done && !deferred.contains(&index.id) {
            let left = limit - used;
            let (removed, at) = crate::index::deferred::remove_page(
                datastore,
                short_id,
                index.id,
                from.as_deref().filter(|_| past),
                left,
                None,
            )
            .await?;
            used += removed.min(left);
            done = removed < left;
            last = at.or(last);
        }
        if done
            && index
                .vector()
                .is_some_and(|vector| vector.algorithm == schema::VectorAlgorithm::DiskAnn)
        {
            // Seed as soon as this index is clear, not after every index is:
            // a writer that reaches it meanwhile would otherwise take the
            // legacy tracked initialization path and conflict over the counter.
            // A writer can also restore a node behind the clear cursor, so the
            // count is reconciled from the surviving nodes rather than seeded
            // as zero.
            let mut datastore = datastore.clone();
            crate::index::vector::index::seed_untrained_live_from_nodes(
                &mut datastore,
                short_id,
                index.id,
            )
            .await
            .map_err(Error::Storage)?;
        }
        *budget -= used;
        *stage = if done {
            Stage::Clear {
                next_index: id + 1,
                after: None,
            }
        } else {
            Stage::Clear {
                next_index: id,
                after: last,
            }
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::Collection;
    use crate::index::vector::engine::diskann::codec;
    use crate::index::vector::store::{KvNodeStore, Node, NodeId, VectorNodeStore};
    use datastore::BasicTxn;
    use storage::RegolithStore;

    const SHORT_ID: u32 = 7;
    const SDL: &str = r#"type Notes {
        embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 4, diskann: {m: 2}})
    }"#;

    fn manager_and_index() -> (IndexManager, u32) {
        let mut schema = query::parse_sdl(SDL).unwrap().remove(0);
        schema.root_id = SHORT_ID;
        let index_id = schema.indexes[0].id;
        let collection = Collection::new(schema.clone(), crdt::Crdts::default());
        let manager =
            IndexManager::from_indexes(SHORT_ID, &schema, &schema.indexes, collection.crdts())
                .unwrap()
                .over_collection(&collection);
        (manager, index_id)
    }

    async fn seed_nodes(
        store: &RegolithStore,
        index_id: u32,
        ids: impl IntoIterator<Item = NodeId>,
    ) {
        let txn = BasicTxn::new(store, 0, false).await.unwrap();
        {
            let mut datastore = txn.datastore();
            let mut kv = KvNodeStore::new(&mut datastore, SHORT_ID, index_id, 0);
            for id in ids {
                kv.put_node(Node::new(id, vec![1.0; 4], 0)).await.unwrap();
            }
        }
        txn.commit().await.unwrap();
    }

    async fn read_counter(store: &RegolithStore, index_id: u32) -> Option<i64> {
        let txn = BasicTxn::new(store, 0, true).await.unwrap();
        let mut datastore = txn.datastore();
        let kv = KvNodeStore::new(&mut datastore, SHORT_ID, index_id, 0);
        let stored = kv
            .get_aux(codec::UNTRAINED_LIVE, b"")
            .await
            .unwrap()
            .map(|bytes| codec::decode_untrained_live(&bytes).unwrap());
        drop(kv);
        drop(datastore);
        txn.discard().unwrap();
        stored
    }

    #[test]
    fn reindex_clear_seeds_the_surviving_node_count() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let (manager, index_id) = manager_and_index();
            seed_nodes(&store, index_id, [NodeId(1), NodeId(2)]).await;

            let mut stage = Stage::Clear {
                next_index: 0,
                after: None,
            };
            let mut budget = 1;
            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let datastore = txn.datastore();
                clear(&manager, SHORT_ID, &[], &datastore, &mut stage, &mut budget)
                    .await
                    .unwrap();
            }
            assert_eq!(budget, 0);
            assert!(
                matches!(stage, Stage::Clear { .. }),
                "one key page leaves the clear unfinished"
            );
            txn.commit().await.unwrap();
            assert_eq!(
                read_counter(&store, index_id).await,
                None,
                "no counter is seeded before the final page"
            );

            // A writer restores the node the first page removed behind its cursor.
            seed_nodes(&store, index_id, [NodeId(1)]).await;

            let mut budget = 16;
            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let datastore = txn.datastore();
                clear(&manager, SHORT_ID, &[], &datastore, &mut stage, &mut budget)
                    .await
                    .unwrap();
            }
            assert!(matches!(stage, Stage::Walk { .. }));
            txn.commit().await.unwrap();
            assert_eq!(
                read_counter(&store, index_id).await,
                Some(1),
                "the clear seed must count the node restored behind the cursor"
            );
        })
        .unwrap();
    }

    #[test]
    fn reindex_clear_seed_conflicts_with_a_node_restored_after_its_scan() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let (manager, index_id) = manager_and_index();
            seed_nodes(&store, index_id, [NodeId(1), NodeId(2)]).await;

            let mut stage = Stage::Clear {
                next_index: 0,
                after: None,
            };
            let mut budget = 16;
            let mut txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let datastore = txn.datastore();
                clear(&manager, SHORT_ID, &[], &datastore, &mut stage, &mut budget)
                    .await
                    .unwrap();
            }
            assert!(matches!(stage, Stage::Walk { .. }));

            let rival = store.clone();
            txn.before_commit(Box::new(move || {
                let outcome = std::thread::spawn(move || -> std::result::Result<(), String> {
                    workers::block_on(async move {
                        let txn = BasicTxn::new(&rival, 0, false)
                            .await
                            .map_err(|error| error.to_string())?;
                        {
                            let mut datastore = txn.datastore();
                            let mut kv = KvNodeStore::new(&mut datastore, SHORT_ID, index_id, 0);
                            kv.put_node(Node::new(NodeId(9), vec![1.0; 4], 0))
                                .await
                                .map_err(|error| error.to_string())?;
                        }
                        txn.commit().await.map_err(|error| error.to_string())
                    })
                    .map_err(|error| error.to_string())?
                })
                .join()
                .map_err(|_| storage::corekv::Error::Other("rival writer panicked".into()))?;
                outcome.map_err(storage::corekv::Error::Other)
            }));

            let error = txn.commit().await.unwrap_err();
            match error {
                datastore::Error::Storage(storage::corekv::Error::TxnConflictDetails(conflict)) => {
                    assert_eq!(
                        conflict.access,
                        regolith::Access::ScannedRange,
                        "the validated node scan must conflict with the rival put"
                    );
                }
                other => panic!("expected the validated seed scan to conflict, got {other:?}"),
            }
            assert_eq!(
                read_counter(&store, index_id).await,
                None,
                "the conflicting clear page must not have written its stale seed"
            );
        })
        .unwrap();
    }

    #[test]
    fn reindex_clear_exact_page_budget_seeds_zero_on_the_next_page() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let (manager, index_id) = manager_and_index();

            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let mut datastore = txn.datastore();
                let mut kv = KvNodeStore::new(&mut datastore, SHORT_ID, index_id, 0);
                for id in 1..=255 {
                    kv.put_node(Node::new(NodeId(id), vec![1.0; 4], 0))
                        .await
                        .unwrap();
                }
                kv.put_aux(
                    codec::UNTRAINED_LIVE,
                    b"",
                    &codec::encode_untrained_live(255),
                )
                .await
                .unwrap();
            }
            txn.commit().await.unwrap();

            let mut stage = Stage::Clear {
                next_index: 0,
                after: None,
            };
            let mut budget = 256;
            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let datastore = txn.datastore();
                clear(&manager, SHORT_ID, &[], &datastore, &mut stage, &mut budget)
                    .await
                    .unwrap();
            }
            assert_eq!(budget, 0);
            assert!(
                matches!(&stage, Stage::Clear { next_index, after: Some(_) } if *next_index == u64::from(index_id)),
                "an exact-budget page leaves the cursor after the removed counter, got {stage:?}"
            );
            txn.commit().await.unwrap();
            assert_eq!(
                read_counter(&store, index_id).await,
                None,
                "an exact-budget page removes the counter and does not seed yet"
            );

            let mut budget = 256;
            let txn = BasicTxn::new(&store, 0, false).await.unwrap();
            {
                let datastore = txn.datastore();
                clear(&manager, SHORT_ID, &[], &datastore, &mut stage, &mut budget)
                    .await
                    .unwrap();
            }
            assert!(matches!(stage, Stage::Walk { .. }));
            txn.commit().await.unwrap();
            assert_eq!(
                read_counter(&store, index_id).await,
                Some(0),
                "the next page finishes the clear and seeds zero"
            );
        })
        .unwrap();
    }
}
