use async_graphql::registry::{MetaType, MetaTypeName, Registry};
use graphql_parser::query::{
    Definition, Directive, Document, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet, Type, TypeCondition, Value, VariableDefinition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use crate::error::{QueryError, Result};

fn type_name(ty: &Type<'_, String>) -> String {
    match ty {
        Type::NamedType(name) => name.clone(),
        Type::ListType(inner) => format!("[{}]", type_name(inner)),
        Type::NonNullType(inner) => format!("{}!", type_name(inner)),
    }
}

pub(super) fn compatible(actual: &str, expected: &str) -> bool {
    match (MetaTypeName::create(actual), MetaTypeName::create(expected)) {
        (MetaTypeName::NonNull(actual), MetaTypeName::NonNull(expected)) => {
            compatible(actual, expected)
        }
        (MetaTypeName::NonNull(actual), _) => compatible(actual, expected),
        (_, MetaTypeName::NonNull(_)) => false,
        (MetaTypeName::List(actual), MetaTypeName::List(expected)) => compatible(actual, expected),
        (MetaTypeName::Named(actual), MetaTypeName::Named(expected)) => actual == expected,
        _ => false,
    }
}

struct Walk<'document, 'source> {
    registry: &'document Registry,
    variables: &'document [VariableDefinition<'source, String>],
    fragments: &'document RapidHashMap<String, &'document FragmentDefinition<'source, String>>,
}

impl<'document, 'source> Walk<'document, 'source> {
    fn value<'value>(
        &'value self,
        value: &'value Value<'source, String>,
        expected: &'value str,
    ) -> Result<()> {
        let mut pending = vec![(value, expected)];
        while let Some((value, expected)) = pending.pop() {
            if let Value::Variable(name) = value {
                if let Some(variable) = self
                    .variables
                    .iter()
                    .find(|variable| variable.name == *name)
                {
                    let declared = type_name(&variable.var_type);
                    let effective = if variable.default_value.is_some() && !declared.ends_with('!')
                    {
                        format!("{declared}!")
                    } else {
                        declared.clone()
                    };
                    if !compatible(&effective, expected) {
                        return Err(QueryError::invalid_argument(format!(
                        "Variable \"${name}\" of type \"{declared}\" used in position expecting type \"{expected}\"."
                    )));
                    }
                }
                continue;
            }
            let expected = expected.strip_suffix('!').unwrap_or(expected);
            if let MetaTypeName::List(inner) = MetaTypeName::create(expected) {
                if let Value::List(items) = value {
                    pending.extend(items.iter().rev().map(|item| (item, inner)));
                } else {
                    pending.push((value, inner));
                }
            } else if let (
                Value::Object(fields),
                Some(MetaType::InputObject { input_fields, .. }),
            ) = (value, self.registry.types.get(expected))
            {
                for (name, value) in fields.iter().rev() {
                    if let Some(field) = input_fields.get(name) {
                        pending.push((value, field.ty.as_str()));
                    }
                }
            }
        }
        Ok(())
    }

    fn directives(&self, directives: &[Directive<'source, String>]) -> Result<()> {
        for directive in directives {
            if let Some(definition) = self.registry.directives.get(&directive.name) {
                for (name, value) in &directive.arguments {
                    if let Some(argument) = definition.args.get(name) {
                        self.value(value, &argument.ty)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn selections<'selection>(
        &'selection self,
        selections: &'selection SelectionSet<'source, String>,
        parent: &'selection str,
    ) -> Result<()> {
        let mut visited = RapidHashSet::new();
        let mut pending: Vec<_> = selections
            .items
            .iter()
            .rev()
            .map(|selection| (selection, parent))
            .collect();
        while let Some((selection, parent)) = pending.pop() {
            match selection {
                Selection::Field(field) => {
                    self.directives(&field.directives)?;
                    if let Some(definition) = self
                        .registry
                        .types
                        .get(parent)
                        .and_then(|parent| parent.field_by_name(&field.name))
                    {
                        for (name, value) in &field.arguments {
                            // The parser reads these unregistered spellings as `docID`.
                            let argument = definition.args.get(name).or_else(|| {
                                matches!(name.as_str(), "docIDs" | "_docIDs")
                                    .then(|| definition.args.get("docID"))
                                    .flatten()
                            });
                            if let Some(argument) = argument {
                                self.value(value, &argument.ty)?;
                            }
                        }
                        let parent = MetaTypeName::concrete_typename(&definition.ty);
                        pending.extend(
                            field
                                .selection_set
                                .items
                                .iter()
                                .rev()
                                .map(|selection| (selection, parent)),
                        );
                    }
                }
                Selection::InlineFragment(fragment) => {
                    self.directives(&fragment.directives)?;
                    let parent = match &fragment.type_condition {
                        Some(TypeCondition::On(name)) => name,
                        None => parent,
                    };
                    pending.extend(
                        fragment
                            .selection_set
                            .items
                            .iter()
                            .rev()
                            .map(|selection| (selection, parent)),
                    );
                }
                Selection::FragmentSpread(spread) => {
                    self.directives(&spread.directives)?;
                    if !visited.insert(spread.fragment_name.as_str()) {
                        continue;
                    }
                    if let Some(fragment) = self.fragments.get(&spread.fragment_name) {
                        let TypeCondition::On(parent) = &fragment.type_condition;
                        self.directives(&fragment.directives)?;
                        pending.extend(
                            fragment
                                .selection_set
                                .items
                                .iter()
                                .rev()
                                .map(|selection| (selection, parent.as_str())),
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn check(document: &Document<'_, String>, registry: &Registry) -> Result<()> {
    let mut fragments = RapidHashMap::new();
    for definition in &document.definitions {
        if let Definition::Fragment(fragment) = definition {
            fragments.insert(fragment.name.clone(), fragment);
        }
    }
    super::check_fragment_cycles(&document.definitions)?;
    for definition in &document.definitions {
        let Definition::Operation(operation) = definition else {
            continue;
        };
        let (variables, selections, directives, root) = match operation {
            OperationDefinition::Query(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Query",
            ),
            OperationDefinition::Mutation(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Mutation",
            ),
            OperationDefinition::Subscription(operation) => (
                &operation.variable_definitions,
                &operation.selection_set,
                &operation.directives,
                "Subscription",
            ),
            OperationDefinition::SelectionSet(_) => continue,
        };
        if variables.is_empty() {
            continue;
        }
        let walk = Walk {
            registry,
            variables,
            fragments: &fragments,
        };
        walk.directives(directives)?;
        walk.selections(selections, root)?;
    }
    Ok(())
}
