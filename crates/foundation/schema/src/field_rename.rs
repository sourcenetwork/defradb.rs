//! Carrying what names a field over a rename.
//!
//! A lensed patch may rename an existing field while keeping its identity: the
//! same field ID under another name. Everything in a version that names a field
//! by name has to follow it, or the new version points at a name it no longer
//! has: the indexes name each indexed field, a full-text index names the field
//! it indexes, and a vector embedding names both the field it fills and the
//! fields it reads. An encrypted index is left out: its search artifacts are
//! keyed by the field's name, so carrying it would hide every document indexed
//! before the rename; a rename of its field stays refused.
//!
//! A rename therefore rewrites them in the new version, and the index check
//! that refuses an index over a field a version does not have passes. An index
//! whose field the patch *drops* names a name that no surviving field carries,
//! so it is left alone and stays refused.
//!
//! The same rewrite decides whether a patch changed the indexes at all
//! (`validate_indexes_not_modified`): the old version's indexes, carried over
//! the same renames, compare equal to the new version's.

use rapidhash::{HashMapExt, RapidHashMap};

use crate::{
    CollectionVersion, FullTextIndexDescription, IndexDescription, IndexKind,
    VectorEmbeddingDescription,
};

/// The prefix of a full-text index's derived name.
pub const FULLTEXT_INDEX_PREFIX: &str = "__fulltext__:";

/// The name of the full-text index over `field`.
pub fn fulltext_index_name(field: &str) -> String {
    format!("{FULLTEXT_INDEX_PREFIX}{field}")
}

/// The fields `new` renames from `old`, as old name to new name.
///
/// A field is renamed when it keeps a non-empty ID, has another name, and the
/// old name names no field of `new`: a name still in use may belong to a copy
/// or to a swap, which a by-name rename could not follow safely.
pub fn field_renames(
    old: &CollectionVersion,
    new: &CollectionVersion,
) -> RapidHashMap<String, String> {
    let old_by_id: RapidHashMap<&str, &str> = old
        .fields
        .iter()
        .filter(|field| !field.id.is_empty())
        .map(|field| (field.id.as_str(), field.name.as_str()))
        .collect();
    let new_names: rapidhash::RapidHashSet<&str> =
        new.fields.iter().map(|field| field.name.as_str()).collect();
    let mut renames = RapidHashMap::new();
    for field in new.fields.iter().filter(|field| !field.id.is_empty()) {
        let Some(old_name) = old_by_id.get(field.id.as_str()) else {
            continue;
        };
        if *old_name != field.name.as_str() && !new_names.contains(*old_name) {
            renames.insert((*old_name).to_string(), field.name.clone());
        }
    }
    renames
}

fn carried(name: &mut String, renames: &RapidHashMap<String, String>) {
    if let Some(new_name) = renames.get(name.as_str()) {
        name.clone_from(new_name);
    }
}

/// `index` with each field reference carried to its new name. A full-text
/// index's derived name carries its field with it.
pub fn carried_index(
    index: &IndexDescription,
    renames: &RapidHashMap<String, String>,
) -> IndexDescription {
    let mut index = index.clone();
    for field in &mut index.fields {
        carried(&mut field.name, renames);
    }
    if let Some(IndexKind::FullText(fulltext)) = &mut index.kind {
        if renames.contains_key(fulltext.field_name.as_str()) {
            *fulltext = carried_fulltext(fulltext, renames);
            index.name = fulltext_index_name(&fulltext.field_name);
        }
    }
    index
}

/// `fulltext` with its indexed field carried to its new name.
pub fn carried_fulltext(
    fulltext: &FullTextIndexDescription,
    renames: &RapidHashMap<String, String>,
) -> FullTextIndexDescription {
    let mut fulltext = fulltext.clone();
    carried(&mut fulltext.field_name, renames);
    fulltext
}

/// `embedding` with the field it fills and the fields it reads carried to
/// their new names.
pub fn carried_embedding(
    embedding: &VectorEmbeddingDescription,
    renames: &RapidHashMap<String, String>,
) -> VectorEmbeddingDescription {
    let mut embedding = embedding.clone();
    carried(&mut embedding.field_name, renames);
    for field in &mut embedding.fields {
        carried(field, renames);
    }
    embedding
}

/// `version` with everything in it that names a field naming the field's new
/// name.
pub fn carry_field_renames(
    version: &mut CollectionVersion,
    renames: &RapidHashMap<String, String>,
) {
    if renames.is_empty() {
        return;
    }
    for index in &mut version.indexes {
        *index = carried_index(index, renames);
    }
    for fulltext in &mut version.fulltext_indexes {
        *fulltext = carried_fulltext(fulltext, renames);
    }
    for embedding in &mut version.vector_embeddings {
        *embedding = carried_embedding(embedding, renames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CType, FieldDescription, FieldKind, FullTextIndexDescription, IndexDescription};

    fn version(fields: &[(&str, &str)]) -> CollectionVersion {
        CollectionVersion::new(
            "Users",
            "v",
            "col-users",
            fields
                .iter()
                .map(|(id, name)| {
                    FieldDescription::new(*id, *name, FieldKind::string(), CType::LwwRegister)
                })
                .collect(),
        )
    }

    fn renamed() -> (CollectionVersion, CollectionVersion) {
        (
            version(&[("1", "name"), ("2", "age")]),
            version(&[("1", "fullName"), ("2", "age")]),
        )
    }

    #[test]
    fn a_rename_follows_the_field_id() {
        let (old, new) = renamed();
        let renames = field_renames(&old, &new);
        assert_eq!(renames.len(), 1);
        assert_eq!(renames.get("name").map(String::as_str), Some("fullName"));
    }

    #[test]
    fn a_name_still_in_use_is_not_a_rename() {
        let old = version(&[("1", "name")]);
        let new = version(&[("1", "fullName"), ("3", "name")]);
        assert!(field_renames(&old, &new).is_empty());
    }

    #[test]
    fn an_index_follows_a_rename() {
        let (old, mut new) = renamed();
        new.indexes = vec![IndexDescription::new("Users_name_ASC").with_field("name", false)];
        let renames = field_renames(&old, &new);
        carry_field_renames(&mut new, &renames);
        assert_eq!(new.indexes[0].fields[0].name, "fullName");
        assert_eq!(new.indexes[0].name, "Users_name_ASC");
    }

    #[test]
    fn a_full_text_index_takes_the_new_name() {
        let (old, mut new) = renamed();
        let fulltext = FullTextIndexDescription::new("name");
        new.fulltext_indexes = vec![fulltext.clone()];
        new.indexes = vec![IndexDescription {
            kind: Some(IndexKind::FullText(fulltext)),
            ..IndexDescription::new("__fulltext__:name").with_field("name", false)
        }];
        let renames = field_renames(&old, &new);
        carry_field_renames(&mut new, &renames);
        assert_eq!(new.fulltext_indexes[0].field_name, "fullName");
        assert_eq!(new.indexes[0].name, "__fulltext__:fullName");
        assert_eq!(new.indexes[0].fields[0].name, "fullName");
    }

    #[test]
    fn an_embedding_follows_a_rename() {
        let (old, mut new) = renamed();
        new.vector_embeddings = vec![VectorEmbeddingDescription::new("vec", "model", "openai")
            .with_fields(vec!["name".into()])];
        let renames = field_renames(&old, &new);
        carry_field_renames(&mut new, &renames);
        assert_eq!(new.vector_embeddings[0].fields, ["fullName"]);
        assert_eq!(new.vector_embeddings[0].field_name, "vec");
    }

    #[test]
    fn a_dropped_field_is_not_carried() {
        let old = version(&[("1", "name")]);
        let new = version(&[("2", "age")]);
        let mut indexed = new.clone();
        indexed.indexes = vec![IndexDescription::new("by_name").with_field("name", false)];
        let renames = field_renames(&old, &new);
        carry_field_renames(&mut indexed, &renames);
        assert_eq!(indexed.indexes[0].fields[0].name, "name");
    }

    #[test]
    fn a_version_missing_an_index_field_names_it() {
        let mut version = CollectionVersion::new(
            "Users",
            "v",
            "col-users",
            vec![FieldDescription::new(
                "1",
                "name",
                FieldKind::string(),
                CType::LwwRegister,
            )],
        );
        assert!(version.missing_index_fields().is_empty());
        version.indexes = vec![IndexDescription::new("bad").with_field("missing", false)];
        version.fulltext_indexes = vec![FullTextIndexDescription::new("body")];
        let missing = version.missing_index_fields();
        assert_eq!(missing.len(), 2);
        assert!(missing[0].contains("index 'bad' references field 'missing'"));
        assert!(missing[1].contains("full-text index on field 'body'"));
    }
}
