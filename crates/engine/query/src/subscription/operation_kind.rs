use graphql_parser::query::{Definition, OperationDefinition};

use crate::QueryLimits;

/// Whether the document selects one subscription with one expanded root field.
/// Unsupported single fields still need SSE to report their semantic errors.
pub fn selected_operation_is_subscription(query: &str, operation_name: Option<&str>) -> bool {
    selected_operation_is_subscription_with_limits(query, operation_name, QueryLimits::default())
}

/// Select the subscription transport under the node's fragment nesting limit.
pub fn selected_operation_is_subscription_with_limits(
    query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> bool {
    let Ok(document) = graphql_parser::parse_query::<String>(query) else {
        return false;
    };
    let document = document.into_static();
    let mut selected = None;
    for definition in &document.definitions {
        let Definition::Operation(operation) = definition else {
            continue;
        };
        let name = match operation {
            OperationDefinition::SelectionSet(_) => None,
            OperationDefinition::Query(operation) => operation.name.as_deref(),
            OperationDefinition::Mutation(operation) => operation.name.as_deref(),
            OperationDefinition::Subscription(operation) => operation.name.as_deref(),
        };
        if operation_name.is_some_and(|requested| name != Some(requested)) {
            continue;
        }
        if selected.replace(operation).is_some() {
            return false;
        }
    }
    let Some(OperationDefinition::Subscription(subscription)) = selected else {
        return false;
    };
    if crate::query_parse::check_fragment_cycles(&document.definitions).is_err() {
        return false;
    }
    super::single_root_field(
        &subscription.selection_set,
        &super::fragment_map(&document.definitions),
        limits.max_fragment_nesting,
    )
    .is_ok()
}

#[cfg(test)]
#[path = "operation_kind_tests.rs"]
mod tests;
