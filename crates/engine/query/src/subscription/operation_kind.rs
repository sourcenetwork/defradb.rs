use graphql_parser::query::{Definition, OperationDefinition};

/// Whether the document selects exactly one subscription, before semantic validation.
/// Invalid fields still need the subscription transport to report their errors.
pub fn selected_operation_is_subscription(query: &str, operation_name: Option<&str>) -> bool {
    let Ok(document) = graphql_parser::parse_query::<&str>(query) else {
        return false;
    };
    let mut selected = None;
    for definition in document.definitions {
        let Definition::Operation(operation) = definition else {
            continue;
        };
        let (name, subscription) = match operation {
            OperationDefinition::SelectionSet(_) => (None, false),
            OperationDefinition::Query(operation) => (operation.name, false),
            OperationDefinition::Mutation(operation) => (operation.name, false),
            OperationDefinition::Subscription(operation) => (operation.name, true),
        };
        if operation_name.is_some_and(|requested| name != Some(requested)) {
            continue;
        }
        if selected.replace(subscription).is_some() {
            return false;
        }
    }
    selected == Some(true)
}

#[cfg(test)]
#[path = "operation_kind_tests.rs"]
mod tests;
