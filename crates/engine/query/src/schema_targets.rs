use std::sync::Arc;

use rapidhash::{HashMapExt, RapidHashMap};
use schema::{CollectionVersion, FieldDescription, FieldKind};

pub(crate) struct RelationNames<'schema> {
    absolute: RapidHashMap<&'schema str, &'schema str>,
    relative: RapidHashMap<(&'schema str, i32), &'schema str>,
}

impl<'schema> RelationNames<'schema> {
    pub(crate) fn new(collections: &'schema [Arc<CollectionVersion>]) -> Self {
        let mut absolute: RapidHashMap<_, _> = collections
            .iter()
            .map(|collection| (collection.collection_id.as_str(), collection.name.as_str()))
            .collect();
        let mut relative = RapidHashMap::new();
        for collection in collections {
            if !collection.version_id.is_empty() {
                absolute
                    .entry(collection.version_id.as_str())
                    .or_insert(collection.name.as_str());
            }
            if let Some(set) = &collection.collection_set {
                relative.insert(
                    (set.collection_set_id.as_str(), set.relative_id),
                    collection.name.as_str(),
                );
            }
        }
        Self { absolute, relative }
    }

    pub(crate) fn lookup<'collection>(
        &'collection self,
        from: &'collection CollectionVersion,
        kind: &FieldKind,
    ) -> Option<&'collection str> {
        match kind {
            FieldKind::SelfRef { relative_id, .. } if relative_id.is_empty() => Some(&from.name),
            FieldKind::SelfRef { relative_id, .. } => {
                let set = from.collection_set.as_ref()?;
                self.relative
                    .get(&(set.collection_set_id.as_str(), relative_id.parse().ok()?))
                    .copied()
            }
            _ => self.absolute.get(kind.relation_collection_id()?).copied(),
        }
    }

    pub(crate) fn target<'collection>(
        &'collection self,
        from: &'collection CollectionVersion,
        kind: &'collection FieldKind,
    ) -> Option<(&'collection str, bool)> {
        let id = kind.relation_collection_id()?;
        Some((self.lookup(from, kind).unwrap_or(id), kind.is_array()))
    }
}

/// Fields a SIMILARITY call can target, including embeddings stored on chunks.
pub(crate) fn similarity_targets<'schema>(
    collection: &'schema CollectionVersion,
    collections: &'schema [Arc<CollectionVersion>],
) -> impl Iterator<Item = &'schema FieldDescription> {
    let chunks = if collection.chunked_fields.is_empty() {
        &[]
    } else {
        collections
    };
    collection
        .fields
        .iter()
        .chain(chunks.iter().map(Arc::as_ref).flat_map(move |chunks| {
            chunks
                .vector_embeddings
                .iter()
                .filter_map(move |embedding| {
                    let name = &embedding.field_name;
                    collection
                        .chunk_embedding(name, [chunks])
                        .and_then(|target| target.field_by_name(name))
                })
        }))
}
