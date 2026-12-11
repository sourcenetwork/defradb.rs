use std::sync::Arc;

use graphql_parser::query::{
    Definition, Directive, Document as ParsedDocument, FragmentDefinition, OperationDefinition,
    Selection, SelectionSet, TypeCondition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;
use crate::query_parse::variable_positions_disabled::{OutputShape, Positions};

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
    let mut operation_names = RapidHashSet::new();
    for definition in &document.definitions {
        match definition {
            Definition::Fragment(fragment) => {
                validated.fragments.insert(fragment.name.clone(), fragment);
            }
            Definition::Operation(operation) => {
                if let Some(name) = super::operation_name_of(operation) {
                    if !operation_names.insert(name) {
                        return Err(QueryError::introspection(format!(
                            "operation {name} is defined twice"
                        )));
                    }
                }
                validated.operations.push(operation);
            }
        }
    }
    let mut types = built_in_types();
    types.extend(collections.iter().map(|collection| collection.name.clone()));
    let positions = Positions::new(collections);
    // Each body is checked in its declared type, even if execution never reaches it.
    for definition in &document.definitions {
        let (selections, parent) = match definition {
            Definition::Fragment(fragment) => {
                validate_directives(&fragment.directives, "FRAGMENT_DEFINITION")?;
                let TypeCondition::On(condition) = &fragment.type_condition;
                known_type(condition, &types)?;
                (&fragment.selection_set, condition.as_str())
            }
            Definition::Operation(operation) => match operation {
                OperationDefinition::Query(operation) => {
                    validate_directives(&operation.directives, "QUERY")?;
                    (&operation.selection_set, "Query")
                }
                OperationDefinition::Mutation(operation) => {
                    validate_directives(&operation.directives, "MUTATION")?;
                    (&operation.selection_set, "Mutation")
                }
                OperationDefinition::Subscription(operation) => {
                    validate_directives(&operation.directives, "SUBSCRIPTION")?;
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

fn validate_directives(directives: &[Directive<'_, String>], location: &str) -> Result<()> {
    for directive in directives {
        match directive.name.as_str() {
            "skip" | "include"
                if matches!(location, "FIELD" | "FRAGMENT_SPREAD" | "INLINE_FRAGMENT") =>
            {
                if !matches!(
                    directive.arguments.as_slice(),
                    [(name, graphql_parser::query::Value::Boolean(_) | graphql_parser::query::Value::Variable(_))]
                        if name == "if"
                ) {
                    return Err(QueryError::parse(format!(
                        "@{} requires a boolean if argument",
                        directive.name,
                    )));
                }
                continue;
            }
            "skip" | "include" | "deprecated" | "specifiedBy" | "oneOf" => {
                return Err(QueryError::introspection(format!(
                    "Directive \"{}\" may not be used on \"{location}\"",
                    directive.name,
                )));
            }
            name => {
                return Err(QueryError::introspection(format!(
                    "Unknown directive \"{name}\""
                )));
            }
        }
    }
    Ok(())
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
                    validate_directives(&field.directives, "FIELD")?;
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
                    if !field.selection_set.items.is_empty() {
                        let output = parent.as_deref().map_or(OutputShape::Unknown, |parent| {
                            positions.output_shape(parent, &field.name)
                        });
                        match output {
                            OutputShape::Leaf => {
                                return Err(QueryError::introspection(format!(
                                    "Field \"{}\" must not have a selection because it has no subfields.",
                                    field.name,
                                )));
                            }
                            OutputShape::Object(name) => {
                                pending.push((&field.selection_set, Some(name)));
                            }
                            OutputShape::Unknown => pending.push((&field.selection_set, None)),
                        }
                    }
                }
                Selection::FragmentSpread(spread) => {
                    validate_directives(&spread.directives, "FRAGMENT_SPREAD")?;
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
                    validate_directives(&fragment.directives, "INLINE_FRAGMENT")?;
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
        "__Schema",
        "__Type",
        "__Field",
        "__InputValue",
        "__EnumValue",
        "__Directive",
        "__TypeKind",
        "__DirectiveLocation",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}
