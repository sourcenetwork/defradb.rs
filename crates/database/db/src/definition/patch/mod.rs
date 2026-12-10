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
use storage::corekv::{Key, OnCommit, Store};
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

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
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
    ///    old and new versions; the patch must then change exactly one collection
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
        let raw = validate::operations(patch)?;
        let inputs = PreparedInputMemo::default();
        loop {
            let db = Arc::clone(self);
            let context_for_attempt = context.clone();
            let raw_for_attempt = raw.clone();
            let migration_for_attempt = migration.clone();
            let inputs_for_attempt = inputs.clone();
            match self
                .transact_db_mut(move |txn| {
                    let (db, context, raw, migration, inputs) = (
                        Arc::clone(&db),
                        context_for_attempt.clone(),
                        raw_for_attempt.clone(),
                        migration_for_attempt.clone(),
                        inputs_for_attempt.clone(),
                    );
                    Box::pin(async move {
                        db.check_node_access_in_txn(
                            &context,
                            txn.acpstore()?,
                            acp::nac::NodePermission::CollectionPatch,
                        )
                        .await?;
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
                            Some(&inputs),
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
                Err(error) => return Err(error),
                Ok(patched) => {
                    self.after_patch(patched, None).await;
                    return Ok(());
                }
            }
        }
    }

    /// [`Self::patch_collection`]'s reads and writes, in `txn`, for the
    /// already validated operations `raw`, made as `context`. The caller has
    /// checked node access, commits `txn`, and then passes the result to
    /// [`Self::after_patch`]. A migration's lens is registered in
    /// `lens_store`, so `txn` sees it.
    pub(crate) async fn patch_collection_with_txn(
        &self,
        txn: &mut DbTxn<S>,
        context: &defra_core::RequestContext,
        raw: &[Value],
        migration: Option<lens::LensConfig>,
        lens_store: std::sync::Arc<dyn lens::TransformStore>,
        inputs: Option<&PreparedInputMemo>,
    ) -> Result<Patched> {
        let old_versions = self.get_all_collection_versions_with_txn(txn).await?;
        let versions: RapidHashMap<String, CollectionVersion> = old_versions
            .iter()
            .map(|version| (version.version_id.clone(), version.clone()))
            .collect();
        // Each operation is substituted, checked and applied against the
        // versions the operations before it left, so it can name a field or
        // collection an earlier operation added.
        let mut patched = versions.clone();
        let mut ops = Vec::with_capacity(raw.len());
        let registered_names = {
            let systemstore = txn.systemstore()?;
            crate::collection::ops::registered_collection_names(&systemstore).await?
        };
        for raw_op in raw {
            // Collections resolve by their stored names, which an earlier
            // operation may have moved away; fields by the current state.
            let op = substitute_slop::substitute(
                &with_leading_slashes(raw_op),
                &versions,
                &patched,
                &registered_names,
            )?;
            let (raw_op, op) = (std::slice::from_ref(raw_op), std::slice::from_ref(&op));
            validate::check_operation(&raw_op[0], &op[0], &patched)?;
            patched = patch_slop::apply_patch(&Value::Array(op.to_vec()), &patched)
                .map_err(|e| without_substituted_ids(e, raw_op, op))?;
            ops.push(op[0].clone());
        }

        let disabled_roots = apply_docid_bitmap_to_every_version(&mut patched, &versions, &ops)?;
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
                    prepare_changed(&mut new_schema, &old_schema)?;
                    new_versions.push(new_schema.clone());
                    changed.push(PendingPatch {
                        is_active_explicitly_set: explicitly_active
                            .contains(old_schema.version_id.as_str()),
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
        // A patch that turns the bitmap off deletes the root's value and its
        // built marker now, in the patch's transaction: a count from the next
        // request on checks the flag and scans. Enabling only takes effect at
        // the next open, which rebuilds the bitmap before any writer exists.
        for collection_short_id in disabled_roots {
            let datastore = txn.datastore()?;
            let _ = crate::docid::bitmap::disable(&datastore, collection_short_id).await?;
        }
        let present: RapidHashSet<&str> = new_versions
            .iter()
            .map(|version| version.version_id.as_str())
            .collect();
        let removed: Vec<&CollectionVersion> = old_versions
            .iter()
            .filter(|version| !present.contains(version.version_id.as_str()))
            .collect();

        let names: Vec<&str> = changed
            .iter()
            .map(|patched| patched.old_schema.name.as_str())
            .chain(removed.iter().map(|version| version.name.as_str()))
            .collect();
        tracing::Span::current().record("collection", names.join(",").as_str());

        if changed.iter().any(|patched| {
            !patched.policy_bound
                && patched.old_schema.policy.is_none()
                && patched.new_schema.policy.is_some()
        }) {
            return Err(Error::InvalidPatch(
                crate::collection::acp::POLICY_IMMUTABLE.to_string(),
            ));
        }
        schema::definition_validation::validate_collection_changes(&old_versions, &new_versions)
            .map_err(Error::InvalidSchemaPatch)?;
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
            self.validate_changed(txn, patched).await?;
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
        if migration.is_some() && changed.len() > 1 {
            return Err(Error::InvalidPatch(
                "a migration applies to one collection, but this patch changes several".to_string(),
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
        let deleted = self
            .delete_collection_versions_batch_with_txn(txn, version_ids)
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
        let mut migration = migration;
        let mut stored = Vec::new();
        for patched in changed {
            if schema::definition_validation::chunk_embedding_switch(
                &patched.old_schema,
                &patched.new_schema,
            ) {
                let Some(inputs) = inputs else {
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
            stored.push(
                self.store_new_version(
                    txn,
                    patched.new_schema,
                    &patched.old_schema,
                    context,
                    VersionWriteOptions {
                        is_active_explicitly_set: patched.is_active_explicitly_set,
                        policy_bound: patched.policy_bound,
                        lens_store: lens_store.clone(),
                    },
                    migration.take(),
                )
                .await?,
            );
        }
        // A new version of an existing collection whose IDs name stored
        // blocks is stored as given, as Go does.
        for version in &added {
            self.store_added_version(txn, version).await?;
        }
        Ok(Patched { deleted, stored })
    }

    /// The checks on a changed version that need the database, read in `txn`.
    async fn validate_changed(&self, txn: &DbTxn<S>, patched: &PendingPatch) -> Result<()> {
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
        // Matches Go's validateDematerializedViewHasNoData.
        if old_schema.is_materialized
            && !new_schema.is_materialized
            && self.collection_has_data_with_txn(txn, old_schema).await?
        {
            return Err(Error::InvalidPatch(format!(
                "cannot dematerialize a materialized view that has data, first truncate it and then try again. Name: {}, VersionID: {}",
                old_schema.name, old_schema.version_id
            )));
        }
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

/// The version IDs whose `IsActive` the substituted operations write.
fn explicitly_activated(ops: &[Value]) -> RapidHashSet<&str> {
    ops.iter()
        .filter(|op| {
            matches!(
                op.get("op").and_then(Value::as_str),
                Some("add" | "replace")
            )
        })
        .filter_map(|op| op.get("path").and_then(Value::as_str))
        .filter_map(|path| path.strip_prefix('/')?.strip_suffix("/IsActive"))
        .filter(|version_id| !version_id.contains('/'))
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

/// Make every version of one collection root agree on `@docIDBitmap`.
///
/// The bitmap is keyed by the root's short ID, so a root keeps one for all its
/// versions or none: activating a version that disagreed would change what an
/// unfiltered `COUNT` means, and an open would rebuild or drop the root's
/// bitmap depending on which version it read.
///
/// A patch that writes the flag on any version of a root sets that value on all
/// of them. A patch that writes both values, on two versions of one root, has
/// contradictory intent and is refused, naming the collection.
///
/// Returns the roots the patch turned the bitmap off for, whose value and
/// marker the caller deletes in the patch's transaction.
fn apply_docid_bitmap_to_every_version(
    patched: &mut RapidHashMap<String, CollectionVersion>,
    versions: &RapidHashMap<String, CollectionVersion>,
    ops: &[Value],
) -> Result<Vec<u32>> {
    // The flag each root's patch writes, by collection ID. A version the patch
    // adds and flags counts as a write; one it adds unflagged writes nothing,
    // since an absent flag reads the same as an explicit `false`.
    let mut written: RapidHashMap<String, bool> = RapidHashMap::default();
    let mut write = |collection_id: &str, name: &str, flag: bool| -> Result<()> {
        if written.get(collection_id).is_some_and(|held| *held != flag) {
            return Err(Error::InvalidPatch(format!(
                "a patch cannot give one collection's versions different @docIDBitmap values. Collection: {name}"
            )));
        }
        written.insert(collection_id.to_string(), flag);
        Ok(())
    };
    for op in ops {
        let Some(kind) = op.get("op").and_then(Value::as_str) else {
            continue;
        };
        let Some(path) = op.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(version_id) = path
            .strip_prefix('/')
            .and_then(|rest| rest.strip_suffix("/DocIDBitmap"))
            .filter(|version_id| !version_id.contains('/'))
        else {
            continue;
        };
        let Some(version) = patched.get(version_id) else {
            continue;
        };
        // Only a write of this path counts. A `test` asserts, and `copy` and
        // `move` carry a value the patch already applied to `patched`.
        if !matches!(kind, "add" | "replace" | "remove" | "copy" | "move") {
            continue;
        }
        // A `move` also clears the flag at its source, which is as much a
        // write as the one at its destination: the source root loses its
        // bitmap unless the move is onto the same path.
        if kind == "move" {
            let from = op.get("from").and_then(Value::as_str).unwrap_or_default();
            if from != path {
                if let Some(source) = from
                    .strip_prefix('/')
                    .and_then(|rest| rest.strip_suffix("/DocIDBitmap"))
                    .filter(|version_id| !version_id.contains('/'))
                    .and_then(|version_id| patched.get(version_id))
                {
                    write(
                        source.collection_id.as_str(),
                        &source.name,
                        source.docid_bitmap,
                    )?;
                }
            }
        }
        let flag = if kind == "remove" {
            // `remove` restores the default, which is off.
            false
        } else if let Some(value) = op.get("value") {
            match value {
                Value::Bool(flag) => *flag,
                other => {
                    return Err(Error::InvalidPatch(format!(
                        "DocIDBitmap must be a boolean, not {other}. Collection: {}",
                        version.name
                    )));
                }
            }
        } else {
            // `copy` and `move` write no value of their own; the value the
            // patch applied to `version` is the one to propagate.
            version.docid_bitmap
        };
        write(version.collection_id.as_str(), &version.name, flag)?;
    }
    for (version_id, version) in patched.iter() {
        if !versions.contains_key(version_id) && version.docid_bitmap {
            write(version.collection_id.as_str(), &version.name, true)?;
        }
    }
    if written.is_empty() {
        return Ok(Vec::new());
    }

    // The short ID of each root the store holds, for the roots a patch may
    // turn the bitmap off for.
    let mut roots: RapidHashMap<&str, u32> = RapidHashMap::default();
    for version in versions.values() {
        roots
            .entry(version.collection_id.as_str())
            .or_insert(version.resolved_root_id());
    }
    let mut disabled = Vec::new();
    for version in patched.values_mut() {
        let Some(flag) = written.get(version.collection_id.as_str()).copied() else {
            continue;
        };
        version.docid_bitmap = flag;
        if !flag {
            if let Some(short_id) = roots.get(version.collection_id.as_str()) {
                if !disabled.contains(short_id) {
                    disabled.push(*short_id);
                }
            }
        }
    }
    Ok(disabled)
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
