use graphql_parser::query::{OperationDefinition, Selection, Value};
use rapidhash::{HashSetExt, RapidHashSet};

use super::document::Document;
use super::operation_name_of;
use crate::error::{QueryError, Result};

pub(super) fn check(document: &Document<'_, '_>) -> Result<()> {
    for &operation in &document.operations {
        let (variables, selections) = match operation {
            OperationDefinition::Query(node) => {
                (node.variable_definitions.as_slice(), &node.selection_set)
            }
            OperationDefinition::Mutation(node) => {
                (node.variable_definitions.as_slice(), &node.selection_set)
            }
            OperationDefinition::Subscription(node) => {
                (node.variable_definitions.as_slice(), &node.selection_set)
            }
            OperationDefinition::SelectionSet(selections) => (&[][..], selections),
        };
        let mut unused = RapidHashSet::with_capacity(variables.len());
        for variable in variables {
            if !unused.insert(variable.name.as_str()) {
                return Err(QueryError::introspection(format!(
                    "There can only be one variable named \"${}\"",
                    variable.name,
                )));
            }
        }
        // Reachability is per operation, regardless of execution-time directives.
        let declared = unused.clone();
        let mut seen = RapidHashSet::new();
        let mut pending: Vec<_> = selections.items.iter().collect();
        let mut values = Vec::new();
        while let Some(selection) = pending.pop() {
            let directives = match selection {
                Selection::Field(field) => {
                    pending.extend(&field.selection_set.items);
                    values.extend(field.arguments.iter().map(|(_, value)| value));
                    &field.directives
                }
                Selection::InlineFragment(fragment) => {
                    pending.extend(&fragment.selection_set.items);
                    &fragment.directives
                }
                Selection::FragmentSpread(spread) => {
                    if seen.insert(spread.fragment_name.as_str()) {
                        if let Some(fragment) = document.fragments.get(&spread.fragment_name) {
                            pending.extend(&fragment.selection_set.items);
                        }
                    }
                    &spread.directives
                }
            };
            values.extend(
                directives
                    .iter()
                    .flat_map(|directive| directive.arguments.iter().map(|(_, value)| value)),
            );
            while let Some(value) = values.pop() {
                match value {
                    Value::Variable(name) => {
                        if !declared.contains(name.as_str()) {
                            let operation = operation_name_of(operation)
                                .map(|name| format!(" by operation \"{name}\""))
                                .unwrap_or_default();
                            return Err(QueryError::introspection(format!(
                                "Variable \"${name}\" is not defined{operation}"
                            )));
                        }
                        unused.remove(name.as_str());
                    }
                    Value::List(items) => values.extend(items),
                    Value::Object(fields) => values.extend(fields.values()),
                    _ => {}
                }
            }
        }
        if let Some(variable) = variables
            .iter()
            .find(|var| unused.contains(var.name.as_str()))
        {
            let operation = operation_name_of(operation)
                .map(|name| format!(" by operation \"{name}\""))
                .unwrap_or_default();
            return Err(QueryError::introspection(format!(
                "Variable \"${}\" is not used{operation}",
                variable.name,
            )));
        }
    }
    Ok(())
}
