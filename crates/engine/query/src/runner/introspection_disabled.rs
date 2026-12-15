//! The browser build keeps query execution but omits GraphQL schema
//! introspection and the async-graphql dependency that implements it.

use graphql_parser::query::{
    Definition, Directive, Document, OperationDefinition, Selection, Value,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;
use schema::CollectionVersion;
use std::sync::Arc;

#[path = "introspection_disabled/document.rs"]
mod document;
#[path = "introspection_disabled/variable_usage.rs"]
mod variable_usage;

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

pub(super) fn needs_collections(document: &Document<'_, String>) -> bool {
    document.definitions.iter().any(|definition| {
        let selections = match definition {
            Definition::Fragment(_) => return true,
            Definition::Operation(OperationDefinition::Query(operation)) => {
                &operation.selection_set
            }
            // Whether a mutation root exists depends on whether any collection does.
            Definition::Operation(OperationDefinition::Mutation(_)) => return true,
            Definition::Operation(OperationDefinition::Subscription(operation)) => {
                &operation.selection_set
            }
            Definition::Operation(OperationDefinition::SelectionSet(selections)) => selections,
        };
        let mut pending = vec![(selections, true)];
        while let Some((selections, root)) = pending.pop() {
            for selection in &selections.items {
                match selection {
                    Selection::Field(field) => {
                        if root
                            && !matches!(field.name.as_str(), "__typename" | "__schema" | "__type")
                        {
                            return true;
                        }
                        pending.push((&field.selection_set, false));
                    }
                    Selection::InlineFragment(_) | Selection::FragmentSpread(_) => return true,
                }
            }
        }
        false
    })
}

pub(crate) fn execute(
    document: &Document<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    collections: &[Arc<CollectionVersion>],
    limits: QueryLimits,
) -> Result<JsonValue> {
    execute_inner(document, variables, operation_name, collections, limits)
        .map(|execution| execution.data)
}

struct Execution {
    data: JsonValue,
    #[cfg(test)]
    expansions: usize,
}

fn execute_inner(
    document: &Document<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    collections: &[Arc<CollectionVersion>],
    limits: QueryLimits,
) -> Result<Execution> {
    let validated = document::validate(document, collections, limits)?;
    variable_usage::check(&validated)?;
    let operations = &validated.operations;
    let fragments = &validated.fragments;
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

    validate_conditions(selections, fragments, variables, &defaults)?;
    if crate::query_parse::root_fields_match(
        [selections],
        |name| fragments.get(name).copied(),
        |field| field != "__typename",
    ) {
        return Err(QueryError::introspection(
            "GraphQL schema introspection is not available in the browser build",
        ));
    }
    let mut data = serde_json::Map::new();
    let mut width = 0;
    let mut expanded = RapidHashSet::new();
    #[cfg(test)]
    let mut expansions = 0;
    let mut pending = vec![selections];
    while let Some(selections) = pending.pop() {
        for selection in &selections.items {
            match selection {
                Selection::Field(field) => {
                    if included(&field.directives, variables, &defaults)? {
                        if limits.max_query_width > 0 {
                            if width == limits.max_query_width {
                                return Err(QueryError::parse(format!(
                                    "query exceeds maximum field width of {} at depth 1",
                                    limits.max_query_width
                                )));
                            }
                            width += 1;
                        }
                        data.insert(
                            field.alias.clone().unwrap_or_else(|| field.name.clone()),
                            JsonValue::String("Query".into()),
                        );
                    }
                }
                Selection::FragmentSpread(spread) => {
                    if !included(&spread.directives, variables, &defaults)? {
                        continue;
                    }
                    if !expanded.insert(spread.fragment_name.as_str()) {
                        continue;
                    }
                    let fragment = fragments.get(&spread.fragment_name).ok_or_else(|| {
                        QueryError::parse(format!("Unknown fragment: {}", spread.fragment_name))
                    })?;
                    #[cfg(test)]
                    {
                        expansions += 1;
                    }
                    pending.push(&fragment.selection_set);
                }
                Selection::InlineFragment(fragment) => {
                    if !included(&fragment.directives, variables, &defaults)? {
                        continue;
                    }
                    pending.push(&fragment.selection_set);
                }
            }
        }
    }

    Ok(Execution {
        data: JsonValue::Object(data),
        #[cfg(test)]
        expansions,
    })
}

fn validate_conditions<'source>(
    selections: &graphql_parser::query::SelectionSet<'source, String>,
    fragments: &RapidHashMap<String, &graphql_parser::query::FragmentDefinition<'source, String>>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    defaults: &RapidHashMap<String, bool>,
) -> Result<()> {
    let mut used = RapidHashSet::new();
    let mut pending = selections.items.iter().collect::<Vec<_>>();
    while let Some(selection) = pending.pop() {
        match selection {
            Selection::Field(field) => {
                included(&field.directives, variables, defaults)?;
                pending.extend(field.selection_set.items.iter());
            }
            Selection::InlineFragment(fragment) => {
                included(&fragment.directives, variables, defaults)?;
                pending.extend(fragment.selection_set.items.iter());
            }
            Selection::FragmentSpread(spread) => {
                included(&spread.directives, variables, defaults)?;
                if used.insert(spread.fragment_name.clone()) {
                    if let Some(fragment) = fragments.get(&spread.fragment_name) {
                        pending.extend(fragment.selection_set.items.iter());
                    }
                }
            }
        }
    }
    Ok(())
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
            Value::Variable(variable) => match variables.and_then(|values| values.get(variable)) {
                Some(value) => value.as_bool(),
                None => defaults.get(variable).copied(),
            }
            .ok_or_else(|| QueryError::parse(format!("{name} requires a boolean if argument")))?,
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

#[cfg(test)]
#[path = "introspection_disabled/execution_tests.rs"]
mod tests;
