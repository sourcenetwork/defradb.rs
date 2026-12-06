//! The browser build keeps query execution but omits GraphQL schema
//! introspection and the async-graphql dependency that implements it.

use graphql_parser::query::{
    Definition, Directive, OperationDefinition, Selection, TypeCondition, Value,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;

pub(crate) mod cache {
    /// Compatibility cache for runners built without introspection.
    pub(crate) struct IntrospectionSchemaCache;

    impl IntrospectionSchemaCache {
        pub(crate) fn new(_enabled: bool) -> Self {
            Self
        }

        #[cfg(test)]
        pub(crate) fn build_count(&self) -> u64 {
            0
        }
    }

    impl Default for IntrospectionSchemaCache {
        fn default() -> Self {
            Self
        }
    }
}

pub(crate) fn execute(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    collection_names: &[String],
    limits: QueryLimits,
) -> Result<JsonValue> {
    let document = crate::query_parse::parse_document(query)?;
    crate::query_parse::check_fragment_cycles(&document.definitions)?;

    let mut fragments = RapidHashMap::new();
    for definition in &document.definitions {
        if let Definition::Fragment(fragment) = definition {
            if fragments.insert(fragment.name.clone(), fragment).is_some() {
                return Err(QueryError::introspection(format!(
                    "fragment {} is defined twice",
                    fragment.name
                )));
            }
        }
    }

    let mut known_types = built_in_types();
    known_types.extend(collection_names.iter().cloned());
    for fragment in fragments.values() {
        if let Some(directive) = fragment
            .directives
            .iter()
            .find(|directive| matches!(directive.name.as_str(), "skip" | "include"))
        {
            return Err(QueryError::introspection(format!(
                "Directive \"{}\" may not be used on \"FRAGMENT_DEFINITION\"",
                directive.name
            )));
        }
        let TypeCondition::On(name) = &fragment.type_condition;
        if !known_types.contains(name) {
            return Err(QueryError::introspection(format!(
                "Unknown type \"{name}\""
            )));
        }
    }

    let operations = document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Operation(operation) => Some(operation),
            Definition::Fragment(_) => None,
        })
        .collect::<Vec<_>>();
    if operations.is_empty() {
        return Err(QueryError::introspection(
            "GraphQL introspection is only available for queries",
        ));
    }
    if operations.len() > 1 && operation_name.is_none() {
        return Err(QueryError::parse(
            "Must provide operation name if query contains multiple operations.",
        ));
    }
    let used_fragments = fragments_used_by_operations(&operations, &fragments);
    let operation = match operation_name {
        Some(name) => operations
            .iter()
            .copied()
            .find(|operation| operation_name_of(operation) == Some(name))
            .ok_or_else(|| QueryError::parse(format!("Unknown operation named \"{name}\".")))?,
        None => operations[0],
    };

    let mut defaults = RapidHashMap::new();
    let selections = match operation {
        OperationDefinition::Query(operation) => {
            collect_boolean_defaults(&operation.variable_definitions, &mut defaults);
            &operation.selection_set
        }
        OperationDefinition::Mutation(_) | OperationDefinition::Subscription(_) => {
            return Err(QueryError::introspection(
                "GraphQL introspection is only available for queries",
            ));
        }
        OperationDefinition::SelectionSet(selection_set) => selection_set,
    };

    let mut data = serde_json::Map::new();
    let mut pending = vec![(selections, "Query".to_string(), 0usize)];
    while let Some((selections, parent, depth)) = pending.pop() {
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => {
                    if field.name != "__typename" {
                        return Err(QueryError::introspection(
                            "GraphQL schema introspection is not available in the browser build",
                        ));
                    }
                    if included(&field.directives, variables, &defaults)? {
                        data.insert(
                            field.alias.clone().unwrap_or_else(|| field.name.clone()),
                            JsonValue::String(parent.clone()),
                        );
                    }
                }
                Selection::FragmentSpread(spread) => {
                    if !included(&spread.directives, variables, &defaults)? {
                        continue;
                    }
                    let fragment = fragments.get(&spread.fragment_name).ok_or_else(|| {
                        QueryError::parse(format!("Unknown fragment: {}", spread.fragment_name))
                    })?;
                    let next = depth + 1;
                    if next > limits.max_fragment_nesting {
                        return Err(recursion_depth_error(limits.max_fragment_nesting));
                    }
                    let TypeCondition::On(condition) = &fragment.type_condition;
                    if condition != "Query" {
                        return Err(cannot_spread(Some(&spread.fragment_name), condition));
                    }
                    pending.push((&fragment.selection_set, condition.clone(), next));
                }
                Selection::InlineFragment(fragment) => {
                    if !included(&fragment.directives, variables, &defaults)? {
                        continue;
                    }
                    let next = depth + 1;
                    if next > limits.max_fragment_nesting {
                        return Err(recursion_depth_error(limits.max_fragment_nesting));
                    }
                    let condition = match &fragment.type_condition {
                        Some(TypeCondition::On(condition)) if condition != "Query" => {
                            return Err(cannot_spread(None, condition));
                        }
                        Some(TypeCondition::On(condition)) => condition.clone(),
                        None => parent.clone(),
                    };
                    pending.push((&fragment.selection_set, condition, next));
                }
            }
        }
    }

    if let Some(fragment) = fragments
        .keys()
        .find(|fragment| !used_fragments.contains(fragment.as_str()))
    {
        return Err(QueryError::introspection(format!(
            "Fragment \"{fragment}\" is never used"
        )));
    }

    Ok(JsonValue::Object(data))
}

fn fragments_used_by_operations<'source>(
    operations: &[&OperationDefinition<'source, String>],
    fragments: &RapidHashMap<String, &graphql_parser::query::FragmentDefinition<'source, String>>,
) -> RapidHashSet<String> {
    let mut used = RapidHashSet::new();
    let mut pending = operations
        .iter()
        .flat_map(|operation| match operation {
            OperationDefinition::Query(operation) => operation.selection_set.items.iter(),
            OperationDefinition::Mutation(operation) => operation.selection_set.items.iter(),
            OperationDefinition::Subscription(operation) => operation.selection_set.items.iter(),
            OperationDefinition::SelectionSet(selection_set) => selection_set.items.iter(),
        })
        .collect::<Vec<_>>();
    while let Some(selection) = pending.pop() {
        match selection {
            Selection::Field(field) => pending.extend(field.selection_set.items.iter()),
            Selection::InlineFragment(fragment) => {
                pending.extend(fragment.selection_set.items.iter());
            }
            Selection::FragmentSpread(spread) => {
                if used.insert(spread.fragment_name.clone()) {
                    if let Some(fragment) = fragments.get(&spread.fragment_name) {
                        pending.extend(fragment.selection_set.items.iter());
                    }
                }
            }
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

fn operation_name_of<'a>(operation: &'a OperationDefinition<'_, String>) -> Option<&'a str> {
    match operation {
        OperationDefinition::Query(operation) => operation.name.as_deref(),
        OperationDefinition::Mutation(operation) => operation.name.as_deref(),
        OperationDefinition::Subscription(operation) => operation.name.as_deref(),
        OperationDefinition::SelectionSet(_) => None,
    }
}

fn collect_boolean_defaults(
    variables: &[graphql_parser::query::VariableDefinition<'_, String>],
    defaults: &mut RapidHashMap<String, bool>,
) {
    for variable in variables {
        if let Some(Value::Boolean(value)) = variable.default_value {
            defaults.insert(variable.name.clone(), value);
        }
    }
}

fn included(
    directives: &[Directive<'_, String>],
    variables: Option<&RapidHashMap<String, JsonValue>>,
    defaults: &RapidHashMap<String, bool>,
) -> Result<bool> {
    let mut included = true;
    for directive in directives {
        let (name, when) = match directive.name.as_str() {
            "skip" => ("@skip", false),
            "include" => ("@include", true),
            _ => continue,
        };
        let Some((_, condition)) = directive
            .arguments
            .iter()
            .find(|(argument, _)| argument == "if")
        else {
            return Err(QueryError::parse(format!(
                "{name} requires a boolean if argument"
            )));
        };
        let condition = match condition {
            Value::Boolean(condition) => *condition,
            Value::Variable(variable) => variables
                .and_then(|variables| variables.get(variable))
                .and_then(JsonValue::as_bool)
                .or_else(|| defaults.get(variable).copied())
                .ok_or_else(|| {
                    QueryError::parse(format!("{name} requires a boolean if argument"))
                })?,
            _ => {
                return Err(QueryError::parse(format!(
                    "{name} requires a boolean if argument"
                )));
            }
        };
        if condition != when {
            included = false;
        }
    }
    Ok(included)
}

fn cannot_spread(fragment: Option<&str>, condition: &str) -> QueryError {
    let fragment = fragment.map_or_else(String::new, |name| format!(" \"{name}\""));
    QueryError::introspection(format!(
        "Fragment{fragment} cannot be spread here as objects of type \"Query\" can never be of type \"{condition}\""
    ))
}

fn recursion_depth_error(max_nesting: usize) -> QueryError {
    QueryError::introspection(format!(
        "The recursion depth of the query cannot be greater than `{max_nesting}`"
    ))
}
