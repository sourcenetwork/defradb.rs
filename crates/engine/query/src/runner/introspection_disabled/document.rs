use std::sync::Arc;

use graphql_parser::query::{
    Definition, Document as ParsedDocument, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet, TypeCondition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;
use crate::query_parse::variable_positions_disabled::Positions;

pub(super) struct Document<'document, 'source> {
    pub fragments: RapidHashMap<String, &'document FragmentDefinition<'source, String>>,
    pub operations: Vec<&'document OperationDefinition<'source, String>>,
}

pub(super) fn validate<'document, 'source>(
    document: &'document ParsedDocument<'source, String>,
    collections: &[Arc<CollectionVersion>],
    limits: QueryLimits,
) -> Result<Document<'document, 'source>> {
    crate::query_parse::fragment_depth::check(&document.definitions, limits.max_fragment_nesting)?;
    let mut validated = Document {
        fragments: RapidHashMap::new(),
        operations: Vec::new(),
    };
    for definition in &document.definitions {
        match definition {
            Definition::Fragment(fragment) => {
                if validated
                    .fragments
                    .insert(fragment.name.clone(), fragment)
                    .is_some()
                {
                    return Err(QueryError::introspection(format!(
                        "fragment {} is defined twice",
                        fragment.name,
                    )));
                }
                if let Some(directive) = fragment
                    .directives
                    .iter()
                    .find(|directive| matches!(directive.name.as_str(), "skip" | "include"))
                {
                    return Err(QueryError::introspection(format!(
                        "Directive \"{}\" may not be used on \"FRAGMENT_DEFINITION\"",
                        directive.name,
                    )));
                }
            }
            Definition::Operation(operation) => validated.operations.push(operation),
        }
    }
    let mut types = built_in_types();
    types.extend(collections.iter().map(|collection| collection.name.clone()));
    let positions = Positions::new(collections);
    // Each body is checked in its declared type, even if execution never reaches it.
    for definition in &document.definitions {
        let (selections, parent) = match definition {
            Definition::Fragment(fragment) => {
                let TypeCondition::On(condition) = &fragment.type_condition;
                known_type(condition, &types)?;
                (&fragment.selection_set, condition.as_str())
            }
            Definition::Operation(operation) => match operation {
                OperationDefinition::Query(operation) => (&operation.selection_set, "Query"),
                OperationDefinition::Mutation(operation) => (&operation.selection_set, "Mutation"),
                OperationDefinition::Subscription(operation) => {
                    (&operation.selection_set, "Subscription")
                }
                OperationDefinition::SelectionSet(selections) => (selections, "Query"),
            },
        };
        validate_selections(selections, parent, &validated, &positions, &types)?;
    }
    let used = used_fragments(&validated);
    if let Some(fragment) = validated
        .fragments
        .keys()
        .find(|name| !used.contains(name.as_str()))
    {
        return Err(QueryError::introspection(format!(
            "Fragment \"{fragment}\" is never used"
        )));
    }
    Ok(validated)
}

fn known_type(name: &str, types: &RapidHashSet<String>) -> Result<()> {
    if !types.contains(name) {
        return Err(QueryError::introspection(format!(
            "Unknown type \"{name}\""
        )));
    }
    Ok(())
}

fn compatible(parent: Option<&str>, condition: &str, fragment: Option<&str>) -> Result<()> {
    if let Some(parent) = parent.filter(|parent| *parent != condition) {
        let fragment = fragment.map_or_else(String::new, |name| format!(" \"{name}\""));
        return Err(QueryError::introspection(format!(
            "Fragment{fragment} cannot be spread here as objects of type \"{parent}\" can never be of type \"{condition}\""
        )));
    }
    Ok(())
}

fn validate_selections(
    selections: &SelectionSet<'_, String>,
    parent: &str,
    document: &Document<'_, '_>,
    positions: &Positions<'_>,
    types: &RapidHashSet<String>,
) -> Result<()> {
    let mut pending = vec![(selections, Some(parent.to_string()))];
    while let Some((selections, parent)) = pending.pop() {
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => {
                    if field.name == "__typename" {
                        if let Some((argument, _)) = field.arguments.first() {
                            return Err(QueryError::introspection(format!(
                                "Unknown argument \"{argument}\" on field \"__typename\" of type \"{}\".",
                                parent.as_deref().unwrap_or("Query"),
                            )));
                        }
                        if !field.selection_set.items.is_empty() {
                            return Err(QueryError::introspection(
                                "Field \"__typename\" must not have a selection since type \"String!\" has no subfields.",
                            ));
                        }
                    }
                    let output = parent
                        .as_deref()
                        .and_then(|parent| positions.output_type(parent, &field.name));
                    pending.push((&field.selection_set, output));
                }
                Selection::FragmentSpread(spread) => {
                    let fragment =
                        document
                            .fragments
                            .get(&spread.fragment_name)
                            .ok_or_else(|| {
                                QueryError::parse(format!(
                                    "Unknown fragment: {}",
                                    spread.fragment_name
                                ))
                            })?;
                    let TypeCondition::On(condition) = &fragment.type_condition;
                    compatible(parent.as_deref(), condition, Some(&spread.fragment_name))?;
                }
                Selection::InlineFragment(fragment) => {
                    let output = match &fragment.type_condition {
                        Some(TypeCondition::On(condition)) => {
                            known_type(condition, types)?;
                            compatible(parent.as_deref(), condition, None)?;
                            Some(condition.clone())
                        }
                        None => parent.clone(),
                    };
                    pending.push((&fragment.selection_set, output));
                }
            }
        }
    }
    Ok(())
}

fn used_fragments(document: &Document<'_, '_>) -> RapidHashSet<String> {
    let mut used = RapidHashSet::new();
    let mut pending = document
        .operations
        .iter()
        .flat_map(|operation| match operation {
            OperationDefinition::Query(operation) => operation.selection_set.items.iter(),
            OperationDefinition::Mutation(operation) => operation.selection_set.items.iter(),
            OperationDefinition::Subscription(operation) => operation.selection_set.items.iter(),
            OperationDefinition::SelectionSet(selections) => selections.items.iter(),
        })
        .collect::<Vec<_>>();
    while let Some(selection) = pending.pop() {
        match selection {
            Selection::Field(field) => pending.extend(field.selection_set.items.iter()),
            Selection::InlineFragment(fragment) => {
                pending.extend(fragment.selection_set.items.iter())
            }
            Selection::FragmentSpread(spread) if used.insert(spread.fragment_name.clone()) => {
                if let Some(fragment) = document.fragments.get(&spread.fragment_name) {
                    pending.extend(fragment.selection_set.items.iter());
                }
            }
            Selection::FragmentSpread(_) => {}
        }
    }
    used
}

fn built_in_types() -> RapidHashSet<String> {
    [
        "Query",
        "Mutation",
        "Subscription",
        "Boolean",
        "Float",
        "Float32",
        "Float64",
        "ID",
        "Int",
        "String",
        "DateTime",
        "Blob",
        "JSON",
        "Commit",
        "Signature",
        "DocumentArrival",
        "DocumentArrivalPage",
        "DocumentUpdate",
        "DocumentUpdatePage",
        "JsonConflict",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}
