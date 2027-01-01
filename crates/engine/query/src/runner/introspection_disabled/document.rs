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
    let mut has_anonymous = false;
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
                } else {
                    has_anonymous = true;
                }
                validated.operations.push(operation);
            }
        }
    }
    if has_anonymous && validated.operations.len() > 1 {
        return Err(QueryError::introspection(
            "document contains multiple operations",
        ));
    }
    let mut types = built_in_types();
    if collections.is_empty() {
        types.remove("Mutation");
    }
    types.extend(collections.iter().map(|collection| collection.name.clone()));
    let positions = Positions::new(collections);
    // Each body is checked in its declared type, even if execution never reaches it.
    for definition in &document.definitions {
        let (selections, parent) = match definition {
            Definition::Fragment(fragment) => {
                validate_directives(&fragment.directives, "FRAGMENT_DEFINITION")?;
                let TypeCondition::On(condition) = &fragment.type_condition;
                fragment_condition(condition, &types, &positions)?;
                (&fragment.selection_set, condition.as_str())
            }
            Definition::Operation(operation) => match operation {
                OperationDefinition::Query(operation) => {
                    validate_directives(&operation.directives, "QUERY")?;
                    (&operation.selection_set, "Query")
                }
                OperationDefinition::Mutation(_) if collections.is_empty() => {
                    return Err(QueryError::introspection(
                        "Schema is not configured for mutations.",
                    ));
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
    let (mut skip_seen, mut include_seen) = (false, false);
    for directive in directives {
        match directive.name.as_str() {
            "skip" | "include"
                if matches!(location, "FIELD" | "FRAGMENT_SPREAD" | "INLINE_FRAGMENT") =>
            {
                let seen = if directive.name == "skip" {
                    &mut skip_seen
                } else {
                    &mut include_seen
                };
                if std::mem::replace(seen, true) {
                    return Err(QueryError::introspection(format!(
                        "Duplicate directive \"{}\"",
                        directive.name,
                    )));
                }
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

fn fragment_condition(
    name: &str,
    types: &RapidHashSet<String>,
    positions: &Positions<'_>,
) -> Result<()> {
    if !types.contains(name) && !positions.has_input_type(name) {
        return Err(QueryError::introspection(format!(
            "Unknown type \"{name}\""
        )));
    }
    if !positions.has_complete_output(name) {
        return Err(QueryError::introspection(format!(
            "Fragment cannot condition non composite type \"{name}\""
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
                        if parent.as_deref() == Some("Subscription") {
                            return Err(QueryError::introspection(
                                "Unknown field \"__typename\" on type \"Subscription\".",
                            ));
                        }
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
                        continue;
                    }
                    let has_children = !field.selection_set.items.is_empty();
                    let position = parent
                        .as_deref()
                        .and_then(|parent| positions.field(parent, &field.name));
                    let output = match position.as_ref() {
                        Some(position) => position
                            .return_type
                            .as_ref()
                            .map_or(OutputShape::Leaf, |name| OutputShape::Object(name.clone())),
                        None => parent.as_deref().map_or(OutputShape::Unknown, |parent| {
                            positions.output_shape(parent, &field.name)
                        }),
                    };
                    if let Some(parent) = parent.as_deref() {
                        if output == OutputShape::Unknown && positions.has_complete_output(parent) {
                            return Err(QueryError::introspection(format!(
                                "Unknown field \"{}\" on type \"{parent}\".",
                                field.name,
                            )));
                        }
                        if output != OutputShape::Unknown {
                            for (argument, _) in &field.arguments {
                                if !position.as_ref().is_some_and(|position| {
                                    position.args.iter().any(|(name, _)| name == argument)
                                }) {
                                    return Err(QueryError::introspection(format!(
                                        "Unknown argument \"{argument}\" on field \"{}\" of type \"{parent}\".",
                                        field.name,
                                    )));
                                }
                            }
                        }
                    }
                    match output {
                        OutputShape::Leaf if has_children => {
                            return Err(QueryError::introspection(format!(
                                    "Field \"{}\" must not have a selection because it has no subfields.",
                                    field.name,
                                )));
                        }
                        OutputShape::Object(name) => {
                            if !has_children {
                                return Err(QueryError::introspection(format!(
                                        "Field \"{}\" of type \"{name}\" must have a selection of subfields",
                                        field.name,
                                    )));
                            }
                            pending.push((&field.selection_set, Some(name)));
                        }
                        OutputShape::Unknown if has_children => {
                            pending.push((&field.selection_set, None))
                        }
                        _ => {}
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
                    fragment_condition(condition, types, positions)?;
                    compatible(parent.as_deref(), condition, Some(&spread.fragment_name))?;
                }
                Selection::InlineFragment(fragment) => {
                    validate_directives(&fragment.directives, "INLINE_FRAGMENT")?;
                    let output = match &fragment.type_condition {
                        Some(TypeCondition::On(condition)) => {
                            fragment_condition(condition, types, positions)?;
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
