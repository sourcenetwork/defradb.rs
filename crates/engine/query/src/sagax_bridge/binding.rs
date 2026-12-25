//! Immutable snapshots binding collection versions to `sagax` collection ids, schemas and layouts.
//!
//! A [`Bindings`] only ever grows: [`Bindings::with_all`] returns a new snapshot, so readers never
//! wait. Ids are the version's deterministic hash probed to the first free slot, and
//! `catalog_version` is a content hash, so two processes that registered the same collections
//! agree on both. Modelled in `proofs/tla/SagaxCatalogPublish.tla` and
//! `proofs/lean/SagaxCatalogBinding.lean`.

use std::sync::Arc;

use rapidhash::RapidHashMap;
use sagax::{
    CollectionId, CollectionSchema, DataType, Digest32, FieldEncoding, FieldId, FieldSchema,
    LayoutEncoding, LayoutField, LayoutId, LayoutRegistry, LayoutSpec, MemoryCatalog,
};
use schema::CollectionVersion;

use super::dialect::{returned_only, scalar_kind_to_sagax};

/// One collection version registered with the shared engine.
pub(crate) struct CollectionBinding {
    pub(crate) id: CollectionId,
    pub(crate) collection: Arc<CollectionVersion>,
    /// `FieldId(idx)` -> `(field_name, sagax::DataType)`
    pub(crate) fields: Vec<(String, DataType)>,
    pub(crate) field_ids: RapidHashMap<String, FieldId>,
    pub(crate) field_names: Vec<String>,
}

impl CollectionBinding {
    fn build(id: CollectionId, collection: &Arc<CollectionVersion>) -> Self {
        let mut fields = Vec::new();
        let mut field_ids = RapidHashMap::default();
        let mut field_names = Vec::new();
        for desc in &collection.fields {
            let Some(dt) = scalar_kind_to_sagax(&desc.kind) else {
                continue;
            };
            let fid = FieldId(fields.len() as u32);
            field_names.push(desc.name.clone());
            field_ids.insert(desc.name.clone(), fid);
            fields.push((desc.name.clone(), dt));
        }
        Self {
            id,
            collection: collection.clone(),
            fields,
            field_ids,
            field_names,
        }
    }

    /// Look up field id and data type by field name, for a field a plan returns.
    pub(crate) fn field(&self, name: &str) -> Option<(FieldId, DataType)> {
        let fid = *self.field_ids.get(name)?;
        let dt = self.fields.get(fid.0 as usize)?.1.clone();
        Some((fid, dt))
    }

    /// [`Self::field`] for a field a plan filters, sorts, groups or aggregates on: `None` for
    /// one it may only return.
    pub(crate) fn compared_field(&self, name: &str) -> Option<(FieldId, DataType)> {
        let only_returned = self
            .collection
            .fields
            .iter()
            .any(|field| field.name == name && returned_only(&field.kind));
        if only_returned {
            return None;
        }
        self.field(name)
    }

    fn schema(&self) -> CollectionSchema {
        CollectionSchema {
            id: self.id,
            name: self.collection.name.clone(),
            fields: self
                .fields
                .iter()
                .enumerate()
                .map(|(idx, (name, dt))| FieldSchema {
                    id: FieldId(idx as u32),
                    name: name.clone(),
                    data_type: dt.clone(),
                    nullable: true,
                })
                .collect(),
        }
    }

    fn layout(&self) -> LayoutSpec {
        LayoutSpec {
            id: LayoutId::CollectionValue(self.id),
            encoding: LayoutEncoding::DefraDfv1(self.field_names.clone()),
            fields: self
                .fields
                .iter()
                .enumerate()
                .map(|(idx, (_, dt))| LayoutField {
                    field_id: FieldId(idx as u32),
                    wire_tag: idx as u32,
                    data_type: dt.clone(),
                    encoding: FieldEncoding::DefraCborScalar,
                })
                .collect(),
        }
    }
}

/// An immutable set of registered collections.
pub(crate) struct Bindings {
    by_version: RapidHashMap<String, Arc<CollectionBinding>>,
    by_id: RapidHashMap<CollectionId, Arc<CollectionBinding>>,
    pub(crate) catalog_version: u64,
    pub(crate) layout_digest: Digest32,
    /// Counts the snapshots that added a collection, so a publisher can tell one raced past it.
    pub(crate) generation: u64,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            by_version: RapidHashMap::default(),
            by_id: RapidHashMap::default(),
            catalog_version: 0,
            layout_digest: LayoutRegistry::new().digest(),
            generation: 0,
        }
    }
}

impl Bindings {
    /// A snapshot that also holds every collection of `collections` it lacks, ids probed in
    /// slice order, its catalog version and layout digest computed once.
    pub(crate) fn with_all(&self, collections: &[Arc<CollectionVersion>]) -> Bindings {
        let mut next = self.clone_snapshot();
        let mut added = false;
        for collection in collections {
            if next.by_version.contains_key(&collection.version_id) {
                continue;
            }
            let mut raw =
                sagax::hash_bytes(sagax::HASH_SEED, collection.version_id.as_bytes()) as u32;
            while next.by_id.contains_key(&CollectionId(raw)) {
                raw = raw.wrapping_add(1);
            }
            let binding = Arc::new(CollectionBinding::build(CollectionId(raw), collection));
            next.by_version
                .insert(collection.version_id.clone(), binding.clone());
            next.by_id.insert(binding.id, binding);
            added = true;
        }
        if added {
            next.catalog_version = next.content_hash();
            next.layout_digest = next.layouts().digest();
            next.generation = self.generation + 1;
        }
        next
    }

    fn clone_snapshot(&self) -> Bindings {
        Bindings {
            by_version: self.by_version.clone(),
            by_id: self.by_id.clone(),
            catalog_version: self.catalog_version,
            layout_digest: self.layout_digest,
            generation: self.generation,
        }
    }

    fn sorted(&self) -> Vec<&Arc<CollectionBinding>> {
        let mut all: Vec<_> = self.by_id.values().collect();
        all.sort_by_key(|b| b.id.0);
        all
    }

    fn content_hash(&self) -> u64 {
        let mut h = sagax::HASH_SEED;
        for b in self.sorted() {
            h = sagax::hash_bytes(h, &b.id.0.to_le_bytes());
            for (name, dt) in &b.fields {
                h = sagax::hash_bytes(h, &(name.len() as u32).to_le_bytes());
                h = sagax::hash_bytes(h, name.as_bytes());
                h = hash_data_type(h, dt);
            }
        }
        h
    }

    pub(crate) fn by_version(&self, version_id: &str) -> Option<&Arc<CollectionBinding>> {
        self.by_version.get(version_id)
    }

    pub(crate) fn by_id(&self, id: CollectionId) -> Option<&Arc<CollectionBinding>> {
        self.by_id.get(&id)
    }

    pub(crate) fn len(&self) -> usize {
        self.by_version.len()
    }

    /// The `sagax` catalog holding one schema per binding.
    pub(crate) fn catalog(&self) -> MemoryCatalog {
        let mut catalog = MemoryCatalog::new(self.catalog_version);
        for b in self.sorted() {
            catalog.insert_collection(b.schema());
        }
        catalog
    }

    /// The `sagax` layout registry holding one layout per binding.
    pub(crate) fn layouts(&self) -> LayoutRegistry {
        let mut layouts = LayoutRegistry::new();
        for b in self.sorted() {
            layouts.register(b.layout());
        }
        layouts
    }
}

fn data_type_tag(dt: &DataType) -> u8 {
    match dt {
        DataType::Null => 0,
        DataType::Bool => 1,
        DataType::Int64 => 2,
        DataType::Float64 => 3,
        DataType::Timestamp => 4,
        DataType::String => 5,
        DataType::Bytes => 6,
        DataType::Json => 7,
        DataType::List(_) => 8,
        DataType::FixedVector(_) => 9,
        DataType::Tuple(_) => 10,
    }
}

fn hash_data_type(h: u64, dt: &DataType) -> u64 {
    let h = sagax::hash_bytes(h, &[data_type_tag(dt)]);
    match dt {
        DataType::List(item) => hash_data_type(h, item),
        DataType::FixedVector(dim) => sagax::hash_bytes(h, &dim.to_le_bytes()),
        DataType::Tuple(items) => {
            let h = sagax::hash_bytes(h, &(items.len() as u32).to_le_bytes());
            items.iter().fold(h, hash_data_type)
        }
        DataType::Null
        | DataType::Bool
        | DataType::Int64
        | DataType::Float64
        | DataType::Timestamp
        | DataType::String
        | DataType::Bytes
        | DataType::Json => h,
    }
}
