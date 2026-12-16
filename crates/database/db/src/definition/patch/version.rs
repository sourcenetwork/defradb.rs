use super::*;

impl<S> crate::database::DB<S>
where
    S: Store,
{
    /// Generate a version ID (CID) from schema content during patching.
    ///
    /// New fields get a definition block with no head. A changed field keeps
    /// its stable FieldID and gets a new definition block whose head is the
    /// field's original definition block, the one its FieldID names, so a
    /// replica can replace it by identity whatever versions it skipped.
    ///
    /// A field or collection CID that cannot be generated is an error.
    pub(crate) fn generate_patch_version_id_with_heads(
        schema: &mut CollectionVersion,
        old_schema: &CollectionVersion,
        collection_priority: u64,
        collection_heads: &[cid::Cid],
        collection_id_map: &rapidhash::RapidHashMap<String, String>,
    ) -> Result<(String, Option<Vec<u8>>, Option<cid::Cid>)> {
        use cid::Cid;

        // Resolve FieldKind::Named to FieldKind::Relation before CID generation.
        // Go's substituteRelationFieldKinds resolves named kinds to CollectionKind
        // with the actual collection_id before generating field deltas.
        for field in &mut schema.fields {
            if let schema::FieldKind::Named { name, is_array } = &field.kind {
                if let Some(col_id) = collection_id_map.get(name.as_str()) {
                    field.kind = schema::FieldKind::Relation {
                        collection_id: col_id.clone(),
                        is_array: *is_array,
                    };
                }
            }
        }

        let field_updates = field_definition_updates(schema, old_schema);
        let binds_fields = schema::Commitments::of(schema).binds_fields();
        let mut field_cids: Vec<Cid> = Vec::new();
        for update in field_updates {
            let field = &schema.fields[update.index];
            let cid = schema::generate_field_cid_with_priority_and_heads(
                field,
                1,
                &update.heads,
                binds_fields,
            )?;
            if update.is_new {
                schema.fields[update.index].id = cid.to_string();
            }
            field_cids.push(cid);
        }

        // Generate collection CID with headstore heads.
        // Go's Delta only includes name when it changed. For field-only patches, name=None.
        let name_changed = schema.name != old_schema.name;
        let collection_name = if name_changed {
            Some(schema.name.as_str())
        } else {
            None
        };
        let query_select = schema
            .query
            .as_ref()
            .filter(|query| old_schema.query.as_ref() != Some(query))
            .and_then(|query| schema::query_select_json_bytes(&query.query).ok());
        let query_transform = schema
            .query
            .as_ref()
            .and_then(|query| query.transform.as_deref())
            .filter(|transform| {
                old_schema
                    .query
                    .as_ref()
                    .and_then(|query| query.transform.as_deref())
                    != Some(*transform)
            })
            .and_then(|transform| cid::Cid::try_from(transform).ok());

        let version_id = schema::generate_collection_cid_full_with_query(
            collection_name,
            &field_cids,
            collection_priority,
            collection_heads,
            query_select.as_deref(),
            query_transform.as_ref(),
            schema::Commitments::of(&*schema),
        )?
        .to_string();
        Ok((version_id, query_select, query_transform))
    }
}

/// A definition block the patch must add for a new or changed field.
pub(super) struct FieldDefinitionUpdate {
    pub(super) index: usize,
    pub(super) heads: Vec<cid::Cid>,
    pub(super) is_new: bool,
}

/// The new and changed fields whose definition blocks belong in this version.
pub(super) fn field_definition_updates(
    schema: &CollectionVersion,
    old_schema: &CollectionVersion,
) -> Vec<FieldDefinitionUpdate> {
    let old_by_id: rapidhash::RapidHashMap<&str, &schema::FieldDescription> = old_schema
        .fields
        .iter()
        .filter(|field| !field.id.is_empty())
        .map(|field| (field.id.as_str(), field))
        .collect();

    let mut updates: Vec<FieldDefinitionUpdate> = schema
        .fields
        .iter()
        .enumerate()
        .filter(|(_, field)| !(field.relation_name.is_some() && !field.is_primary))
        .filter_map(|(index, field)| {
            let old_field = old_by_id.get(field.id.as_str()).copied();
            let is_new = old_field.is_none();
            let changed = old_field.is_some_and(|old_field| old_field != field);
            if !is_new && !changed {
                return None;
            }
            let heads = old_field
                .and_then(|field| cid::Cid::try_from(field.id.as_str()).ok())
                .into_iter()
                .collect();
            Some(FieldDefinitionUpdate {
                index,
                heads,
                is_new,
            })
        })
        .collect();

    updates.sort_by(|a, b| {
        let left = &schema.fields[a.index];
        let right = &schema.fields[b.index];
        if left.name == "_docID" {
            std::cmp::Ordering::Less
        } else if right.name == "_docID" {
            std::cmp::Ordering::Greater
        } else {
            left.name.cmp(&right.name)
        }
    });
    updates
}
