//! The state an import restores besides blocks
//! (`defra.backup.car.format.state`): collection versions with their active
//! version, indexes, encrypted indexes and policy; policies; lens migrations;
//! relationships. Each record is mapped to the node's own storage: the node
//! allocates its own short IDs and index IDs.

use std::sync::Arc;

use acp::ZanzibarStore;
use blockstore::Blockstore;
use car::record::{IndexDef, IndexKind, LensState, PolicyState, RelationshipState, VersionState};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta};
use defra_core::{LensWasmBlock, RequestContext};
use ipld_core::ipld::Ipld;
use query::error::QueryError;
use query::prepared::PreparedInputMemo;
use schema::{
    CollectionVersion, FullTextIndexDescription, IndexedFieldDescription, OrderedIndexDescription,
    PolicyDescription, VectorIndexDescription,
};
use storage::corekv::{Key, Store};
use storage::keys::systemstore::CollectionKey;

use crate::backup::BackupError;
use crate::DB;

/// The context the import's own definition, index and lens changes run in:
/// the node's identity, which holds every node permission. The import's
/// caller was authorized for `backup-import`, which covers them.
pub(super) fn node_context<S>(database: &DB<S>) -> RequestContext
where
    S: Store,
{
    RequestContext::default().with_identity(database.node_did().map(|did| did.to_string()))
}

/// Whether document access control keeps its policies and relationships in
/// this node's store. With a remote provider (Vera) the chain holds them, and
/// a backup carries none to restore (`defra.backup.car.import.access_control`).
pub(super) fn local_acp<S>(database: &DB<S>) -> bool
where
    S: Store,
{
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
pub(super) async fn store_policies<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    names: Vec<(String, Cid)>,
    policies: Vec<PolicyState>,
) -> crate::Result<()>
where
    S: Store + 'static,
{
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
                super::run::allowed_in(&caller, &checking, txn).await?;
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
pub(super) async fn name_policies<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    versions: &[VersionState],
) -> crate::Result<()>
where
    S: Store + 'static,
{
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
                super::run::allowed_in(&caller, &checking, txn).await?;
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
                    let bytes = serde_json::to_vec(&version).map_err(|error| {
                        BackupError::Corrupt(format!(
                            "collection version {version_id} does not encode: {error}"
                        ))
                    })?;
                    systemstore.set(&key, &bytes).await?;
                }
                Ok(())
            })
        })
        .await
}

/// Activates each version the backup had active, of a collection the node
/// has no active version of, then gives the node's active version of each
/// such collection the indexes and encrypted indexes its record lists. A
/// collection the node already serves keeps its own active version, as a
/// peer's merge leaves it (`defra.backup.car.import.populated`), and one the
/// node serves under the name with another collection ID is refused.
///
/// Whether the node serves a collection is read, validated, from the store's
/// name mapping in the transaction that activates: merging the backup's
/// definitions has put the collection in the node's cache already, active
/// or not, and an activation or a collection of the same name that commits
/// first aborts the attempt, which runs again.
pub(super) async fn activate<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    context: &RequestContext,
    versions: &[VersionState],
) -> crate::Result<()>
where
    S: Store + 'static,
{
    for version in versions.iter().filter(|version| version.active) {
        let collection_id = version.collection_id.to_string();
        let version_id = version.version_id.to_string();
        if let Some(cached) = database.find_collection_by_id(&collection_id)? {
            let name = cached.name().to_owned();
            activate_unserved(
                caller,
                database,
                context,
                &name,
                &collection_id,
                &version_id,
            )
            .await?;
        }
        let Some(active) = database.find_collection_by_id(&collection_id)? else {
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
            database
                .create_index(&name, Some(&index.name), fields, index_kind(index)?)
                .await?;
        }
        for field in encrypted {
            database.add_encrypted_index(&name, field).await?;
        }
    }
    Ok(())
}

/// Activates `version_id` of `collection_id` unless the node serves a
/// collection under `name`: that one keeps its version when it is this
/// collection, and is a clash when it is another.
async fn activate_unserved<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    context: &RequestContext,
    name: &str,
    collection_id: &str,
    version_id: &str,
) -> crate::Result<()>
where
    S: Store + 'static,
{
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
                let (database, names, inputs) = (
                    Arc::clone(&checking),
                    Arc::clone(&names),
                    staged_inputs.clone(),
                );
                Box::pin(async move {
                    super::run::allowed_in(&caller, &database, txn).await?;
                    let (name, collection_id, version_id) = &*names;
                    let systemstore = txn.systemstore()?;
                    match served(&systemstore, name).await? {
                        Some(served) if served.collection_id == *collection_id => Ok(false),
                        Some(_) => Err(BackupError::CollectionClash(name.clone()).into()),
                        None => {
                            database
                                .stage_active_collection_version(
                                    txn,
                                    &context,
                                    version_id,
                                    Some(&inputs),
                                )
                                .await?;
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
pub(super) async fn set_lenses<S, B>(
    database: &Arc<DB<S>>,
    blockstore: &B,
    context: &RequestContext,
    lenses: Vec<LensState>,
) -> crate::Result<()>
where
    S: Store + 'static,
    B: Blockstore,
{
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
        database.set_migration_as(context, config).await?;
    }
    Ok(())
}

/// The bytes of the lens module whose block is `cid`, its chunks joined.
async fn wasm<B>(blockstore: &B, cid: &Cid) -> crate::Result<Vec<u8>>
where
    B: Blockstore,
{
    match decode::<LensWasmBlock, _>(blockstore, cid).await? {
        LensWasmBlock::Direct { wasm_bytes } => Ok(wasm_bytes),
        LensWasmBlock::Chunked { chunks } => {
            let mut bytes = Vec::new();
            for chunk in &chunks {
                let part: serde_bytes::ByteBuf = decode(blockstore, chunk).await?;
                bytes.extend_from_slice(&part);
            }
            Ok(bytes)
        }
        _ => Err(BackupError::UndecodableBlock(*cid).into()),
    }
}

async fn decode<T, B>(blockstore: &B, cid: &Cid) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
    B: Blockstore,
{
    let Some(bytes) = blockstore.get(cid).await.map_err(BackupError::from)? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    Ok(serde_ipld_dagcbor::from_slice(&bytes).map_err(|_| BackupError::UndecodableBlock(*cid))?)
}

/// Adds `relationships` to the node's document access control, in one
/// transaction that first checks the caller may still import. Each must be
/// on a document the backup `header` created
/// (`defra.backup.car.import.access_control`), and must suit its policy, as
/// a relationship added on the node must. A relationship the node holds is
/// written again unchanged.
pub(super) async fn store_relationships<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    header: Cid,
    relationships: Vec<RelationshipState>,
) -> crate::Result<()>
where
    S: Store + 'static,
{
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
    let tuples = Arc::new(tuples);
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    let corrupt = |error: zanzibar::error::Error| {
        crate::Error::Backup(BackupError::Corrupt(error.to_string()))
    };
    database
        .transact_db(move |txn| {
            let tuples = Arc::clone(&tuples);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                super::run::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                for (policy_id, relationship) in tuples.iter() {
                    let mark = super::record::doc_mark(&header, &relationship.object_id);
                    if systemstore.get(&mark).await?.is_none() {
                        return Err(BackupError::ForeignRelationship(
                            relationship.object_id.clone(),
                        )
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
