//! The state an import restores besides blocks
//! (`defra.backup.car.format.state`): collection versions with their active
//! version, indexes, encrypted indexes and policy; policies; lens migrations;
//! relationships. Each record is mapped to the node's own storage: the node
//! allocates its own short IDs and index IDs.

use std::sync::Arc;

use acp::ZanzibarStore;
use blockstore::Blockstore;
use car::record::{
    CollectionSetRef, FieldMetadata, FieldTarget, IndexDef, IndexKind, LensState, PolicyState,
    RelationField, RelationshipState, VectorEmbeddingState, VersionState, ViewState,
};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta};
use defra_core::{LensConfigBlock, LensModuleBlock, LensWasmBlock, RequestContext};
use ipld_core::ipld::Ipld;
use query::error::QueryError;
use query::prepared::PreparedInputMemo;
use rapidhash::RapidHashSet;
use schema::{
    CType, CollectionSetDescription, CollectionVersion, FieldDescription, FieldKind,
    FullTextIndexDescription, IndexedFieldDescription, OrderedIndexDescription, PolicyDescription,
    ScalarKind, VectorIndexDescription, ViewSetting, ViewSettings, ViewStorage,
};
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;

use crate::backup::BackupError;
use crate::DB;

/// The context a collection version's activation and its lenses run in: the
/// node's identity, which holds every node permission, or, on a store whose
/// keyring holds no node identity, the import's caller, which owns node
/// access control a store does not yet enforce
/// (`defra.backup.car.import.local_file`). Those are the writes checked
/// against the identity acting here; the policies and relationships an
/// import restores authorize its caller's `backup-import` and write through
/// the import's own transaction instead. A store with no identity at all
/// runs these as no one, and `defradb backup import --local` refuses such an
/// import before it writes when node access control decides.
pub(super) fn node_context(database: &DB, caller: &RequestContext) -> RequestContext {
    let identity = database
        .node_did()
        .map(|did| did.to_string())
        .or_else(|| caller.identity().map(str::to_owned));
    RequestContext::default().with_identity(identity)
}

/// Whether document access control keeps its policies and relationships in
/// this node's store. With a remote provider (Vera) the chain holds them, and
/// a backup carries none to restore (`defra.backup.car.import.access_control`).
pub(super) fn local_acp(database: &DB) -> bool {
    database
        .document_acp()
        .is_none_or(|provider| provider.supports_transactions())
}

/// The name a collection definition block gives its collection, if it names
/// one.
pub(super) fn definition_name(bytes: &[u8]) -> Option<String> {
    match Block::from_dag_cbor(bytes).ok()?.delta {
        CrdtDelta::CollectionDefinition(payload) => payload.name,
        _ => None,
    }
}

/// Whether `bytes` are a collection definition block.
pub(super) fn is_collection_definition(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes)
        .is_ok_and(|block| matches!(block.delta, CrdtDelta::CollectionDefinition(_)))
}

/// Adds every policy the node does not hold yet, in one transaction that
/// first checks the caller may still import and refuses, before anything
/// is written (`defra.backup.car.import.populated`):
/// - a collection `names` gives a name the node gives another collection
///   (each name with the backup's collection ID);
/// - a policy the node holds under the same ID with another body.
///
/// The names are read validated, so a collection added under one of them
/// while this runs aborts the attempt, and it runs again.
pub(super) async fn store_policies(
    caller: &RequestContext,
    database: &Arc<DB>,
    names: Vec<(String, Cid)>,
    policies: Vec<PolicyState>,
) -> crate::Result<()> {
    let mut parsed = Vec::with_capacity(policies.len());
    for policy in policies {
        let body: acp::Policy = serde_json::from_str(&policy.body).map_err(|error| {
            BackupError::Corrupt(format!(
                "backup policy {} does not parse: {error}",
                policy.id
            ))
        })?;
        parsed.push(body);
    }
    let shared = Arc::new((names, parsed));
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let shared = Arc::clone(&shared);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let (names, parsed) = &*shared;
                let systemstore = txn.systemstore()?;
                for (name, collection_id) in names {
                    if let Some(served) = served(&systemstore, name).await? {
                        if served.collection_id != collection_id.to_string() {
                            return Err(BackupError::CollectionClash(name.clone()).into());
                        }
                    }
                }
                let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                for policy in parsed {
                    store
                        .store_policy(policy)
                        .await
                        .map_err(|error| match error {
                            zanzibar::error::Error::PolicyAlreadyExists(id) => {
                                crate::Error::Backup(BackupError::PolicyClash(id))
                            }
                            error => crate::Error::Backup(BackupError::Corrupt(error.to_string())),
                        })?;
                }
                Ok(())
            })
        })
        .await
}

/// The collection version the node serves under `name`, read validated.
async fn served(
    systemstore: &datastore::NamespaceView,
    name: &str,
) -> crate::Result<Option<Arc<CollectionVersion>>> {
    crate::collection::loader::load_query_schema_from_systemstore(systemstore, name, None)
        .await
        .map_err(|error| BackupError::Corrupt(error.to_string()).into())
}

/// Gives each stored version the policy its record names when the merged
/// definition could not resolve it. A definition with a governance root
/// binds its policy by CID, and the record's policy must be the one that CID
/// names; a definition without one does not name its policy at all, and the
/// record is where the policy comes from. A version under a policy it cannot
/// name is never activated, and a version the node serves without a policy
/// is refused one: the file would change who reads the node's documents.
pub(super) async fn name_policies(
    caller: &RequestContext,
    database: &Arc<DB>,
    versions: &[VersionState],
) -> crate::Result<()> {
    let named: Vec<(String, PolicyDescription)> = versions
        .iter()
        .filter_map(|version| {
            let policy = version.policy.as_ref()?;
            Some((
                version.version_id.to_string(),
                PolicyDescription {
                    id: policy.id.clone(),
                    resource_name: policy.resource.clone(),
                },
            ))
        })
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let named = Arc::new(named);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let named = Arc::clone(&named);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                for (version_id, policy) in named.iter() {
                    let key = CollectionKey::new(version_id).bytes();
                    let Some(bytes) = systemstore.get(&key).await? else {
                        continue;
                    };
                    let mut version: CollectionVersion = serde_json::from_slice(&bytes)
                        .map_err(|error| {
                            BackupError::Corrupt(format!(
                                "collection version {version_id} does not decode: {error}"
                            ))
                        })?;
                    if version.policy.is_some() {
                        continue;
                    }
                    let serving = served(&systemstore, &version.name)
                        .await?
                        .is_some_and(|served| served.version_id == *version_id);
                    if serving {
                        return Err(BackupError::PolicyOnPublicVersion(version_id.clone()).into());
                    }
                    if let Some(bound) = version.policy_cid.as_deref() {
                        let named_cid = schema::generate_policy_cid(policy)
                            .map_err(|error| BackupError::Corrupt(error.to_string()))?
                            .to_string();
                        if bound != named_cid {
                            return Err(BackupError::Corrupt(format!(
                                "the backup's policy {} is not the one collection version {version_id} names",
                                policy.id
                            ))
                            .into());
                        }
                    }
                    version.policy = Some(policy.clone());
                    let bytes = crate::definition::stored_definition(&version)?;
                    systemstore.set(&key, &bytes).await?;
                }
                Ok(())
            })
        })
        .await
}

/// Marks each stored version the backup records as `@branchable` so: the
/// record carries the flag whatever the definition block states, so a file
/// whose definition block predates the flag being in the delta still restores
/// a branchable collection. A version the node serves as a plain collection
/// is refused: the file would give a collection whose documents have no
/// collection history one (`defra.backup.car.import.populated`).
pub(super) async fn mark_branchable(
    caller: &RequestContext,
    database: &Arc<DB>,
    versions: &[VersionState],
) -> crate::Result<()> {
    let marked: Vec<String> = versions
        .iter()
        .filter(|version| version.branchable)
        .map(|version| version.version_id.to_string())
        .collect();
    if marked.is_empty() {
        return Ok(());
    }
    let marked = Arc::new(marked);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let marked = Arc::clone(&marked);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                for version_id in marked.iter() {
                    let key = CollectionKey::new(version_id).bytes();
                    let Some(bytes) = systemstore.get(&key).await? else {
                        continue;
                    };
                    let mut version: CollectionVersion =
                        serde_json::from_slice(&bytes).map_err(|error| {
                            BackupError::Corrupt(format!(
                                "collection version {version_id} does not decode: {error}"
                            ))
                        })?;
                    if version.is_branchable {
                        continue;
                    }
                    let serving = served(&systemstore, &version.name)
                        .await?
                        .is_some_and(|served| served.version_id == *version_id);
                    if serving {
                        return Err(
                            BackupError::BranchableOnPlainVersion(version_id.clone()).into()
                        );
                    }
                    version.is_branchable = true;
                    let bytes = crate::definition::stored_definition(&version)?;
                    systemstore.set(&key, &bytes).await?;
                }
                Ok(())
            })
        })
        .await
}

/// Gives each stored view version the settings its record carries, which no
/// definition block states, or `OnDemand` for one a file written before the
/// record carried them holds: that is how the node that wrote it served a
/// restored view (`defra.backup.car.import.views`). A view the node serves
/// keeps its own, as they are local to a node.
pub(super) async fn hold_views(
    caller: &RequestContext,
    database: &Arc<DB>,
    versions: &[VersionState],
) -> crate::Result<()> {
    let settings = versions
        .iter()
        .map(|version| {
            let settings = import_view_settings(version)?;
            Ok((version.version_id.to_string(), settings))
        })
        .collect::<Result<Vec<_>, BackupError>>()?;
    let settings = Arc::new(settings);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let settings = Arc::clone(&settings);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                for (version_id, settings) in settings.iter() {
                    let key = CollectionKey::new(version_id).bytes();
                    let Some(bytes) = systemstore.get(&key).await? else {
                        continue;
                    };
                    let mut version: CollectionVersion =
                        serde_json::from_slice(&bytes).map_err(|error| {
                            BackupError::Corrupt(format!(
                                "collection version {version_id} does not decode: {error}"
                            ))
                        })?;
                    if version.query.is_none()
                        || served(&systemstore, &version.name).await?.is_some()
                    {
                        continue;
                    }
                    let settings = settings.unwrap_or(ViewSettings {
                        storage: ViewStorage::OnDemand,
                        ..Default::default()
                    });
                    version.view_storage = settings.storage;
                    version.view_head_merge = settings.head_merge;
                    version.view_source_retention = settings.source_retention;
                    let bytes = crate::definition::stored_definition(&version)?;
                    systemstore.set(&key, &bytes).await?;
                }
                Ok(())
            })
        })
        .await
}

fn import_view_settings(version: &VersionState) -> Result<Option<ViewSettings>, BackupError> {
    if let Some(view) = &version.view {
        return view_settings(view).map(Some);
    }
    // Go exports only the materialization flag.
    Ok(version.is_materialized.then_some(ViewSettings {
        storage: ViewStorage::Materialized,
        ..Default::default()
    }))
}

/// The settings `view` names.
fn view_settings(view: &ViewState) -> Result<ViewSettings, BackupError> {
    fn named<T>(name: &str) -> Result<T, BackupError>
    where
        T: ViewSetting,
    {
        T::parse(name).ok_or_else(|| {
            BackupError::Corrupt(format!(
                "a view's {} is {name:?}, not one of {}",
                T::FIELD,
                T::allowed()
            ))
        })
    }
    Ok(ViewSettings {
        storage: named(&view.storage)?,
        head_merge: named(&view.head_merge)?,
        source_retention: named(&view.source_retention)?,
    })
}

/// Gives each stored version the relation metadata and collection set its
/// record carries, which no definition block states
/// (`defra.backup.car.import.relations`): both sides of every relation with
/// the fields the blocks leave out, and the set a circular schema's members
/// belong to. A version the node serves under its name keeps what it serves
/// unless an import activated its collection: then a later chain file or a
/// corrected retry may reconcile the metadata of the version that import
/// activated, while an operator-declared definition is never rewritten.
pub(super) async fn relate(
    caller: &RequestContext,
    database: &Arc<DB>,
    versions: &[VersionState],
) -> crate::Result<Vec<(String, String)>> {
    let carried: Vec<Carried> = versions
        .iter()
        .map(|version| {
            Ok(Carried {
                version_id: version.version_id.to_string(),
                set: version.collection_set.clone(),
                relations: version.relations.clone(),
                field_order: version.field_order.clone(),
                view: import_view_settings(version)?,
                embedded_only: version.is_embedded_only,
                field_metadata: version.field_metadata.clone(),
                vector_embeddings: version.vector_embeddings.clone(),
            })
        })
        .collect::<Result<Vec<_>, BackupError>>()?;
    if carried.is_empty() {
        return Ok(Vec::new());
    }
    let carried = Arc::new(carried);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let carried = Arc::clone(&carried);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                let mut transforms = Vec::new();
                for entry in carried.iter() {
                    let key = CollectionKey::new(&entry.version_id).bytes();
                    let Some(bytes) = systemstore.get(&key).await? else {
                        continue;
                    };
                    let mut version: CollectionVersion =
                        serde_json::from_slice(&bytes).map_err(|error| {
                            BackupError::Corrupt(format!(
                                "collection version {} does not decode: {error}",
                                entry.version_id
                            ))
                        })?;
                    if let Some(id) = version.query.as_ref().and_then(|q| q.transform.as_ref()) {
                        transforms.push((entry.version_id.clone(), id.clone()));
                    }
                    // The stored schema omits the node-local root ID, which
                    // the collection published below indexes under, as every
                    // other load of a collection fills in.
                    crate::collection::populate_collection_root_id(&systemstore, &mut version)
                        .await?;
                    let served_now = served(&systemstore, &version.name)
                        .await?
                        .is_some_and(|served| served.version_id == entry.version_id);
                    let owner_key = crate::backup::activated_collection_key(&version.collection_id);
                    let activated = systemstore.get(&owner_key).await?.as_deref()
                        == Some(entry.version_id.as_bytes());
                    let imported = !served_now
                        && systemstore
                            .get(&crate::backup::imported_definition_key(&entry.version_id))
                            .await?
                            .is_some();
                    if !activated && !imported {
                        continue;
                    }
                    let mut changed = entry.set.as_ref().is_some_and(|set| {
                        let described =
                            CollectionSetDescription::new(set.id.to_string(), set.relative_id);
                        let changed = version.collection_set.as_ref() != Some(&described);
                        version.collection_set = Some(described);
                        changed
                    });
                    for relation in &entry.relations {
                        changed |= relate_field(&mut version.fields, relation)?;
                    }
                    let was_refreshable = served_now && crate::is_refreshable_view(&version);
                    changed |= apply_metadata(&mut version, entry)?;
                    if was_refreshable && !crate::is_refreshable_view(&version) {
                        crate::database::action::retire_active_refresh(
                            &systemstore,
                            &version.collection_id,
                        )
                        .await?;
                        views::generation::change_form(&txn.headstore()?, version.root_id).await?;
                        checking
                            .sweep_view_generations_on_commit(&txn.datastore()?)
                            .await?;
                    }
                    // A version whose fields are already the source's needs
                    // no write, order included. A record that states no order
                    // states nothing about placement either: the exporters
                    // write the key only beside the relations, so a version a
                    // set alone changed keeps the order it holds rather than
                    // taking one the file never mentioned.
                    let states_order = !entry.field_order.is_empty() || !entry.relations.is_empty();
                    if !changed
                        && (!states_order || fields_in_order(&version.fields, &entry.field_order))
                    {
                        continue;
                    }
                    if states_order {
                        order_fields(&mut version.fields, &entry.field_order);
                    }
                    // Every field of a version the node holds has a part ID,
                    // and a relation's secondary side holds no value, so its
                    // part answers nothing and is never written.
                    crate::collection::parts::prepare(
                        checking.store().as_ref(),
                        &systemstore,
                        &version,
                    )
                    .await?;
                    let bytes = crate::definition::stored_definition(&version)?;
                    systemstore.set(&key, &bytes).await?;
                    if served_now {
                        let collection = crate::collection::Collection::load_index_actions(
                            version.clone(),
                            &systemstore,
                        )
                        .await?;
                        if txn.is_explicit() {
                            txn.cache_collection_named(&version.name, collection.clone());
                        }
                        let collections = Arc::clone(&checking.collections);
                        let name = version.name.clone();
                        txn.on_commit(storage::corekv::OnCommit::OrderedAndWait(Box::new(
                            move || {
                                collections.publish_named(&name, collection, &[]);
                            },
                        )))?;
                    }
                }
                Ok(transforms)
            })
        })
        .await
}

/// The metadata one version's record carries: what no definition block states.
#[derive(Default)]
struct Carried {
    version_id: String,
    set: Option<CollectionSetRef>,
    relations: Vec<RelationField>,
    field_order: Vec<String>,
    view: Option<ViewSettings>,
    embedded_only: bool,
    field_metadata: Vec<FieldMetadata>,
    vector_embeddings: Option<Vec<VectorEmbeddingState>>,
}

/// Applies the version-level metadata no definition block carries. Answers
/// whether anything changed.
fn apply_metadata(version: &mut CollectionVersion, carried: &Carried) -> crate::Result<bool> {
    let mut changed = false;
    if version.query.is_some() {
        let settings = carried.view.unwrap_or(ViewSettings {
            storage: ViewStorage::OnDemand,
            ..Default::default()
        });
        changed = version.view_storage != settings.storage
            || version.view_head_merge != settings.head_merge
            || version.view_source_retention != settings.source_retention;
        version.view_storage = settings.storage;
        version.view_head_merge = settings.head_merge;
        version.view_source_retention = settings.source_retention;
    }
    if version.is_embedded_only != carried.embedded_only {
        version.is_embedded_only = carried.embedded_only;
        changed = true;
    }
    if let Some(embeddings) = &carried.vector_embeddings {
        let embeddings: Vec<schema::VectorEmbeddingDescription> = embeddings
            .iter()
            .map(|embedding| schema::VectorEmbeddingDescription {
                field_name: embedding.field_name.clone(),
                fields: embedding.fields.clone(),
                model: embedding.model.clone(),
                provider: embedding.provider.clone(),
                template: embedding.template.clone(),
                url: embedding.url.clone(),
                max_tokens: embedding.max_tokens,
            })
            .collect();
        if version.vector_embeddings != embeddings {
            version.vector_embeddings = embeddings;
            changed = true;
        }
    }
    let mut fields: rapidhash::RapidHashMap<_, _> = version
        .fields
        .iter_mut()
        .map(|field| (field.name.clone(), field))
        .collect();
    let mut seen = RapidHashSet::default();
    for metadata in &carried.field_metadata {
        if !seen.insert(&metadata.name) {
            return Err(BackupError::Corrupt(format!(
                "duplicate metadata for field {}",
                metadata.name
            ))
            .into());
        }
        let field = fields.remove(&metadata.name).ok_or_else(|| {
            BackupError::Corrupt(format!(
                "the backup's version holds metadata for field {}, which the version this \
                     node restored does not",
                metadata.name
            ))
        })?;
        if let Some(encoded) = &metadata.default_value {
            let value: serde_json::Value = serde_json::from_str(encoded).map_err(|error| {
                BackupError::Corrupt(format!(
                    "field {} default value is not JSON: {error}",
                    metadata.name
                ))
            })?;
            if value.is_null() {
                return Err(BackupError::Corrupt(format!(
                    "invalid default: field {} cannot be null",
                    metadata.name
                ))
                .into());
            }
            if field.default_value.as_ref() != Some(&value) {
                field.default_value = Some(value);
                changed = true;
            }
        } else if field.default_value.take().is_some() {
            changed = true;
        }
        if field.size != metadata.size {
            field.size = metadata.size;
            changed = true;
        }
    }
    for field in fields.into_values() {
        changed |= field.default_value.take().is_some() || field.size != 0;
        field.size = 0;
    }
    crate::collection::Collection::validate_default_values(version)
        .map_err(|error| BackupError::Corrupt(format!("invalid default: {error}")))?;
    Ok(changed)
}

/// Applies the array flag a relation target records to the matching relation
/// kind a definition block rebuilt. A block states the target but not whether
/// the side holds many, so a primary array relation arrives `is_array: false`.
fn reconcile_relation_array(existing: &mut FieldKind, recorded: &FieldKind) -> bool {
    match (existing, recorded) {
        (
            FieldKind::Relation {
                collection_id,
                is_array,
            },
            FieldKind::Relation {
                collection_id: target,
                is_array: recorded_array,
            },
        ) if collection_id == target => {
            let changed = *is_array != *recorded_array;
            *is_array = *recorded_array;
            changed
        }
        (
            FieldKind::SelfRef {
                relative_id,
                is_array,
            },
            FieldKind::SelfRef {
                relative_id: target,
                is_array: recorded_array,
            },
        ) if relative_id == target => {
            let changed = *is_array != *recorded_array;
            *is_array = *recorded_array;
            changed
        }
        (
            FieldKind::Named { name, is_array },
            FieldKind::Named {
                name: target,
                is_array: recorded_array,
            },
        ) if name == target => {
            let changed = *is_array != *recorded_array;
            *is_array = *recorded_array;
            changed
        }
        _ => false,
    }
}

/// Gives `fields` the relation `relation` names, answering whether that
/// changed anything.
fn relate_field(
    fields: &mut Vec<FieldDescription>,
    relation: &RelationField,
) -> crate::Result<bool> {
    let name = Some(relation.relation_name.clone());
    let kind = relation.uncarried.as_ref().map(|uncarried| {
        (
            match &uncarried.target {
                FieldTarget::Kind(code) => FieldKind::from_numeric_kind(*code),
                FieldTarget::Collection { id, array } => {
                    FieldKind::relation(id.to_string(), *array)
                }
                FieldTarget::Relative { relative_id, array } => {
                    FieldKind::self_ref(relative_id.to_string(), *array)
                }
                FieldTarget::This { array } => FieldKind::self_ref("", *array),
            },
            CType::from_definition(uncarried.crdt, uncarried.custom_crdt.as_deref()),
            uncarried.id.clone(),
        )
    });
    if let Some(field) = fields.iter_mut().find(|field| field.name == relation.name) {
        // A field the version already holds keeps its kind, CRDT and ID: its
        // definition block states them, and only the relation is the record's.
        let mut changed = field.relation_name != name || field.is_primary != relation.primary;
        field.relation_name = name;
        field.is_primary = relation.primary;
        // A field no block carries can still have one, written by a patch that
        // numbered it: such a block states no kind, no CRDT and no relation, so
        // where the merged field holds none the record's shape replaces it.
        if let Some((kind, crdt_type, id)) = &kind {
            if field.kind == FieldKind::Scalar(ScalarKind::None) {
                changed |= field.kind != *kind;
                field.kind = kind.clone();
            } else {
                // A definition block omits whether a relation side holds an
                // array, so the record's target restores that bit on the
                // field the block rebuilt. Other fields, including the DocID
                // companion of a single-object relation, are left alone.
                changed |= reconcile_relation_array(&mut field.kind, kind);
            }
            if field.crdt_type == CType::None {
                changed |= field.crdt_type != *crdt_type;
                field.crdt_type = *crdt_type;
            }
            if field.id.is_empty() && !id.is_empty() {
                changed = true;
                field.id = id.clone();
            }
        }
        return Ok(changed);
    }
    let Some((kind, crdt_type, id)) = kind else {
        // A field a block carries is one the merge built, so a missing one
        // means the version this node holds is not the record's. The record
        // states no more than the relation, so it cannot restore the field.
        return Err(BackupError::Corrupt(format!(
            "the backup's version holds relation field {}, which the version this node restored \
             from its blocks does not, and no definition block of the backup carries it",
            relation.name
        ))
        .into());
    };
    let mut field = FieldDescription::new(id, relation.name.clone(), kind, crdt_type);
    field.relation_name = name;
    field.is_primary = relation.primary;
    fields.push(field);
    Ok(true)
}

/// Where a field belongs among the source's fields: its place in `order`, or,
/// of a file that states no order, `_docID` first and the rest by name. A
/// field the record does not name, one only the version the node already held
/// has, belongs after the named ones rather than nowhere.
fn place<'a>(field: &'a FieldDescription, order: &[String]) -> (bool, usize, &'a str) {
    match order.iter().position(|name| name == &field.name) {
        Some(position) => (false, position, ""),
        None => (
            !order.is_empty() || field.name != "_docID",
            usize::MAX,
            field.name.as_str(),
        ),
    }
}

/// Whether `fields` already come in the source's order.
fn fields_in_order(fields: &[FieldDescription], order: &[String]) -> bool {
    fields
        .windows(2)
        .all(|pair| place(&pair[0], order) <= place(&pair[1], order))
}

/// Puts `fields` in the order the source keeps them, as the record states it.
///
/// The version a restore rebuilt holds its fields in the order the definition
/// blocks came in, which is not the source's: a collection's parser writes
/// them by name, and a patch appends the fields it adds to a version that was
/// already ordered, so neither the blocks nor the names can say where a field
/// belongs. The record states the order instead.
fn order_fields(fields: &mut [FieldDescription], order: &[String]) {
    fields.sort_by(|a, b| place(a, order).cmp(&place(b, order)));
}

/// Activates each version the backup had active, of a collection the node
/// has no active version of, then gives the node's active version of each
/// such collection the indexes and encrypted indexes its record lists. A
/// collection the node already serves keeps its own active version, as a
/// peer's merge leaves it (`defra.backup.car.import.populated`), and one the
/// node serves under the name with another collection ID is refused.
///
/// An index the record lists that the node holds but could not build, a
/// unique index over documents that share a value among them, is refused:
/// the backup's documents would be restored without the index answering
/// for them, and a later run would find the index by its name again.
///
/// Whether the node serves a collection is read, validated, from the store's
/// name mapping in the transaction that activates: merging the backup's
/// definitions has put the collection in the node's cache already, active
/// or not, and an activation or a collection of the same name that commits
/// first aborts the attempt, which runs again.
pub(super) async fn activate(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    context: &RequestContext,
    versions: &[VersionState],
) -> crate::Result<()> {
    for version in versions.iter().filter(|version| version.active) {
        let collection_id = version.collection_id.to_string();
        let version_id = version.version_id.to_string();
        let txn = database.new_txn(true).await?;
        let store = txn.systemstore()?;
        let definition =
            crate::definition::loader::get_collection_by_version_id(&store, &version_id).await?;
        drop(store);
        txn.discard()?;
        let Some(definition) = definition else {
            continue;
        };
        let name = definition.name;
        activate_unserved(
            caller,
            database,
            header,
            context,
            &name,
            &collection_id,
            &version_id,
        )
        .await?;
        let txn = database.new_txn(true).await?;
        let store = txn.systemstore()?;
        let active =
            crate::collection::loader::load_collection_from_systemstore(&store, &name).await?;
        drop(store);
        txn.discard()?;
        let Some(active) = active else {
            continue;
        };
        if active.version_id() != version_id {
            continue;
        }
        let name = active.name().to_owned();
        let held: Vec<&str> = active
            .get_indexes()
            .iter()
            .map(|index| index.name.as_str())
            .chain(
                active
                    .schema()
                    .fulltext_indexes
                    .iter()
                    .map(|index| index.field_name.as_str()),
            )
            .collect();
        let missing: Vec<&IndexDef> = version
            .indexes
            .iter()
            .filter(|index| !held.contains(&index.name.as_str()))
            .collect();
        let encrypted: Vec<&String> = version
            .encrypted_indexes
            .iter()
            .filter(|field| {
                !active
                    .schema()
                    .encrypted_indexes
                    .iter()
                    .any(|held| &held.field_name == *field)
            })
            .collect();
        for index in missing {
            let fields = index
                .fields
                .iter()
                .map(|field| IndexedFieldDescription {
                    name: field.name.clone(),
                    descending: field.descending,
                })
                .collect();
            // A full-text index is named by its field in the record, and the
            // node gives it a name of its own.
            let named = match index.kind {
                IndexKind::Fulltext => None,
                IndexKind::Ordered | IndexKind::Vector => Some(index.name.as_str()),
            };
            database
                .restore_index_with_context(context, &name, named, fields, index_kind(index)?)
                .await?;
        }
        for field in encrypted {
            database.add_encrypted_index(&name, field).await?;
        }
        database.await_index_backfills(&collection_id).await?;
        built(database, &collection_id, &version.indexes).await?;
    }
    Ok(())
}

/// Refuses an index of `indexes` the node holds on the active version of
/// `collection_id` whose build failed, with the reason it failed. The
/// status is read from the store, as the indexes were created: the caller's
/// right is to import, not to list indexes.
async fn built(database: &Arc<DB>, collection_id: &str, indexes: &[IndexDef]) -> crate::Result<()> {
    let Some(active) = database.find_collection_by_id(collection_id)? else {
        return Ok(());
    };
    let txn = database.new_txn(true).await?;
    let systemstore = txn.systemstore()?;
    let builds =
        crate::database::action::index_listing_executions(&systemstore, collection_id).await;
    drop(systemstore);
    txn.discard()?;
    let builds = builds?;
    for index in indexes {
        let name = match index.kind {
            IndexKind::Fulltext => crate::index::fulltext_index_name(&index.name),
            IndexKind::Ordered | IndexKind::Vector => index.name.clone(),
        };
        let failed = active
            .get_indexes()
            .iter()
            .find(|held| held.name == name)
            .and_then(|held| builds.get(&held.id))
            .filter(|build| build.status == defra_core::ActionStatus::ERRORED);
        if let Some(build) = failed {
            return Err(BackupError::IndexNotBuilt(Box::new((
                name,
                active.name().to_owned(),
                build.reason.clone(),
            )))
            .into());
        }
    }
    Ok(())
}

/// Activates `version_id` of `collection_id` unless the node serves a
/// collection under `name`: that one keeps its version when it is this
/// collection, and is a clash when it is another.
async fn activate_unserved(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    context: &RequestContext,
    name: &str,
    collection_id: &str,
    version_id: &str,
) -> crate::Result<()> {
    let inputs = PreparedInputMemo::default();
    let names = Arc::new((
        name.to_owned(),
        collection_id.to_owned(),
        version_id.to_owned(),
    ));
    loop {
        let (staged_caller, staged_context) = (caller.clone(), context.clone());
        let (checking, names, staged_inputs) =
            (Arc::clone(database), Arc::clone(&names), inputs.clone());
        let activated = database
            .transact_db(move |txn| {
                let (caller, context) = (staged_caller.clone(), staged_context.clone());
                let (database, names, inputs, header) = (
                    Arc::clone(&checking),
                    Arc::clone(&names),
                    staged_inputs.clone(),
                    header,
                );
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &database, txn).await?;
                    let (name, collection_id, version_id) = &*names;
                    let systemstore = txn.systemstore()?;
                    let key = CollectionKey::new(version_id).bytes();
                    let Some(bytes) = systemstore.get(&key).await? else {
                        return Err(BackupError::Corrupt(format!(
                            "collection version {version_id} is not stored after its definition merged"
                        ))
                        .into());
                    };
                    let version: CollectionVersion =
                        serde_json::from_slice(&bytes).map_err(|error| {
                            BackupError::Corrupt(format!(
                                "collection version {version_id} does not decode: {error}"
                            ))
                        })?;
                    if version.collection_id != *collection_id {
                        return Err(BackupError::CollectionVersionMismatch(Box::new((
                            version_id.clone(),
                            collection_id.clone(),
                            version.collection_id,
                        )))
                        .into());
                    }
                    match served(&systemstore, name).await? {
                        Some(served) if served.collection_id == *collection_id => Ok(false),
                        Some(_) => Err(BackupError::CollectionClash(name.clone()).into()),
                        None => {
                            database
                                .stage_restored_collection_version(
                                    txn,
                                    &context,
                                    version_id,
                                    Some(&inputs),
                                )
                                .await?;
                            let mark = super::record::collection_mark(&header, collection_id);
                            let value = super::record::caller_value(&caller);
                            systemstore.set(&mark, &value).await?;
                            let owner =
                                crate::backup::activated_collection_key(collection_id);
                            systemstore.set(&owner, version_id.as_bytes()).await?;
                            Ok(true)
                        }
                    }
                })
            })
            .await;
        match activated {
            Err(crate::Error::Query(QueryError::NeedsInput(request))) => {
                inputs
                    .answer_wave(&request, |wave| {
                        crate::write::prepare::resolve_inputs(database, context, wave)
                    })
                    .await?;
            }
            Err(error) => return Err(error),
            Ok(true) => {
                database.settle_owed_reindexes_after_commit().await;
                return Ok(());
            }
            Ok(false) => return Ok(()),
        }
    }
}

/// The kind and configuration `index` records, as the node describes them.
fn index_kind(index: &IndexDef) -> crate::Result<schema::IndexKind> {
    Ok(match index.kind {
        IndexKind::Ordered => schema::IndexKind::Ordered(OrderedIndexDescription {
            unique: index.unique || from_ipld::<OrderedIndexDescription>(&index.config)?.unique,
        }),
        IndexKind::Vector => {
            schema::IndexKind::Vector(from_ipld::<VectorIndexDescription>(&index.config)?)
        }
        IndexKind::Fulltext => {
            schema::IndexKind::FullText(from_ipld::<FullTextIndexDescription>(&index.config)?)
        }
    })
}

fn from_ipld<T>(value: &Ipld) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let corrupt =
        |error: String| BackupError::Corrupt(format!("index config does not decode: {error}"));
    let bytes = serde_ipld_dagcbor::to_vec(value).map_err(|error| corrupt(error.to_string()))?;
    Ok(serde_ipld_dagcbor::from_slice(&bytes).map_err(|error| corrupt(error.to_string()))?)
}

/// Sets each lens migration a record names whose destination version has no
/// transform yet, its modules read from the lens blocks the backup stored.
pub(super) async fn set_lenses(
    database: &Arc<DB>,
    blockstore: &dyn Blockstore,
    caller: &RequestContext,
    context: &RequestContext,
    lenses: Vec<LensState>,
) -> crate::Result<()> {
    for lens in lenses {
        let destination = lens.destination.to_string();
        let transformed = database
            .get_collection_by_version_id_full(&destination)
            .await?
            .and_then(|version| version.schema().previous_version.clone())
            .is_some_and(|source| source.transform.is_some());
        if transformed {
            continue;
        }
        let mut modules = Vec::with_capacity(lens.lenses.len());
        for module in &lens.lenses {
            let mut built = lens::LensModule::from_bytes(wasm(blockstore, &module.wasm).await?);
            built.inverse = module.inverse;
            if !module.arguments.is_empty() {
                let arguments = module
                    .arguments
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Ipld::String(encoded) => defra_core::decode_lens_argument(encoded),
                            _ => {
                                return Err(BackupError::Corrupt(format!(
                                    "lens argument {key} is not text"
                                )))
                            }
                        };
                        Ok((key.clone(), value))
                    })
                    .collect::<Result<serde_json::Map<_, _>, BackupError>>()?;
                built.arguments = Some(serde_json::Value::Object(arguments));
            }
            modules.push(built);
        }
        let config = lens::LensConfig {
            source_collection_version_id: lens.source.to_string(),
            destination_collection_version_id: destination,
            lenses: modules,
        };
        // The lens is the import's write, so the caller's `backup-import` is
        // decided in the transaction that stages it (`set-migration` is
        // checked there too, as that write asks it of the node): a
        // revocation that commits before the write aborts it, and one that
        // commits while it runs makes it retry and be refused.
        let (checking, staged_caller, staged_context) =
            (Arc::clone(database), caller.clone(), context.clone());
        Arc::clone(database)
            .transact_db(move |txn| {
                let (database, caller, context) = (
                    Arc::clone(&checking),
                    staged_caller.clone(),
                    staged_context.clone(),
                );
                let config = config.clone();
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &database, txn).await?;
                    database
                        .stage_migration_in_txn_as(&context, txn, config)
                        .await
                })
            })
            .await?;
        database.bump_migration_generation();
        database.settle_owed_reindexes_after_commit().await;
    }
    Ok(())
}

/// Registers each view transform the restored versions name, after their lens
/// blocks have arrived and before activation serves the views. The transform's
/// CID is in the collection definition block, and its module blocks are in the
/// backup's linked DAG; the lens config is rebuilt with no version endpoints,
/// as a standalone view transform has none.
pub(super) async fn register_view_transforms<B>(
    database: &Arc<DB>,
    blockstore: &B,
    caller: &RequestContext,
    transforms: &[(String, String)],
) -> crate::Result<()>
where
    B: Blockstore,
{
    let mut seen = RapidHashSet::default();
    for (version, transform) in transforms {
        let id = lens::TransformId::new(transform.clone());
        if !seen.insert(transform) || database.lens_store().has_transform(&id) {
            continue;
        }
        let cid = transform_cid(transform, version)?;
        let config = Arc::new(view_lens_config(blockstore, &cid, version).await?);
        let staged = (id.clone(), config.clone());
        let (checking, staged_caller) = (Arc::clone(database), caller.clone());
        database
            .transact_db(move |txn| {
                let (database, caller) = (Arc::clone(&checking), staged_caller.clone());
                let (id, config) = staged.clone();
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &database, txn).await?;
                    crate::definition::migration::committed_lenses::write_lens_config(
                        &txn.systemstore()?,
                        &id,
                        &config,
                    )
                    .await
                })
            })
            .await?;
        database
            .register_committed_lens(id, Arc::unwrap_or_clone(config))
            .await;
    }
    Ok(())
}

fn transform_cid(transform: &str, version: &str) -> crate::Result<Cid> {
    Ok(transform.parse::<Cid>().map_err(|error| {
        BackupError::Corrupt(format!(
            "view transform {transform} on version {version} is not a CID: {error}"
        ))
    })?)
}

fn verified_config(bytes: &[u8], transform: &Cid, version: &str) -> crate::Result<LensConfigBlock> {
    // Go preserves numeric spellings such as 1e5. Re-encoding the decoded
    // arguments would produce a different DAG for the same executable lens.
    let actual = car::record_cid(bytes).map_err(BackupError::from)?;
    if actual != *transform {
        return Err(BackupError::Corrupt(format!(
            "view transform {transform} on version {version} rebuilds as {actual}, not the CID its block names"
        )).into());
    }
    Ok(serde_ipld_dagcbor::from_slice(bytes)
        .map_err(|_| BackupError::UndecodableBlock(*transform))?)
}

/// Reads a standalone view transform's module configuration from its linked
/// blocks.
async fn view_lens_config<B>(
    blockstore: &B,
    transform: &Cid,
    version: &str,
) -> crate::Result<lens::LensConfig>
where
    B: Blockstore,
{
    let bytes = blockstore
        .get(transform)
        .await
        .map_err(BackupError::from)?
        .ok_or(BackupError::MissingBlock(*transform))?;
    let config = verified_config(&bytes, transform, version)?;
    let mut modules = Vec::with_capacity(config.modules.len());
    for module_cid in config.modules {
        let module: LensModuleBlock = lens_block(blockstore, &module_cid).await?;
        let mut built = lens::LensModule::from_bytes(wasm(blockstore, &module.lens).await?);
        built.inverse = module.inverse;
        if !module.arguments.is_empty() {
            let arguments = module
                .arguments
                .into_iter()
                .map(|argument| {
                    (
                        argument.key,
                        defra_core::decode_lens_argument(&argument.value),
                    )
                })
                .collect();
            built.arguments = Some(serde_json::Value::Object(arguments));
        }
        modules.push(built);
    }
    Ok(lens::LensConfig {
        source_collection_version_id: String::new(),
        destination_collection_version_id: String::new(),
        lenses: modules,
    })
}

async fn lens_block<T, B>(blockstore: &B, cid: &Cid) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
    B: Blockstore,
{
    let bytes = blockstore
        .get(cid)
        .await
        .map_err(BackupError::from)?
        .ok_or(BackupError::MissingBlock(*cid))?;
    serde_ipld_dagcbor::from_slice(&bytes).map_err(|_| BackupError::UndecodableBlock(*cid).into())
}

/// The bytes of the lens module whose block is `cid`, its chunks joined.
async fn wasm(blockstore: &dyn Blockstore, cid: &Cid) -> crate::Result<Vec<u8>> {
    match decode::<LensWasmBlock>(blockstore, cid).await? {
        LensWasmBlock::Direct { wasm_bytes } => Ok(wasm_bytes),
        LensWasmBlock::Chunked { chunks } => {
            let mut bytes = Vec::new();
            for chunk in &chunks {
                let part = chunk_bytes(decode(blockstore, chunk).await?, chunk)?;
                bytes.extend_from_slice(&part);
            }
            Ok(bytes)
        }
        _ => Err(BackupError::UndecodableBlock(*cid).into()),
    }
}

fn chunk_bytes(chunk: Ipld, cid: &Cid) -> crate::Result<Vec<u8>> {
    match chunk {
        Ipld::Bytes(bytes) => return Ok(bytes),
        Ipld::Map(mut map) => {
            if let Some(Ipld::Bytes(bytes)) = map.remove("wasmBytes") {
                return Ok(bytes);
            }
        }
        _ => {}
    }
    Err(BackupError::UndecodableBlock(*cid).into())
}

async fn decode<T>(blockstore: &dyn Blockstore, cid: &Cid) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let Some(bytes) = blockstore.get(cid).await.map_err(BackupError::from)? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    Ok(serde_ipld_dagcbor::from_slice(&bytes).map_err(|_| BackupError::UndecodableBlock(*cid))?)
}

/// Revokes `relationships`, which the chain held and this file lacks, in one
/// transaction that first checks the caller may still import
/// (`defra.backup.car.format.state`). A relationship the node no longer holds
/// is passed over.
/// The revocations the relationships name, ready to delete in the
/// transaction that records the import: a file's removals commit with its
/// completion, never before (`defra.backup.car.format.state`).
pub(super) fn revocations(
    relationships: Vec<RelationshipState>,
) -> crate::Result<Vec<(String, zanzibar::types::Relationship)>> {
    let mut tuples = Vec::with_capacity(relationships.len());
    for relationship in relationships {
        let subject = acp::parse_target_subject(&relationship.subject).map_err(|error| {
            BackupError::Corrupt(format!(
                "backup relationship subject {} does not parse: {error}",
                relationship.subject
            ))
        })?;
        tuples.push((
            relationship.policy,
            zanzibar::types::Relationship {
                resource: relationship.resource,
                object_id: relationship.object,
                relation: relationship.relation,
                subject,
            },
        ));
    }
    Ok(tuples)
}

/// Whether the object `object_id` (the document, or the collection with
/// `collection`) was created for `caller_value` by `headers`, the backup's file
/// and the chain's before it.
async fn created(
    systemstore: &datastore::NamespaceView,
    headers: &[Cid],
    collection: bool,
    object_id: &str,
    caller_value: &[u8],
) -> crate::Result<bool> {
    for header in headers {
        let mark = match collection {
            true => super::record::collection_mark(header, object_id),
            false => super::record::doc_mark(header, object_id),
        };
        if systemstore.get(&mark).await?.as_deref() == Some(caller_value) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Adds `relationships` to the node's document access control, in one
/// transaction that first checks the caller may still import. Each must be
/// on a document the backup `header` created, or on one an earlier file of
/// `chain` did, or on a collection of `branchable`, the `@branchable`
/// collections the backup holds, that the node serves as `@branchable` under
/// the relationship's policy and resource: the registration that makes its
/// creator its owner (`defra.backup.car.import.access_control`). Each must suit
/// its policy, as a relationship added on the node must. A relationship the
/// node holds is written again unchanged.
pub(super) async fn store_relationships(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    chain: &[Cid],
    branchable: &RapidHashSet<Cid>,
    relationships: Vec<RelationshipState>,
) -> crate::Result<()> {
    let mut tuples = Vec::with_capacity(relationships.len());
    for relationship in relationships {
        let subject = acp::parse_target_subject(&relationship.subject).map_err(|error| {
            BackupError::Corrupt(format!(
                "backup relationship subject {} does not parse: {error}",
                relationship.subject
            ))
        })?;
        // A collection's object is its collection ID, a document's its DocID.
        let collection = match Cid::try_from(relationship.object.as_str()) {
            Ok(collection_id) => {
                let registered = branchable.contains(&collection_id)
                    && database
                        .find_collection_by_id(&relationship.object)?
                        .is_some_and(|served| {
                            let schema = served.schema();
                            schema.is_branchable
                                && schema.policy.as_ref().is_some_and(|policy| {
                                    policy.id == relationship.policy
                                        && policy.resource_name == relationship.resource
                                })
                        });
                if !registered {
                    return Err(
                        BackupError::ForeignCollectionRelationship(relationship.object).into(),
                    );
                }
                true
            }
            Err(_) => false,
        };
        tuples.push((
            relationship.policy,
            collection,
            zanzibar::types::Relationship {
                resource: relationship.resource,
                object_id: relationship.object,
                relation: relationship.relation,
                subject,
            },
        ));
    }
    let tuples = Arc::new(tuples);
    // The mark keys a document may be under: this file's, or a chain file's.
    let mut headers = Vec::with_capacity(chain.len() + 1);
    headers.push(header);
    headers.extend(chain.iter().copied());
    let headers = Arc::new(headers);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    let corrupt = |error: zanzibar::error::Error| {
        crate::Error::Backup(BackupError::Corrupt(error.to_string()))
    };
    database
        .transact_db(move |txn| {
            let tuples = Arc::clone(&tuples);
            let headers = Arc::clone(&headers);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                let caller_value = super::record::caller_value(&caller);
                for (policy_id, collection, relationship) in tuples.iter() {
                    if !created(
                        &systemstore,
                        &headers,
                        *collection,
                        &relationship.object_id,
                        &caller_value,
                    )
                    .await?
                    {
                        return Err(if *collection {
                            BackupError::ForeignCollectionRelationship(
                                relationship.object_id.clone(),
                            )
                        } else {
                            BackupError::ForeignRelationship(relationship.object_id.clone())
                        }
                        .into());
                    }
                    let Some(policy) = store.get_policy(policy_id).await.map_err(corrupt)? else {
                        return Err(BackupError::Corrupt(format!(
                            "backup relationship names policy {policy_id}, which the node does not hold"
                        ))
                        .into());
                    };
                    // As a relationship added on the node: a relation its
                    // policy does not declare is refused too.
                    relationship.validate(&policy).map_err(corrupt)?;
                    store
                        .store_relationship(policy_id, relationship)
                        .await
                        .map_err(corrupt)?;
                }
                Ok(())
            })
        })
        .await
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod metadata_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use acp::PersistentZanzibarStore;
    use blockstore::DefraBlockstore;
    use car::record::LensState;
    use defra_core::RequestContext;
    use storage::RegolithStore;

    use super::{order_fields, relate_field, set_lenses};
    use crate::{NacConfig, NacManager, DB};

    /// A lens the import would set is a write of the import's: one whose
    /// caller's `backup-import` was revoked is refused with the error a
    /// refused import gives, before the migration is written
    /// (`defra.backup.car.import`).
    #[test]
    fn a_denied_caller_writes_no_lens() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let database = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
            let nac = Arc::new(NacManager::new_bound(
                Arc::new(PersistentZanzibarStore::from_store(Arc::clone(&store))),
                NacConfig::new().with_enabled(),
            ));
            let owner =
                identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                    .unwrap();
            nac.initialize(Some(&owner)).await.unwrap();
            database.set_nac_manager(nac);
            let blockstore = DefraBlockstore::new(Arc::clone(database.store()), false);
            let stranger = RequestContext::default().with_identity(Some(
                "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH".into(),
            ));
            let source = defra_core::block::generate_cid_from_bytes(b"a source").unwrap();
            let destination = defra_core::block::generate_cid_from_bytes(b"a destination").unwrap();
            let lenses = vec![LensState::new(source, destination, Vec::new())];
            let refused = set_lenses(
                &database,
                &blockstore,
                &stranger,
                &super::node_context(&database, &stranger),
                lenses,
            )
            .await
            .unwrap_err();
            assert_eq!(
                refused.to_string(),
                "not authorized to perform operation. Permission: backup-import"
            );
            // The refused write left nothing: the destination version still
            // has no transform.
            let destination = database
                .get_collection_by_version_id_full(&destination.to_string())
                .await
                .unwrap();
            assert!(
                destination.is_none_or(|version| version.schema().previous_version.is_none()),
                "a refused lens write left a transform"
            );
        })
        .unwrap();
    }

    /// The same write, allowed: the caller's check and the migration are one
    /// transaction, so an allowed lens is staged, committed, and its
    /// destination version carries its transform.
    #[test]
    fn an_allowed_caller_writes_the_lens() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let database = Arc::new(
                DB::from_arc_with_options(
                    Arc::clone(&store),
                    crate::database::DbOptions::new().with_development(true),
                )
                .unwrap(),
            );
            let blockstore = DefraBlockstore::new(Arc::clone(database.store()), false);
            let source = defra_core::block::generate_cid_from_bytes(b"a source").unwrap();
            let destination = defra_core::block::generate_cid_from_bytes(b"a destination").unwrap();
            let lenses = vec![LensState::new(source, destination, Vec::new())];
            set_lenses(
                &database,
                &blockstore,
                &RequestContext::ambient(),
                &super::node_context(&database, &RequestContext::ambient()),
                lenses,
            )
            .await
            .unwrap();
            let written = database
                .get_collection_by_version_id_full(&destination.to_string())
                .await
                .unwrap()
                .expect("the destination version is written");
            assert!(
                written
                    .schema()
                    .previous_version
                    .as_ref()
                    .is_some_and(|previous| previous.transform.is_some()),
                "the committed migration sets the destination's transform"
            );
        })
        .unwrap();
    }

    /// A record that names a relation field no block carries, of a version
    /// whose restored fields do not have it, is refused with the error the
    /// requirement gives whole: the record states no more than the relation,
    /// so it cannot restore the field, and serving the version would answer
    /// one fewer field than the source did (`defra.backup.car.import.relations`).
    #[test]
    fn a_relation_field_no_block_carries_is_refused_by_name() {
        use schema::{CType, FieldDescription, FieldKind, ScalarKind};

        let mut fields = vec![FieldDescription::new(
            "bafyreia".to_string(),
            "_docID".to_string(),
            FieldKind::Scalar(ScalarKind::DocID),
            CType::LwwRegister,
        )];
        let relation = car::record::RelationField {
            name: "dogs".to_string(),
            relation_name: "dog_user".to_string(),
            primary: false,
            uncarried: None,
        };
        let error = relate_field(&mut fields, &relation).expect_err("a missing field is refused");
        assert_eq!(
            error.to_string(),
            "the backup's version holds relation field dogs, which the version this node restored \
             from its blocks does not, and no definition block of the backup carries it"
        );
    }

    /// A field the record states the whole shape of is restored where the
    /// version keeps it, in the source's order rather than at the end.
    #[test]
    fn a_carried_field_is_restored_in_the_stated_order() {
        use schema::{CType, FieldDescription, FieldKind, ScalarKind};

        let field = |name: &str| {
            FieldDescription::new(
                String::new(),
                name.to_string(),
                FieldKind::Scalar(ScalarKind::String),
                CType::LwwRegister,
            )
        };
        let mut fields = vec![field("_docID"), field("name"), field("note")];
        let relation = car::record::RelationField {
            name: "dogs".to_string(),
            relation_name: "dog_user".to_string(),
            primary: false,
            uncarried: Some(car::record::UncarriedField {
                id: "7".to_string(),
                target: car::record::FieldTarget::Collection {
                    id: car::record_cid(b"dogs").expect("cid"),
                    array: true,
                },
                crdt: CType::Object.to_u8(),
                custom_crdt: None,
            }),
        };
        assert!(relate_field(&mut fields, &relation).expect("a carried field restores"));
        assert_eq!(
            fields.last().map(|field| field.name.as_str()),
            Some("dogs"),
            "it is added where it was met"
        );
        assert_eq!(fields.last().map(|field| field.id.as_str()), Some("7"));
        // The order the source states files it beside the names, not at the end.
        let order: Vec<String> = ["_docID", "dogs", "name", "note"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        order_fields(&mut fields, &order);
        let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, ["_docID", "dogs", "name", "note"]);
    }

    /// A record restores a field only under a GraphQL name.
    #[test]
    fn a_carried_field_is_restored_only_under_a_graphql_name() {
        use schema::CType;

        let relation = |name: &str| car::record::RelationField {
            name: name.to_string(),
            relation_name: "dog_user".to_string(),
            primary: false,
            uncarried: Some(car::record::UncarriedField {
                id: "7".to_string(),
                target: car::record::FieldTarget::Collection {
                    id: car::record_cid(b"dogs").expect("cid"),
                    array: true,
                },
                crdt: CType::Object.to_u8(),
                custom_crdt: None,
            }),
        };
        let mut fields = Vec::new();
        assert!(relate_field(&mut fields, &relation("dogs")).expect("a name restores"));

        // The version a record restores is stored only under GraphQL names.
        for name in ["dogs } other { _docID", "dog s", ""] {
            let mut fields = Vec::new();
            assert!(relate_field(&mut fields, &relation(name)).expect("the field restores"));
            let version = schema::CollectionVersion::new("Users", "v", "c", fields);
            let error = crate::definition::stored_definition(&version).expect_err(name);
            assert!(
                error.to_string().contains(&schema::name_refusal(name)),
                "{name:?}: {error}"
            );
        }
    }
}
