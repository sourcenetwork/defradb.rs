use graphql_parser::query::{Definition, Document, OperationDefinition, Selection};
use rapidhash::{RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;
use crate::mapper::{parse_mutation_name_raw, MutationType};

use super::limits::FragmentPath;
use super::parser::ParsedOperation;

type Variables = RapidHashMap<String, JsonValue>;

#[derive(Debug, Clone)]
pub struct ExportOperation {
    operation: OperationDefinition<'static, String>,
    fragments: Vec<Definition<'static, String>>,
    pub(crate) steps: Vec<ExportStep>,
    names: RapidHashSet<String>,
    mutation: bool,
    deletes: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ExportStep {
    selection: Selection<'static, String>,
    bindings: Vec<(String, Vec<String>)>,
}

impl ExportOperation {
    /// Whether the block writes documents.
    pub fn is_mutation(&self) -> bool {
        self.mutation
    }

    /// Whether any root field deletes documents.
    pub fn deletes_documents(&self) -> bool {
        self.deletes
    }

    /// The collection of the first `encrypted_<Collection>` root field, if
    /// the block reads one, including a root reached through a fragment or a
    /// `_cursor` wrapper.
    pub fn encrypted_collection(&self) -> Option<&str> {
        fn encrypted<'a>(
            selection: &'a Selection<'static, String>,
            definitions: &'a [Definition<'static, String>],
        ) -> Option<&'a str> {
            match selection {
                Selection::Field(field) if field.name == "_cursor" => field
                    .selection_set
                    .items
                    .iter()
                    .find_map(|selection| encrypted(selection, definitions)),
                Selection::Field(field) => field.name.strip_prefix("encrypted_"),
                Selection::InlineFragment(fragment) => fragment
                    .selection_set
                    .items
                    .iter()
                    .find_map(|selection| encrypted(selection, definitions)),
                Selection::FragmentSpread(spread) => {
                    definitions.iter().rev().find_map(|definition| {
                        let Definition::Fragment(fragment) = definition else {
                            return None;
                        };
                        (fragment.name == spread.fragment_name).then(|| {
                            fragment
                                .selection_set
                                .items
                                .iter()
                                .find_map(|selection| encrypted(selection, definitions))
                        })?
                    })
                }
            }
        }
        self.steps
            .iter()
            .find_map(|step| encrypted(&step.selection, &self.fragments))
    }

    /// The statically unconditional root `(collection_name, permission)` targets
    /// of this `@export` block, in step order.
    ///
    /// Selections gated by `@skip`/`@include` and system queries whose
    /// `collection` argument is a variable are omitted here and authorized
    /// inside each step once variables and directives are resolved.
    pub(crate) fn root_targets(&self) -> Vec<(Option<String>, acp::nac::NodePermission)> {
        fn has_conditional_directive(
            directives: &[graphql_parser::query::Directive<'static, String>],
        ) -> bool {
            directives
                .iter()
                .any(|d| d.name == "skip" || d.name == "include")
        }

        fn collect<'a>(
            selection: &'a Selection<'static, String>,
            definitions: &'a [Definition<'static, String>],
            is_mutation: bool,
            visited_fragments: &mut RapidHashSet<&'a str>,
            out: &mut Vec<(Option<String>, acp::nac::NodePermission)>,
        ) {
            match selection {
                Selection::Field(field) if has_conditional_directive(&field.directives) => {}
                Selection::Field(field) if field.name == "_cursor" => {
                    for item in &field.selection_set.items {
                        collect(item, definitions, is_mutation, visited_fragments, out);
                    }
                }
                Selection::Field(field) => {
                    if is_mutation {
                        if let Ok((kind, collection)) = parse_mutation_name_raw(&field.name) {
                            let perm = match kind {
                                MutationType::Truncate => {
                                    acp::nac::NodePermission::CollectionTruncate
                                }
                                MutationType::Delete => acp::nac::NodePermission::DocumentDelete,
                                MutationType::Add | MutationType::Update | MutationType::Upsert => {
                                    acp::nac::NodePermission::DocumentUpdate
                                }
                            };
                            out.push((Some(collection), perm));
                        } else {
                            out.push((None, acp::nac::NodePermission::DocumentUpdate));
                        }
                    } else if crate::mapper::AggregateType::parse(&field.name).is_some_and(|kind| {
                        !(kind.is_date_extreme() && !field.selection_set.items.is_empty())
                    }) {
                        if field.arguments.is_empty() {
                            out.push((None, acp::nac::NodePermission::CollectionGet));
                        } else {
                            for (arg_name, _) in &field.arguments {
                                out.push((
                                    Some(arg_name.clone()),
                                    acp::nac::NodePermission::CollectionGet,
                                ));
                            }
                        }
                    } else if let Some(col) = field.name.strip_prefix("encrypted_") {
                        out.push((
                            Some(col.to_owned()),
                            acp::nac::NodePermission::CollectionGet,
                        ));
                    } else if field.name.starts_with('_') {
                        // `_commits` is node-wide; `_documentArrivals` / `_documentUpdates` /
                        // `_jsonConflicts` check their collection once resolved (deferring
                        // variable arguments to the per-step check so collection owners are
                        // not falsely forced onto the node arm).
                        if matches!(
                            field.name.as_str(),
                            "_documentArrivals" | "_documentUpdates" | "_jsonConflicts"
                        ) {
                            match field.arguments.iter().find(|(k, _)| k == "collection") {
                                Some((_, graphql_parser::query::Value::String(s))) => {
                                    out.push((
                                        Some(s.clone()),
                                        acp::nac::NodePermission::CollectionGet,
                                    ));
                                }
                                Some((_, graphql_parser::query::Value::Variable(_))) => {}
                                _ => {
                                    out.push((None, acp::nac::NodePermission::CollectionGet));
                                }
                            }
                        } else {
                            out.push((None, acp::nac::NodePermission::CollectionGet));
                        }
                    } else {
                        out.push((
                            Some(field.name.clone()),
                            acp::nac::NodePermission::CollectionGet,
                        ));
                    }
                }
                Selection::InlineFragment(fragment)
                    if !has_conditional_directive(&fragment.directives) =>
                {
                    for item in &fragment.selection_set.items {
                        collect(item, definitions, is_mutation, visited_fragments, out);
                    }
                }
                Selection::InlineFragment(_) => {}
                Selection::FragmentSpread(spread)
                    if !has_conditional_directive(&spread.directives) =>
                {
                    if !visited_fragments.insert(spread.fragment_name.as_str()) {
                        return;
                    }
                    if let Some(fragment) = definitions.iter().rev().find_map(|definition| {
                        let Definition::Fragment(fragment) = definition else {
                            return None;
                        };
                        (fragment.name == spread.fragment_name).then_some(fragment)
                    }) {
                        for item in &fragment.selection_set.items {
                            collect(item, definitions, is_mutation, visited_fragments, out);
                        }
                    }
                    visited_fragments.remove(spread.fragment_name.as_str());
                }
                Selection::FragmentSpread(_) => {}
            }
        }
        let mut out = Vec::new();
        let mut visited = RapidHashSet::default();
        for step in &self.steps {
            collect(
                &step.selection,
                &self.fragments,
                self.mutation,
                &mut visited,
                &mut out,
            );
        }
        out
    }

    pub(crate) fn variables(&self, provided: Option<Variables>) -> Variables {
        let mut variables = provided.unwrap_or_default();
        variables.retain(|name, _| !self.names.contains(name));
        variables
    }

    pub(crate) fn parse_step(
        &self,
        step: &ExportStep,
        variables: &Variables,
        limits: QueryLimits,
    ) -> Result<ParsedOperation> {
        let mut operation = self.operation.clone();
        let (selections, _) = operation_parts_mut(&mut operation);
        selections.items.push(step.selection.clone());
        let mut definitions = Vec::with_capacity(1 + self.fragments.len());
        definitions.push(Definition::Operation(operation));
        definitions.extend(self.fragments.iter().cloned());
        super::parser::parse_operation_document(
            Document { definitions },
            "",
            Some(variables),
            None,
            limits,
            true,
        )
    }
}

impl ExportStep {
    pub(crate) fn capture(&self, data: &JsonValue, variables: &mut Variables) -> Result<()> {
        for (name, path) in &self.bindings {
            let (count, value) = occurrences(data, path);
            if let (1, Some(value)) = (count, value) {
                variables.insert(name.clone(), value.clone());
            } else {
                return Err(QueryError::execution(format!(
                    "@export \"{name}\" expected exactly one value, found {count}"
                )));
            }
        }
        Ok(())
    }
}

fn occurrences<'value>(
    value: &'value JsonValue,
    path: &[String],
) -> (usize, Option<&'value JsonValue>) {
    let Some((key, tail)) = path.split_first() else {
        return (1, Some(value));
    };
    match value {
        JsonValue::Array(rows) => rows
            .iter()
            .map(|row| occurrences(row, path))
            .fold((0, None), |(count, first), (more, value)| {
                (count + more, first.or(value))
            }),
        JsonValue::Object(row) => row
            .get(key)
            .map_or((0, None), |value| occurrences(value, tail)),
        _ => (0, None),
    }
}

/// Whether the operation the request runs carries an `@export`, read on the
/// borrowed document so that a request without one is never copied.
fn selects_export(doc: &Document<'_, String>, operation_name: Option<&str>) -> bool {
    let operations: Vec<_> = doc
        .definitions
        .iter()
        .filter_map(|def| match def {
            Definition::Operation(operation) => Some(operation),
            _ => None,
        })
        .collect();
    if operation_name.is_none() && operations.len() > 1 {
        return false;
    }
    let Some(operation) = operations
        .into_iter()
        .find(|operation| operation_name.is_none_or(|target| name(operation) == Some(target)))
    else {
        return false;
    };
    let fragments: RapidHashMap<_, _> = doc
        .definitions
        .iter()
        .filter_map(|def| match def {
            Definition::Fragment(fragment) => Some((fragment.name.clone(), fragment)),
            _ => None,
        })
        .collect();
    let (set, directives) = operation_parts(operation);
    directives.iter().any(is_export) || reaches_export(set, &fragments)
}

pub(super) fn plan(
    doc: &Document<'_, String>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Result<Option<ExportOperation>> {
    if !selects_export(doc, operation_name) {
        return Ok(None);
    }
    let doc = doc.clone().into_static();
    let operations: Vec<_> = doc
        .definitions
        .iter()
        .filter_map(|def| match def {
            Definition::Operation(operation) => Some(operation),
            _ => None,
        })
        .collect();
    if operation_name.is_none() && operations.len() > 1 {
        return Ok(None);
    }
    let Some(operation) = operations
        .into_iter()
        .find(|operation| operation_name.is_none_or(|target| name(operation) == Some(target)))
    else {
        return Ok(None);
    };
    let fragments: scan::Fragments<'_> = doc
        .definitions
        .iter()
        .filter_map(|def| match def {
            Definition::Fragment(fragment) => Some((fragment.name.clone(), fragment)),
            _ => None,
        })
        .collect();
    let (set, directives) = operation_parts(operation);
    if !directives.iter().any(is_export) && !reaches_export(set, &fragments) {
        return Ok(None);
    }
    let mutation = matches!(operation, OperationDefinition::Mutation(_));
    let mut flattened = scan::Flattened {
        roots: Vec::new(),
        included: RapidHashSet::default(),
        conditional: RapidHashSet::default(),
    };
    let mut walk = FragmentPath::new(limits);
    let mut wrappers = Vec::new();
    flatten_roots(
        set,
        &fragments,
        &mut walk,
        &mut wrappers,
        &mut flattened,
        mutation,
        limits.max_query_width,
    )?;
    let roots = flattened.roots;
    let mut names = RapidHashMap::default();
    let mut steps = Vec::new();
    let mut uses = Vec::new();
    for (root, selection) in roots {
        let mut scan = Scan {
            fragments: &fragments,
            names: Vec::new(),
            walk: FragmentPath::new(limits),
            limits,
            bindings: Vec::new(),
            uses: RapidHashSet::default(),
        };
        let mut path = Vec::new();
        let mut root_width = 0;
        scan.selection(&selection, &mut path, &mut root_width)?;
        for (name, _) in &scan.bindings {
            if names.insert(name.clone(), steps.len()).is_some() {
                return Err(QueryError::parse(format!(
                    "@export variable \"${name}\" is declared more than once"
                )));
            }
        }
        uses.push(scan.uses);
        steps.push((
            root.name.clone(),
            ExportStep {
                selection,
                bindings: scan.bindings,
            },
        ));
    }
    if names.is_empty() && !directives.iter().any(is_export) {
        return Ok(None);
    }
    if matches!(operation, OperationDefinition::Subscription(_))
        || directives
            .iter()
            .any(|d| d.name == "explain" || is_export(d))
        || steps.iter().any(|(name, _)| name.starts_with("__"))
    {
        return Err(QueryError::parse(
            "@export requires a query or mutation field in a data operation",
        ));
    }
    for (index, used) in uses.iter().enumerate() {
        if let Some(name) = used
            .iter()
            .filter(|name| names.get(*name).is_some_and(|producer| *producer >= index))
            .min()
        {
            return Err(QueryError::parse(format!(
                "@export variable \"${name}\" must be produced by an earlier root field"
            )));
        }
    }
    let mut deletes = false;
    if mutation {
        for (name, _) in &steps {
            match parse_mutation_name_raw(name).map_err(QueryError::parse)?.0 {
                MutationType::Delete => deletes = true,
                MutationType::Truncate => {
                    return Err(QueryError::parse(
                        "@export cannot be used with a truncate mutation",
                    ))
                }
                _ => {}
            }
        }
    }
    let mut operation = operation.clone();
    let (set, definitions) = operation_parts_mut(&mut operation);
    set.items.clear();
    if let Some(definitions) = definitions {
        definitions.retain(|definition| !names.contains_key(&definition.name));
    }
    let fragments = doc
        .definitions
        .into_iter()
        .filter(|def| matches!(def, Definition::Fragment(_)))
        .collect();
    Ok(Some(ExportOperation {
        operation,
        fragments,
        steps: steps.into_iter().map(|(_, step)| step).collect(),
        names: names.into_keys().collect(),
        mutation,
        deletes,
    }))
}

mod scan;
use scan::{
    flatten_roots, is_export, name, operation_parts, operation_parts_mut, reaches_export, Scan,
};

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
