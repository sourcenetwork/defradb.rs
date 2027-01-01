use graphql_parser::query::{Definition, OperationDefinition};

use crate::QueryLimits;

/// Select the subscription transport under the node's named fragment nesting limit.
/// Unsupported single fields still need SSE to report their semantic errors.
pub fn selected_operation_is_subscription_with_limits(
    query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> bool {
    let Ok(document) = graphql_parser::parse_query::<String>(query) else {
        return false;
    };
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
    if !matches!(selected, Some(OperationDefinition::Subscription(_))) {
        return false;
    }
    if crate::query_parse::check_fragment_cycles(&document.definitions).is_err() {
        return false;
    }
    // The open refuses the whole document, as the parser does, so one
    // subscription of the wrong arity, selected or not, keeps the request on
    // the plain path with its root-count error.
    let fragments = super::fragment_map(&document.definitions);
    document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Operation(OperationDefinition::Subscription(subscription)) => {
                Some(subscription)
            }
            _ => None,
        })
        .all(|subscription| {
            super::single_root_field(
                &subscription.selection_set,
                &fragments,
                limits.max_fragment_nesting,
            )
            .is_ok()
        })
}

#[cfg(test)]
#[path = "operation_kind_tests.rs"]
mod tests;
