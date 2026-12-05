//! Planning for `_join` selections over arbitrary scalar fields.

use schema::{CollectionVersion, FieldKind};

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{
    Field as SelectField, GeneralJoin, OrderBy, OrderCondition, OrderDirection, Requestable, Select,
};
use crate::plan::{GeneralJoinFields, GeneralJoinNode};
use crate::planner::PlanNode;

use super::super::builder::Planner;

impl Planner {
    pub(super) fn apply_general_join(
        &self,
        plan: Box<dyn PlanNode>,
        nested_select: &Select,
        join: &GeneralJoin,
        parent_collection: &CollectionVersion,
        mapping: &mut DocumentMapping,
    ) -> Result<Box<dyn PlanNode>> {
        if nested_select.group_by.is_some() {
            return Err(QueryError::parse(
                "general join selections do not support groupBy",
            ));
        }
        if nested_select
            .fields
            .iter()
            .any(|field| matches!(field, Requestable::Select(_)))
        {
            return Err(QueryError::parse(
                "general join selections do not support nested selections",
            ));
        }

        let target_collection = self
            .get_collection(&nested_select.collection_name)
            .ok_or_else(|| QueryError::collection_not_found(&nested_select.collection_name))?;

        let mut parent_field_indices = Vec::with_capacity(join.on.len());
        let mut target_field_names = Vec::with_capacity(join.on.len());
        for (parent_field, target_field) in &join.on {
            validate_join_field(parent_collection, parent_field)?;
            validate_join_field(&target_collection, target_field)?;
            let parent_index = mapping.first_index_of_name(parent_field).ok_or_else(|| {
                QueryError::unknown_field(format!("unknown field: {parent_field}"))
            })?;
            parent_field_indices.push(parent_index);
            target_field_names.push(target_field.clone());
        }

        let child_render_mapping = self.build_mapping(nested_select, &target_collection)?;
        let mut child_select = nested_select.clone();
        child_select.general_join = None;
        child_select.limit = None;
        child_select.field = SelectField::new(target_collection.name.clone());

        for target_field in &target_field_names {
            let already_selected = child_select.fields.iter().any(|field| match field {
                Requestable::Field(field) => field.name == *target_field,
                _ => false,
            });
            if !already_selected {
                child_select
                    .fields
                    .push(Requestable::Field(SelectField::new(target_field)));
            }
        }

        if let Some(index_fields) =
            index_order_for_join_fields(&target_collection, &target_field_names)
        {
            let mut conditions = index_fields
                .iter()
                .map(|field| OrderCondition::new(field, OrderDirection::Asc))
                .collect::<Vec<_>>();
            if let Some(order) = &child_select.order_by {
                conditions.extend(order.conditions.clone());
            }
            child_select.order_by = Some(OrderBy { conditions });
        }

        let child_plan = self.plan_with_index_info(&child_select)?.plan;
        let child_field_indices = target_field_names
            .iter()
            .map(|field| {
                child_plan
                    .document_map()
                    .first_index_of_name(field)
                    .ok_or_else(|| {
                        QueryError::internal(format!(
                            "general join target field '{field}' is absent from the child plan"
                        ))
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let child_offset = nested_select
            .limit
            .as_ref()
            .map(|limit| limit.offset)
            .unwrap_or(0);
        let child_limit = nested_select
            .limit
            .as_ref()
            .and_then(|limit| limit.limit)
            .filter(|limit| *limit > 0);

        let output_name = nested_select.field.output_name();
        let output_index = mapping
            .try_find_index_from_render_key(output_name)
            .unwrap_or_else(|| {
                let index = mapping.next_index();
                mapping.add(index, "_join");
                mapping.add_render_key(index, output_name);
                index
            });
        mapping.set_child_at(output_index, child_render_mapping.clone());

        Ok(Box::new(GeneralJoinNode::new(
            plan,
            child_plan,
            mapping.clone(),
            child_render_mapping,
            GeneralJoinFields {
                parent_field_indices,
                child_field_indices,
                child_limit,
                child_offset,
                output_index,
                max_rows: match self.query_limits.max_join_rows {
                    0 => usize::MAX,
                    rows => rows,
                },
            },
        )))
    }
}

fn validate_join_field(collection: &CollectionVersion, field_name: &str) -> Result<()> {
    if field_name == "_docID" {
        return Ok(());
    }
    let field = collection
        .field_by_name(field_name)
        .ok_or_else(|| QueryError::unknown_field(format!("unknown field: {field_name}")))?;
    if !matches!(field.kind, FieldKind::Scalar(_)) {
        return Err(QueryError::parse(format!(
            "general join field '{field_name}' on '{}' must be a scalar or _docID",
            collection.name
        )));
    }
    Ok(())
}

fn index_order_for_join_fields(
    collection: &CollectionVersion,
    fields: &[String],
) -> Option<Vec<String>> {
    collection.indexes.iter().find_map(|index| {
        let prefix = index.fields.iter().take(fields.len()).collect::<Vec<_>>();
        if prefix.len() != fields.len() {
            return None;
        }
        let mut names = prefix
            .iter()
            .map(|field| field.name.clone())
            .collect::<Vec<_>>();
        let mut wanted = fields.to_vec();
        names.sort();
        wanted.sort();
        (names == wanted).then(|| prefix.into_iter().map(|field| field.name.clone()).collect())
    })
}
