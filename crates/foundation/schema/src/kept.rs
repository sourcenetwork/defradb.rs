//! What parsing an SDL needs to know of the stored collections it keeps.

use std::borrow::Borrow;

use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};

use crate::same_definition::target_name;
use crate::{CollectionVersion, VectorIndexDescription};

/// The other side of a kept collection's relation, as it is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counterpart {
    /// It stated `@primary`, so the kept collection's side is the other one.
    pub states_primary: bool,
    pub is_array: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RelationSide {
    collection: String,
    target: String,
    relation: String,
}

/// The active stored collections an SDL may keep, by name: the ID each has,
/// whether it is a placeholder, the other side of each of its relations, which
/// the SDL may leave out, and the settings of each of its vector indexes, which
/// are not judged again when the SDL keeps them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptCollections {
    ids: RapidHashMap<String, String>,
    placeholders: RapidHashSet<String>,
    counterparts: RapidHashMap<RelationSide, Counterpart>,
    vector_indexes: RapidHashMap<String, Vec<(String, VectorIndexDescription)>>,
}

impl KeptCollections {
    pub fn of<V>(stored: &[V]) -> Self
    where
        V: Borrow<CollectionVersion>,
    {
        let active: Vec<&CollectionVersion> = stored
            .iter()
            .map(Borrow::borrow)
            .filter(|version: &&CollectionVersion| version.is_active)
            .collect();
        let mut sides: RapidHashMap<RelationSide, (bool, bool)> = RapidHashMap::new();
        for owner in &active {
            for field in owner.fields.iter().filter(|f| f.kind.is_relation()) {
                let (Some(relation), Some(target)) = (
                    field.relation_name.clone(),
                    target_name(&field.kind, owner, &active),
                ) else {
                    continue;
                };
                let side = RelationSide {
                    collection: owner.name.clone(),
                    target,
                    relation,
                };
                sides.insert(side, (field.is_primary, field.kind.is_array()));
            }
        }
        let counterparts = sides
            .iter()
            .filter(|(side, _)| side.collection != side.target)
            .map(|(side, (primary, is_array))| {
                let kept = RelationSide {
                    collection: side.target.clone(),
                    target: side.collection.clone(),
                    relation: side.relation.clone(),
                };
                // Two single sides are primary together only if neither stated it.
                let kept_is_primary = sides.get(&kept).is_some_and(|(primary, _)| *primary);
                let counterpart = Counterpart {
                    states_primary: *primary && !kept_is_primary,
                    is_array: *is_array,
                };
                (kept, counterpart)
            })
            .collect();
        Self {
            ids: active
                .iter()
                .map(|version| (version.name.clone(), version.collection_id.clone()))
                .collect(),
            placeholders: active
                .iter()
                .filter(|version| version.is_placeholder)
                .map(|version| version.name.clone())
                .collect(),
            counterparts,
            vector_indexes: active
                .iter()
                .map(|version| {
                    let indexes = version
                        .indexes
                        .iter()
                        .filter_map(|index| Some((index.name.clone(), *index.vector()?)))
                        .collect();
                    (version.name.clone(), indexes)
                })
                .collect(),
        }
    }

    /// Only what concerns the collections called `names`.
    pub fn named(mut self, names: &[String]) -> Self {
        self.ids.retain(|name, _| names.contains(name));
        self.placeholders.retain(|name| names.contains(name));
        self.counterparts
            .retain(|side, _| names.contains(&side.collection));
        self.vector_indexes.retain(|name, _| names.contains(name));
        self
    }

    /// Whether the stored collection `collection` has a vector index called
    /// `name` that `settings` names: an index the SDL keeps rather than
    /// creates. The legacy DiskANN `lBuild` allowance is applied per index,
    /// as in `same_definition` (`DiskAnnLBuild.kept`): a stored 100 is kept by
    /// an SDL that says 64, and not the other way round.
    pub fn keeps_vector_index(
        &self,
        collection: &str,
        name: &str,
        settings: &VectorIndexDescription,
    ) -> bool {
        self.vector_indexes.get(collection).is_some_and(|indexes| {
            indexes
                .iter()
                .any(|(kept, held)| kept == name && held.same_l_build_as_new(settings))
        })
    }

    /// The ID the stored collection `name` has, if there is one.
    pub fn id(&self, name: &str) -> Option<&String> {
        self.ids.get(name)
    }

    /// Whether the stored collection `name` exists and is not a placeholder.
    pub fn holds_concrete(&self, name: &str) -> bool {
        self.ids.contains_key(name) && !self.placeholders.contains(name)
    }

    /// The stored side in `target` of the relation `relation` of `collection`,
    /// when `collection` is stored.
    pub fn counterpart(
        &self,
        collection: &str,
        target: &str,
        relation: &str,
    ) -> Option<Counterpart> {
        self.id(collection)?;
        let side = RelationSide {
            collection: collection.to_owned(),
            target: target.to_owned(),
            relation: relation.to_owned(),
        };
        self.counterparts.get(&side).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CType, FieldDescription, FieldKind};

    /// The collection `name` with one side of a relation to the other one.
    fn side(name: &str, target: &str, primary: bool, is_array: bool) -> CollectionVersion {
        let mut field = FieldDescription::new(
            "",
            "other",
            FieldKind::relation(target, is_array),
            CType::None,
        )
        .with_relation_name("related");
        field.is_primary = primary;
        let mut version = CollectionVersion::new(name, name, name, vec![field]);
        version.is_active = true;
        version
    }

    fn counterpart_of_book(author: (bool, bool), book: bool) -> Option<Counterpart> {
        let stored = [
            side("Author", "Book", author.0, author.1),
            side("Book", "Author", book, false),
        ];
        KeptCollections::of(&stored).counterpart("Book", "Author", "related")
    }

    #[test]
    fn a_counterpart_stated_primary_when_only_it_is() {
        for (author, book, states_primary) in [
            (true, false, true),
            (false, true, false),
            // Both are primary only when neither stated it.
            (true, true, false),
        ] {
            let counterpart = counterpart_of_book((author, false), book).unwrap();
            assert_eq!(counterpart.states_primary, states_primary);
            assert!(!counterpart.is_array);
        }
        let list = counterpart_of_book((false, true), true).unwrap();
        assert_eq!((list.states_primary, list.is_array), (false, true));
    }

    #[test]
    fn only_active_collections_are_kept() {
        let mut author = side("Author", "Book", true, false);
        author.is_active = false;
        let kept = KeptCollections::of(&[author, side("Book", "Author", false, false)]);
        assert_eq!(kept.id("Author"), None);
        assert!(kept.id("Book").is_some());
        assert_eq!(kept.counterpart("Book", "Author", "related"), None);
    }

    #[test]
    fn what_concerns_other_names_is_left_out() {
        let stored = [
            side("Author", "Book", true, false),
            side("Book", "Author", false, false),
        ];
        let kept = KeptCollections::of(&stored).named(&["Book".to_owned()]);
        assert_eq!(kept.id("Author"), None);
        assert!(kept.counterpart("Book", "Author", "related").is_some());
        assert_eq!(kept.counterpart("Author", "Book", "related"), None);
    }
}
