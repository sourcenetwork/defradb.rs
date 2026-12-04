use graphql_parser::query::{
    Directive, Field, FragmentDefinition, InlineFragment, OperationDefinition, Selection,
    SelectionSet, TypeCondition, Value, VariableDefinition,
};
use rapidhash::{RapidHashMap, RapidHashSet};

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;

use super::FragmentPath;

pub(super) fn is_export(directive: &Directive<'_, String>) -> bool {
    directive.name == "export"
}

pub(super) fn name<'op>(op: &'op OperationDefinition<'_, String>) -> Option<&'op str> {
    match op {
        OperationDefinition::Query(op) => op.name.as_deref(),
        OperationDefinition::Mutation(op) => op.name.as_deref(),
        OperationDefinition::Subscription(op) => op.name.as_deref(),
        OperationDefinition::SelectionSet(_) => None,
    }
}

pub(super) fn operation_parts<'op, 'doc>(
    op: &'op OperationDefinition<'doc, String>,
) -> (
    &'op SelectionSet<'doc, String>,
    &'op [Directive<'doc, String>],
) {
    match op {
        OperationDefinition::Query(op) => (&op.selection_set, &op.directives),
        OperationDefinition::Mutation(op) => (&op.selection_set, &op.directives),
        OperationDefinition::Subscription(op) => (&op.selection_set, &op.directives),
        OperationDefinition::SelectionSet(set) => (set, &[]),
    }
}

type VariableDefinitions = Vec<VariableDefinition<'static, String>>;

pub(super) fn operation_parts_mut<'op>(
    op: &'op mut OperationDefinition<'static, String>,
) -> (
    &'op mut SelectionSet<'static, String>,
    Option<&'op mut VariableDefinitions>,
) {
    match op {
        OperationDefinition::Query(op) => {
            (&mut op.selection_set, Some(&mut op.variable_definitions))
        }
        OperationDefinition::Mutation(op) => {
            (&mut op.selection_set, Some(&mut op.variable_definitions))
        }
        OperationDefinition::SelectionSet(set) => (set, None),
        OperationDefinition::Subscription(_) => unreachable!(),
    }
}

pub(super) type Fragments<'doc> = RapidHashMap<String, &'doc FragmentDefinition<'static, String>>;

pub(super) fn reaches_export<'doc, 'source>(
    root: &'doc SelectionSet<'source, String>,
    fragments: &RapidHashMap<String, &'doc FragmentDefinition<'source, String>>,
) -> bool {
    let mut sets = vec![root];
    let mut seen = RapidHashSet::default();
    while let Some(set) = sets.pop() {
        for selection in &set.items {
            let directives = match selection {
                Selection::Field(field) => {
                    sets.push(&field.selection_set);
                    &field.directives
                }
                Selection::InlineFragment(fragment) => {
                    sets.push(&fragment.selection_set);
                    &fragment.directives
                }
                Selection::FragmentSpread(spread) => {
                    if seen.insert(spread.fragment_name.as_str()) {
                        if let Some(fragment) = fragments.get(&spread.fragment_name) {
                            if fragment.directives.iter().any(is_export) {
                                return true;
                            }
                            sets.push(&fragment.selection_set);
                        }
                    }
                    &spread.directives
                }
            };
            if directives.iter().any(is_export) {
                return true;
            }
        }
    }
    false
}

type Root<'doc> = (&'doc Field<'static, String>, Selection<'static, String>);

/// Where `flatten_roots` puts what it finds, and what it has already
/// flattened.
pub(super) struct Flattened<'doc> {
    pub roots: Vec<Root<'doc>>,
    /// Named fragments a spread without directives, under no directive,
    /// already flattened in a mutation: the mutation parser runs such a
    /// fragment once, so a repeat spread adds no roots.
    pub included: RapidHashSet<String>,
    /// Named fragments spread in a mutation under `@skip` or `@include`, on
    /// the spread or around it. Whether such a spread runs is known only
    /// when the step runs, so a fragment spread there may not be spread
    /// again (`repeated_conditional_spread`).
    pub conditional: RapidHashSet<String>,
    /// Named fragments spread more than once in a mutation.
    pub repeated: RapidHashSet<String>,
}

impl Flattened<'_> {
    /// A named fragment spread more than once in a mutation, at least once
    /// under `@skip` or `@include`: the mutation parser runs it at its first
    /// spread that is kept, which flattening cannot tell before the steps run.
    pub fn repeated_conditional_spread(&self) -> Option<&str> {
        self.repeated
            .iter()
            .find(|name| self.conditional.contains(*name))
            .map(String::as_str)
    }
}

pub(super) fn flatten_roots<'doc>(
    set: &'doc SelectionSet<'static, String>,
    fragments: &Fragments<'doc>,
    walk: &mut FragmentPath,
    wrappers: &mut Vec<InlineFragment<'static, String>>,
    out: &mut Flattened<'doc>,
    mutation: bool,
    max_width: usize,
) -> Result<()> {
    for selection in &set.items {
        let (set, wrapper, spread) = match selection {
            Selection::Field(field) => {
                check_width(out.roots.len() + 1, max_width)?;
                let mut root = selection.clone();
                for wrapper in wrappers.iter().rev() {
                    let mut wrapper = wrapper.clone();
                    wrapper.selection_set.items.push(root);
                    root = Selection::InlineFragment(wrapper);
                }
                out.roots.push((field, root));
                continue;
            }
            Selection::InlineFragment(fragment) => (
                &fragment.selection_set,
                InlineFragment {
                    position: fragment.position,
                    type_condition: fragment.type_condition.clone(),
                    directives: fragment.directives.clone(),
                    selection_set: SelectionSet {
                        span: fragment.selection_set.span,
                        items: Vec::new(),
                    },
                },
                None,
            ),
            Selection::FragmentSpread(spread) => {
                let fragment = fragments.get(&spread.fragment_name).ok_or_else(|| {
                    QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
                })?;
                reject_export(&fragment.directives)?;
                if mutation {
                    let name = &spread.fragment_name;
                    let seen = out.included.contains(name) || out.conditional.contains(name);
                    if seen {
                        out.repeated.insert(name.clone());
                    }
                    let conditional = !spread.directives.is_empty()
                        || wrappers
                            .iter()
                            .any(|wrapper| !wrapper.directives.is_empty());
                    if conditional {
                        out.conditional.insert(name.clone());
                    } else if !out.included.insert(name.clone()) {
                        continue;
                    }
                }
                (
                    &fragment.selection_set,
                    InlineFragment {
                        position: spread.position,
                        type_condition: Some(fragment.type_condition.clone()),
                        directives: spread.directives.clone(),
                        selection_set: SelectionSet {
                            span: fragment.selection_set.span,
                            items: Vec::new(),
                        },
                    },
                    Some(&spread.fragment_name),
                )
            }
        };
        if mutation
            && matches!(&wrapper.type_condition, Some(TypeCondition::On(name)) if name != "Mutation")
        {
            continue;
        }
        if let Some(name) = spread {
            walk.check_nesting()?;
            walk.insert(name.clone());
        }
        wrappers.push(wrapper);
        flatten_roots(set, fragments, walk, wrappers, out, mutation, max_width)?;
        wrappers.pop();
        if let Some(name) = spread {
            walk.remove(name);
        }
    }
    Ok(())
}

pub(super) struct Scan<'doc, 'fragments> {
    pub fragments: &'fragments Fragments<'doc>,
    /// The field names (not aliases) of the path, so a cursor's `_pageInfo`
    /// and the fields under it, which render under their own names whatever
    /// their aliases, are keyed by them.
    pub names: Vec<String>,
    pub walk: FragmentPath,
    pub limits: QueryLimits,
    pub bindings: Vec<(String, Vec<String>)>,
    pub uses: RapidHashSet<String>,
}

impl Scan<'_, '_> {
    pub(super) fn selection(
        &mut self,
        selection: &Selection<'static, String>,
        path: &mut Vec<String>,
        width: &mut usize,
    ) -> Result<()> {
        let (set, directives, spread) = match selection {
            Selection::Field(field) => {
                *width += 1;
                check_width(*width, self.limits.max_query_width)?;
                if self.limits.max_query_depth > 0 && path.len() > self.limits.max_query_depth {
                    return Err(QueryError::parse(format!(
                        "query exceeds maximum nesting depth of {}",
                        self.limits.max_query_depth
                    )));
                }
                let key = if field.name == "_pageInfo"
                    || self.names.last().is_some_and(|name| name == "_pageInfo")
                {
                    &field.name
                } else {
                    field.alias.as_ref().unwrap_or(&field.name)
                };
                path.push(key.clone());
                self.names.push(field.name.clone());
                for (_, value) in &field.arguments {
                    self.value(value);
                }
                (&field.selection_set, field.directives.as_slice(), None)
            }
            Selection::InlineFragment(fragment) => (
                &fragment.selection_set,
                fragment.directives.as_slice(),
                None,
            ),
            Selection::FragmentSpread(spread) => {
                let fragment = self.fragments.get(&spread.fragment_name).ok_or_else(|| {
                    QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
                })?;
                reject_export(&fragment.directives)?;
                self.walk.check_nesting()?;
                self.walk.insert(spread.fragment_name.clone());
                (
                    &fragment.selection_set,
                    spread.directives.as_slice(),
                    Some(&spread.fragment_name),
                )
            }
        };
        for directive in directives {
            if is_export(directive) {
                if !matches!(selection, Selection::Field(_)) {
                    return Err(QueryError::parse(
                        "@export requires a query or mutation field in a data operation",
                    ));
                }
                match directive.arguments.as_slice() {
                    [(arg, Value::String(name))] if arg == "as" && valid_name(name) => {
                        self.bindings.push((name.clone(), path.clone()));
                    }
                    _ => return Err(QueryError::parse(r#"@export requires as: "variableName""#)),
                }
            }
            for (_, value) in &directive.arguments {
                self.value(value);
            }
        }
        let field = matches!(selection, Selection::Field(_));
        let mut child_width = 0;
        let width = if field { &mut child_width } else { width };
        for child in &set.items {
            self.selection(child, path, width)?;
        }
        if field {
            path.pop();
            self.names.pop();
        }
        if let Some(name) = spread {
            self.walk.remove(name);
        }
        Ok(())
    }

    fn value(&mut self, value: &Value<'_, String>) {
        match value {
            Value::Variable(name) => {
                self.uses.insert(name.clone());
            }
            Value::List(values) => values.iter().for_each(|value| self.value(value)),
            Value::Object(values) => values.values().for_each(|value| self.value(value)),
            _ => {}
        }
    }
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == b'_')
        && bytes.all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}

fn check_width(width: usize, max_width: usize) -> Result<()> {
    if max_width > 0 && width > max_width {
        return Err(QueryError::parse(format!(
            "query exceeds maximum width of {max_width} fields"
        )));
    }
    Ok(())
}

fn reject_export(directives: &[Directive<'_, String>]) -> Result<()> {
    if directives.iter().any(is_export) {
        return Err(QueryError::parse(
            "@export requires a query or mutation field in a data operation",
        ));
    }
    Ok(())
}
