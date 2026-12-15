use schema::{
    carry_field_renames, definition_validation::validate_collection_changes, field_renames, CType,
    CollectionVersion, FieldDescription, FieldKind, FullTextIndexDescription,
};

fn article() -> CollectionVersion {
    let mut version = CollectionVersion::new(
        "Article",
        "v1",
        "articles",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::None),
            FieldDescription::new("2", "body", FieldKind::string(), CType::LwwRegister),
            FieldDescription::new("3", "title", FieldKind::string(), CType::LwwRegister),
        ],
    );
    version
        .fulltext_indexes
        .push(FullTextIndexDescription::new("body"));
    version
}

fn refused(old: &CollectionVersion, new: &CollectionVersion) {
    let error = validate_collection_changes(std::slice::from_ref(old), std::slice::from_ref(new))
        .unwrap_err();
    assert!(
        error.to_string().contains(&format!(
            "collection full-text indexes cannot be mutated. CollectionID: {}",
            new.version_id
        )),
        "{error}"
    );
}

#[test]
fn a_rename_carries_only_the_field_name() {
    let old = article();
    let mut new = old.clone();
    new.fields[1].name = "text".into();
    let renames = field_renames(&old, &new);
    carry_field_renames(&mut new, &renames);
    validate_collection_changes(std::slice::from_ref(&old), std::slice::from_ref(&new)).unwrap();
    new.fulltext_indexes[0].language = "german".into();
    refused(&old, &new);
}

#[test]
fn a_successor_cannot_replace_or_remove_the_active_index() {
    let old = article();
    let mut new = old.clone();
    new.version_id = "v2".into();
    new.fulltext_indexes[0].field_name = "title".into();
    refused(&old, &new);
    new.fulltext_indexes.clear();
    refused(&old, &new);
}

#[test]
fn a_patch_cannot_change_or_extend_the_list() {
    let old = article();
    let mut new = old.clone();
    new.fulltext_indexes
        .push(FullTextIndexDescription::new("title"));
    refused(&old, &new);
    let old = new.clone();
    new.fulltext_indexes[1].k1 = 2.0;
    refused(&old, &new);
    new.fulltext_indexes[1].k1 = old.fulltext_indexes[1].k1;
    new.fulltext_indexes[1].b = 0.5;
    refused(&old, &new);
}
