//! The state records of an export: what a node needs besides blocks to
//! rebuild its collections. Each carries a definition, never node-local
//! bytes (`defra.backup.car.format.state`).

use std::collections::BTreeMap;

use car::record::{
    IndexDef, IndexField, IndexKind, LensRef, LensState, PolicyRef, PolicyState, VersionState,
};
use cid::Cid;
use datastore::NamespaceView;
use defra_core::{LensConfigBlock, LensModuleBlock};
use ipld_core::ipld::Ipld;
use rapidhash::RapidHashSet;
use schema::{CollectionVersion, IndexDescription, OrderedIndexDescription};
use serde::Serialize;

use super::blocks::Blocks;
use super::pages::Pages;
use super::scope::{parse_cid, Scope};
use crate::backup::BackupError;

/// Where a policy's body is stored.
const POLICY_PREFIX: &str = "/zanzibar/policy/";

/// Every version's record, collection by collection, oldest first. Each
/// says whether its collection is `@branchable`, as its active version
/// does: a definition block commits to that only under a governance root.
pub(super) fn versions(scope: &Scope) -> crate::Result<Vec<VersionState>> {
    let mut records = Vec::new();
    for collection in &scope.collections {
        for version in &collection.versions {
            records.push(
                VersionState::new(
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
                .with_branchable(collection.branchable),
            );
        }
    }
    Ok(records)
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
