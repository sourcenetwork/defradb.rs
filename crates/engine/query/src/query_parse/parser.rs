//! GraphQL query parser
//!
//! Parses GraphQL query strings into Select and Mutation operations for execution.

use graphql_parser::query::{
    Definition, Directive, Document, Field, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet, TypeCondition, Value,
};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde_json::Value as JsonValue;
use tracing::instrument;

use crate::document::{BlobRead, DocumentMapping};
use crate::error::{QueryError, Result};
use crate::limits::QueryLimits;
use crate::mapper::{
    AggregateType, BlobSelection, BlobSlice, Field as SelectField, GeneralJoin, Limit, Mutation,
    Requestable, Select,
};

use super::aggregates::{parse_aggregate_field, parse_group_by_value, parse_top_level_aggregate};
use super::explain::{
    check_field_explain_directive, parse_exhaustive_directive, parse_explain_directive,
};
use super::filters::parse_filter_value;
use super::limits::{validate_requestable_limits_with, validate_select_limits_with, FragmentPath};
use super::mutations::{parse_bm25_field, parse_field_to_mutation, parse_similarity_field};
use super::ordering::parse_order_value;
use super::values::{
    parse_cid_value, parse_doc_ids_value, parse_optional_int_value, resolve_bool_value,
    resolve_string_value,
};
use super::variables::{extract_variable_defaults, merge_variables, validate_required_variables};

/// Type of explain output requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExplainType {
    /// Simple explanation showing query plan structure without execution.
    #[default]
    Simple,
    /// Execute the query and return both the plan structure and execution metrics.
    Execute,
    /// Predict the query's read cost without executing it.
    Predict,
    /// Debug mode showing all plan nodes including internal ones.
    Debug,
}

impl ExplainType {
    /// Parse explain type from string.
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "simple" => Some(Self::Simple),
            "execute" => Some(Self::Execute),
            "predict" => Some(Self::Predict),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }
}

impl ParsedOperation {
    /// Whether mutation preparation has work to do: mutations, with no
    /// explain request standing in their way.
    #[cfg(test)]
    pub(crate) fn has_unexplained_mutations(&self) -> bool {
        matches!(
            self,
            ParsedOperation::Mutation {
                mutations,
                explain: None,
                ..
            } if !mutations.is_empty()
        )
    }
}

/// Result of parsing a GraphQL request.
#[derive(Debug, Clone)]
pub enum ParsedOperation {
    /// A single block whose root fields pass projected values in request order.
    Export(std::sync::Arc<super::ExportOperation>),
    /// Query operations (SELECT)
    Query {
        selects: Vec<Select>,
        /// Whether @explain directive was used and which type
        explain: Option<ExplainType>,
        /// Whether @exhaustive directive was used
        exhaustive: bool,
    },
    /// Mutation operations (CREATE, UPDATE, DELETE)
    Mutation {
        mutations: Vec<Mutation>,
        /// The mutation fields `@skip` or `@include` left out, in request
        /// order. They never run; their filters are checked with the others',
        /// in the order the request writes them all.
        excluded: Vec<ExcludedMutation>,
        /// Whether @explain directive was used and which type
        explain: Option<ExplainType>,
    },
    /// Subscription operations (single root field only per GraphQL spec)
    Subscription {
        /// The single select for the subscription.
        select: Box<Select>,
    },
    /// Introspection query (__schema, __type, or root __typename)
    ///
    /// Introspection queries are handled separately using the GraphQL schema
    /// rather than the document storage.
    Introspection {
        /// The original query string to be executed against the schema
        query: String,
        /// The variables supplied with the request.
        variables: Option<RapidHashMap<String, JsonValue>>,
        /// The operation the request selected, when it named one.
        operation_name: Option<String>,
    },
}

/// A mutation field `@skip` or `@include` left out, and where the request
/// wrote it among the mutations that run.
#[derive(Debug, Clone)]
pub struct ExcludedMutation {
    /// How many of the mutations that run the request writes before it.
    pub after: usize,
    /// The mutation, parsed so its filters can be checked.
    pub mutation: Mutation,
}

/// Type alias for fragment definitions map
pub(super) type FragmentMap<'document, 'source> =
    RapidHashMap<String, &'document FragmentDefinition<'source, String>>;

/// Parse a selection into Select operations, handling fragments.
fn parse_selection_to_selects<'source>(
    selection: &Selection<'source, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    selects: &mut Vec<Select>,
    visiting: &mut FragmentPath,
    expanded: &mut RapidHashSet<String>,
) -> Result<()> {
    match selection {
        Selection::Field(field) => {
            // Check for @explain directive on field (invalid - must be on operation)
            check_field_explain_directive(&field.directives)?;
            // SIMILARITY is only valid as a sub-field, not at the query root
            if field.name == "SIMILARITY" {
                return Err(QueryError::parse(
                    "Cannot query field \"SIMILARITY\" on type \"Query\".".to_string(),
                ));
            }
            if field.name == "_join" {
                return Err(QueryError::parse(
                    "Cannot query field \"_join\" on type \"Query\".".to_string(),
                ));
            }
            // Cursor wrapper — descend into _cursor { ... }
            if field.name == "_cursor" {
                let select =
                    super::cursor::parse_cursor_wrapper(field, variables, fragments, visiting)?;
                selects.push(select);
                return Ok(());
            }
            // Check if this is a top-level aggregate (e.g., _avg(Users: {field: Age}))
            if let Some(agg_type) = AggregateType::parse(&field.name) {
                let select = parse_top_level_aggregate(field, agg_type, variables)?;
                selects.push(select);
            } else {
                let select = parse_field_to_select(field, variables, fragments, visiting)?;
                selects.push(select);
            }
        }
        Selection::FragmentSpread(spread) => {
            // Check for circular fragment reference
            if visiting.contains(&spread.fragment_name) {
                return Err(QueryError::parse(format!(
                    "circular fragment reference detected: '{}'",
                    spread.fragment_name
                )));
            }

            if !expanded.insert(spread.fragment_name.clone()) {
                return Ok(());
            }

            // Look up the fragment by name
            let frag = fragments.get(&spread.fragment_name).ok_or_else(|| {
                QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
            })?;

            visiting.check_nesting()?;
            // Mark this fragment as being visited
            visiting.insert(spread.fragment_name.clone());

            // Process each selection in the fragment's selection set
            for frag_selection in &frag.selection_set.items {
                parse_selection_to_selects(
                    frag_selection,
                    variables,
                    fragments,
                    selects,
                    visiting,
                    expanded,
                )?;
            }

            // Unmark after processing
            visiting.remove(&spread.fragment_name);
        }
        Selection::InlineFragment(inline) => {
            // Inline fragments: ... on Type { fields }
            // For now, we ignore the type condition and just expand the fields
            // (DefraDB doesn't have interface/union types yet)
            for inline_selection in &inline.selection_set.items {
                parse_selection_to_selects(
                    inline_selection,
                    variables,
                    fragments,
                    selects,
                    visiting,
                    expanded,
                )?;
            }
        }
    }
    Ok(())
}

fn should_include_selection(
    directives: &[Directive<'_, String>],
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<bool> {
    for directive in directives {
        let excludes = match directive.name.as_str() {
            "skip" => {
                let value = directive
                    .arguments
                    .iter()
                    .find_map(|(name, value)| (name == "if").then_some(value))
                    .ok_or_else(|| QueryError::parse("@skip requires an 'if' argument"))?;
                resolve_bool_value(value, variables, "if")?
            }
            "include" => {
                let value = directive
                    .arguments
                    .iter()
                    .find_map(|(name, value)| (name == "if").then_some(value))
                    .ok_or_else(|| QueryError::parse("@include requires an 'if' argument"))?;
                !resolve_bool_value(value, variables, "if")?
            }
            _ => false,
        };
        if excludes {
            return Ok(false);
        }
    }
    Ok(true)
}

fn matches_mutation_type(condition: Option<&TypeCondition<'_, String>>) -> bool {
    match condition {
        None => true,
        Some(TypeCondition::On(name)) => name == "Mutation",
    }
}

/// A mutation operation's fields: those its directives keep, which run, and
/// those `@skip` or `@include` leave out, which only have their filters
/// checked, as graphql-go validates the whole document.
#[derive(Default)]
struct MutationFields {
    run: Vec<Mutation>,
    excluded: Vec<ExcludedMutation>,
    /// The fragments already expanded where they were left out.
    checked: RapidHashSet<String>,
    projection_fragments: bool,
}

/// Parse `selection` into `fields`; with `included` false, an enclosing
/// directive already left it out.
fn parse_selection_to_mutations<'source>(
    selection: &Selection<'source, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    fields: &mut MutationFields,
    included: bool,
    visiting: &mut FragmentPath,
    visited: &mut RapidHashSet<String>,
) -> Result<()> {
    match selection {
        Selection::Field(field) => {
            let empty = FragmentMap::default();
            let projection = if fields.projection_fragments {
                fragments
            } else {
                &empty
            };
            let mutation = parse_field_to_mutation(field, variables, projection, visiting)?;
            if included && should_include_selection(&field.directives, variables)? {
                fields.run.push(mutation);
            } else {
                fields.excluded.push(ExcludedMutation {
                    after: fields.run.len(),
                    mutation,
                });
            }
        }
        Selection::FragmentSpread(spread) => {
            let fragment = fragments.get(&spread.fragment_name).ok_or_else(|| {
                QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
            })?;
            let included = included && should_include_selection(&spread.directives, variables)?;
            // A fragment runs once, and is checked once when left out: a
            // left-out visit never stops a kept one, and a fragment already
            // kept needs no left-out check.
            let seen = visited.contains(&spread.fragment_name)
                || (!included && fields.checked.contains(&spread.fragment_name));
            if seen {
                return Ok(());
            }
            visiting.check_nesting()?;
            if !visiting.insert(spread.fragment_name.clone()) {
                return Err(QueryError::parse(format!(
                    "circular fragment reference detected: '{}'",
                    spread.fragment_name
                )));
            }

            if matches_mutation_type(Some(&fragment.type_condition)) {
                for selection in &fragment.selection_set.items {
                    parse_selection_to_mutations(
                        selection, variables, fragments, fields, included, visiting, visited,
                    )?;
                }
            }
            visiting.remove(&spread.fragment_name);
            if included {
                visited.insert(spread.fragment_name.clone());
            } else {
                fields.checked.insert(spread.fragment_name.clone());
            }
        }
        Selection::InlineFragment(fragment) => {
            if matches_mutation_type(fragment.type_condition.as_ref()) {
                let included =
                    included && should_include_selection(&fragment.directives, variables)?;
                for selection in &fragment.selection_set.items {
                    parse_selection_to_mutations(
                        selection, variables, fragments, fields, included, visiting, visited,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// Parse a GraphQL query string into Select operations.
///
/// Returns a vector of Select operations, one for each top-level field in the query.
/// For mutations, use `parse_request` instead.
/// For introspection queries, use `parse_request` and handle the Introspection variant.
pub fn parse_query(query: &str) -> Result<Vec<Select>> {
    match parse_request(query)? {
        ParsedOperation::Query { selects, .. } => Ok(selects),
        ParsedOperation::Mutation { .. } => Err(QueryError::parse(
            "Expected query but got mutation. Use parse_request() for mutations.",
        )),
        ParsedOperation::Export(_) => {
            Err(QueryError::parse("@export requires operation execution"))
        }
        ParsedOperation::Subscription { .. } => Err(QueryError::parse(
            "Expected query but got subscription. Use parse_request() for subscriptions.",
        )),
        ParsedOperation::Introspection { .. } => Err(QueryError::parse(
            "Expected data query but got introspection query. Use parse_request() for introspection.",
        )),
    }
}

/// Parse a GraphQL query string with variable substitution.
///
/// Returns a vector of Select operations, one for each top-level field in the query.
/// For mutations, use `parse_mutations_with_variables` instead.
pub fn parse_query_with_variables(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<Vec<Select>> {
    parse_query_with_limits(query, variables, QueryLimits::default())
}

/// Parse a GraphQL query string with variable substitution and custom limits.
pub fn parse_query_with_limits(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    limits: QueryLimits,
) -> Result<Vec<Select>> {
    match parse_request_with_limits(query, variables, None, limits)? {
        ParsedOperation::Query { selects, .. } => Ok(selects),
        ParsedOperation::Mutation { .. } => Err(QueryError::parse(
            "Expected query but got mutation. Use parse_mutations_with_variables() for mutations.",
        )),
        ParsedOperation::Export(_) => {
            Err(QueryError::parse("@export requires operation execution"))
        }
        ParsedOperation::Subscription { .. } => {
            Err(QueryError::parse("Expected query but got subscription."))
        }
        ParsedOperation::Introspection { .. } => {
            Err(QueryError::parse("Expected query but got introspection."))
        }
    }
}

/// Parse a GraphQL mutation string into Mutation operations.
///
/// Returns a vector of Mutation operations, one for each top-level field in the mutation.
pub fn parse_mutations(query: &str) -> Result<Vec<Mutation>> {
    parse_mutations_with_variables(query, None)
}

/// Parse a GraphQL mutation string with variable substitution.
///
/// Returns a vector of Mutation operations, one for each top-level field in the mutation.
pub fn parse_mutations_with_variables(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<Vec<Mutation>> {
    parse_mutations_with_limits(query, variables, QueryLimits::default())
}

/// Parse a GraphQL mutation string with variable substitution and custom limits.
pub fn parse_mutations_with_limits(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    limits: QueryLimits,
) -> Result<Vec<Mutation>> {
    match parse_request_with_limits(query, variables, None, limits)? {
        ParsedOperation::Mutation { mutations, .. } => Ok(mutations),
        ParsedOperation::Query { .. } => Err(QueryError::parse("Expected mutation but got query")),
        ParsedOperation::Export(_) => {
            Err(QueryError::parse("@export requires operation execution"))
        }
        ParsedOperation::Subscription { .. } => {
            Err(QueryError::parse("Expected mutation but got subscription"))
        }
        ParsedOperation::Introspection { .. } => Err(QueryError::parse(
            "Expected mutation but got introspection query",
        )),
    }
}

/// Whether the selected GraphQL operation is a mutation, without planning it.
///
/// `None` means the document is malformed or does not select an operation.
/// Operation kinds do not depend on the supplied variables.
pub fn selected_operation_is_mutation(query: &str, operation_name: Option<&str>) -> Option<bool> {
    let document = graphql_parser::parse_query::<String>(query).ok()?;
    let mut operations = document
        .definitions
        .into_iter()
        .filter_map(|def| match def {
            Definition::Operation(op) => Some(op),
            Definition::Fragment(_) => None,
        });
    let Some(name) = operation_name else {
        let op = operations.next()?;
        return operations
            .next()
            .is_none()
            .then_some(matches!(op, OperationDefinition::Mutation(_)));
    };
    let mut read_found = false;
    for op in operations {
        match op {
            OperationDefinition::Mutation(op) if op.name.as_deref() == Some(name) => {
                return Some(true);
            }
            OperationDefinition::Query(op) if op.name.as_deref() == Some(name) => read_found = true,
            OperationDefinition::Subscription(op) if op.name.as_deref() == Some(name) => {
                read_found = true;
            }
            _ => {}
        }
    }
    read_found.then_some(false)
}

/// Parse a GraphQL request (query or mutation) into operations.
///
/// This is the main entry point for parsing GraphQL requests.
/// For queries with variables, use `parse_request_with_variables` instead.
pub fn parse_request(query: &str) -> Result<ParsedOperation> {
    parse_request_with_variables(query, None, None)
}

/// Parse a GraphQL request with variable substitution.
///
/// Variables in the query (e.g., `$userId`) will be substituted with values
/// from the provided variables map during parsing.
///
/// # Example
/// ```ignore
/// let variables = RapidHashMap::from_iter([
///     ("userId".to_string(), json!("bae-123")),
/// ]);
/// let result = parse_request_with_variables(
///     "query($userId: ID!) { User(docID: $userId) { name } }",
///     Some(&variables)
/// )?;
/// ```
/// Check if a document is an introspection query.
///
/// Returns true if any root-level field is `__schema`, `__type`, or
/// `__typename`.
///
/// Root-level `__typename` (a bare `{ __typename }`, e.g. a GraphQL health
/// probe) has no collection, so without this it would be treated as a document
/// query and fail with `collection not found: __typename`. Routing it to the
/// introspection engine returns the query root type name per the GraphQL spec.
fn is_introspection_query(doc: &Document<'_, String>, operation_name: Option<&str>) -> bool {
    // An unknown name still goes to the introspection engine's selection
    // error if this document would otherwise use that engine.
    let operation_name = operation_name.filter(|target| {
        doc.definitions.iter().any(|definition| match definition {
            Definition::Operation(operation) => operation_name_of(operation) == Some(*target),
            Definition::Fragment(_) => false,
        })
    });
    let roots = doc
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Operation(OperationDefinition::Query(query))
                if operation_name.is_none() || query.name.as_deref() == operation_name =>
            {
                Some(&query.selection_set)
            }
            Definition::Operation(OperationDefinition::SelectionSet(selections))
                if operation_name.is_none() =>
            {
                Some(selections)
            }
            _ => None,
        });
    let is_meta = |name: &str| matches!(name, "__schema" | "__type" | "__typename");
    let mut has_root_fragment = false;
    for selection in roots.clone().flat_map(|root| &root.items) {
        match selection {
            Selection::Field(field) if is_meta(&field.name) => return true,
            Selection::Field(_) => {}
            _ => has_root_fragment = true,
        }
    }
    if !has_root_fragment {
        return false;
    }
    let fragments: RapidHashMap<_, _> = doc
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Fragment(fragment) => Some((fragment.name.as_str(), fragment)),
            _ => None,
        })
        .collect();
    root_fields_match(roots, |name| fragments.get(name).copied(), is_meta)
}

pub(super) fn operation_name_of<'operation>(
    operation: &'operation OperationDefinition<'_, String>,
) -> Option<&'operation str> {
    match operation {
        OperationDefinition::Query(query) => query.name.as_deref(),
        OperationDefinition::Mutation(mutation) => mutation.name.as_deref(),
        OperationDefinition::Subscription(subscription) => subscription.name.as_deref(),
        OperationDefinition::SelectionSet(_) => None,
    }
}

/// Match root fields without descending into a field's own selection set.
pub(crate) fn root_fields_match<'document, 'source, Roots, Fragment, Predicate>(
    roots: Roots,
    fragment: Fragment,
    predicate: Predicate,
) -> bool
where
    Roots: IntoIterator<Item = &'document SelectionSet<'source, String>>,
    Fragment: Fn(&str) -> Option<&'document FragmentDefinition<'source, String>>,
    Predicate: Fn(&str) -> bool,
    'source: 'document,
{
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut seen = RapidHashSet::new();
    while let Some(root) = pending.pop() {
        for selection in &root.items {
            match selection {
                Selection::Field(field) if predicate(&field.name) => return true,
                Selection::Field(_) => {}
                Selection::InlineFragment(inline) => pending.push(&inline.selection_set),
                Selection::FragmentSpread(spread) => {
                    if seen.insert(spread.fragment_name.as_str()) {
                        if let Some(fragment) = fragment(&spread.fragment_name) {
                            pending.push(&fragment.selection_set);
                        }
                    }
                }
            }
        }
    }
    false
}

pub fn parse_request_with_variables(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
) -> Result<ParsedOperation> {
    parse_request_with_limits(query, variables, operation_name, QueryLimits::default())
}

/// Parse a GraphQL request with variable substitution and custom limits.
#[instrument(name = "query.parse", skip(query, variables, limits), fields(query_len = query.len() as i64))]
pub fn parse_request_with_limits(
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Result<ParsedOperation> {
    parse_request_document(
        &parse_document(query)?,
        query,
        variables,
        operation_name,
        limits,
    )
}

pub(crate) fn parse_document(query: &str) -> Result<Document<'_, String>> {
    graphql_parser::parse_query(query).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("Parse error at") {
            QueryError::parse(format!("Syntax Error GraphQL: {}", msg))
        } else {
            QueryError::parse(msg)
        }
    })
}

pub(crate) fn parse_request_document(
    doc: &Document<'_, String>,
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Result<ParsedOperation> {
    check_operation_names(doc)?;
    super::fragment_cycles::check_fragment_cycles(&doc.definitions)?;
    check_subscription_roots(doc, limits)?;
    if query.contains("export") {
        if let Some(plan) = super::export::plan(doc, operation_name, limits)? {
            return Ok(ParsedOperation::Export(std::sync::Arc::new(plan)));
        }
    }
    parse_operation_document(doc, query, variables, operation_name, limits, false)
}

fn check_operation_names(doc: &Document<'_, String>) -> Result<()> {
    let mut operation_names = RapidHashSet::new();
    for definition in &doc.definitions {
        if let Definition::Operation(operation) = definition {
            if let Some(name) = operation_name_of(operation) {
                if !operation_names.insert(name) {
                    return Err(QueryError::introspection(format!(
                        "operation {name} is defined twice"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Like Go, check every subscription's roots before an operation is
/// selected, and before the introspection and export shortcuts, so a root no
/// subscription serves is refused with the Subscription type's field error
/// ahead of every plan error and of the SSE transport check, whatever else
/// the document holds.
fn check_subscription_roots(doc: &Document<'_, String>, limits: QueryLimits) -> Result<()> {
    let mut fragments = FragmentMap::new();
    for def in &doc.definitions {
        if let Definition::Fragment(frag) = def {
            fragments.insert(frag.name.clone(), frag);
        }
    }
    for def in &doc.definitions {
        if let Definition::Operation(OperationDefinition::Subscription(s)) = def {
            crate::subscription::check_subscription_root(
                &s.selection_set,
                &fragments,
                limits.max_fragment_nesting,
            )?;
        }
    }
    Ok(())
}

pub(super) fn parse_operation_document(
    doc: &Document<'_, String>,
    query: &str,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    operation_name: Option<&str>,
    limits: QueryLimits,
    projection_fragments: bool,
) -> Result<ParsedOperation> {
    check_operation_names(doc)?;
    let doc = &*super::variables::omit_unset_variables(doc, variables, operation_name);

    // Check for introspection queries (__schema, __type, __typename) before
    // normal parsing. These are handled separately by executing against the
    // GraphQL schema.
    if is_introspection_query(doc, operation_name) {
        return Ok(ParsedOperation::Introspection {
            query: query.to_string(),
            variables: variables.cloned(),
            operation_name: operation_name
                .filter(|name| !name.is_empty())
                .map(str::to_string),
        });
    }

    if operation_name == Some("") {
        return Err(QueryError::parse("Unknown operation named \"\"."));
    }

    // First pass: collect all fragment definitions
    let mut fragments = FragmentMap::new();
    for def in &doc.definitions {
        if let Definition::Fragment(frag) = def {
            fragments.insert(frag.name.clone(), frag);
        }
    }

    // Count operations (not fragments) to validate operation_name
    let operation_count = doc
        .definitions
        .iter()
        .filter(|d| matches!(d, Definition::Operation(_)))
        .count();
    if operation_count > 1 && operation_name.is_none() {
        return Err(QueryError::parse(
            "Must provide operation name if query contains multiple operations.",
        ));
    }

    // Validate every path before deduplication can hide a deeper shared path.
    super::fragment_depth::check_selected(
        &doc.definitions,
        operation_name,
        limits.max_fragment_nesting,
    )?;

    let mut selects = Vec::new();
    let mut mutations = MutationFields {
        projection_fragments,
        ..MutationFields::default()
    };
    let mut subscription_selects = Vec::new();
    let mut has_query = false;
    let mut has_mutation = false;
    let mut has_subscription = false;
    let mut explain: Option<ExplainType> = None;
    let mut exhaustive = false;

    // Second pass: parse operations with fragments available
    for def in &doc.definitions {
        match def {
            Definition::Operation(op) => {
                // If operation_name is specified, skip operations that don't match
                if let Some(target_name) = operation_name {
                    if operation_name_of(op) != Some(target_name) {
                        continue;
                    }
                }

                match op {
                    OperationDefinition::Query(q) => {
                        has_query = true;
                        // Check for @explain directive and parse type
                        if let Some(explain_type) = parse_explain_directive(&q.directives)? {
                            explain = Some(explain_type);
                        }
                        if parse_exhaustive_directive(&q.directives) {
                            exhaustive = true;
                        }

                        // Extract default values from variable definitions and merge with provided variables
                        let defaults = extract_variable_defaults(&q.variable_definitions)?;
                        let effective_variables = merge_variables(variables, &defaults);
                        // Validate that all required (non-null) variables have been provided
                        validate_required_variables(&q.variable_definitions, &effective_variables)?;
                        // If variables was provided (even empty) or we have defaults, use the merged map
                        // Otherwise preserve None to get appropriate "no variables provided" error
                        let effective_vars_ref = if variables.is_some() || !defaults.is_empty() {
                            Some(&effective_variables)
                        } else {
                            None
                        };

                        let mut visiting = FragmentPath::new(limits);
                        let mut expanded = RapidHashSet::new();
                        for selection in &q.selection_set.items {
                            parse_selection_to_selects(
                                selection,
                                effective_vars_ref,
                                &fragments,
                                &mut selects,
                                &mut visiting,
                                &mut expanded,
                            )?;
                        }
                    }
                    OperationDefinition::SelectionSet(ss) => {
                        // Bare selection set is treated as query
                        has_query = true;
                        let mut visiting = FragmentPath::new(limits);
                        let mut expanded = RapidHashSet::new();
                        for selection in &ss.items {
                            parse_selection_to_selects(
                                selection,
                                variables,
                                &fragments,
                                &mut selects,
                                &mut visiting,
                                &mut expanded,
                            )?;
                        }
                    }
                    OperationDefinition::Mutation(m) => {
                        has_mutation = true;
                        // Check for @explain directive and parse type
                        if let Some(explain_type) = parse_explain_directive(&m.directives)? {
                            explain = Some(explain_type);
                        }

                        // Extract default values from variable definitions and merge with provided variables
                        let defaults = extract_variable_defaults(&m.variable_definitions)?;
                        let effective_variables = merge_variables(variables, &defaults);
                        validate_required_variables(&m.variable_definitions, &effective_variables)?;
                        // If variables was provided (even empty) or we have defaults, use the merged map
                        // Otherwise preserve None to get appropriate "no variables provided" error
                        let effective_vars_ref = if variables.is_some() || !defaults.is_empty() {
                            Some(&effective_variables)
                        } else {
                            None
                        };

                        let mut visiting = FragmentPath::new(limits);
                        let mut visited = RapidHashSet::new();
                        for selection in &m.selection_set.items {
                            parse_selection_to_mutations(
                                selection,
                                effective_vars_ref,
                                &fragments,
                                &mut mutations,
                                true,
                                &mut visiting,
                                &mut visited,
                            )?;
                        }
                    }
                    OperationDefinition::Subscription(s) => {
                        has_subscription = true;

                        // Extract default values from variable definitions and merge with provided variables
                        let defaults = extract_variable_defaults(&s.variable_definitions)?;
                        let effective_variables = merge_variables(variables, &defaults);
                        validate_required_variables(&s.variable_definitions, &effective_variables)?;
                        let effective_vars_ref = if variables.is_some() || !defaults.is_empty() {
                            Some(&effective_variables)
                        } else {
                            None
                        };

                        // Parse selections (same as Query)
                        let mut visiting = FragmentPath::new(limits);
                        let mut expanded = RapidHashSet::new();
                        for selection in &s.selection_set.items {
                            parse_selection_to_selects(
                                selection,
                                effective_vars_ref,
                                &fragments,
                                &mut subscription_selects,
                                &mut visiting,
                                &mut expanded,
                            )?;
                        }

                        // Validate single root field (GraphQL spec requirement)
                        if subscription_selects.len() != 1 {
                            return Err(QueryError::parse(
                                "subscription must have exactly one root field",
                            ));
                        }
                    }
                };
            }
            Definition::Fragment(_) => {
                // Already processed in first pass
            }
        }
    }

    // Cannot mix operation types
    let op_count = [has_query, has_mutation, has_subscription]
        .iter()
        .filter(|&&x| x)
        .count();
    if op_count > 1 {
        return Err(QueryError::parse(
            "Cannot mix queries, mutations, and subscriptions in same request",
        ));
    }

    if has_subscription {
        // subscription_selects is guaranteed to have exactly one element due to earlier validation
        let mut select = subscription_selects.into_iter().next().unwrap();
        apply_limits_to_select(&mut select, limits)?;
        validate_select_limits_with(&select, limits)?;
        Ok(ParsedOperation::Subscription {
            select: Box::new(select),
        })
    } else if has_mutation {
        let MutationFields {
            run: mut mutations,
            mut excluded,
            ..
        } = mutations;
        // A left-out mutation's filters are still walked, so it is held to
        // the same limits.
        let left_out = excluded.iter_mut().map(|excluded| &mut excluded.mutation);
        for mutation in mutations.iter_mut().chain(left_out) {
            apply_limits_to_mutation(mutation, limits)?;
            validate_requestable_limits_with(&mutation.fields, limits)?;
            refuse_general_join(&mutation.fields)?;
        }
        Ok(ParsedOperation::Mutation {
            mutations,
            excluded,
            explain,
        })
    } else {
        for select in &mut selects {
            apply_limits_to_select(select, limits)?;
            validate_select_limits_with(select, limits)?;
        }
        Ok(ParsedOperation::Query {
            selects,
            explain,
            exhaustive,
        })
    }
}

/// A mutation's selection renders its documents without the join a query
/// plan runs, so a `_join` anywhere in it is refused rather than dropped.
fn refuse_general_join(fields: &[Requestable]) -> Result<()> {
    for field in fields {
        if let Requestable::Select(select) = field {
            if select.general_join.is_some() {
                return Err(QueryError::parse(
                    "a general join is not supported in a mutation's selection",
                ));
            }
            refuse_general_join(&select.fields)?;
        }
    }
    Ok(())
}

fn apply_limits_to_mutation(mutation: &mut Mutation, limits: QueryLimits) -> Result<()> {
    if let Some(filter) = mutation.filter.as_mut() {
        apply_limit_to_filter(filter, limits)?;
    }

    for field in &mut mutation.fields {
        apply_limits_to_requestable(field, limits)?;
    }

    Ok(())
}

fn apply_limits_to_select(select: &mut Select, limits: QueryLimits) -> Result<()> {
    if let Some(filter) = select.filter.as_mut() {
        apply_limit_to_filter(filter, limits)?;
    }

    for field in &mut select.fields {
        apply_limits_to_requestable(field, limits)?;
    }

    Ok(())
}

fn apply_limits_to_requestable(requestable: &mut Requestable, limits: QueryLimits) -> Result<()> {
    match requestable {
        Requestable::Select(select) => apply_limits_to_select(select, limits)?,
        Requestable::Aggregate(aggregate) => {
            if let Some(filter) = aggregate.filter.as_mut() {
                apply_limit_to_filter(filter, limits)?;
            }
            for target in &mut aggregate.targets {
                if let Some(filter) = target.filter.as_mut() {
                    apply_limit_to_filter(filter, limits)?;
                }
            }
        }
        Requestable::Field(_) | Requestable::Similarity(_) | Requestable::FullTextSearch(_) => {}
        Requestable::Blob(blob) => blob.cap = limits.max_blob_response_bytes,
    }

    Ok(())
}

fn apply_limit_to_filter(filter: &mut crate::mapper::Filter, limits: QueryLimits) -> Result<()> {
    filter.set_max_depth(limits.max_filter_depth);
    filter.validate_depth()
}

/// Parse a single GraphQL field into a Select operation.
pub(super) fn parse_field_to_select<'source>(
    field: &Field<'source, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    visiting: &mut FragmentPath,
) -> Result<Select> {
    let (mut collection_name, is_encrypted) = if field.name.starts_with("encrypted_") {
        (field.name["encrypted_".len()..].to_string(), true)
    } else {
        (field.name.clone(), false)
    };
    let alias = field.alias.clone();

    let general_join = if field.name == "_join" {
        let (target, join) = parse_general_join_arguments(field, variables)?;
        collection_name = target;
        Some(join)
    } else {
        None
    };

    let mut select = Select::new(&collection_name);
    select.is_encrypted = is_encrypted;
    select.general_join = general_join;
    if field.name == "_join" {
        select.field =
            SelectField::with_alias("_join", alias.as_deref().unwrap_or("_join").to_string());
    } else if is_encrypted {
        // Preserve original field name (e.g. "encrypted_User") as the response key.
        select.field = SelectField::with_alias(&collection_name, field.name.clone());
    } else if let Some(a) = alias {
        select.field = SelectField::with_alias(&collection_name, a);
    }

    // Parse arguments (filter, limit, offset, order, docIDs, etc.)
    for (arg_name, arg_value) in &field.arguments {
        if collection_name == "_documentUpdates"
            && !matches!(arg_name.as_str(), "collection" | "after" | "limit")
        {
            return Err(QueryError::parse(
                "_documentUpdates accepts collection, after and limit only",
            ));
        }
        if collection_name == "_documentArrivals"
            && !matches!(
                arg_name.as_str(),
                "collection" | "after" | "limit" | "docID" | "docIDs"
            )
        {
            return Err(QueryError::parse(
                "_documentArrivals accepts collection, after, limit and docID only",
            ));
        }
        if collection_name == "_jsonConflicts"
            && !matches!(arg_name.as_str(), "collection" | "docID" | "field")
        {
            return Err(QueryError::parse(
                "_jsonConflicts accepts collection, docID and field only",
            ));
        }
        match arg_name.as_str() {
            "collection" | "on" if select.general_join.is_some() => {}
            "collection" if collection_name == "_jsonConflicts" => {
                select.arrival_collection =
                    Some(resolve_string_value(arg_value, variables, "collection")?);
            }
            "field" if collection_name == "_jsonConflicts" => {
                select.json_field = Some(resolve_string_value(arg_value, variables, "field")?);
            }
            "collection"
                if collection_name == "_documentArrivals"
                    || collection_name == "_documentUpdates" =>
            {
                select.arrival_collection =
                    Some(resolve_string_value(arg_value, variables, "collection")?);
            }
            "after"
                if collection_name == "_documentArrivals"
                    || collection_name == "_documentUpdates" =>
            {
                select.arrival_after = resolve_string_value(arg_value, variables, "after")?
                    .parse()
                    .map_err(|_| {
                        QueryError::parse("arrival cursor must be a decimal u64 string")
                    })?;
            }
            "filter" => {
                // Null filter is valid and means "no filter" (operate on all docs)
                if !matches!(arg_value, Value::Null) {
                    // Validate _and/_or arrays don't contain null elements
                    if let Value::Object(obj) = arg_value {
                        for (key, val) in obj {
                            if key == "_and" || key == "_or" {
                                if let Value::List(items) = val {
                                    for item in items {
                                        if matches!(item, Value::Null) {
                                            return Err(QueryError::parse(format!(
                                                "Expected \"{}FilterArg!\", found null",
                                                collection_name
                                            )));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let filter = parse_filter_value(arg_value, variables)?;
                    select.filter = Some(filter);
                }
            }
            "limit" => {
                // null means "no limit" (skip setting it)
                if let Some(limit_val) = parse_optional_int_value(arg_value, variables)? {
                    if limit_val < 0 {
                        return Err(QueryError::parse("limit must be non-negative"));
                    }
                    select.limit = Some(Limit::new(
                        Some(limit_val as u64),
                        select.limit.as_ref().map(|l| l.offset).unwrap_or(0),
                    ));
                }
            }
            "offset" => {
                // null means "no offset" (skip setting it)
                if let Some(offset_val) = parse_optional_int_value(arg_value, variables)? {
                    if offset_val < 0 {
                        return Err(QueryError::parse("offset must be non-negative"));
                    }
                    select.limit = Some(Limit::new(
                        select.limit.as_ref().and_then(|l| l.limit),
                        offset_val as u64,
                    ));
                }
            }
            "order" => {
                // null means "no ordering" (skip setting it)
                if !matches!(arg_value, Value::Null) {
                    let order_by = parse_order_value(arg_value, variables)?;
                    select.order_by = Some(order_by);
                }
            }
            "groupBy" => {
                // null means "no grouping" (skip setting it)
                if !matches!(arg_value, Value::Null) {
                    let group_by = parse_group_by_value(arg_value, variables)?;
                    select.group_by = Some(group_by);
                }
            }
            "docIDs" | "docID" => {
                // Null docIDs is valid and means "no specific docIDs" (use filter or all)
                if !matches!(arg_value, Value::Null) {
                    let doc_ids = parse_doc_ids_value(arg_value, variables)?;
                    if collection_name == "_commits" && doc_ids.len() > 1 {
                        return Err(QueryError::parse(
                            "querying by multiple docIDs is not yet supported",
                        ));
                    }
                    select.doc_ids = Some(doc_ids);
                }
            }
            "cid" => {
                // null means "no cid filter" (skip setting it)
                if !matches!(arg_value, Value::Null) {
                    let cids = parse_cid_value(arg_value, variables)?;
                    select.cid = Some(cids);
                }
            }
            "showDeleted" => {
                // null means "don't show deleted" (false) - skip setting it
                if !matches!(arg_value, Value::Null) {
                    let show_deleted = resolve_bool_value(arg_value, variables, "showDeleted")?;
                    select.show_deleted = show_deleted;
                }
            }
            "depth" => {
                // depth is only valid for _commits queries
                if collection_name == "_commits" {
                    // null means "no limit" (None), not an error. -1 is no
                    // limit too; Go casts every negative depth to a huge one,
                    // defradb.rs refuses the others.
                    if let Some(depth_val) = parse_optional_int_value(arg_value, variables)? {
                        select.depth = Some(match depth_val {
                            -1 => u64::MAX,
                            ..=-2 => {
                                return Err(QueryError::parse(
                                    "depth must be non-negative, or -1 for no limit",
                                ));
                            }
                            depth => depth as u64,
                        });
                    }
                    // else depth remains None (unlimited)
                } else {
                    return Err(QueryError::parse(format!(
                        "argument 'depth' is only valid for _commits queries, not '{}'",
                        collection_name
                    )));
                }
            }
            _ => {
                let valid_args = if collection_name == "_commits" {
                    "filter, limit, offset, order, groupBy, docIDs, docID, cid, showDeleted, depth"
                } else {
                    "filter, limit, offset, order, groupBy, docIDs, docID, cid, showDeleted"
                };
                return Err(QueryError::parse(format!(
                    "unknown argument '{}' on collection '{}'. Valid arguments are: {}",
                    arg_name, collection_name, valid_args
                )));
            }
        }
    }

    // Parse selection set (child fields)
    let (fields, mapping) =
        parse_selection_set(&field.selection_set, variables, fragments, visiting)?;
    select.fields = fields;
    select.document_mapping = mapping;

    // Validate groupBy field selection: when groupBy is specified, only group-by fields,
    // their FK counterparts (e.g. _authorID for groupBy [author]), and aggregate fields
    // are allowed at the group level (nested selects like _group are fine).
    if let Some(ref group_by) = select.group_by {
        for field in &select.fields {
            let allowed = match field {
                // Allow special meta-fields at group level
                Requestable::Field(f) => {
                    matches!(f.name.as_str(), "_docID" | "GROUP" | "__typename")
                        || group_by.allows_field(&f.name)
                }
                Requestable::Select(s) => {
                    s.field.name == "GROUP" || group_by.allows_select(&s.field.name)
                }
                _ => true,
            };
            if !allowed {
                return Err(QueryError::parse(
                    "cannot select a non-group-by field at group-level",
                ));
            }
        }
    }

    Ok(select)
}

fn parse_general_join_arguments(
    field: &Field<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<(String, GeneralJoin)> {
    let collection = field
        .arguments
        .iter()
        .find_map(|(name, value)| (name == "collection").then_some(value))
        .ok_or_else(|| QueryError::parse("_join requires a 'collection' string argument"))?;
    let collection = resolve_string_value(collection, variables, "collection")?;

    let on = field
        .arguments
        .iter()
        .find_map(|(name, value)| (name == "on").then_some(value))
        .ok_or_else(|| QueryError::parse("_join requires an 'on' object argument"))?;
    let Value::Object(on) = on else {
        return Err(QueryError::parse(
            "_join requires a non-empty 'on' object argument",
        ));
    };
    if on.is_empty() {
        return Err(QueryError::parse(
            "_join requires a non-empty 'on' object argument",
        ));
    }

    let mut conditions = Vec::with_capacity(on.len());
    for (parent_field, target_value) in on {
        if parent_field.is_empty() {
            return Err(QueryError::parse(
                "_join 'on' field names must not be empty",
            ));
        }
        let target_field = resolve_string_value(target_value, variables, "on")?;
        if target_field.is_empty() {
            return Err(QueryError::parse(
                "_join 'on' field names must not be empty",
            ));
        }
        conditions.push((parent_field.clone(), target_field));
    }

    Ok((collection, GeneralJoin::new(conditions)))
}

/// Record a parsed selection, dropping it if an identical one was already taken.
///
/// GraphQL merges selections sharing a response key, so an identical repeat
/// contributes nothing. Keeping it would give the duplicate its own mapping
/// index and its own relation join, while the renderer only ever reads one of
/// the two indexes — the other renders as null. Comparing the parsed form
/// rather than the source text also catches repeats that arrive through a
/// fragment or that write their arguments in a different order.
fn push_unique(
    fields: &mut Vec<Requestable>,
    mapping: &mut DocumentMapping,
    requestable: Requestable,
) -> Result<()> {
    if fields.contains(&requestable) {
        return Ok(());
    }
    if let Requestable::Blob(blob) = &requestable {
        if merge_blob(fields, mapping, blob)? {
            return Ok(());
        }
    }

    let index = mapping.next_index();
    match &requestable {
        Requestable::Field(f) => {
            mapping.add(index, &f.name);
            mapping.add_render_key(index, f.output_name());
        }
        Requestable::Aggregate(a) => {
            mapping.add(index, a.aggregate_type.as_str());
            mapping.add_render_key(index, a.output_name());
        }
        Requestable::Select(s) => {
            mapping.add(index, &s.field.name);
            mapping.add_render_key(index, s.field.output_name());
        }
        Requestable::Similarity(sim) => {
            mapping.add(index, "SIMILARITY");
            mapping.add_render_key(index, sim.output_name());
        }
        Requestable::Blob(b) => {
            mapping.add(index, &b.field.name);
            mapping.add_blob_render_key(index, b.field.output_name(), BlobRead::of_field_only(b));
        }
        Requestable::FullTextSearch(fts) => {
            mapping.add(index, "BM25");
            mapping.add_render_key(index, fts.output_name());
        }
    }
    fields.push(requestable);
    Ok(())
}

/// Merges `blob` into an earlier selection of the same Blob. Answers whether there was one.
fn merge_blob(
    fields: &mut [Requestable],
    mapping: &mut DocumentMapping,
    blob: &BlobSelection,
) -> Result<bool> {
    let name = blob.field.output_name();
    let earlier = fields.iter_mut().find_map(|field| match field {
        Requestable::Blob(earlier)
            if earlier.field.name == blob.field.name && earlier.field.output_name() == name =>
        {
            Some(earlier)
        }
        _ => None,
    });
    let Some(earlier) = earlier else {
        return Ok(false);
    };
    earlier.merge(blob)?;
    for key in mapping.render_keys.iter_mut().filter(|key| key.key == name) {
        key.blob = Some(BlobRead::of_field_only(earlier));
    }
    Ok(true)
}

/// `None` when the selection cannot be a Blob's. Only the collection tells whether it
/// is one: a related document may have fields of the same names.
fn parse_blob_field<'source>(
    field: &graphql_parser::query::Field<'source, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    visiting: &mut FragmentPath,
) -> Result<Option<BlobSelection>> {
    // A Blob takes no arguments, and a related document must not lose its own.
    if !field.arguments.is_empty() {
        return Ok(None);
    }
    let mut blob = BlobSelection::new(blob_member_field(field));
    let mut members = Vec::new();
    super::cursor::collect_fields(
        &field.selection_set.items,
        fragments,
        &mut members,
        visiting,
    )?;
    for member in members {
        if member
            .alias
            .as_ref()
            .is_some_and(|alias| *alias != member.name)
        {
            return Ok(None);
        }
        match member.name.as_str() {
            "hash" if member.selection_set.items.is_empty() => blob = blob.with_hash(),
            "size" if member.selection_set.items.is_empty() => blob = blob.with_size(),
            "bytes" if member.selection_set.items.is_empty() => {
                blob.add_bytes(parse_blob_slice(member, variables)?)?;
            }
            _ => return Ok(None),
        }
    }
    Ok((blob.hash || blob.size || blob.bytes || blob.slice.is_some()).then_some(blob))
}

fn blob_member_field(field: &graphql_parser::query::Field<'_, String>) -> SelectField {
    match &field.alias {
        Some(alias) => SelectField::with_alias(&field.name, alias),
        None => SelectField::new(&field.name),
    }
}

fn parse_blob_slice(
    field: &graphql_parser::query::Field<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
) -> Result<Option<BlobSlice>> {
    let Some((_, offset)) = field.arguments.iter().find(|(name, _)| name == "offset") else {
        return Ok(None);
    };
    let offset = blob_count(offset, variables, "offset")?;
    let length = field
        .arguments
        .iter()
        .find(|(name, _)| name == "length")
        .map(|(_, length)| blob_count(length, variables, "length"))
        .transpose()?;
    Ok(Some(BlobSlice::new(offset, length)))
}

fn blob_count(
    value: &graphql_parser::query::Value<'_, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    argument: &str,
) -> Result<i64> {
    let count = match value {
        graphql_parser::query::Value::Int(int) => int.as_i64(),
        graphql_parser::query::Value::Variable(name) => variables
            .and_then(|variables| variables.get(name))
            .and_then(JsonValue::as_i64),
        _ => None,
    };
    count.ok_or_else(|| {
        QueryError::parse(format!(
            "Invalid value for argument \"{argument}\", expected type \"Int\""
        ))
    })
}

#[path = "selection_collection.rs"]
mod selection_collection;
pub(super) use selection_collection::parse_selection_set;

/// Parse one field of a selection set into `fields` and `mapping`. Its frame stays
/// out of [`parse_selection_set`], which recurses once per nested fragment.
#[inline(never)]
fn parse_field_into<'source>(
    fields: &mut Vec<Requestable>,
    mapping: &mut DocumentMapping,
    field: &graphql_parser::query::Field<'source, String>,
    variables: Option<&RapidHashMap<String, JsonValue>>,
    fragments: &FragmentMap<'_, 'source>,
    visiting: &mut FragmentPath,
) -> Result<()> {
    let field_name = field.name.clone();
    let alias = field.alias.clone();

    // Check if this is a BM25 full-text score field
    if field_name == "BM25" {
        let fts = parse_bm25_field(field, variables)?;
        let fts = if let Some(ref a) = alias {
            fts.with_alias(a.clone())
        } else {
            fts
        };

        push_unique(fields, mapping, Requestable::FullTextSearch(fts))?;
        return Ok(());
    }

    // Check if this is a _similarity field
    if field_name == "SIMILARITY" {
        let similarity = parse_similarity_field(field, variables)?;
        let sim = if let Some(ref a) = alias {
            similarity.with_alias(a.clone())
        } else {
            similarity
        };

        push_unique(fields, mapping, Requestable::Similarity(sim))?;
        return Ok(());
    }

    // Check if this is an aggregate field (_count, _sum, _avg, _min, _max)
    if let Some(agg_type) = AggregateType::parse(&field_name) {
        let mut aggregate = parse_aggregate_field(field, agg_type, variables)?;

        // Set alias if provided
        if let Some(ref a) = alias {
            aggregate = aggregate.with_alias(a.clone());
        }

        push_unique(fields, mapping, Requestable::Aggregate(aggregate))?;
    } else if let Some(blob) = parse_blob_field(field, variables, fragments, visiting)? {
        push_unique(fields, mapping, Requestable::Blob(Box::new(blob)))?;
    } else if !field.selection_set.items.is_empty() {
        // This is a nested select (relation)
        let nested = parse_field_to_select(field, variables, fragments, visiting)?;

        push_unique(fields, mapping, Requestable::Select(Box::new(nested)))?;
    } else {
        // Simple field
        let select_field = if let Some(a) = alias {
            SelectField::with_alias(&field_name, a)
        } else {
            SelectField::new(&field_name)
        };

        push_unique(fields, mapping, Requestable::Field(select_field))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "mutation_tests.rs"]
mod mutation_tests;

#[cfg(test)]
#[path = "operation_routing_tests.rs"]
mod operation_routing_tests;

#[cfg(test)]
#[path = "variable_tests.rs"]
mod variable_tests;

#[cfg(test)]
#[path = "subscription_tests.rs"]
mod subscription_tests;

#[cfg(test)]
#[path = "limits_tests.rs"]
mod limits_tests;

#[cfg(test)]
mod introspection_classification_tests {
    use super::*;

    #[test]
    fn root_typename_is_introspection() {
        // A bare `{ __typename }` (e.g. a GraphQL health probe) has no
        // collection; it must route to the introspection engine, not the
        // document-query path (which fails with "collection not found").
        let op = parse_request("{ __typename }").expect("parse");
        assert!(
            matches!(op, ParsedOperation::Introspection { .. }),
            "root __typename should classify as Introspection, got {op:?}",
        );
    }

    #[test]
    fn schema_and_type_still_introspection() {
        for q in [
            "{ __schema { queryType { name } } }",
            "{ __type(name: \"X\") { name } }",
        ] {
            let op = parse_request(q).expect("parse");
            assert!(
                matches!(op, ParsedOperation::Introspection { .. }),
                "{q} should classify as Introspection",
            );
        }
    }

    #[test]
    fn ordinary_query_is_not_introspection() {
        let op = parse_request("{ Users { name } }").expect("parse");
        assert!(
            matches!(op, ParsedOperation::Query { .. }),
            "ordinary query should not classify as Introspection, got {op:?}",
        );
    }
}
