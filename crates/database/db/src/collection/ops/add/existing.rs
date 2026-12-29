//! The collections of an SDL that exist already, when the caller asked to
//! keep a same one rather than refuse it.

use rapidhash::RapidHashMap;
use schema::{CollectionVersion, IfExists};

use super::AddCollectionError;

/// The collections of one add: those still to create, and the existing
/// versions kept in place of the rest.
pub(crate) struct Sorted {
    pub(crate) create: Vec<CollectionVersion>,
    kept: Vec<CollectionVersion>,
    order: Vec<String>,
}

impl Sorted {
    /// Sort `parsed` against the collections a transaction sees.
    pub(crate) fn new(
        mut parsed: Vec<CollectionVersion>,
        existing: &[CollectionVersion],
        if_exists: IfExists,
    ) -> Result<Self, AddCollectionError> {
        let order = parsed.iter().map(|c| c.name.clone()).collect();
        if if_exists == IfExists::Refuse {
            return Ok(Self {
                create: parsed,
                kept: Vec::new(),
                order,
            });
        }
        let pool: Vec<_> = parsed.iter().chain(existing).cloned().collect();
        let mut kept = Vec::new();
        for collection in &mut parsed {
            let Some(found) = existing
                .iter()
                .find(|version| version.is_active && version.name == collection.name)
            else {
                continue;
            };
            // Compare the columns this declaration would actually store.
            crate::index::ordered::resolve_declared_indexes(collection)
                .map_err(AddCollectionError::wrapping)?;
            if !schema::same_definition(collection, &pool, found, existing) {
                return Err(AddCollectionError::DefinitionDiffers(
                    collection.name.clone(),
                ));
            }
            kept.push(found.clone());
        }
        let create = parsed
            .into_iter()
            .filter(|c| !kept.iter().any(|k| k.name == c.name))
            .collect();
        Ok(Self {
            create,
            kept,
            order,
        })
    }

    /// The collections to answer with, in the order the SDL parsed: each one
    /// `created` or kept.
    pub(crate) fn answer(self, created: Vec<CollectionVersion>) -> Vec<CollectionVersion> {
        if self.kept.is_empty() {
            return created;
        }
        let mut all: RapidHashMap<String, CollectionVersion> = created
            .into_iter()
            .chain(self.kept)
            .map(|c| (c.name.clone(), c))
            .collect();
        self.order
            .iter()
            .filter_map(|name| all.remove(name))
            .collect()
    }
}
