//! The state records of an export: what a node needs besides blocks to
//! rebuild its collections. Each carries a definition, never node-local
//! bytes (`defra.backup.car.format.state`).

use std::collections::BTreeMap;

use car::record::{
    CollectionSetRef, FieldMetadata, FieldTarget, IndexDef, IndexField, IndexKind, LensRef,
    LensState, PolicyRef, PolicyState, RelationField, UncarriedField, VectorEmbeddingState,
    VersionState, ViewState,
};
use cid::Cid;
use datastore::NamespaceView;
use defra_core::{LensConfigBlock, LensModuleBlock};
use ipld_core::ipld::Ipld;
use rapidhash::RapidHashSet;
use schema::{
    CollectionVersion, FieldDescription, FieldKind, IndexDescription, OrderedIndexDescription,
    ViewSetting,
};
use serde::Serialize;

use super::blocks::Blocks;
use super::pages::Pages;
use super::scope::{parse_cid, Scope};
use crate::backup::BackupError;

/// Where a policy's body is stored.
const POLICY_PREFIX: &str = "/zanzibar/policy/";

/// Every version's record, collection by collection, oldest first. Each
/// says whether its collection is `@branchable`, as its active version does,
/// so a file written before a definition block carried the flag still
/// restores it. Each also carries what no definition block does: the
/// collection set its relations may form, and both sides of each relation
/// with the fields a block leaves out (`defra.backup.car.import.relations`).
pub(super) fn versions(scope: &Scope) -> crate::Result<Vec<VersionState>> {
    let mut records = Vec::new();
    for collection in &scope.collections {
        for version in &collection.versions {
            let mut record = VersionState::new(
                collection.id,
                parse_cid(&version.version_id)?,
                version.version_id == collection.active_version,
                indexes(version)?,
                version
                    .encrypted_indexes
                    .iter()
                    .map(|index| index.field_name.clone())
                    .collect(),
                version.policy.as_ref().map(|policy| PolicyRef {
                    id: policy.id.clone(),
                    resource: policy.resource_name.clone(),
                }),
            )
            .with_branchable(collection.branchable);
            record = record.with_embedded_only(version.is_embedded_only);
            let metadata = field_metadata(version)?;
            if !metadata.is_empty() {
                record = record.with_field_metadata(metadata);
            }
            let embeddings: Vec<VectorEmbeddingState> = version
                .vector_embeddings
                .iter()
                .map(embedding_state)
                .collect();
            if !embeddings.is_empty() {
                record = record.with_vector_embeddings(embeddings);
            }
            let relations = relations(version)?;
            if !relations.is_empty() {
                // The order is written with the relations, and only then: a
                // collection with no relation needs none, and its record is
                // the bytes it was before these keys existed.
                record = record.with_field_order(
                    version
                        .fields
                        .iter()
                        .map(|field| field.name.clone())
                        .collect(),
                );
            }
            record = record.with_relations(relations);
            if version.query.is_some() {
                record = record.with_view(ViewState {
                    storage: version.view_storage.name().to_owned(),
                    head_merge: version.view_head_merge.name().to_owned(),
                    source_retention: version.view_source_retention.name().to_owned(),
                });
            }
            if let Some(set) = &version.collection_set {
                record = record.with_collection_set(CollectionSetRef {
                    id: parse_cid(&set.collection_set_id)?,
                    relative_id: set.relative_id,
                });
            }
            records.push(record);
        }
    }
    Ok(records)
}

/// The field defaults and size constraints a version carries that no field
/// definition block states, in field order. Written only for a field with one.
fn field_metadata(version: &CollectionVersion) -> crate::Result<Vec<FieldMetadata>> {
    let mut metadata = Vec::new();
    for field in &version.fields {
        let default_value = match field
            .default_value
            .as_ref()
            .filter(|value| !value.is_null())
        {
            Some(value) => Some(serde_json::to_string(value).map_err(|error| {
                BackupError::Corrupt(format!(
                    "collection {} field {} default value does not encode: {error}",
                    version.name, field.name
                ))
            })?),
            None => None,
        };
        if default_value.is_none() && field.size == 0 {
            continue;
        }
        metadata.push(FieldMetadata {
            name: field.name.clone(),
            default_value,
            size: field.size,
        });
    }
    Ok(metadata)
}

fn embedding_state(embedding: &schema::VectorEmbeddingDescription) -> VectorEmbeddingState {
    VectorEmbeddingState {
        field_name: embedding.field_name.clone(),
        fields: embedding.fields.clone(),
        model: embedding.model.clone(),
        provider: embedding.provider.clone(),
        template: embedding.template.clone(),
        url: embedding.url.clone(),
        max_tokens: embedding.max_tokens,
    }
}

/// Every relation field of `version`, both sides, in field order.
///
/// A relation's secondary side and a self-reference that names no relative
/// are local-only: they are in no field definition block, so the version an
/// import rebuilds from blocks alone has neither, and their whole shape goes
/// in the record. A field a block does carry needs only the relation it
/// belongs to and which side holds the ID, which no block states.
fn relations(version: &CollectionVersion) -> crate::Result<Vec<RelationField>> {
    let mut relations = Vec::new();
    for field in &version.fields {
        let Some(relation_name) = &field.relation_name else {
            continue;
        };
        let uncarried = match carried_by_a_block(field) {
            false => Some(UncarriedField {
                id: field.id.clone(),
                target: target(version, field)?,
                crdt: field.crdt_type.to_u8(),
                custom_crdt: field.crdt_type.custom_name().map(|name| name.to_string()),
            }),
            true => None,
        };
        relations.push(RelationField {
            name: field.name.clone(),
            relation_name: relation_name.clone(),
            primary: field.is_primary,
            uncarried,
        });
    }
    Ok(relations)
}

/// Whether a definition block states `field`'s kind and CRDT.
///
/// A relation's secondary side holds no value, so no block states it; a
/// self-reference that names no relative is this collection's own ID, and the
/// parser leaves it out of the blocks too. A block also omits whether a
/// relation side holds an array: a primary array relation written by a patch
/// would otherwise come back with `is_array` false. A patch writes a block for
/// the self-reference, holding no kind at all, never for the first. So a field
/// a block states is one whose FieldID is that block's CID: an empty ID is a
/// field nothing numbered, and a numeric one is a field a patch numbered
/// without a block to go with it.
fn carried_by_a_block(field: &FieldDescription) -> bool {
    field.id.parse::<Cid>().is_ok()
        && !field.is_secondary_relation()
        && !matches!(&field.kind, FieldKind::SelfRef { relative_id, .. } if relative_id.is_empty())
        && !(field.kind.is_relation() && field.kind.is_array())
}

/// What the relation field holds, for the field no block carries.
///
/// Most such fields are relations themselves: a secondary side, or a
/// self-reference that names no relative. The one exception is the ID field
/// beside a single-object relation, which holds a document ID and no
/// relation of its own kind, so its numeric kind is carried as it is.
fn target(version: &CollectionVersion, field: &FieldDescription) -> crate::Result<FieldTarget> {
    Ok(match &field.kind {
        FieldKind::Scalar(kind) => FieldTarget::Kind(*kind as u8),
        FieldKind::ScalarArray(kind) => FieldTarget::Kind(*kind as u8),
        FieldKind::Relation {
            collection_id,
            is_array,
        } => FieldTarget::Collection {
            id: parse_cid(collection_id)?,
            array: *is_array,
        },
        FieldKind::SelfRef {
            relative_id,
            is_array,
        } if relative_id.is_empty() => FieldTarget::This { array: *is_array },
        FieldKind::SelfRef {
            relative_id,
            is_array,
        } => FieldTarget::Relative {
            relative_id: relative_id.parse().map_err(|_| {
                BackupError::Corrupt(format!(
                    "collection {} field {} names relative {} in its set, which is not a number",
                    version.name, field.name, relative_id
                ))
            })?,
            array: *is_array,
        },
        FieldKind::Named { name, .. } => {
            return Err(BackupError::Corrupt(format!(
                "collection {} field {} relates to {name}, which is a name and no collection: \
                 the stored version was never resolved",
                version.name, field.name
            ))
            .into())
        }
        other => {
            return Err(BackupError::Corrupt(format!(
                "collection {} field {} is a relation with no target to carry: {other:?}",
                version.name, field.name
            ))
            .into())
        }
    })
}

/// A version's indexes, its full-text indexes among them.
fn indexes(version: &CollectionVersion) -> crate::Result<Vec<IndexDef>> {
    let mut defs = Vec::with_capacity(version.indexes.len() + version.fulltext_indexes.len());
    for index in &version.indexes {
        defs.push(index_def(index)?);
    }
    for index in &version.fulltext_indexes {
        defs.push(IndexDef {
            name: crate::index::fulltext_index_name(&index.field_name),
            unique: false,
            fields: vec![IndexField {
                name: index.field_name.clone(),
                descending: false,
            }],
            kind: IndexKind::Fulltext,
            config: to_ipld(index)?,
        });
    }
    Ok(defs)
}

fn index_def(index: &IndexDescription) -> crate::Result<IndexDef> {
    let (kind, config) = match &index.kind {
        None => (
            IndexKind::Ordered,
            to_ipld(&OrderedIndexDescription::default())?,
        ),
        Some(schema::IndexKind::Ordered(config)) => (IndexKind::Ordered, to_ipld(config)?),
        Some(schema::IndexKind::Vector(config)) => (IndexKind::Vector, to_ipld(config)?),
        Some(schema::IndexKind::FullText(config)) => (IndexKind::Fulltext, to_ipld(config)?),
    };
    Ok(IndexDef {
        name: index.name.clone(),
        unique: index.unique,
        fields: index
            .fields
            .iter()
            .map(|field| IndexField {
                name: field.name.clone(),
                descending: field.descending,
            })
            .collect(),
        kind,
        config,
    })
}

/// `value` as the IPLD its DAG-CBOR form decodes to.
fn to_ipld<T>(value: &T) -> crate::Result<Ipld>
where
    T: Serialize,
{
    let bytes = serde_ipld_dagcbor::to_vec(value)
        .map_err(|error| BackupError::Corrupt(format!("index config does not encode: {error}")))?;
    Ok(serde_ipld_dagcbor::from_slice(&bytes)
        .map_err(|error| BackupError::Corrupt(format!("index config does not decode: {error}")))?)
}

/// The policies the export holds: every one but the node's own when it
/// covers every collection, else those its versions use; in ID order.
pub(super) async fn policies(
    acpstore: &NamespaceView,
    scope: &Scope,
    every: bool,
) -> crate::Result<Vec<PolicyState>> {
    let mut records = Vec::new();
    if every {
        let mut pages = Pages::new(acpstore.clone(), POLICY_PREFIX.as_bytes().to_vec());
        while let Some(pair) = pages.next().await? {
            let id = String::from_utf8_lossy(&pair.key[POLICY_PREFIX.len()..]).into_owned();
            if id == acp::NODE_POLICY_ID {
                continue;
            }
            records.push(PolicyState::new(id, body(&pair.value)?));
        }
        return Ok(records);
    }
    let mut ids: Vec<&str> = scope
        .collections
        .iter()
        .flat_map(|collection| &collection.versions)
        .filter_map(|version| version.policy.as_ref().map(|policy| policy.id.as_str()))
        .filter(|id| *id != acp::NODE_POLICY_ID)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let key = format!("{POLICY_PREFIX}{id}");
        if let Some(value) = acpstore.get_parts(key.as_bytes(), &[]).await? {
            records.push(PolicyState::new(id.to_owned(), body(&value)?));
        }
    }
    Ok(records)
}

fn body(value: &[u8]) -> crate::Result<String> {
    String::from_utf8(value.to_vec())
        .map_err(|_| BackupError::Corrupt("a stored policy is not UTF-8".into()).into())
}

/// One lens configuration between two versions, and the CID of its config
/// block.
pub(super) struct Lens {
    pub config: Cid,
    pub record: LensState,
}

/// The lenses between the covered versions, collection by collection,
/// oldest first; each configuration once.
pub(super) async fn lenses(blocks: &Blocks, scope: &Scope) -> crate::Result<Vec<Lens>> {
    let mut lenses = Vec::new();
    let mut seen: RapidHashSet<(String, String)> = RapidHashSet::default();
    for collection in &scope.collections {
        for version in &collection.versions {
            let Some(source) = &version.previous_version else {
                continue;
            };
            let Some(transform) = &source.transform else {
                continue;
            };
            if !seen.insert((
                source.source_collection_id.clone(),
                version.version_id.clone(),
            )) {
                continue;
            }
            let config = parse_cid(transform)?;
            let modules: LensConfigBlock = decode(blocks, &config).await?;
            let mut refs = Vec::with_capacity(modules.modules.len());
            for module in &modules.modules {
                let module: LensModuleBlock = decode(blocks, module).await?;
                let arguments = module
                    .arguments
                    .into_iter()
                    .map(|argument| (argument.key, Ipld::String(argument.value)))
                    .collect::<BTreeMap<String, Ipld>>();
                refs.push(LensRef {
                    wasm: module.lens,
                    inverse: module.inverse,
                    arguments,
                });
            }
            lenses.push(Lens {
                config,
                record: LensState::new(
                    parse_cid(&source.source_collection_id)?,
                    parse_cid(&version.version_id)?,
                    refs,
                ),
            });
        }
    }
    Ok(lenses)
}

async fn decode<T>(blocks: &Blocks, cid: &Cid) -> crate::Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let Some(bytes) = blocks.block(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    Ok(serde_ipld_dagcbor::from_slice(&bytes).map_err(|_| BackupError::UndecodableBlock(*cid))?)
}
