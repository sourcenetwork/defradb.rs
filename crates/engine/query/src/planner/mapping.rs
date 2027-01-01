//! Document mapping utilities for query planning
//!
//! Contains methods for building DocumentMapping structures that track
//! field positions and rendering keys for query results.

use schema::CollectionVersion;

use crate::blob_select::is_blob_field;
use crate::document::{BlobRead, DocumentMapping};
use crate::error::{QueryError, Result};
use crate::mapper::{Filter, Requestable, Select};

use super::builder::Planner;

/// The filters an aggregate applies to its target's documents, which run
/// against the same mapping as the rest of the select.
fn aggregate_target_filters(select: &Select) -> impl Iterator<Item = &Filter> {
    select
        .fields
        .iter()
        .filter_map(|field| match field {
            Requestable::Aggregate(agg) => Some(agg.targets.iter()),
            _ => None,
        })
        .flatten()
        .filter_map(|target| target.filter.as_ref())
}

impl Planner {
    /// Build the document mapping for a Select operation.
    ///
    /// IMPORTANT: _docID is ALWAYS placed at index 0 because Doc::doc_id() expects it there.
    /// TypeJoinOne/TypeJoinMany use doc_id() to match related documents.
    pub(super) fn build_mapping(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Result<DocumentMapping> {
        let mut mapping = DocumentMapping::new();

        let mut doc_id_requested = false;

        mapping.add(0, "_docID");
        for requestable in &select.fields {
            if let Requestable::Field(field) = requestable {
                if field.name == "_docID" {
                    // Later aliases get an index of their own, as other fields do.
                    let index = if doc_id_requested {
                        let index = mapping.next_index();
                        mapping.add(index, "_docID");
                        index
                    } else {
                        0
                    };
                    mapping.add_render_key(index, field.output_name());
                    doc_id_requested = true;
                }
            }
        }

        for requestable in &select.fields {
            match requestable {
                Requestable::Field(field) => {
                    if field.name == "_docID" {
                        continue;
                    }
                    if field.name == "GROUP" {
                        let index = mapping.next_index();
                        mapping.add(index, "GROUP");
                        mapping.add_render_key(index, field.output_name());
                        continue;
                    }
                    if field.name == "__typename" {
                        mapping.set_type_name(&select.collection_name);
                        let index = mapping.first_index_of_name("__typename").unwrap();
                        mapping.add_render_key(index, field.output_name());
                        continue;
                    }
                    if field.name == "_deleted" {
                        let index = mapping.next_index();
                        mapping.add(index, "_deleted");
                        mapping.add_render_key(index, field.output_name());
                        continue;
                    }
                    if collection.field_by_name(&field.name).is_none() {
                        return Err(QueryError::undefined_field(&field.name, &collection.name));
                    }
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, &field.name);
                    mapping.add_render_key(index, field.output_name());
                }
                Requestable::Select(nested_select) => {
                    if nested_select.field.name == "GROUP" {
                        let index = mapping.next_index();
                        mapping.add(index, "GROUP");
                        mapping.add_render_key(index, nested_select.field.output_name());

                        let child_mapping =
                            self.build_group_child_mapping(nested_select, collection)?;
                        mapping.set_child_at(index, child_mapping);
                        continue;
                    }
                    let index = mapping.next_index();
                    mapping.add(index, &nested_select.field.name);
                    mapping.add_render_key(index, nested_select.field.output_name());
                }
                Requestable::Aggregate(agg) => {
                    let index = mapping.next_index();
                    let name = agg.aggregate_type.as_str();
                    mapping.add(index, name);
                    mapping.add_render_key(index, agg.output_name());
                }
                Requestable::Similarity(sim) => {
                    let index = mapping.next_index();
                    mapping.add(index, "SIMILARITY");
                    mapping.add_render_key(index, sim.output_name());
                }
                Requestable::FullTextSearch(fts) => {
                    let index = mapping.next_index();
                    mapping.add(index, "BM25");
                    mapping.add_render_key(index, fts.output_name());
                }
                Requestable::Blob(blob) => {
                    if is_blob_field(collection, &blob.field.name) {
                        let index = mapping.next_index();
                        mapping.add_schema_field_named(collection, index, &blob.field.name);
                        mapping.add_blob_render_key(
                            index,
                            blob.field.output_name(),
                            BlobRead::of(blob, &collection.name),
                        );
                    } else {
                        if collection.field_by_name(&blob.field.name).is_none() {
                            return Err(QueryError::undefined_field(
                                &blob.field.name,
                                &collection.name,
                            ));
                        }
                        let index = mapping.next_index();
                        mapping.add_schema_field_named(collection, index, &blob.field.name);
                        mapping.add_render_key(index, blob.field.output_name());
                    }
                }
            }
        }

        if !doc_id_requested && mapping.next_index() == 1 {
            for (i, field) in collection.fields.iter().enumerate() {
                if field.name != "_docID" {
                    mapping.add_schema_field(i, field);
                    mapping.add_render_key(i, &field.name);
                } else if !doc_id_requested {
                    mapping.add_render_key(0, "_docID");
                }
            }
        }

        if let Some(ref filter) = select.filter {
            for field_name in filter.referenced_fields() {
                if mapping.first_index_of_name(&field_name).is_none()
                    && collection.field_by_name(&field_name).is_some()
                {
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, &field_name);
                }
            }
        }

        // An aggregate target's filter is evaluated against the document, so a
        // field only it names still has to be mapped or it matches nothing.
        for filter in aggregate_target_filters(select) {
            for field_name in filter.referenced_fields() {
                if mapping.first_index_of_name(&field_name).is_none()
                    && collection.field_by_name(&field_name).is_some()
                {
                    let index = mapping.next_index();
                    mapping.add_schema_field_named(collection, index, &field_name);
                }
            }
        }

        // Ordering-only fields: available to the ordering node, not rendered.
        if let Some(order_by) = &select.order_by {
            for condition in &order_by.conditions {
                if let Some(field_name) = condition.fields.first() {
                    if mapping.first_index_of_name(field_name).is_some()
                        || mapping.try_find_index_from_render_key(field_name).is_some()
                    {
                        continue;
                    }
                    if collection.field_by_name(field_name).is_some() {
                        let index = mapping.next_index();
                        mapping.add(index, field_name);
                    }
                }
            }
        }

        Ok(mapping)
    }

    /// Build a child mapping for the _group virtual field.
    pub(super) fn build_group_child_mapping(
        &self,
        group_select: &Select,
        collection: &CollectionVersion,
    ) -> Result<DocumentMapping> {
        let mut child_mapping = DocumentMapping::new();

        for requestable in &group_select.fields {
            match requestable {
                Requestable::Field(field) => {
                    if field.name == "__typename" {
                        child_mapping.set_type_name(&collection.name);
                        let index = child_mapping.first_index_of_name("__typename").unwrap();
                        child_mapping.add_render_key(index, field.output_name());
                        continue;
                    }

                    if field.name == "_deleted" {
                        let index = child_mapping.next_index();
                        child_mapping.add(index, "_deleted");
                        child_mapping.add_render_key(index, field.output_name());
                        continue;
                    }

                    let schema_idx = if field.name == "_docID" {
                        0
                    } else {
                        let schema_field = collection.field_by_name(&field.name);
                        if schema_field.is_none() {
                            return Err(QueryError::undefined_field(&field.name, &collection.name));
                        }
                        collection
                            .fields
                            .iter()
                            .position(|f| f.name == field.name)
                            .unwrap_or(0)
                    };

                    child_mapping.add_schema_field_named(collection, schema_idx, &field.name);
                    child_mapping.add_render_key(schema_idx, field.output_name());
                }
                Requestable::Select(nested_select) => {
                    if nested_select.field.name == "GROUP" {
                        let index = child_mapping.next_index();
                        child_mapping.add(index, "GROUP");
                        child_mapping.add_render_key(index, nested_select.field.output_name());

                        let inner_child_mapping =
                            self.build_group_child_mapping(nested_select, collection)?;
                        child_mapping.set_child_at(index, inner_child_mapping);
                    } else {
                        let index = child_mapping.next_index();
                        child_mapping.add(index, &nested_select.field.name);
                        child_mapping.add_render_key(index, nested_select.field.output_name());
                    }
                }
                Requestable::Aggregate(_) => {}
                Requestable::Similarity(_) => {}
                Requestable::FullTextSearch(_) => {}
                Requestable::Blob(blob) => {
                    let schema_idx = collection
                        .fields
                        .iter()
                        .position(|f| f.name == blob.field.name)
                        .ok_or_else(|| {
                            QueryError::undefined_field(&blob.field.name, &collection.name)
                        })?;
                    child_mapping.add_schema_field_named(collection, schema_idx, &blob.field.name);
                    if is_blob_field(collection, &blob.field.name) {
                        child_mapping.add_blob_render_key(
                            schema_idx,
                            blob.field.output_name(),
                            BlobRead::of(blob, &collection.name),
                        );
                    } else {
                        child_mapping.add_render_key(schema_idx, blob.field.output_name());
                    }
                }
            }
        }

        Ok(child_mapping)
    }
}

#[cfg(test)]
mod tests {
    use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

    use crate::blob_select::settled;
    use crate::mapper::{BlobSelection, Field, Requestable, Select};

    fn holding(audio: FieldKind) -> CollectionVersion {
        CollectionVersion::new(
            "Recording",
            "v1",
            "coll-recording",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
                FieldDescription::new("2", "audio", audio, CType::LwwRegister),
            ],
        )
    }

    fn blob_select() -> Select {
        let mut blob = BlobSelection::new(Field::new("audio"));
        blob.hash = true;
        let mut select = Select::new("Recording");
        select.fields.push(Requestable::Blob(Box::new(blob)));
        select
    }

    #[test]
    fn a_blob_field_keeps_its_blob_read() {
        let collection = holding(FieldKind::blob());
        let collections = [collection.clone()];
        assert!(settled(&blob_select(), &collection, &collections[..]).is_none());
    }

    #[test]
    fn a_relation_selecting_hash_is_read_as_the_relation() {
        let collection = holding(FieldKind::relation("coll-audio", false));
        let collections = [collection.clone()];
        let mut group = Select::new("GROUP").with_field_name("GROUP");
        group.fields = blob_select().fields;
        let mut select = blob_select();
        select.fields.push(Requestable::Select(Box::new(group)));

        let settled =
            settled(&select, &collection, &collections[..]).expect("a relation is not a Blob");
        let [Requestable::Select(_), Requestable::Select(group)] = settled.fields.as_slice() else {
            panic!("{:?}", settled.fields);
        };
        assert!(
            matches!(group.fields.as_slice(), [Requestable::Select(_)]),
            "{:?}",
            group.fields
        );
    }
    #[test]
    fn a_blob_keeps_the_name_only_its_view_gives_it() {
        let collections =
            crate::parse_sdl("type Rec { owner: Own } type Own { pic: Blob }").unwrap();
        let mut rec = collections
            .iter()
            .find(|collection| collection.name == "Rec")
            .unwrap()
            .clone();
        let asking = |name: &str| {
            let blob = BlobSelection::new(Field::new(name)).with_size();
            let mut owner = Select::new("Own").with_field_name("owner");
            owner.fields = vec![Requestable::Blob(Box::new(blob))];
            let mut select = Select::new("Rec");
            select.fields = vec![Requestable::Select(Box::new(owner))];
            select
        };

        assert!(settled(&asking("face"), &rec, &collections[..]).is_some());
        rec.query = Some(schema::QuerySource {
            query: serde_json::json!({ "Name": "Rec", "Fields": [
                { "Name": "owner", "Fields": [{ "Name": "pic", "Alias": "face" }] },
            ] }),
            transform: None,
        });
        assert!(settled(&asking("face"), &rec, &collections[..]).is_none());
        assert!(settled(&asking("fce"), &rec, &collections[..]).is_some());
    }
}
