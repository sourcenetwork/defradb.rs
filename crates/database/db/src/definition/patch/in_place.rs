use super::*;

impl crate::database::DB {
    /// Write a patch that keeps its collection's version: an `IsActive`-only
    /// change, a lens link (`PreviousVersion` only), or a
    /// metadata-only change. Returns `false` when the patch needs a new
    /// version instead.
    ///
    /// Its reads and writes run in `txn`, which the caller commits.
    pub(crate) async fn update_version_in_place(
        &self,
        txn: &mut DbTxn,
        patched: &PendingPatch,
    ) -> Result<bool> {
        let PendingPatch {
            old_schema,
            new_schema,
            is_active_explicitly_set,
            ..
        } = patched;
        let is_active_explicitly_set = *is_active_explicitly_set;
        let mut new_schema = new_schema.clone();
        let old_version_id = &old_schema.version_id;
        let actual_name = {
            let systemstore = txn.systemstore()?;
            crate::collection::ops::registered_name_for_collection(
                &systemstore,
                &old_schema.collection_id,
            )
            .await?
            .unwrap_or_else(|| old_schema.name.clone())
        };
        let actual_name = actual_name.as_str();
        let same_shape =
            new_schema.fields == old_schema.fields && new_schema.name == old_schema.name;

        let is_isactive_only_change = is_active_explicitly_set && same_shape;
        let is_transform_only_change = !is_active_explicitly_set
            && same_shape
            && new_schema.is_active == old_schema.is_active
            && new_schema.previous_version != old_schema.previous_version;
        let is_metadata_only_change = !is_active_explicitly_set
            && !is_transform_only_change
            && same_shape
            && new_schema.is_active == old_schema.is_active
            && new_schema.query == old_schema.query
            && new_schema.previous_version == old_schema.previous_version;
        let keeps_policy = new_schema.policy == old_schema.policy
            && new_schema.policy_cid == old_schema.policy_cid;

        if !keeps_policy
            || !(is_isactive_only_change || is_transform_only_change || is_metadata_only_change)
        {
            return Ok(false);
        }

        new_schema.version_id = old_version_id.clone();

        if !new_schema.is_active && old_schema.is_active {
            self.ensure_collection_empty(txn, old_schema).await?;
        }

        let name_key = CollectionNameKey::new(actual_name);
        {
            let systemstore = txn.systemstore()?;
            let replaces_on_demand = !old_schema.is_active
                && new_schema.is_active
                && crate::view::activation::serves_on_demand(&systemstore, actual_name).await?;
            let key = CollectionKey::new(old_version_id);
            let data = serde_json::to_vec(&new_schema).map_err(|e| {
                Error::collection_schema_json(
                    format!("failed to serialize updated schema version '{old_version_id}'"),
                    e,
                )
            })?;
            systemstore.set(&key.bytes(), &data).await?;
            // The collection's name belongs to its active version: only this
            // version's own activation or deactivation moves it. An inactive
            // version that stays inactive leaves it with the active one.
            if new_schema.is_active {
                systemstore
                    .set(&name_key.bytes(), old_version_id.as_bytes())
                    .await?;
            } else if old_schema.is_active {
                systemstore.delete(&name_key.bytes()).await?;
            }
            if !old_schema.is_active && new_schema.is_active {
                crate::database::action::retire_active_refresh(
                    &systemstore,
                    &old_schema.collection_id,
                )
                .await?;
            } else if !new_schema.is_active
                || old_schema.query != new_schema.query
                || crate::is_refreshable_view(old_schema) != crate::is_refreshable_view(&new_schema)
            {
                crate::database::action::retire_view_refresh(&systemstore, old_schema).await?;
            }
            if new_schema.is_active && !old_schema.is_active {
                self.activate_view_generation(txn, &new_schema, replaces_on_demand)
                    .await?;
            }
            // An `OnDemand` view patched to a stored mode goes on running
            // live until its build completes.
            if new_schema.is_active
                && old_schema.is_active
                && new_schema.query.is_some()
                && !old_schema.view_storage.is_stored()
                && new_schema.view_storage.is_stored()
            {
                views::generation::run_live_until_built(&txn.headstore()?, new_schema.root_id)
                    .await?;
            }
            // The active version patched to `OnDemand` runs live at once: a
            // running build is abandoned and the truncated mark cleared
            // (`defra.view.settings.storage.change`). An inactive version's
            // value only waits for its activation.
            if new_schema.is_active
                && new_schema.query.is_some()
                && old_schema.view_storage.is_stored()
                && !new_schema.view_storage.is_stored()
            {
                views::generation::abandon_build(
                    &txn.headstore()?,
                    &txn.datastore()?,
                    new_schema.root_id,
                    true,
                )
                .await?;
            }
            // Between the two stored variants only the view-level tree
            // changes: kept and edited, or built per pull.
            if new_schema.is_active
                && new_schema.query.is_some()
                && old_schema.view_storage.is_stored()
                && new_schema.view_storage.is_stored()
                && old_schema.view_storage != new_schema.view_storage
            {
                views::tree::change_storage(
                    &txn.headstore()?,
                    &txn.datastore()?,
                    new_schema.root_id,
                    &new_schema.version_id,
                    new_schema.view_storage,
                )
                .await?;
            }
        }
        let has_transform = |schema: &CollectionVersion| {
            schema
                .previous_version
                .as_ref()
                .and_then(|previous| previous.transform.as_ref())
                .is_some()
        };
        // An inactive version's transform can still lie on the active
        // version's history, so its removal owes a reindex whatever the
        // patched version's activity; the settlement rebuilds only while the
        // active version has indexes and its history passes through here.
        if has_transform(old_schema) && !has_transform(&new_schema) {
            crate::definition::migration::owe_reindex(
                &txn.systemstore()?,
                &self.collections,
                new_schema.collection_id.as_str(),
                Some(old_version_id),
            )
            .await?;
        }
        // An activation or a changed transform changes how stored documents
        // migrate to the active version, which no write notes.
        let transform_changed = new_schema.previous_version != old_schema.previous_version;
        if (is_isactive_only_change && new_schema.is_active) || transform_changed {
            crate::sync_query::restart_backfills(
                &txn.systemstore()?,
                &txn.datastore()?,
                old_schema.resolved_root_id(),
                Some(&self.owed.requests),
            )
            .await?;
        }
        let lens_collection = has_transform(&new_schema).then(|| new_schema.collection_id.clone());
        if new_schema.is_active || old_schema.is_active {
            let cached_collection = match new_schema.is_active {
                true => Some(
                    Collection::load_index_actions(new_schema.clone(), &txn.systemstore()?).await?,
                ),
                false => None,
            };
            if txn.is_explicit() {
                match &cached_collection {
                    Some(collection) => txn.cache_collection_named(actual_name, collection.clone()),
                    None => txn.forget_collection(actual_name, &new_schema.collection_id),
                }
            }
            let collections = std::sync::Arc::clone(&self.collections);
            let registered_name = actual_name.to_owned();
            let switches = std::sync::Arc::clone(&self.view_switches);
            let deactivated = (!new_schema.is_active).then(|| new_schema.clone());
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                collections.rcu(|old| {
                    let mut cache = old.clone();
                    match &cached_collection {
                        Some(collection) => cache.put_named(
                            &registered_name,
                            collection.with_current_index_actions(
                                old.by_id(collection.collection_id()),
                                &[],
                            ),
                        ),
                        None => {
                            cache.remove_id(&new_schema.collection_id);
                        }
                    }
                    cache
                });
                if let Some(deactivated) = &deactivated {
                    switches.end_latest(deactivated, views::AbandonReason::Deactivated);
                }
            })))?;
        }
        if let Some(collection_id) = lens_collection {
            // The cached version may be another one: a transform anywhere in
            // the history puts a lens in it.
            let collections = std::sync::Arc::clone(&self.collections);
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                collections.rcu(|old| {
                    let mut cache = old.clone();
                    cache.note_lens(&collection_id);
                    cache
                });
            })))?;
        }

        tracing::info!(
            collection = %actual_name,
            version = %old_version_id,
            is_active = new_schema.is_active,
            "Updated collection version in place"
        );
        Ok(true)
    }
}
