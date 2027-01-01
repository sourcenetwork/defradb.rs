//! Schema patching operations for DefraDB.
//!
//! A patch is a JSON Patch (RFC 6902) document over every collection version,
//! held as a map keyed by version ID. Its paths start with the collection they
//! change (`/Users/Fields/-`), by name or version ID. One patch may change
//! several collections. The whole patch has its GQL values and names replaced
//! with stored ones, is applied in one go, and the resulting versions are
//! validated together before each changed collection is stored.

mod added;
pub(crate) mod embedding_switch;
mod in_place;
mod outcome;
mod patch_slop;
mod store;
mod substitute_slop;
mod validate;
mod version;

#[cfg(test)]
#[path = "../../../tests/definition/patch_publication.rs"]
mod patch_publication;

use self::store::VersionWriteOptions;
use crate::collection::Collection;
use crate::error::{Error, Result};
use crate::txn::DbTxn;
pub(crate) use outcome::{forget_cached_collections, Patched};
use query::{error::QueryError, prepared::PreparedInputMemo};
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{CollectionSource, CollectionVersion};
use serde_json::Value;
use std::sync::Arc;
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey, CollectionVersionKey};
use tracing::instrument;
pub(crate) use validate::operations as validate_operations;

/// A collection version the patch changes.
pub(crate) struct PendingPatch {
    old_schema: CollectionVersion,
    new_schema: CollectionVersion,
    /// The patch writes `IsActive`.
    is_active_explicitly_set: bool,
    /// The patch adds `Policy`; a replace from no policy is still a mutation.
    policy_bound: bool,
}

impl crate::database::DB {
    /// Only IDs whose last old version was deleted start a new lifetime.
    /// Their old relations have already been cleared in this transaction.
    pub(crate) async fn record_replacement_owners(
        &self,
        txn: &DbTxn,
        context: &defra_core::RequestContext,
        replacement_ids: &[String],
    ) -> Result<()> {
        let Some(creator) = crate::access::nac::acting_did(context) else {
            return Ok(());
        };
        if creator.is_wildcard() || self.node_did().as_ref() == Some(&creator) {
            return Ok(());
        }
        self.record_collection_owners_in_txn(txn.acpstore()?, replacement_ids, &creator)
            .await
    }
}

impl crate::database::DB {
    /// Apply a JSON Patch to one or more collection schemas.
    ///
    /// The patch works on a map of every collection version keyed by version
    /// ID; each operation's first path segment names the collection it
    /// changes, by name or version ID. The patch has its GQL values, collection
    /// names and field names replaced with stored values.
    ///
    /// # Arguments
    ///
    /// * `context` - The core params shared by most Defra functions
    /// * `patch` - JSON array of patch operations
    /// * `migration` - Optional Lens migration to apply to documents transiting between the
    ///    old and new versions of each collection the patch versions
    ///
    /// # Errors
    ///
    /// - `InvalidPatch` or `InvalidSchemaPatch` if the patch is invalid, and no
    ///   collection is changed
    /// - `Schema` if a resulting schema is invalid
    #[instrument(skip(self, context, patch, migration), name = "db.patch_collection", fields(collection = tracing::field::Empty))]
    pub async fn patch_collection(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> Result<()> {
        let raw = match validate::operations(patch) {
            Ok(raw) => raw,
            Err(error) => {
                self.check_node_access_as(context, acp::nac::NodePermission::CollectionPatch)
                    .await?;
                return Err(error);
            }
        };
        let inputs = PreparedInputMemo::default();
        let mut roots = 0..0;
        loop {
            let db = Arc::clone(self);
            let context_for_attempt = context.clone();
            let raw_for_attempt = raw.clone();
            let migration_for_attempt = migration.clone();
            let inputs_for_attempt = inputs.clone();
            let roots_for_attempt = roots.clone();
            match self
                .transact_db_mut(move |txn| {
                    let (db, context, raw, migration, inputs) = (
                        Arc::clone(&db),
                        context_for_attempt.clone(),
                        raw_for_attempt.clone(),
                        migration_for_attempt.clone(),
                        inputs_for_attempt.clone(),
                    );
                    let roots = roots_for_attempt.clone();
                    Box::pin(async move {
                        // Each attempt registers its lenses afresh, so a
                        // retried attempt leaves no lens of the one before.
                        let lens_store = Arc::new(crate::txn::lenses::TxnLensStore::new(
                            db.lens_store().clone(),
                        ));
                        db.patch_collection_with_txn(
                            txn,
                            &context,
                            &raw,
                            migration,
                            lens_store,
                            Some((&inputs, roots)),
                        )
                        .await
                    })
                })
                .await
            {
                // A switch's vectors are fetched outside the transaction,
                // and the patch runs again once they are local.
                Err(Error::Query(QueryError::NeedsInput(request))) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(self, context, wave)
                        })
                        .await?;
                }
                Err(Error::NeedsCollectionRoots(count)) => {
                    roots = self.reserve_collection_roots(count).await?;
                }
                Err(error) => return Err(error),
                Ok(patched) => {
                    self.after_patch(patched, None).await;
                    self.build_owed_views().await;
                    return Ok(());
                }
            }
        }
    }

    /// [`Self::patch_collection`]'s reads and writes, in `txn`, for the
    /// already validated operations `raw`, made as `context`. Checks
    /// `patch-collection` on every collection the patch touches inside `txn`
    /// before applying or writing anything. The caller commits `txn`, and then
    /// passes the result to [`Self::after_patch`]. A migration's lens is
    /// registered in `lens_store`, so `txn` sees it.
    pub(crate) async fn patch_collection_with_txn(
        &self,
        txn: &mut DbTxn,
        context: &defra_core::RequestContext,
        raw: &[Value],
        migration: Option<lens::LensConfig>,
        lens_store: std::sync::Arc<dyn lens::TransformStore>,
        inputs: Option<(&PreparedInputMemo, std::ops::Range<u64>)>,
    ) -> Result<Patched> {
        let old_versions = self.get_all_collection_versions_with_txn(txn).await?;
        let versions: RapidHashMap<String, CollectionVersion> = old_versions
            .iter()
            .map(|version| (version.version_id.clone(), version.clone()))
            .collect();
        let known_collection_ids: RapidHashSet<&str> = old_versions
            .iter()
            .filter(|v| !v.is_placeholder && !v.collection_id.is_empty())
            .map(|v| v.collection_id.as_str())
            .collect();
        // Each operation is substituted, authorized, checked and applied
        // against the versions the operations before it left, so it can name a
        // field or collection an earlier operation added.
        let mut patched = versions.clone();
        let mut ops = Vec::with_capacity(raw.len());
        let registered_names = {
            let systemstore = txn.systemstore()?;
            crate::collection::ops::registered_collection_names(&systemstore).await?
        };
        let mut checked_collections: RapidHashSet<Option<String>> = RapidHashSet::default();
        if raw.is_empty() {
            self.check_node_access_in_txn(
                context,
                txn.acpstore()?,
                acp::nac::NodePermission::CollectionPatch,
            )
            .await?;
            checked_collections.insert(None);
        }
        for raw_op in raw {
            // Collections resolve by their stored names, which an earlier
            // operation may have moved away; fields by the current state.
            let op = substitute_slop::substitute(
                &with_leading_slashes(raw_op),
                &versions,
                &patched,
                &registered_names,
            )?;
            // Authorize every collection touched by this operation (`path` and
            // `from`, including read-only `test`/`copy`/`move`) before
            // applying or validating it (`defra.acp.nac_collection_scope.batches`).
            // Resolve against the evolving `patched` map so ops referencing a
            // version added by an earlier op in the same patch resolve its
            // collection ID instead of falling back to the node arm.
            for target_cid in patch_op_collection_ids(&op, &patched, &known_collection_ids) {
                if checked_collections.insert(target_cid.clone()) {
                    self.check_collection_or_node_access_in_txn(
                        context,
                        txn.acpstore()?,
                        target_cid.as_deref(),
                        acp::nac::NodePermission::CollectionPatch,
                    )
                    .await?;
                }
            }
            if writes_embedding_defaults(&with_leading_slashes(raw_op)) {
                return Err(Error::InvalidPatch(
                    EMBEDDING_DEFAULTS_IMMUTABLE.to_string(),
                ));
            }
            let (raw_op, op) = (std::slice::from_ref(raw_op), std::slice::from_ref(&op));
            validate::check_operation(&raw_op[0], &op[0], &patched)?;
            patched = patch_slop::apply_patch(&Value::Array(op.to_vec()), &patched)
                .map_err(|e| without_substituted_ids(e, raw_op, op))?;
            ops.push(op[0].clone());
        }

        let explicitly_active = explicitly_activated(&ops);
        let explicitly_bound = explicitly_bound(&ops);
        let mut new_versions = Vec::with_capacity(patched.len());
        let mut changed = Vec::new();
        let mut added = Vec::new();
        for mut new_schema in patched.into_values() {
            let old_schema = versions.get(&new_schema.version_id);
            // root_id is runtime storage metadata, absent from the patched JSON.
            if let Some(old_schema) = old_schema {
                new_schema.root_id = old_schema.root_id;
            }
            match old_schema {
                Some(old_schema) if new_schema != *old_schema => {
                    let old_schema = old_schema.clone();
                    let is_active_explicitly_set =
                        explicitly_active.contains(old_schema.version_id.as_str());
                    // Validation must see the activity that is stored: when the
                    // patch does not write IsActive, a new version keeps its
                    // parent's, so deriving from an inactive branch cannot leave
                    // two versions active at once.
                    if !is_active_explicitly_set {
                        new_schema.is_active = old_schema.is_active;
                    }
                    prepare_changed(&mut new_schema, &old_schema)?;
                    new_versions.push(new_schema.clone());
                    changed.push(PendingPatch {
                        is_active_explicitly_set,
                        policy_bound: explicitly_bound.contains(old_schema.version_id.as_str()),
                        old_schema,
                        new_schema,
                    });
                }
                Some(_) => new_versions.push(new_schema),
                None => {
                    added.push(new_schema.clone());
                    new_versions.push(new_schema);
                }
            }
        }
        let present: RapidHashSet<&str> = new_versions
            .iter()
            .map(|version| version.version_id.as_str())
            .collect();
        let removed: Vec<&CollectionVersion> = old_versions
            .iter()
            .filter(|version| !present.contains(version.version_id.as_str()))
            .collect();

        // Belt-and-suspenders: ensure every changed, removed, or added version's
        // collection was authorized before validation or storage writes.
        for cid in changed
            .iter()
            .map(|p| p.old_schema.collection_id.as_str())
            .chain(removed.iter().map(|v| v.collection_id.as_str()))
            .chain(added.iter().map(|v| v.collection_id.as_str()))
        {
            let target_cid = known_collection_ids.contains(cid).then(|| cid.to_owned());
            if checked_collections.insert(target_cid.clone()) {
                self.check_collection_or_node_access_in_txn(
                    context,
                    txn.acpstore()?,
                    target_cid.as_deref(),
                    acp::nac::NodePermission::CollectionPatch,
                )
                .await?;
            }
        }

        let names: Vec<&str> = changed
            .iter()
            .map(|patched| patched.old_schema.name.as_str())
            .chain(removed.iter().map(|version| version.name.as_str()))
            .collect();
        tracing::Span::current().record("collection", names.join(",").as_str());

        // A whole-collection replace reaches the defaults without naming
        // them, and so does a version the patch adds to a stored collection,
        // which a later `SetActiveCollectionVersion` can make the one writes
        // read.
        let other_defaults = changed.iter().any(|patched| {
            patched.old_schema.vector_embedding_defaults
                != patched.new_schema.vector_embedding_defaults
        }) || added.iter().any(|version| {
            old_versions.iter().any(|old| {
                old.collection_id == version.collection_id
                    && old.vector_embedding_defaults != version.vector_embedding_defaults
            })
        });
        if other_defaults {
            return Err(Error::InvalidPatch(
                EMBEDDING_DEFAULTS_IMMUTABLE.to_string(),
            ));
        }
        if changed.iter().any(|patched| {
            !patched.policy_bound
                && patched.old_schema.policy.is_none()
                && patched.new_schema.policy.is_some()
        }) {
            return Err(Error::InvalidPatch(
                crate::collection::acp::POLICY_IMMUTABLE.to_string(),
            ));
        }
        // Embedding settings are validated as a write resolves them: through
        // each collection's defaults, then this node's. A patch that writes
        // no embedding settings is not refused for a node that no longer
        // completes them: `validate_patch_changes` drops the messages each
        // version whose settings it leaves as stored already carried.
        let reembeds = |patched: &PendingPatch| {
            patched.old_schema.vector_embeddings != patched.new_schema.vector_embeddings
                || patched.old_schema.vector_embedding_defaults
                    != patched.new_schema.vector_embedding_defaults
        };
        let written_old: Vec<CollectionVersion> = changed
            .iter()
            .filter(|patched| reembeds(patched))
            .map(|patched| patched.old_schema.clone())
            .collect();
        let node_defaults = self.options().embedding_defaults();
        let resolve = |versions: &[CollectionVersion]| -> Vec<CollectionVersion> {
            versions
                .iter()
                .map(|version| schema::with_resolved_embeddings(version, &node_defaults))
                .collect()
        };
        schema::definition_validation::validate_patch_changes(
            &resolve(&old_versions),
            &resolve(&new_versions),
            &written_old,
        )
        .map_err(Error::InvalidSchemaPatch)?;
        // What is stored must not change where resolving would hide it. Every
        // stored version is a predecessor the check may need: an added version
        // of a collection the patch leaves alone is compared with that
        // collection's active version, not read as new chunk settings.
        let stored_new: Vec<CollectionVersion> = added
            .iter()
            .cloned()
            .chain(changed.iter().map(|patched| patched.new_schema.clone()))
            .collect();
        schema::definition_validation::validate_stored_embedding_changes(
            &old_versions,
            &stored_new,
        )
        .map_err(|error| Error::InvalidPatch(error.to_string()))?;
        // An older view the patch leaves its query keeps what it has.
        let new_queries: Vec<&CollectionVersion> = changed
            .iter()
            .filter(|patched| patched.new_schema.query != patched.old_schema.query)
            .map(|patched| &patched.new_schema)
            .chain(&added)
            .collect();
        views::check_blob_members_named(&new_queries, &new_versions)?;
        // A patch whose definition holds a name that is not a GraphQL name is
        // refused as the patch it is, whichever name it is.
        for version in changed
            .iter()
            .map(|patched| &patched.new_schema)
            .chain(&added)
        {
            version
                .validate_names()
                .map_err(Error::InvalidSchemaPatch)?;
        }
        for version in &added {
            validate::check_added_ids(txn, version).await?;
            Collection::validate_default_values(version)?;
            validate_index_fields(version)?;
        }
        for patched in &changed {
            if patched.old_schema.is_generated()
                && patched.old_schema.is_active != patched.new_schema.is_active
                && old_versions.iter().any(|version| {
                    version.collection_id == patched.old_schema.collection_id
                        && version.embedding_generation.is_some()
                })
            {
                return Err(Error::InvalidPatch(
                    "the active chunk embedding generation can only change through a chunk embedding switch".into(),
                ));
            }
            self.validate_changed(patched).await?;
        }
        if migration.is_some()
            && changed.iter().any(|p| {
                schema::definition_validation::chunk_embedding_switch(&p.old_schema, &p.new_schema)
            })
        {
            return Err(Error::InvalidPatch(
                "a lens cannot be supplied with a chunk embedding switch".into(),
            ));
        }

        // Removed versions go first and together: the batch may remove a
        // version and the newer versions built on it, is checked as a whole
        // for relations into the collections it removes, and frees the name
        // for a version the patch activates.
        let version_ids = removed
            .iter()
            .map(|version| version.version_id.clone())
            .collect();
        self.delete_selected_versions(txn, context, version_ids, &old_versions, &added)
            .await?;
        // Collections are stored in the order the patch first names them, so
        // generated IDs are deterministic; a deactivated version releases its
        // collection's name before another version of it claims the name.
        let order = first_named(&ops);
        changed.sort_by_key(|patched| {
            let version_id = patched.old_schema.version_id.as_str();
            let position = order.iter().position(|named| *named == version_id);
            (!is_deactivated(patched), position)
        });
        let mut stored = Vec::new();
        for patched in changed {
            if patched.new_schema.is_active {
                crate::sync_query::refuse_filtered_field_change(
                    &txn.systemstore()?,
                    &patched.new_schema,
                )
                .await?;
            }
            if schema::definition_validation::chunk_embedding_switch(
                &patched.old_schema,
                &patched.new_schema,
            ) {
                let Some((inputs, _)) = &inputs else {
                    return Err(Error::InvalidPatch(
                        "a chunk embedding switch cannot run in an explicit transaction".into(),
                    ));
                };
                stored.push(
                    self.switch_chunk_embeddings(txn, context, patched, inputs, lens_store.clone())
                        .await?,
                );
                continue;
            }
            if self.update_version_in_place(txn, &patched).await? {
                continue;
            }
            // Every new version gets the lens, as Go gives it to each one.
            let migration = migration.clone();
            // A new version is active unless the patch says otherwise.
            let activates = patched.new_schema.is_active || !patched.is_active_explicitly_set;
            if activates && !patched.new_schema.is_active {
                crate::sync_query::refuse_filtered_field_change(
                    &txn.systemstore()?,
                    &patched.new_schema,
                )
                .await?;
            }
            let restart = activates.then(|| patched.old_schema.resolved_root_id());
            stored.push(
                self.store_new_version(
                    txn,
                    patched.new_schema,
                    &patched.old_schema,
                    context,
                    VersionWriteOptions {
                        policy_bound: patched.policy_bound,
                        lens_store: lens_store.clone(),
                    },
                    migration,
                )
                .await?,
            );
            if let Some(root_id) = restart {
                crate::sync_query::restart_backfills(
                    &txn.systemstore()?,
                    &txn.datastore()?,
                    root_id,
                    Some(&self.owed.requests),
                )
                .await?;
            }
        }
        // A new version of an existing collection whose IDs name stored
        // blocks is stored as given, as Go does.
        let mut roots = inputs.map(|(_, ids)| crate::collection::CollectionRoots {
            ids,
            count: added.len(),
        });
        for mut version in added {
            // Root IDs are not part of the patch JSON. A collection whose last
            // version was removed needs a fresh root; other versions reuse
            // their collection's persisted mapping.
            version.root_id = self
                .assign_collection_root(&txn.systemstore()?, &version.collection_id, roots.as_mut())
                .await?;
            if removed
                .iter()
                .any(|old| old.collection_id == version.collection_id)
            {
                let forbidden = self.forbidden_collection_ids.clone();
                let id = version.collection_id.clone();
                txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    forbidden.remove(&id);
                })))?;
            }
            self.store_added_version(txn, version).await?;
        }
        Ok(Patched { stored })
    }

    /// The checks on a changed version that need the database, read in `txn`.
    async fn validate_changed(&self, patched: &PendingPatch) -> Result<()> {
        let PendingPatch {
            old_schema,
            new_schema,
            ..
        } = patched;
        if old_schema.embedding_generation != new_schema.embedding_generation {
            return Err(Error::InvalidPatch(
                "embedding generation is assigned by a chunk embedding switch".into(),
            ));
        }
        if old_schema.policy.is_none() && new_schema.policy.is_some() {
            if !old_schema.is_active {
                return Err(Error::InvalidPatch(format!(
                    "adding an access control policy to collection '{}' requires its current version to be active",
                    new_schema.name
                )));
            }
            if !new_schema.is_active {
                return Err(Error::InvalidPatch(format!(
                    "adding an access control policy to collection '{}' cannot create an inactive version, so retained documents are not left unprotected",
                    new_schema.name
                )));
            }
            if let (Some(_), Some(policy)) = (self.dac_policies(), new_schema.policy.as_ref()) {
                self.validate_resource_interface(&policy.id, &policy.resource_name)
                    .await
                    .map_err(|error| {
                        Error::InvalidPatch(format!(
                            "invalid access control policy binding for collection '{}': {error}",
                            new_schema.name
                        ))
                    })?;
            }
        }
        Collection::validate_default_values(new_schema)?;
        validate_index_fields(new_schema)?;
        Ok(())
    }
}

/// Reject indexes that name fields absent from their own collection version.
/// A rename carries its indexes to the new name (`prepare_changed`), so only an
/// index over a dropped field still names a missing one. A vector embedding's
/// fields are checked by `validate_collection_changes`.
fn validate_index_fields(version: &CollectionVersion) -> Result<()> {
    match version.missing_index_fields().into_iter().next() {
        Some(missing) => Err(Error::InvalidPatch(missing)),
        None => Ok(()),
    }
}

/// Complete a changed version the way Go does before validating it: keep its
/// runtime `root_id`, number its new fields, give new scalar fields the
/// default CRDT, store a new relation to its own collection as the `Self`
/// kind, and add the `_<name>ID` field of each new relation.
fn prepare_changed(
    new_schema: &mut CollectionVersion,
    old_schema: &CollectionVersion,
) -> Result<()> {
    new_schema.root_id = old_schema.root_id;
    clear_copied_field_ids(new_schema, old_schema);
    assign_field_ids(new_schema);
    // An index names its fields by name, so one over a renamed field follows
    // the field ID to the new name. An index over a dropped field names a name
    // no field carries and is left as it is, to be refused below.
    schema::carry_field_renames(new_schema, &schema::field_renames(old_schema, new_schema));

    let old_ids: RapidHashSet<&str> = old_schema.fields.iter().map(|f| f.id.as_str()).collect();
    let host = new_schema.name.clone();
    for field in &mut new_schema.fields {
        if old_ids.contains(field.id.as_str()) {
            continue;
        }
        if !field.kind.is_relation() && field.crdt_type == schema::CType::None {
            field.crdt_type = schema::CType::LwwRegister;
        }
        if let Some(kind) = self_kind(&field.kind, &host) {
            field.kind = kind;
        }
    }

    let mut next_id = max_field_id(new_schema) + 1;
    new_schema
        .add_relation_id_fields(|| {
            let id = next_id.to_string();
            next_id += 1;
            id
        })
        .map_err(|e| Error::InvalidPatch(format!("failed to add relation id fields: {e}")))
}

/// A patch names a self-referencing relation's kind by its own collection's
/// name (`"Users"`, `"[Users]"` on `Users`); a stored version holds it as the
/// `Self` kind, which the relation validators require.
fn self_kind(kind: &schema::FieldKind, host: &str) -> Option<schema::FieldKind> {
    match kind {
        schema::FieldKind::Named { name, is_array } if name == host => {
            Some(schema::FieldKind::SelfRef {
                relative_id: String::new(),
                is_array: *is_array,
            })
        }
        _ => None,
    }
}

/// A copied field is a new field: a field carrying an existing field's ID
/// under another name, while that field is still present, loses the ID.
fn clear_copied_field_ids(new_schema: &mut CollectionVersion, old_schema: &CollectionVersion) {
    let old_names: RapidHashMap<&str, &str> = old_schema
        .fields
        .iter()
        .map(|f| (f.id.as_str(), f.name.as_str()))
        .collect();
    let kept: RapidHashSet<String> = new_schema
        .fields
        .iter()
        .filter(|f| old_names.get(f.id.as_str()) == Some(&f.name.as_str()))
        .map(|f| f.id.clone())
        .collect();
    for field in &mut new_schema.fields {
        let is_copy = kept.contains(&field.id)
            && old_names.get(field.id.as_str()) != Some(&field.name.as_str());
        if is_copy {
            field.id.clear();
        }
    }
}

fn max_field_id(version: &CollectionVersion) -> u64 {
    version
        .fields
        .iter()
        .filter_map(|field| field.id.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
}

/// Give each field without a FieldID the next unused one.
fn assign_field_ids(version: &mut CollectionVersion) {
    let first_free = max_field_id(version) + 1;
    let unnumbered = version.fields.iter_mut().filter(|f| f.id.is_empty());
    for (id, field) in (first_free..).zip(unnumbered) {
        field.id = id.to_string();
    }
}

/// The version IDs whose `IsActive` the substituted operations write, by any
/// operation: `add`, `replace`, `copy` or `move` into it, a `move` or
/// `remove` of it, or a write of the whole version.
fn explicitly_activated(ops: &[Value]) -> RapidHashSet<&str> {
    let targets = ops.iter().filter_map(|op| {
        let kind = op.get("op").and_then(Value::as_str)?;
        let path = op.get("path").and_then(Value::as_str)?;
        let from = (kind == "move")
            .then(|| op.get("from").and_then(Value::as_str))
            .flatten();
        (kind != "test").then_some(std::iter::once(path).chain(from))
    });
    targets
        .flatten()
        .filter_map(|path| {
            let rest = path.strip_prefix('/')?;
            let version_id = rest.strip_suffix("/IsActive").unwrap_or(rest);
            (!version_id.is_empty() && !version_id.contains('/')).then_some(version_id)
        })
        .collect()
}

/// The version IDs whose `Policy` an `add` operation writes.
fn explicitly_bound(ops: &[Value]) -> RapidHashSet<&str> {
    ops.iter()
        .filter(|op| op.get("op").and_then(Value::as_str) == Some("add"))
        .filter_map(|op| op.get("path").and_then(Value::as_str))
        .filter_map(|path| path.strip_prefix('/')?.strip_suffix("/Policy"))
        .filter(|version_id| !version_id.contains('/'))
        .collect()
}

/// The collections a substituted patch operation touches (`path` and `from`),
/// mapped to each collection's stable ID, or `None` when an arm does not name
/// a known collection (falling back to the node arm).
fn patch_op_collection_ids(
    op: &Value,
    versions: &RapidHashMap<String, CollectionVersion>,
    known_collection_ids: &RapidHashSet<&str>,
) -> Vec<Option<String>> {
    let mut targets = Vec::new();
    let is_add = op.get("op").and_then(Value::as_str) == Some("add");
    for member in ["path", "from"] {
        let Some(pointer) = op.get(member).and_then(Value::as_str) else {
            continue;
        };
        let first = pointer
            .split('/')
            .nth(1)
            .unwrap_or_default()
            .replace("~1", "/")
            .replace("~0", "~");
        let resolved = versions
            .get(&first)
            .filter(|v| !v.is_placeholder && !v.collection_id.is_empty())
            .map(|v| v.collection_id.clone())
            .or_else(|| {
                // Adding a new version of an existing collection directly at
                // `/<new_version_id>` carries its `CollectionID` in `value`.
                if is_add && member == "path" && !pointer.trim_start_matches('/').contains('/') {
                    let cid = op
                        .get("value")
                        .and_then(|v| v.get("CollectionID"))
                        .and_then(Value::as_str)?;
                    known_collection_ids.contains(cid).then(|| cid.to_owned())
                } else {
                    None
                }
            });
        if !targets.contains(&resolved) {
            targets.push(resolved);
        }
    }
    if targets.is_empty() {
        targets.push(None);
    }
    targets
}

/// The collections the substituted operations name, in the order they first
/// name them.
fn first_named(ops: &[Value]) -> Vec<&str> {
    let mut named: Vec<&str> = Vec::new();
    let pointers = ops.iter().flat_map(|op| {
        ["path", "from"]
            .into_iter()
            .filter_map(|member| op.get(member).and_then(Value::as_str))
    });
    for pointer in pointers {
        let collection = pointer.split('/').nth(1).unwrap_or_default();
        if !named.contains(&collection) {
            named.push(collection);
        }
    }
    named
}

fn is_deactivated(patched: &PendingPatch) -> bool {
    patched.old_schema.is_active && !patched.new_schema.is_active
}

/// `error` with the version ID that substitution put in place of a
/// collection's name removed from its paths, so they read as paths within
/// that collection.
fn without_substituted_ids(error: Error, raw: &[Value], ops: &[Value]) -> Error {
    let Error::InvalidPatch(mut message) = error else {
        return error;
    };
    let first = |op: &Value| {
        let path = op.get("path").and_then(Value::as_str).unwrap_or_default();
        path.trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string()
    };
    for (raw, op) in raw.iter().zip(ops) {
        let (given, version_id) = (first(raw), first(op));
        if given != version_id {
            message = message.replace(&format!("/{version_id}"), "");
        }
    }
    Error::InvalidPatch(message)
}

/// Why a patch of a collection's type-level `@embedding` settings is refused:
/// every field that names no value of its own reads them at each write, so
/// changing them would change how already embedded fields embed.
const EMBEDDING_DEFAULTS_IMMUTABLE: &str =
    "a collection's VectorEmbeddingDefaults can't be patched";

/// Whether `op` writes under `/<Collection>/VectorEmbeddingDefaults`. A
/// `test` there only reads, so it stays a valid precondition.
fn writes_embedding_defaults(op: &Value) -> bool {
    op.get("op").and_then(Value::as_str) != Some("test")
        && op
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| path.split('/').nth(2) == Some("VectorEmbeddingDefaults"))
}

/// Go accepts collection paths without their leading `/`.
fn with_leading_slashes(op: &Value) -> Value {
    let mut op = op.clone();
    if let Some(members) = op.as_object_mut() {
        for member in ["path", "from"] {
            if let Some(Value::String(pointer)) = members.get_mut(member) {
                if !pointer.starts_with('/') {
                    pointer.insert(0, '/');
                }
            }
        }
    }
    op
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema::{CType, FieldDescription, FieldKind, FullTextIndexDescription, IndexDescription};

    fn version() -> CollectionVersion {
        CollectionVersion::new(
            "Users",
            "v1",
            "col-users",
            vec![FieldDescription::new(
                "1",
                "name",
                FieldKind::string(),
                CType::LwwRegister,
            )],
        )
    }

    #[test]
    fn a_missing_index_field_is_refused() {
        let mut version = version();
        version.indexes = vec![IndexDescription::new("bad").with_field("missing", false)];
        let error = validate_index_fields(&version).unwrap_err();
        assert!(error
            .to_string()
            .contains("index 'bad' references field 'missing'"));
    }

    #[test]
    fn a_present_index_field_is_accepted() {
        let mut version = version();
        version.indexes = vec![IndexDescription::new("by_name").with_field("name", false)];
        validate_index_fields(&version).unwrap();
    }

    #[test]
    fn a_missing_fulltext_field_is_refused() {
        let mut version = version();
        version.fulltext_indexes = vec![FullTextIndexDescription::new("missing")];
        let error = validate_index_fields(&version).unwrap_err();
        assert!(error
            .to_string()
            .contains("full-text index on field 'missing' references a field"));
    }
}

#[cfg(test)]
#[path = "../../../tests/definition/patch_txn.rs"]
mod patch_txn;
