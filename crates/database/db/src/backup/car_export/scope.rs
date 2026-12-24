//! The collections an export covers: the ones it names with their chunk
//! collections, or every collection, each with its versions oldest first.

use cid::Cid;
use datastore::NamespaceView;
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, PolicyDescription};
use storage::keys::systemstore::CollectionNameKey;

use super::pages::Pages;
use crate::backup::BackupError;
use crate::definition::loader::get_collections_by_collection_id;
use crate::txn::DbTxn;

/// One collection an export covers.
pub(super) struct Covered {
    /// Its active name.
    pub name: String,
    /// Its collection ID: the CID of its first definition block.
    pub id: Cid,
    /// The short ID its documents and heads are stored under.
    pub short_id: u32,
    /// Whether it holds the chunks of another collection's field.
    pub chunk: bool,
    /// Whether its history is a DAG of its own (`@branchable`).
    pub branchable: bool,
    /// The policy of its active version.
    pub policy: Option<PolicyDescription>,
    /// Its active version's ID.
    pub active_version: String,
    /// Every version, oldest first.
    pub versions: Vec<CollectionVersion>,
}

/// The collections an export covers, in name order.
pub(super) struct Scope {
    pub collections: Vec<Covered>,
    by_short_id: RapidHashMap<u32, usize>,
}

impl Scope {
    /// The covered collection whose documents are stored under `short_id`.
    pub fn by_short_id(&self, short_id: u32) -> Option<&Covered> {
        self.by_short_id
            .get(&short_id)
            .map(|index| &self.collections[*index])
    }
}

/// The collections `chosen` names and their chunk collections, or every
/// collection when it names none. A name the node does not have is refused,
/// and so is a collection with no blocks to export: leaving it out silently
/// would lose its documents.
pub(super) async fn resolve(
    txn: &DbTxn,
    systemstore: &NamespaceView,
    chosen: &[String],
) -> crate::Result<Scope> {
    let all = collection_names(systemstore).await?;
    let mut names: Vec<String> = match chosen.is_empty() {
        true => all.clone(),
        false => {
            let known: RapidHashSet<&str> = all.iter().map(String::as_str).collect();
            for name in chosen {
                if !known.contains(name.as_str()) {
                    return Err(BackupError::CollectionNotFound(name.clone()).into());
                }
            }
            chosen.to_vec()
        }
    };
    let mut collections = Vec::with_capacity(names.len());
    let mut by_short_id = RapidHashMap::default();
    let mut index = 0;
    while index < names.len() {
        let name = names[index].clone();
        index += 1;
        let Some(collection) = txn.get_collection(&name).await? else {
            return Err(BackupError::CollectionNotFound(name).into());
        };
        let short_id = collection.resolved_root_id();
        if by_short_id.contains_key(&short_id) {
            continue;
        }
        let active = collection.schema();
        active.require_history("a block backup")?;
        for chunked in &active.chunked_fields {
            let chunk_name = chunked.collection(&active.name);
            if !names.contains(&chunk_name) && all.contains(&chunk_name) {
                names.push(chunk_name);
            }
        }
        let id = parse_cid(&active.collection_id)?;
        let versions = oldest_first(
            get_collections_by_collection_id(systemstore, &active.collection_id).await?,
        );
        by_short_id.insert(short_id, collections.len());
        collections.push(Covered {
            name,
            id,
            short_id,
            chunk: active.chunk_of.is_some(),
            branchable: active.is_branchable,
            policy: active.policy.clone(),
            active_version: active.version_id.clone(),
            versions,
        });
    }
    let mut order: Vec<usize> = (0..collections.len()).collect();
    order.sort_by(|a, b| collections[*a].name.cmp(&collections[*b].name));
    let mut sorted: Vec<Option<Covered>> = collections.into_iter().map(Some).collect();
    let collections: Vec<Covered> = order
        .into_iter()
        .filter_map(|index| sorted[index].take())
        .collect();
    let by_short_id = collections
        .iter()
        .enumerate()
        .map(|(index, covered)| (covered.short_id, index))
        .collect();
    Ok(Scope {
        collections,
        by_short_id,
    })
}

/// Every collection's active name, in name order.
async fn collection_names(systemstore: &NamespaceView) -> crate::Result<Vec<String>> {
    let prefix = CollectionNameKey::name_prefix();
    let start = prefix.len();
    let mut pages = Pages::new(systemstore.clone(), prefix).keys_only();
    let mut names = Vec::new();
    while let Some(pair) = pages.next().await? {
        if let Ok(name) = std::str::from_utf8(&pair.key[start..]) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// `versions` with each one after the version it migrates from, ties in
/// version ID order.
fn oldest_first(mut versions: Vec<CollectionVersion>) -> Vec<CollectionVersion> {
    let index: RapidHashMap<&str, usize> = versions
        .iter()
        .enumerate()
        .map(|(position, version)| (version.version_id.as_str(), position))
        .collect();
    let mut depth = vec![None::<usize>; versions.len()];
    for start in 0..versions.len() {
        let mut chain = Vec::new();
        let mut at = Some(start);
        let mut base = 0;
        while let Some(position) = at {
            if let Some(known) = depth[position] {
                base = known + 1;
                break;
            }
            if chain.contains(&position) {
                break;
            }
            chain.push(position);
            at = versions[position]
                .previous_version
                .as_ref()
                .and_then(|source| index.get(source.source_collection_id.as_str()).copied());
        }
        for position in chain.into_iter().rev() {
            depth[position] = Some(base);
            base += 1;
        }
    }
    let mut keyed: Vec<(usize, CollectionVersion)> = depth
        .into_iter()
        .map(Option::unwrap_or_default)
        .zip(versions.drain(..))
        .collect();
    keyed.sort_by(|(a_depth, a), (b_depth, b)| {
        a_depth
            .cmp(b_depth)
            .then_with(|| a.version_id.cmp(&b.version_id))
    });
    keyed.into_iter().map(|(_, version)| version).collect()
}

/// The CID `text` names.
pub(super) fn parse_cid(text: &str) -> crate::Result<Cid> {
    text.parse::<Cid>()
        .map_err(|error| BackupError::Corrupt(format!("invalid CID {text}: {error}")).into())
}
