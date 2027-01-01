//! The Blobs of a view's stored source query.

use serde_json::Value;

use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select};
use crate::planner::Planner;
use crate::select_decode::{fields_of, is_read, select_from_go_json};
use crate::view_source::{is_added_with, select_blob_members, selected_from, SourceCollections};

impl SourceCollections for Planner {
    fn source_collection(&self, name_or_id: &str) -> Option<&schema::CollectionVersion> {
        self.collections
            .get(name_or_id)
            .or_else(|| self.collections_by_id.get(name_or_id))
            .map(|collection| collection.as_ref())
    }

    fn added_with(
        &self,
        host: &schema::CollectionVersion,
        relative_id: &str,
    ) -> Option<&schema::CollectionVersion> {
        self.collections
            .values()
            .map(|collection| collection.as_ref())
            .find(|version| is_added_with(version, host, relative_id))
    }
}

impl Planner {
    /// The select `query` stores. Only the collections tell a Blob in it from a relation.
    pub(super) fn stored_select(&self, query: &Value) -> Result<Select> {
        // A view from a peer was not checked when it was stored.
        if let Some((field, name)) = crate::view_source::shared_blob_member(query, self) {
            return Err(QueryError::blob_members_share_a_name(&field, &name));
        }
        let mut query = query.clone();
        select_blob_members(&mut query, self);
        let mut select = select_from_go_json(&query)?;
        let source = self.get_collection(&select.collection_name);
        self.restore_blobs(&mut select.fields, fields_of(&query), source.as_deref())?;
        Ok(select)
    }

    fn restore_blobs(
        &self,
        fields: &mut [Requestable],
        fields_json: &[Value],
        collection: Option<&schema::CollectionVersion>,
    ) -> Result<()> {
        for (requestable, field_json) in fields
            .iter_mut()
            .zip(fields_json.iter().filter(|json| is_read(json)))
        {
            let field_name = field_json
                .get("Name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if is_blob_member_source(collection, field_name) {
                if let Some(alias) = member_alias(field_json) {
                    let collection = collection.map_or("", |collection| collection.name.as_str());
                    let field = format!("{collection}.{field_name}");
                    return Err(QueryError::blob_member_alias(&field, alias));
                }
                *requestable = Requestable::Blob(Box::new(stored_blob(field_json, field_name)));
                continue;
            }
            let Requestable::Select(nested) = requestable else {
                continue;
            };
            let Some(target) =
                collection.and_then(|collection| selected_from(collection, field_name, self))
            else {
                continue;
            };
            let Some(inner_fields) = field_json.get("Fields").and_then(Value::as_array) else {
                continue;
            };
            self.restore_blobs(&mut nested.fields, inner_fields, Some(target))?;
        }
        Ok(())
    }
}

/// Whether a stored source query's field is a Blob of the collection it reads.
fn is_blob_member_source(collection: Option<&schema::CollectionVersion>, field_name: &str) -> bool {
    collection
        .and_then(|collection| collection.field_by_name(field_name))
        .is_some_and(|field| field.kind.is_blob())
}

pub(super) fn is_blob_member_json(
    collection: Option<&schema::CollectionVersion>,
    field_json: &Value,
) -> bool {
    let field_name = field_json
        .get("Name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    is_blob_member_source(collection, field_name)
}

/// The first name a stored Blob selection gives a member that is not the member's own.
fn member_alias(field_json: &Value) -> Option<&str> {
    let members = field_json.get("Fields").and_then(Value::as_array)?;
    members.iter().find_map(|member| {
        let alias = member.get("Alias").and_then(Value::as_str)?;
        (member.get("Name").and_then(Value::as_str) != Some(alias)).then_some(alias)
    })
}

/// A Blob read as its stored member selection, arguments included.
fn stored_blob(field_json: &serde_json::Value, field_name: &str) -> crate::mapper::BlobSelection {
    let name = field_json
        .get("Alias")
        .and_then(|v| v.as_str())
        .map(|alias| crate::mapper::Field::with_alias(field_name, alias))
        .unwrap_or_else(|| crate::mapper::Field::new(field_name));
    let mut blob = crate::mapper::BlobSelection::new(name);
    for member in field_json
        .get("Fields")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let Some(member_name) = member.get("Name").and_then(|v| v.as_str()) else {
            continue;
        };
        let argument = |name: &str| {
            member
                .get("Arguments")
                .and_then(|arguments| arguments.get(name))
                .and_then(|value| value.as_i64())
        };
        match member_name {
            "hash" => blob = blob.with_hash(),
            "size" => blob = blob.with_size(),
            "local" => blob = blob.with_local(),
            "bytes" => {
                let slice = argument("offset")
                    .map(|offset| crate::mapper::BlobSlice::new(offset, argument("length")));
                blob = blob.with_bytes(slice);
            }
            _ => {}
        }
    }
    blob
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_stored_member_under_another_name_is_found() {
        let stored = |alias: serde_json::Value| {
            json!({ "Name": "audio", "Fields": [
                { "Name": "hash", "Alias": null },
                { "Name": "size", "Alias": alias },
            ]})
        };
        assert_eq!(super::member_alias(&stored(json!("s"))), Some("s"));
        assert_eq!(super::member_alias(&stored(json!("size"))), None);
        assert_eq!(super::member_alias(&stored(json!(null))), None);
    }
}
