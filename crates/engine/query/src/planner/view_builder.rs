//! View plan builder for non-materialized views.
//!
//! This module contains the logic for building execution plans for views
//! (collections with a QuerySource). Instead of scanning storage, views
//! parse their stored query, build a plan for it, and remap fields.

use rapidhash::{HashMapExt, RapidHashMap};
use serde_json::Value;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{
    Aggregate, AggregateTarget, AggregateType, Field, Filter, GroupBy, Limit, OrderBy,
    OrderCondition, OrderDirection, Requestable, Select,
};
use crate::plan::{
    lens_node::LensNode,
    view::{ViewNode, ViewSourceNode},
    SelectNode,
};
use crate::planner::{PlanNode, PlanResult, Planner};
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
    /// Validate that all nested select fields exist in the target collection's schema.
    ///
    /// This catches invalid field references in view queries, e.g. querying
    /// `books { author { name } }` when `BookView` only defines `name`.
    /// In Go, this is caught by the GraphQL schema validator. In Rust, we
    /// do it here during plan building.
    pub(crate) fn validate_nested_select_fields(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
    ) -> Result<()> {
        for requestable in &select.fields {
            if let Requestable::Select(nested) = requestable {
                let field_name = &nested.field.name;
                if field_name == "GROUP" || field_name == "_version" {
                    continue;
                }
                let field = collection.field_by_name(field_name).ok_or_else(|| {
                    QueryError::unknown_field(format!(
                        "Cannot query field \"{}\" on type \"{}\". ",
                        field_name, collection.name
                    ))
                })?;
                // Recurse into the target collection for deeper validation
                if let Some(target_id) = field.kind.relation_collection_id() {
                    if let Some(target) = self.get_collection(target_id) {
                        self.validate_nested_select_fields(nested, &target)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Build a plan for a non-materialized view.
    ///
    /// Instead of scanning storage (which is empty for views), this parses the
    /// stored query, builds a plan for it, and wraps it in a ViewNode that
    /// remaps fields from the source query's mapping to the view's mapping.
    pub(crate) fn build_view_plan(
        &self,
        select: &Select,
        collection: &schema::CollectionVersion,
        query_source: &schema::QuerySource,
    ) -> Result<PlanResult> {
        // Validate user's query fields against the view's schema types.
        // This catches references to fields that don't exist in the view's SDL,
        // e.g. circular view references where an embedded type omits a relation.
        self.validate_nested_select_fields(select, collection)?;

        let mut source_query = query_source.query.clone();
        select_blob_members(&mut source_query, self);
        let source_fields_json = source_query
            .get("Fields")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                QueryError::execution("view QuerySource.Query missing 'Fields' array")
            })?;
        let mut source_select = select_from_go_json(&source_query)?;
        let source_collection = source_query
            .get("Name")
            .and_then(Value::as_str)
            .and_then(|name| self.get_collection(name));
        self.restore_blobs(
            &mut source_select.fields,
            source_fields_json,
            source_collection.as_deref(),
        )?;

        // A lens may read bytes the query does not ask for.
        if query_source.transform.is_none() {
            let asked: Vec<&Requestable> = select.fields.iter().collect();
            crate::blob_select::leave_out_unasked_bytes(&mut source_select.fields, &asked);
        }

        // Build the source plan
        let mut source_plan_result = self.plan_with_index_info(&source_select)?;
        let source_mapping = source_plan_result.plan.document_map().clone();
        let has_lens = query_source.transform.is_some() && self.lens_store.is_some();
        source_plan_result.plan = ViewSourceNode::wrap(
            source_plan_result.plan,
            &source_mapping,
            &source_select,
            has_lens,
        );

        // Build the target (view) mapping
        let mut target_mapping = self.build_mapping(select, collection)?;

        // Build child mappings for nested selects (relations) in the view.
        // We use the stored Select JSON inner fields because they preserve
        // the original source field names (Name) and aliases (Alias), which
        // are needed for correct field renaming during JSON filtering.
        for field_json in source_fields_json {
            // A Blob's stored members are the reads it was asked for, not a
            // relation's fields, so they must not filter the Blob value.
            if is_blob_member_json(source_collection.as_deref(), field_json) {
                continue;
            }
            if let Some(inner_fields) = field_json.get("Fields").and_then(|v| v.as_array()) {
                let field_name = field_json
                    .get("Name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if let Some(field_index) = target_mapping.first_index_of_name(field_name) {
                    target_mapping
                        .set_child_at(field_index, child_mapping_from_fields(inner_fields));
                }
            }
        }

        // Build the view plan. When a lens transform is present, the LensNode
        // converts source docs to JSON, applies the transform, and converts back
        // using target_mapping. The ViewNode then does field filtering (identity
        // mapping for scalars, nested JSON filtering for relations).
        let (effective_source, view_source_mapping): (Box<dyn PlanNode>, DocumentMapping) =
            if let Some(ref transform_cid) = query_source.transform {
                if let Some(ref lens_store) = self.lens_store {
                    let transform_id = lens::TransformId::new(transform_cid.as_str());
                    let lens_node = Box::new(LensNode::new(
                        source_plan_result.plan,
                        source_mapping,
                        target_mapping.clone(),
                        lens_store.clone(),
                        transform_id,
                    ));
                    // LensNode output is in target format, so ViewNode does
                    // identity mapping (but still filters nested JSON)
                    (lens_node, target_mapping.clone())
                } else {
                    (source_plan_result.plan, source_mapping)
                }
            } else {
                (source_plan_result.plan, source_mapping)
            };

        let view_plan: Box<dyn PlanNode> = Box::new(ViewNode::new(
            effective_source,
            view_source_mapping,
            target_mapping.clone(),
        ));

        // Always wrap viewNode in SelectNode (Go always has selectNode → viewNode).
        // Apply user's query-level filter if present.
        let plan: Box<dyn PlanNode> = if let Some(ref filter) = select.filter {
            Box::new(SelectNode::new(view_plan, target_mapping).with_filter(filter.clone()))
        } else {
            Box::new(SelectNode::new(view_plan, target_mapping))
        };

        Ok(PlanResult {
            plan,
            index_scan: None,
            ordering_only_fields: Vec::new(),
            aggregate_internal_keys: RapidHashMap::new(),
            warnings: source_plan_result.warnings,
        })
    }

    fn restore_blobs(
        &self,
        fields: &mut [Requestable],
        fields_json: &[Value],
        collection: Option<&schema::CollectionVersion>,
    ) -> Result<()> {
        for (requestable, field_json) in fields.iter_mut().zip(fields_json) {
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

fn select_from_go_json(value: &Value) -> Result<Select> {
    let name = value
        .get("Name")
        .and_then(Value::as_str)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query missing 'Name' field"))?;
    let fields = value
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query missing 'Fields' array"))?;

    let mut select = Select::new(name).with_field_name(name);
    if let Some(alias) = value.get("Alias").and_then(Value::as_str) {
        select.field.alias = Some(alias.to_string());
    }
    for field in fields {
        select.fields.push(requestable_from_go_json(field)?);
    }
    apply_select_arguments(&mut select, value)?;
    Ok(select)
}

fn requestable_from_go_json(value: &Value) -> Result<Requestable> {
    if value.get("Fields").is_some() {
        return Ok(Requestable::Select(Box::new(select_from_go_json(value)?)));
    }
    if value.get("Targets").is_some() {
        return Ok(Requestable::Aggregate(aggregate_from_go_json(value)?));
    }

    let name = value
        .get("Name")
        .and_then(Value::as_str)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query field missing 'Name'"))?;
    let field = match value.get("Alias").and_then(Value::as_str) {
        Some(alias) => Field::with_alias(name, alias),
        None => Field::new(name),
    };
    Ok(Requestable::Field(field))
}

fn aggregate_from_go_json(value: &Value) -> Result<Aggregate> {
    let name = value
        .get("Name")
        .and_then(Value::as_str)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query aggregate missing 'Name'"))?;
    let aggregate_type = AggregateType::parse(name).ok_or_else(|| {
        QueryError::execution(format!("view QuerySource.Query unknown aggregate '{name}'"))
    })?;
    let targets = value
        .get("Targets")
        .and_then(Value::as_array)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query aggregate missing 'Targets'"))?
        .iter()
        .map(aggregate_target_from_go_json)
        .collect::<Result<Vec<_>>>()?;

    Ok(Aggregate {
        aggregate_type,
        targets,
        filter: None,
        alias: value
            .get("Alias")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn aggregate_target_from_go_json(value: &Value) -> Result<AggregateTarget> {
    let host_name = value
        .get("HostName")
        .and_then(Value::as_str)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query target missing 'HostName'"))?;
    let mut target = match value.get("ChildName").and_then(Value::as_str) {
        Some(field_name) => AggregateTarget::with_field(host_name, field_name),
        None => AggregateTarget::new(host_name),
    };
    target.filter = filter_from_go_json(value.get("Filter"))?;
    target.limit = limit_from_go_json(value)?;
    target.order = order_by_from_go_json(value.get("OrderBy"))?;
    target.group_by = group_by_from_go_json(value.get("GroupBy"))?;
    Ok(target)
}

fn apply_select_arguments(select: &mut Select, value: &Value) -> Result<()> {
    select.filter = filter_from_go_json(value.get("Filter"))?;
    select.limit = limit_from_go_json(value)?;
    select.order_by = order_by_from_go_json(value.get("OrderBy"))?;
    select.group_by = group_by_from_go_json(value.get("GroupBy"))?;
    select.doc_ids = string_list_from_go_json(value.get("DocIDs"))?;
    select.cid = string_list_from_go_json(value.get("CIDs").or_else(|| value.get("CID")))?;
    select.show_deleted = value
        .get("ShowDeleted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    select.is_encrypted = value
        .get("IsEncrypted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(())
}

fn filter_from_go_json(value: Option<&Value>) -> Result<Option<Filter>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let conditions = value
        .get("Conditions")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            QueryError::execution("view QuerySource.Query filter missing 'Conditions'")
        })?;
    if conditions.is_empty() {
        return Ok(None);
    }
    Ok(Some(Filter::from_conditions(conditions.clone())))
}

fn limit_from_go_json(value: &Value) -> Result<Option<Limit>> {
    let limit = optional_u64(value.get("Limit"), "Limit")?;
    let offset = optional_u64(value.get("Offset"), "Offset")?.unwrap_or(0);
    if limit.is_none() && offset == 0 {
        return Ok(None);
    }
    Ok(Some(Limit::new(limit, offset)))
}

fn optional_u64(value: Option<&Value>, field: &str) -> Result<Option<u64>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    value.as_u64().map(Some).ok_or_else(|| {
        QueryError::execution(format!(
            "view QuerySource.Query field '{field}' is not an integer"
        ))
    })
}

fn order_by_from_go_json(value: Option<&Value>) -> Result<Option<OrderBy>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let conditions = value
        .get("Conditions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            QueryError::execution("view QuerySource.Query OrderBy missing 'Conditions'")
        })?;
    let mut order_by = OrderBy::new();
    for condition in conditions {
        let fields = condition
            .get("Fields")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                QueryError::execution("view QuerySource.Query OrderBy condition missing 'Fields'")
            })?
            .iter()
            .map(|field| {
                field.as_str().map(str::to_string).ok_or_else(|| {
                    QueryError::execution(
                        "view QuerySource.Query OrderBy condition field is not a string",
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let direction = condition
            .get("Direction")
            .and_then(Value::as_str)
            .and_then(OrderDirection::parse)
            .ok_or_else(|| {
                QueryError::execution(
                    "view QuerySource.Query OrderBy condition missing valid 'Direction'",
                )
            })?;
        order_by
            .conditions
            .push(OrderCondition::with_path(fields, direction));
    }
    Ok(Some(order_by))
}

fn group_by_from_go_json(value: Option<&Value>) -> Result<Option<GroupBy>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let fields = value
        .get("Fields")
        .and_then(Value::as_array)
        .ok_or_else(|| QueryError::execution("view QuerySource.Query GroupBy missing 'Fields'"))?
        .iter()
        .map(|field| {
            field.as_str().map(str::to_string).ok_or_else(|| {
                QueryError::execution("view QuerySource.Query GroupBy field is not a string")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(GroupBy::new(fields)))
}

fn string_list_from_go_json(value: Option<&Value>) -> Result<Option<Vec<String>>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let values = value
        .as_array()
        .ok_or_else(|| QueryError::execution("view QuerySource.Query string list is not an array"))?
        .iter()
        .map(|value| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                QueryError::execution("view QuerySource.Query string list item is not a string")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(values))
}

fn child_mapping_from_fields(fields: &[Value]) -> DocumentMapping {
    let mut mapping = DocumentMapping::new();
    for field in fields {
        let name = field
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let alias = field.get("Alias").and_then(Value::as_str);
        let output_name = alias.unwrap_or(name);
        let index = mapping.next_index();
        mapping.add(index, output_name);
        if output_name != name && !name.is_empty() {
            mapping.add(index, name);
        }
        mapping.add_render_key(index, output_name);
        if let Some(inner) = field.get("Fields").and_then(Value::as_array) {
            mapping.set_child_at(index, child_mapping_from_fields(inner));
        }
    }
    mapping
}

/// Whether a stored source query's field is a Blob of the collection it reads.
fn is_blob_member_source(collection: Option<&schema::CollectionVersion>, field_name: &str) -> bool {
    collection
        .and_then(|collection| collection.field_by_name(field_name))
        .is_some_and(|field| field.kind.is_blob())
}

fn is_blob_member_json(collection: Option<&schema::CollectionVersion>, field_json: &Value) -> bool {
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

    use super::*;

    #[test]
    fn stored_view_query_reconstructs_nested_arguments() {
        let query = json!({
            "Name": "Author",
            "Fields": [
                {"Name": "name", "Alias": null},
                {
                    "Name": "books",
                    "Alias": "published",
                    "Fields": [
                        {"Name": "title", "Alias": null},
                        {
                            "Name": "chapters",
                            "Alias": null,
                            "Fields": [{"Name": "title", "Alias": null}],
                            "Limit": null,
                            "Offset": null,
                            "OrderBy": null,
                            "Filter": null,
                            "GroupBy": null
                        }
                    ],
                    "Limit": 2,
                    "Offset": 1,
                    "OrderBy": {"Conditions": [{"Fields": ["rating"], "Direction": "ASC"}]},
                    "Filter": {"Conditions": {"rating": {"_eq": 2}}},
                    "GroupBy": null
                },
                {
                    "Name": "SUM",
                    "Alias": "topRatings",
                    "Targets": [{
                        "Limit": 2,
                        "Offset": 1,
                        "OrderBy": {"Conditions": [{"Fields": ["rating"], "Direction": "DESC"}]},
                        "Filter": {"Conditions": {"rating": {"_gt": 1}}},
                        "GroupBy": {"Fields": ["rating"]},
                        "HostName": "books",
                        "ChildName": "rating"
                    }]
                }
            ],
            "Limit": 10,
            "Offset": 3,
            "OrderBy": {"Conditions": [{"Fields": ["name"], "Direction": "ASC"}]},
            "Filter": {"Conditions": {"name": {"_eq": "Ann"}}},
            "GroupBy": {"Fields": ["name"]}
        });

        let select = select_from_go_json(&query).unwrap();
        assert_eq!(select.limit, Some(Limit::new(Some(10), 3)));
        assert_eq!(
            select.order_by,
            Some(OrderBy::new().with_condition(OrderCondition::new("name", OrderDirection::Asc)))
        );
        assert_eq!(select.group_by, Some(GroupBy::new(vec!["name".into()])));
        let name_filter = json!({"name": {"_eq": "Ann"}});
        assert_eq!(
            select.filter.as_ref().map(|filter| filter.conditions()),
            Some(name_filter.as_object().unwrap())
        );

        let Requestable::Select(books) = &select.fields[1] else {
            panic!("expected nested select");
        };
        assert_eq!(books.field.alias.as_deref(), Some("published"));
        assert_eq!(books.limit, Some(Limit::new(Some(2), 1)));
        assert_eq!(
            books.order_by,
            Some(OrderBy::new().with_condition(OrderCondition::new("rating", OrderDirection::Asc)))
        );
        let rating_filter = json!({"rating": {"_eq": 2}});
        assert_eq!(
            books.filter.as_ref().map(|filter| filter.conditions()),
            Some(rating_filter.as_object().unwrap())
        );
        let Requestable::Select(chapters) = &books.fields[1] else {
            panic!("expected relation within relation");
        };
        assert_eq!(
            chapters.fields,
            vec![Requestable::Field(Field::new("title"))]
        );

        let Requestable::Aggregate(aggregate) = &select.fields[2] else {
            panic!("expected aggregate");
        };
        assert_eq!(aggregate.aggregate_type, AggregateType::Sum);
        assert_eq!(aggregate.alias.as_deref(), Some("topRatings"));
        let target = &aggregate.targets[0];
        assert_eq!(target.host_name, "books");
        assert_eq!(target.field_name.as_deref(), Some("rating"));
        assert_eq!(target.limit, Some(Limit::new(Some(2), 1)));
        assert_eq!(
            target.order,
            Some(
                OrderBy::new().with_condition(OrderCondition::new("rating", OrderDirection::Desc))
            )
        );
        assert_eq!(target.group_by, Some(GroupBy::new(vec!["rating".into()])));
    }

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
