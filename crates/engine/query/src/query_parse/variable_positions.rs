use graphql_parser::query::{
    Definition, Directive, Document, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet, Type, TypeCondition, Value, VariableDefinition,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use crate::error::{QueryError, Result};
use crate::runner::introspection::schema_model::{TypeDef, TypeRef};
use crate::runner::introspection::IntrospectionSchema;

fn type_name(ty: &Type<'_, String>) -> String {
    match ty {
        Type::NamedType(name) => name.clone(),
        Type::ListType(inner) => format!("[{}]", type_name(inner)),
        Type::NonNullType(inner) => format!("{}!", type_name(inner)),
    }
}

enum ParsedTypeName<'ty> {
    NonNull(&'ty str),
    List(&'ty str),
    Named(&'ty str),
}

impl<'ty> ParsedTypeName<'ty> {
    fn parse(ty: &'ty str) -> Self {
        if let Some(inner) = ty.strip_suffix('!') {
            Self::NonNull(inner)
        } else if let Some(inner) = ty.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Self::List(inner)
        } else {
            Self::Named(ty)
        }
    }
}

pub(super) fn compatible(actual: &str, expected: &str) -> bool {
    match (
        ParsedTypeName::parse(actual),
        ParsedTypeName::parse(expected),
    ) {
        (ParsedTypeName::NonNull(actual), ParsedTypeName::NonNull(expected)) => {
            compatible(actual, expected)
        }
        (ParsedTypeName::NonNull(actual), _) => compatible(actual, expected),
        (_, ParsedTypeName::NonNull(_)) => false,
        (ParsedTypeName::List(actual), ParsedTypeName::List(expected)) => {
            compatible(actual, expected)
        }
        (ParsedTypeName::Named(actual), ParsedTypeName::Named(expected)) => actual == expected,
        _ => false,
    }
}

struct Walk<'document, 'source> {
    schema: &'document IntrospectionSchema,
    variables: &'document [VariableDefinition<'source, String>],
    fragments: &'document RapidHashMap<String, &'document FragmentDefinition<'source, String>>,
}

impl<'document, 'source> Walk<'document, 'source> {
    fn value<'value>(
        &'value self,
        value: &'value Value<'source, String>,
        expected: &'value TypeRef,
        has_default: bool,
    ) -> Result<()> {
        let mut pending = vec![(value, expected, has_default)];
        while let Some((value, expected, has_default)) = pending.pop() {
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
                    let effective_expected = match expected {
                        TypeRef::NonNull(inner) if has_default => inner.as_ref(),
                        other => other,
                    };
                    let expected_str = expected.to_graphql_string();
                    if !compatible(&effective, &effective_expected.to_graphql_string()) {
                        return Err(QueryError::invalid_argument(format!(
                            "Variable \"${name}\" of type \"{declared}\" used in position expecting type \"{expected_str}\"."
                        )));
                    }
                }
                continue;
            }
            let expected = match expected {
                TypeRef::NonNull(inner) => inner.as_ref(),
                other => other,
            };
            if let TypeRef::List(inner) = expected {
                if let Value::List(items) = value {
                    pending.extend(items.iter().rev().map(|item| (item, inner.as_ref(), false)));
                } else {
                    pending.push((value, inner.as_ref(), false));
                }
            } else if let (Value::Object(fields), TypeRef::Named(type_name)) = (value, expected) {
                if let Some(TypeDef::InputObject(input_obj)) = self.schema.get_type(type_name) {
                    for (name, value) in fields.iter().rev() {
                        if let Some(field) = input_obj.input_field(name) {
                            pending.push((value, &field.ty, field.default_value.is_some()));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn directives(&self, directives: &[Directive<'source, String>]) -> Result<()> {
        for directive in directives {
            if let Some(definition) = self.schema.get_directive(&directive.name) {
                for (name, value) in &directive.arguments {
                    if let Some(argument) = definition.arg(name) {
                        self.value(value, &argument.ty, argument.default_value.is_some())?;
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
                    if let Some(definition) = self.schema.lookup_field(parent, &field.name) {
                        for (name, value) in &field.arguments {
                            // The parser reads these unregistered spellings as `docID`.
                            let argument = definition.arg(name).or_else(|| {
                                matches!(name.as_str(), "docIDs" | "_docIDs")
                                    .then(|| definition.arg("docID"))
                                    .flatten()
                            });
                            if let Some(argument) = argument {
                                self.value(value, &argument.ty, argument.default_value.is_some())?;
                            }
                        }
                        let parent = definition.ty.concrete_typename();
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

pub(crate) fn check(document: &Document<'_, String>, schema: &IntrospectionSchema) -> Result<()> {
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
            schema,
            variables,
            fragments: &fragments,
        };
        walk.directives(directives)?;
        walk.selections(selections, root)?;
    }
    Ok(())
}
