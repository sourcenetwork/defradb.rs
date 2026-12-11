//! Migration context loading and document migration logic.

use rapidhash::{HashMapExt, RapidHashMap};
use std::sync::Arc;

use document::Document;
use lens::{build_targeted_history, CollectionHistoryLink, Lens, LensDoc, TargetedHistoryLink};
use storage::corekv::Store;
use tracing::{debug, trace, warn};

use crate::collection::Collection;
use crate::definition::loader::get_collections_by_collection_id;
use crate::definition::migration::helpers::lens_doc_to_document;

use super::LensedAutoCommitFetcher;

pub struct MigrationOutcome {
    pub document: Document,
    pub source_document: Option<Document>,
}

impl<S> LensedAutoCommitFetcher<S>
where
    S: Store,
{
    /// Check whether `collection` has any lens migrations registered in the
    /// given snapshot's `systemstore`, which `schema_version` names. Fails
    /// closed (propagates errors) and inspects the exact same snapshot as the
    /// caller's transaction.
    ///
    /// Cached per committed schema version: every catalog write advances that
    /// version in its own transaction, so one version names one immutable
    /// collection view, and a value read at a different version is never
    /// served. `None` (a scope that made catalog writes of its own) reads the
    /// version index directly.
    pub(super) async fn has_migrations_in_systemstore(
        &self,
        systemstore: &datastore::NamespaceView,
        collection: &Collection,
        schema_version: Option<u64>,
    ) -> query::error::Result<bool> {
        let cache_key = format!(
            "{}:{}",
            collection.schema().collection_id,
            collection.schema().version_id
        );
        if let Some(version) = schema_version {
            if let Some(cached) = self.migrations_present.get(version, &cache_key) {
                return Ok(*cached);
            }
        }
        // Every version in the snapshot is scanned, not just the target: a root
        // version can be the target of an inverse lens, which lives on the newer
        // version's `previous_version` link. Keying on the target's own
        // `previous_version` would skip that transform and read the stored bytes.
        let versions = crate::definition::loader::get_collections_by_collection_id_known(
            systemstore,
            &collection.schema().collection_id,
            Some(collection),
        )
        .await
        .map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to load collection versions: {}",
                e
            ))
        })?;
        let has_migrations = versions.iter().any(|version| {
            version
                .previous_version
                .as_ref()
                .is_some_and(|prev| prev.transform.is_some())
        });
        if let Some(version) = schema_version {
            self.migrations_present
                .publish(version, &cache_key, &Arc::new(has_migrations));
        }
        Ok(has_migrations)
    }

    /// Load migration context for a collection, using cache when available.
    ///
    /// Results are cached per collection, target version, and committed
    /// migration-graph generation. Errors reading storage or building a
    /// non-empty collection's history are propagated and never cached.
    pub(super) async fn load_migration_context(
        &self,
        collection: &Collection,
    ) -> query::error::Result<(u64, bool, Option<RapidHashMap<String, TargetedHistoryLink>>)> {
        let collection_id = collection.schema().collection_id.clone();
        let target_version_id = &collection.schema().version_id;

        let cache_key = format!("{}:{}", collection_id, target_version_id);
        loop {
            let generation = self.db.migration_generation();
            if let Some(context) = self.migration_cache.get(generation, &cache_key) {
                return Ok((generation, context.0, context.1.clone()));
            }

            let (has_migrations, history) = self.load_migration_state(collection).await?;

            let context = Arc::new((has_migrations, if has_migrations { history } else { None }));

            // A migration may have committed while history was being loaded.
            // Never publish a context under the wrong generation.
            if self.db.migration_generation() != generation {
                continue;
            }
            if !self
                .migration_cache
                .publish(generation, &cache_key, &context)
            {
                continue;
            }

            return Ok((generation, context.0, context.1.clone()));
        }
    }

    async fn load_migration_state(
        &self,
        collection: &Collection,
    ) -> query::error::Result<(bool, Option<RapidHashMap<String, TargetedHistoryLink>>)> {
        let collection_id = &collection.schema().collection_id;
        let target_version_id = &collection.schema().version_id;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to create transaction for history lookup: {}",
                e
            ))
        })?;
        let systemstore = match txn.systemstore() {
            Ok(store) => store,
            Err(e) => {
                let _ = txn.discard();
                return Err(query::error::QueryError::execution(format!(
                    "failed to get systemstore: {}",
                    e
                )));
            }
        };

        let versions_res = crate::definition::loader::get_collections_by_collection_id_known(
            &systemstore,
            collection_id,
            Some(collection),
        )
        .await;
        drop(systemstore);
        let _ = txn.discard();

        let versions = versions_res.map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to load collection versions: {}",
                e
            ))
        })?;

        if versions.is_empty() {
            return Ok((false, None));
        }

        let has_migrations = versions.iter().any(|version| {
            version
                .previous_version
                .as_ref()
                .is_some_and(|prev| prev.transform.is_some())
        });
        let history =
            Self::build_collection_history(&versions, target_version_id).ok_or_else(|| {
                query::error::QueryError::execution(format!(
                    "failed to build migration history for collection {}",
                    collection_id
                ))
            })?;
        Ok((has_migrations, Some(history)))
    }

    /// Check if a document needs migration.
    pub(super) fn doc_needs_migration(
        doc: &Document,
        target_version_id: &str,
        has_migrations: bool,
    ) -> bool {
        if !has_migrations {
            return false;
        }
        doc.needs_migration(target_version_id)
    }

    /// Convert a Document to a LensDoc.
    pub fn doc_to_lens_doc(doc: &Document) -> Option<LensDoc> {
        let map = doc.to_map().ok()?;
        let mut lens_doc = LensDoc::new();
        for (key, value) in map {
            lens_doc.insert(key, value);
        }
        Some(lens_doc)
    }

    /// Build collection history from versions.
    pub(super) fn build_collection_history(
        versions: &[schema::CollectionVersion],
        target_version_id: &str,
    ) -> Option<RapidHashMap<String, TargetedHistoryLink>> {
        debug!(
            version_count = versions.len(),
            target_version_id = %target_version_id,
            "Building collection history"
        );

        if versions.is_empty() {
            warn!("No versions provided, cannot build history");
            return None;
        }

        let mut full_history: RapidHashMap<String, CollectionHistoryLink> = RapidHashMap::new();
        for version in versions {
            let mut link = CollectionHistoryLink::new(&version.version_id, &version.collection_id);
            if let Some(ref prev) = version.previous_version {
                debug!(
                    version_id = %version.version_id,
                    previous_source_collection_id = %prev.source_collection_id,
                    transform = ?prev.transform,
                    "Version has previous_version"
                );
                link = link.with_previous(&prev.source_collection_id);
                if let Some(ref transform_id) = prev.transform {
                    link = link.with_transform(transform_id);
                }
            } else {
                debug!(
                    version_id = %version.version_id,
                    "Version has no previous_version (root version)"
                );
            }
            full_history.insert(version.version_id.clone(), link);
        }

        debug!(
            full_history_size = full_history.len(),
            "Built initial history graph"
        );

        let reverse_links: Vec<(String, String)> = full_history
            .values()
            .flat_map(|link| {
                link.previous
                    .iter()
                    .map(|prev_id| (prev_id.clone(), link.version_id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();

        debug!(
            reverse_links_count = reverse_links.len(),
            "Building reverse links"
        );

        for (parent_id, child_id) in &reverse_links {
            debug!(
                parent_id = %parent_id,
                child_id = %child_id,
                "Adding next link"
            );
            if let Some(parent_link) = full_history.get_mut(parent_id) {
                if !parent_link.next.contains(child_id) {
                    parent_link.next.push(child_id.clone());
                }
            } else {
                warn!(
                    parent_id = %parent_id,
                    "Parent version not found in history when adding next link"
                );
            }
        }

        for (vid, link) in &full_history {
            debug!(
                version_id = %vid,
                transform = ?link.transform,
                previous = ?link.previous,
                next = ?link.next,
                "Full history link"
            );
        }

        let result = build_targeted_history(&full_history, target_version_id);

        if result.is_none() {
            warn!(
                target_version_id = %target_version_id,
                "build_targeted_history returned None"
            );
        } else {
            debug!(
                target_version_id = %target_version_id,
                targeted_history_size = result.as_ref().map_or(0, |h| h.len()),
                "Successfully built targeted history"
            );
        }

        result
    }

    /// Load collection history from database.
    pub(super) async fn load_collection_history(
        &self,
        collection: &Collection,
    ) -> query::error::Result<RapidHashMap<String, TargetedHistoryLink>> {
        let collection_id = &collection.schema().collection_id;
        let target_version_id = &collection.schema().version_id;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!(
                "failed to create transaction for history lookup: {}",
                e
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get systemstore: {}", e))
        })?;

        let versions = get_collections_by_collection_id(&systemstore, collection_id)
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!(
                    "failed to load collection versions: {}",
                    e
                ))
            })?;

        let _ = txn.discard();

        Self::build_collection_history(&versions, target_version_id).ok_or_else(|| {
            query::error::QueryError::execution(format!(
                "failed to build migration history for collection {}",
                collection_id
            ))
        })
    }

    /// Process a document, applying migration if needed.
    pub async fn process_document(
        &self,
        doc: Document,
        collection: &Collection,
        has_migrations: bool,
        preloaded_history: &Option<RapidHashMap<String, TargetedHistoryLink>>,
    ) -> crate::Result<MigrationOutcome> {
        self.process_document_query(doc, collection, has_migrations, preloaded_history)
            .await
            .map_err(crate::Error::QueryBoundary)
    }

    pub(crate) async fn process_document_query(
        &self,
        doc: Document,
        collection: &Collection,
        has_migrations: bool,
        preloaded_history: &Option<RapidHashMap<String, TargetedHistoryLink>>,
    ) -> query::error::Result<MigrationOutcome> {
        let target_version_id = &collection.schema().version_id;

        if !Self::doc_needs_migration(&doc, target_version_id, has_migrations) {
            trace!(
                doc_id = ?doc.id(),
                doc_version = ?doc.collection_version_id(),
                target_version = %target_version_id,
                "Document does not need migration, returning as-is"
            );
            let document = crate::read::lensed::functions::apply_function_fields(
                doc,
                collection.schema(),
                self.db.lens_store(),
                &self.function_fields,
            )
            .await?;
            return Ok(MigrationOutcome {
                document,
                source_document: None,
            });
        }

        let doc_version = doc.collection_version_id().unwrap_or("unknown").to_string();
        let doc_id_str = doc.id().map(|id| id.to_string()).unwrap_or_default();
        debug!(
            doc_id = %doc_id_str,
            from_version = %doc_version,
            to_version = %target_version_id,
            "Document needs migration - starting lens pipeline"
        );

        let history = match preloaded_history {
            Some(h) => h.clone(),
            None => self.load_collection_history(collection).await?,
        };

        if !history.contains_key(&doc_version) {
            debug!(
                doc_id = %doc_id_str,
                doc_version = %doc_version,
                target_version = %target_version_id,
                "Document version is unknown locally; returning it unchanged"
            );
            let document = crate::read::lensed::functions::apply_function_fields(
                doc,
                collection.schema(),
                self.db.lens_store(),
                &self.function_fields,
            )
            .await?;
            return Ok(MigrationOutcome {
                document,
                source_document: None,
            });
        }

        let original_lens_doc = Self::doc_to_lens_doc(&doc).ok_or_else(|| {
            query::error::QueryError::execution(format!(
                "failed to convert document {} to LensDoc for migration",
                doc_id_str
            ))
        })?;

        let lens_store = self.db.lens_store().clone();
        let mut lens = Lens::new(lens_store, target_version_id, history);

        lens.put(&doc_version, original_lens_doc.clone())
            .await
            .map_err(|e| {
                query::error::QueryError::execution(format!(
                    "failed to put document {} into lens pipeline: {}",
                    doc_id_str, e
                ))
            })?;

        let migrated_lens_doc = match lens.next().await {
            Some(Ok(migrated)) => migrated,
            Some(Err(e)) => {
                return Err(query::error::QueryError::execution(format!(
                    "lens migration failed for document {}: {}",
                    doc_id_str, e
                )));
            }
            None => {
                return Err(query::error::QueryError::execution(format!(
                    "lens pipeline produced no output for document {}",
                    doc_id_str
                )));
            }
        };

        debug!(
            doc_id = ?doc.id(),
            from_version = %doc_version,
            to_version = %target_version_id,
            "Document migration completed"
        );

        let migrated_doc = lens_doc_to_document(migrated_lens_doc, &doc, collection);
        let document = crate::read::lensed::functions::apply_function_fields(
            migrated_doc,
            collection.schema(),
            self.db.lens_store(),
            &self.function_fields,
        )
        .await?;
        Ok(MigrationOutcome {
            document,
            source_document: Some(doc),
        })
    }
}
