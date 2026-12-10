//! Shared subscription helpers for converting live subscription events into scoped queries.
//!
//! Used by both FFI and HTTP code paths to process subscription events.

use std::sync::atomic::{AtomicU64, Ordering};

use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};

use graphql_parser::query::{
    Definition, Field, FragmentDefinition, OperationDefinition, Query as GqlQuery, Selection,
    SelectionSet, Subscription, Value,
};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::mapper::AggregateType;
use crate::query_parse::{parse_request_with_limits, ParsedOperation};
use crate::{QueryLimits, QueryResponse};

mod operation_kind;
pub use operation_kind::{
    selected_operation_is_subscription, selected_operation_is_subscription_with_limits,
};

type FragmentMap<'a> = RapidHashMap<String, &'a FragmentDefinition<'static, String>>;

/// The error a valid subscription gets when run as a plain request. The HTTP
/// server reads it to answer Go's `invalid subscription transport`.
pub const SUBSCRIPTION_NEEDS_SSE: &str = "Subscriptions must be executed via Server-Sent \
     Events (SSE). Send the request with Accept: text/event-stream header.";

/// Check whether the provided request resolves to a subscription operation.
pub fn is_subscription_operation(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
) -> bool {
    is_subscription_operation_with_limits(query, variables, operation_name, QueryLimits::default())
}

/// Check whether the provided request resolves to a subscription operation with custom limits.
pub fn is_subscription_operation_with_limits(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> bool {
    let variable_map = variables_to_map(variables);
    matches!(
        parse_request_with_limits(query, variable_map.as_ref(), operation_name, limits),
        Ok(ParsedOperation::Subscription { .. })
    )
}

/// Extract the parsed docID/docIDs filter from a subscription root field.
pub fn subscription_doc_ids(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
) -> Option<Vec<String>> {
    subscription_doc_ids_with_limits(query, variables, operation_name, QueryLimits::default())
}

/// Extract the parsed docID/docIDs filter from a subscription root field with custom limits.
pub fn subscription_doc_ids_with_limits(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Option<Vec<String>> {
    let variable_map = variables_to_map(variables);
    match parse_request_with_limits(query, variable_map.as_ref(), operation_name, limits).ok()? {
        ParsedOperation::Subscription { select } => select.doc_ids.clone(),
        _ => None,
    }
}

/// Return whether a live update belongs to the subscription's explicit docID filter.
pub fn subscription_accepts_doc_id(doc_ids: Option<&[String]>, event_doc_id: &str) -> bool {
    doc_ids
        .map(|ids| ids.iter().any(|id| id == event_doc_id))
        .unwrap_or(true)
}

/// Return whether a live update reaches a subscription the client tagged
/// `subscriber_origin` opened: an update that client's own requests made
/// (`event_origin` is the same tag) is skipped before its query runs. A
/// subscription without a tag, or an update without one, is never skipped.
pub fn subscription_accepts_origin(
    subscriber_origin: Option<&str>,
    event_origin: Option<&str>,
) -> bool {
    subscriber_origin.is_none() || subscriber_origin != event_origin
}

/// Return whether a live update can reach a subscription whose root selection
/// reads `subscribed_collection_id`, the root collection's stable collection
/// ID: an update in any other collection is skipped before its query runs.
///
/// Go answers this the same way for a plain root `Select`
/// (`internal/db/subscriptions.go`, `#4909`) and not at all for `_commits`,
/// which keeps every update. So `None`, for a shape whose root collection is
/// unknown or which reads more than one collection, never skips: the update is
/// handled exactly as it is without this check.
///
/// Read the event's collection through `events::Update::observation_collection_id`:
/// a chunk rebuild and a merge publish a version ID in `collection_id` and the
/// stable ID only there.
pub fn subscription_accepts_collection(
    subscribed_collection_id: Option<&str>,
    event_collection_id: &str,
) -> bool {
    match subscribed_collection_id {
        None => true,
        Some(subscribed) if subscribed == event_collection_id => true,
        Some(subscribed) => {
            SKIPPED_UPDATES.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                subscribed_collection_id = %subscribed,
                event_collection_id = %event_collection_id,
                "Skipped an update from a collection the subscription does not read"
            );
            false
        }
    }
}

/// Process-lifetime count of updates a subscription skipped because they came
/// from a collection it does not read. Read it to see the filter work; it is
/// never reset, so a test compares two reads.
static SKIPPED_UPDATES: AtomicU64 = AtomicU64::new(0);

/// How many updates subscriptions have skipped for another collection so far.
pub fn skipped_updates() -> u64 {
    SKIPPED_UPDATES.load(Ordering::Relaxed)
}

/// The collection a subscription's root selection reads, when that is one
/// plain collection `Select`; `None` for every other shape.
///
/// This is Go's `handleSubscription` rule (`internal/db/subscriptions.go`): it
/// resolves the collection for a `*request.Select` and never for a
/// `CommitSelect`. A relation or `_join` selection is still a `Select` on its
/// root collection, so it names that collection and no other. `None` never
/// skips, so a shape it does not cover behaves exactly as it did.
///
/// The caller resolves the name to the stable collection ID, once, when the
/// stream opens.
pub fn subscription_collection_name(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
) -> Option<String> {
    subscription_collection_name_with_limits(
        query,
        variables,
        operation_name,
        QueryLimits::default(),
    )
}

/// [`subscription_collection_name`] under the node's `limits`.
pub fn subscription_collection_name_with_limits(
    query: &str,
    variables: Option<&JsonValue>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Option<String> {
    let variable_map = variables_to_map(variables);
    let ParsedOperation::Subscription { select } =
        parse_request_with_limits(query, variable_map.as_ref(), operation_name, limits).ok()?
    else {
        return None;
    };
    if root_shape_name(&select.field.name).ok()? != SubscriptionRootShape::Collection {
        return None;
    }
    // A `_cursor` wrapper is resolved to the collection it wraps, but its
    // scoping arguments are the cursor's, not a plain select's.
    if select.is_cursor || select.is_encrypted {
        return None;
    }
    Some(select.collection_name.clone())
}

/// The collection ID a subscription whose root selection names `collection`
/// filters its updates by: the collection's stable ID, or `None`, which
/// skips nothing, when `collection` is a view.
///
/// A view's rows come from its source query, so an update of a source
/// collection is one that can change them, and it carries the source's ID,
/// not the view's. Go filters a view by its own ID like any collection; this
/// keeps every update a view's subscription received before the filter.
pub fn subscription_collection_filter(collection: &schema::CollectionVersion) -> Option<String> {
    match collection.query {
        Some(_) => None,
        None => Some(collection.collection_id.clone()),
    }
}

/// Convert a subscription operation into a query scoped to the live update's docID and CID.
///
/// Normal collection subscriptions are narrowed by both `docID` and `cid`, matching Go's
/// `Select.ToSubscriptionSelect(docID, cid)` semantics. `_commits` subscriptions preserve
/// the original arguments and replace only `cid`, matching Go's commit subscription path.
pub fn subscription_to_scoped_query(
    subscription_query: &str,
    event_doc_id: &str,
    event_cid: &str,
    operation_name: Option<&str>,
) -> Result<String> {
    subscription_to_scoped_query_with_limits(
        subscription_query,
        event_doc_id,
        event_cid,
        operation_name,
        QueryLimits::default(),
    )
}

/// [`subscription_to_scoped_query`] under the node's `limits`: the root's
/// fragments nest no deeper than `max_fragment_nesting`, the bound the
/// parser keeps, since expanding them recurses.
pub fn subscription_to_scoped_query_with_limits(
    subscription_query: &str,
    event_doc_id: &str,
    event_cid: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Result<String> {
    let document = graphql_parser::parse_query::<String>(subscription_query)
        .map_err(|err| QueryError::parse(err.to_string()))?
        .into_static();

    // Fragments are collected before anything is scoped: a definition may
    // appear after the operation that spreads it.
    let (fragments, operations): (Vec<_>, Vec<_>) = document
        .definitions
        .into_iter()
        .partition(|definition| matches!(definition, Definition::Fragment(_)));
    let fragment_map = fragment_map(&fragments);

    let mut operations = operations;
    let selected = matching_subscription(&operations, operation_name)?;
    let Definition::Operation(OperationDefinition::Subscription(subscription)) =
        operations.swap_remove(selected)
    else {
        return Err(QueryError::parse("subscription operation not found"));
    };
    let operation = Definition::Operation(OperationDefinition::Query(scoped_subscription_query(
        subscription,
        &fragment_map,
        event_doc_id,
        event_cid,
        limits.max_fragment_nesting,
    )?));

    let mut definitions = Vec::with_capacity(1 + fragments.len());
    definitions.push(operation);
    definitions.extend(fragments);

    Ok(graphql_parser::query::Document { definitions }.to_string())
}

fn fragment_map<'a>(definitions: &'a [Definition<'static, String>]) -> FragmentMap<'a> {
    definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Fragment(fragment) => Some((fragment.name.clone(), fragment)),
            _ => None,
        })
        .collect()
}

/// Validate a subscription document without executing it.
///
/// [`subscription_to_scoped_query`] enforces the same rules, but it runs once
/// per event from inside an already-open stream, where the only place left to
/// report a failure is the log -- so a document it will always reject is
/// answered with a healthy stream that then delivers nothing. Calling this
/// before the stream opens is what lets the caller be told instead.
pub fn validate_subscription(subscription_query: &str, operation_name: Option<&str>) -> Result<()> {
    validate_subscription_with_limits(subscription_query, operation_name, QueryLimits::default())
}

/// [`validate_subscription`] under the node's `limits`.
pub fn validate_subscription_with_limits(
    subscription_query: &str,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Result<()> {
    let document = graphql_parser::parse_query::<String>(subscription_query)
        .map_err(|err| QueryError::parse(err.to_string()))?
        .into_static();

    let (fragments, operations): (Vec<_>, Vec<_>) = document
        .definitions
        .into_iter()
        .partition(|definition| matches!(definition, Definition::Fragment(_)));
    crate::query_parse::check_fragment_cycles(&fragments)?;
    let fragment_map = fragment_map(&fragments);

    let selected = matching_subscription(&operations, operation_name)?;
    let Definition::Operation(OperationDefinition::Subscription(subscription)) =
        &operations[selected]
    else {
        return Err(QueryError::parse("subscription operation not found"));
    };
    let root = single_root_field(
        &subscription.selection_set,
        &fragment_map,
        limits.max_fragment_nesting,
    )?;
    root_shape(&root).map(|_| ())
}

/// Index of the one subscription operation a request selects.
///
/// Shared by validation and scoping so the two cannot disagree about which
/// operation a request names, or about how many is too many.
fn matching_subscription(
    operations: &[Definition<'static, String>],
    operation_name: Option<&str>,
) -> Result<usize> {
    let mut selected = None;
    for (index, definition) in operations.iter().enumerate() {
        let Definition::Operation(OperationDefinition::Subscription(subscription)) = definition
        else {
            continue;
        };
        if !operation_matches(&subscription.name, operation_name) {
            continue;
        }
        if selected.is_some() {
            return Err(QueryError::parse(
                "operation name is required when multiple subscriptions are present",
            ));
        }
        selected = Some(index);
    }
    selected.ok_or_else(|| QueryError::parse("subscription operation not found"))
}

fn variables_to_map(variables: Option<&JsonValue>) -> Option<RapidHashMap<String, JsonValue>> {
    variables.and_then(|value| {
        value.as_object().map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
    })
}

fn operation_matches(name: &Option<String>, operation_name: Option<&str>) -> bool {
    operation_name
        .map(|target| name.as_deref() == Some(target))
        .unwrap_or(true)
}

fn scoped_subscription_query(
    subscription: Subscription<'static, String>,
    fragments: &FragmentMap<'_>,
    event_doc_id: &str,
    event_cid: &str,
    max_nesting: usize,
) -> Result<GqlQuery<'static, String>> {
    let mut selection_set = subscription.selection_set;
    scope_root_selection(
        &mut selection_set,
        fragments,
        event_doc_id,
        event_cid,
        max_nesting,
    )?;

    Ok(GqlQuery {
        position: subscription.position,
        name: subscription.name,
        variable_definitions: subscription.variable_definitions,
        directives: subscription.directives,
        selection_set,
    })
}

fn scope_root_selection(
    selection_set: &mut SelectionSet<'static, String>,
    fragments: &FragmentMap<'_>,
    event_doc_id: &str,
    event_cid: &str,
    max_nesting: usize,
) -> Result<()> {
    let mut field = single_root_field(selection_set, fragments, max_nesting)?;
    scope_root_field(&mut field, event_doc_id, event_cid)?;
    // The root becomes the resolved field. A fragment that fed only the root
    // is left unreferenced in the emitted document, which the executor's
    // parser does not mind.
    selection_set.items = vec![Selection::Field(field)];
    Ok(())
}

/// Resolve a subscription's root selection to the one field it selects.
///
/// A root fragment is legal GraphQL: the spec's "exactly one root field" rule
/// (5.2.3.1) is about the selection after fragments are expanded, not before.
/// Expansion mirrors the query parser -- same cycle detection, and inline
/// fragment type conditions are ignored for the same reason, that DefraDB has
/// no interface or union types.
fn single_root_field(
    selection_set: &SelectionSet<'static, String>,
    fragments: &FragmentMap<'_>,
    max_nesting: usize,
) -> Result<Field<'static, String>> {
    let mut fields = Vec::new();
    let walk = RootWalk {
        fragments,
        max_nesting,
    };
    collect_root_fields(
        &selection_set.items,
        &walk,
        &mut RapidHashSet::new(),
        0,
        &mut fields,
    )?;

    if fields.len() != 1 {
        return Err(QueryError::parse(format!(
            "subscription must have exactly one root field, found {}",
            fields.len()
        )));
    }
    Ok(fields.remove(0))
}

/// What a root walk reads: the document's fragments and how deep they may
/// nest.
struct RootWalk<'walk, 'doc> {
    fragments: &'walk FragmentMap<'doc>,
    max_nesting: usize,
}

fn collect_root_fields(
    items: &[Selection<'static, String>],
    walk: &RootWalk<'_, '_>,
    visiting: &mut RapidHashSet<String>,
    depth: usize,
    out: &mut Vec<Field<'static, String>>,
) -> Result<()> {
    if depth > walk.max_nesting {
        return Err(crate::query_parse::fragment_nesting_error(walk.max_nesting));
    }
    let fragments = walk.fragments;

    for item in items {
        match item {
            Selection::Field(field) => out.push(field.clone()),
            Selection::InlineFragment(inline) => {
                collect_root_fields(&inline.selection_set.items, walk, visiting, depth + 1, out)?;
            }
            Selection::FragmentSpread(spread) => {
                if !visiting.insert(spread.fragment_name.clone()) {
                    return Err(QueryError::parse(format!(
                        "circular fragment reference detected: '{}'",
                        spread.fragment_name
                    )));
                }
                let fragment = fragments.get(&spread.fragment_name).ok_or_else(|| {
                    QueryError::parse(format!("Unknown fragment \"{}\".", spread.fragment_name))
                })?;
                collect_root_fields(
                    &fragment.selection_set.items,
                    walk,
                    visiting,
                    depth + 1,
                    out,
                )?;
                visiting.remove(&spread.fragment_name);
            }
        }
    }
    Ok(())
}

/// The root fields a subscription can answer for one document update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscriptionRootShape {
    Collection,
    Commits,
}

/// Classify a subscription root before either opening it or scoping it for an
/// update. Both paths use this so a subscription cannot open for a shape that
/// would fail every time an update runs it.
fn root_shape(field: &Field<'static, String>) -> Result<SubscriptionRootShape> {
    root_shape_name(&field.name)
}

fn root_shape_name(name: &str) -> Result<SubscriptionRootShape> {
    if name == "_commits" {
        return Ok(SubscriptionRootShape::Commits);
    }
    if matches!(
        name,
        "_cursor"
            | "SIMILARITY"
            | "_documentUpdates"
            | "_documentArrivals"
            | "_jsonConflicts"
            | "_join"
            | "_explainType"
    ) || name.starts_with("__")
        || name.starts_with("encrypted_")
        || AggregateType::parse(name).is_some()
    {
        return Err(QueryError::undefined_field(name, "Subscription"));
    }
    Ok(SubscriptionRootShape::Collection)
}

fn scope_root_field(
    field: &mut Field<'static, String>,
    event_doc_id: &str,
    event_cid: &str,
) -> Result<()> {
    match root_shape(field)? {
        SubscriptionRootShape::Commits => replace_argument(field, "cid", cid_argument(event_cid)),
        SubscriptionRootShape::Collection => {
            remove_argument(field, "docID");
            remove_argument(field, "docIDs");
            replace_argument(field, "cid", cid_argument(event_cid));
            field
                .arguments
                .push(("docID".to_string(), Value::String(event_doc_id.to_string())));
        }
    }
    Ok(())
}

fn replace_argument(field: &mut Field<'static, String>, name: &str, value: Value<'static, String>) {
    remove_argument(field, name);
    field.arguments.push((name.to_string(), value));
}

fn remove_argument(field: &mut Field<'static, String>, name: &str) {
    field.arguments.retain(|(arg_name, _)| arg_name != name);
}

fn cid_argument(cid: &str) -> Value<'static, String> {
    Value::List(vec![Value::String(cid.to_string())])
}

/// Why a subscription's open check did not accept it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    /// The request itself is invalid, such as a filter naming a field its
    /// input type does not define, or its caller lacks the node permission
    /// it needs: the stream sends this error as its first and only result,
    /// then completes, as Go's does.
    Invalid(String),
    /// The check failed for a reason that may pass (a store or provider
    /// failure, a deadline): the subscription is kept, where Go's
    /// `execSSESubscription` would end it.
    Transient(String),
}

/// What a subscription's open check says, from the response to the
/// subscription run once as a plain request.
///
/// A subscription the plain path accepts answers that it needs a stream
/// ([`crate::executor::SUBSCRIPTION_NEEDS_SSE_ERROR_CODE`]). Any other error
/// is [`OpenFailure::Invalid`] when it says the request itself is invalid
/// ([`crate::executor::QueryResponseError::is_invalid_request`]), and
/// [`OpenFailure::Transient`] otherwise.
pub fn open_failure(response: &QueryResponse) -> Option<OpenFailure> {
    let needs_stream = response
        .errors
        .iter()
        .any(|error| error.code() == Some(crate::executor::SUBSCRIPTION_NEEDS_SSE_ERROR_CODE));
    if needs_stream {
        return None;
    }
    let invalid = response
        .errors
        .iter()
        .find(|error| error.is_invalid_request());
    match (invalid, response.errors.first()) {
        (Some(error), _) => Some(OpenFailure::Invalid(error.message.clone())),
        (None, Some(error)) => Some(OpenFailure::Transient(error.message.clone())),
        (None, None) => None,
    }
}

/// Check if a query response has any non-empty data.
///
/// Returns false if data is null/empty or all top-level collection arrays are empty
/// (indicating the subscription's filter excluded the document).
pub fn response_has_data(response: &QueryResponse) -> bool {
    if let Some(serde_json::Value::Object(map)) = response.data.as_ref() {
        for value in map.values() {
            if let serde_json::Value::Array(arr) = value {
                if !arr.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether an update's run says the request itself is invalid
/// ([`crate::executor::QueryResponseError::is_invalid_request`]): the stream
/// sends that response as its last result and ends. A subscription kept past
/// a transient open check reports a bad request here.
pub fn update_refused(response: &QueryResponse) -> bool {
    response
        .errors
        .iter()
        .any(|error| error.is_invalid_request())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::error::QueryError;
    use crate::executor::QueryResponseError;

    fn failed_with(error: QueryError) -> QueryResponse {
        QueryResponse {
            data: None,
            errors: vec![QueryResponseError::from_query_error(error)],
            extensions: None,
        }
    }

    /// An update that finds the request invalid ends the stream; one that
    /// failed for a reason that may pass, or that worked, does not.
    #[test]
    fn only_an_invalid_request_refuses_an_update() {
        assert!(update_refused(&failed_with(QueryError::unknown_field(
            "In field \"nope\": Unknown field."
        ))));
        assert!(!update_refused(&failed_with(QueryError::internal(
            "the store read failed"
        ))));
        assert!(!update_refused(&QueryResponse {
            data: Some(json!({ "User": [] })),
            errors: Vec::new(),
            extensions: None,
        }));
    }

    /// A root fragment is legal GraphQL and has to reach the same scoped query
    /// a plain root field does.
    #[test]
    fn a_root_fragment_resolves_to_the_field_it_selects() {
        let plain =
            subscription_to_scoped_query("subscription { User { name } }", "bae-1", "cid-1", None)
                .unwrap();

        for query in [
            "subscription { ...F } fragment F on Subscription { User { name } }",
            "subscription { ... on Subscription { User { name } } }",
            // Nested, and defined before the operation that spreads it.
            "fragment Inner on Subscription { User { name } } \
             fragment Outer on Subscription { ...Inner } \
             subscription { ...Outer }",
        ] {
            let scoped = subscription_to_scoped_query(query, "bae-1", "cid-1", None).unwrap();
            let (scoped_op, _) = scoped.split_once("fragment").unwrap_or((&scoped, ""));
            let (plain_op, _) = plain.split_once("fragment").unwrap_or((&plain, ""));
            assert_eq!(scoped_op.trim(), plain_op.trim(), "for: {query}");
        }
    }

    #[test]
    fn a_fragment_expanding_to_two_fields_is_still_refused() {
        let query =
            "subscription { ...F } fragment F on Subscription { User { name } Device { label } }";
        let error = validate_subscription(query, None).unwrap_err().to_string();
        assert!(error.contains("exactly one root field"), "{error}");
        assert!(subscription_to_scoped_query(query, "bae-1", "cid-1", None).is_err());
    }

    #[test]
    fn a_long_fragment_chain_is_refused_rather_than_exhausting_the_stack() {
        // A chain of distinct fragments never repeats a name, so cycle
        // detection does not bound it. Only the depth limit does.
        let mut document = String::from("subscription { ...F0 }");
        for i in 0..2_000 {
            if i == 1_999 {
                document.push_str(&format!(
                    " fragment F{i} on Subscription {{ User {{ name }} }}"
                ));
            } else {
                document.push_str(&format!(
                    " fragment F{i} on Subscription {{ ...F{} }}",
                    i + 1
                ));
            }
        }

        let error = validate_subscription(&document, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("nests fragments more than"), "{error}");
        assert!(subscription_to_scoped_query(&document, "bae-1", "cid-1", None).is_err());
    }

    #[test]
    fn a_chain_within_the_limit_still_resolves() {
        let mut document = String::from("subscription { ...F0 }");
        for i in 0..8 {
            if i == 7 {
                document.push_str(&format!(
                    " fragment F{i} on Subscription {{ User {{ name }} }}"
                ));
            } else {
                document.push_str(&format!(
                    " fragment F{i} on Subscription {{ ...F{} }}",
                    i + 1
                ));
            }
        }
        validate_subscription(&document, None).unwrap();
        assert!(subscription_to_scoped_query(&document, "bae-1", "cid-1", None).is_ok());
    }

    /// A plain collection selection names its collection however deep its
    /// root hides behind fragments; `_commits` and every other shape names
    /// none, so it skips nothing.
    #[test]
    fn a_plain_root_select_names_its_collection_and_no_other_shape_does() {
        for (query, expected) in [
            ("subscription { User { name } }", Some("User")),
            ("subscription { _Doc { label } }", Some("_Doc")),
            ("subscription { docs: _Doc { label } }", Some("_Doc")),
            (
                "subscription { User { name author { name } } }",
                Some("User"),
            ),
            (
                "subscription { ...F } fragment F on Subscription { Device { label } }",
                Some("Device"),
            ),
            ("subscription { _commits { cid } }", None),
            ("subscription { COUNT(User: {}) }", None),
            (
                r#"subscription { _documentUpdates(collection: "User") { entries { cursor } } }"#,
                None,
            ),
        ] {
            assert_eq!(
                subscription_collection_name(query, None, None).as_deref(),
                expected,
                "for: {query}"
            );
        }
    }

    /// A `_join` selection is still a plain select on its root collection: it
    /// names that collection, not the one it joins to, because the event that
    /// runs its query is the root document's.
    #[test]
    fn a_join_selection_names_its_root_collection() {
        let query = r#"subscription { Doc { _docID _join(collection: "Author", on: {authorId: "_docID"}) { name } } }"#;
        assert_eq!(
            subscription_collection_name(query, None, None).as_deref(),
            Some("Doc")
        );
    }

    /// The skip is exactly "another collection": no name skips nothing, the
    /// same collection passes, another is refused.
    #[test]
    fn the_collection_filter_skips_only_another_collection() {
        assert!(subscription_accepts_collection(None, "people"));
        assert!(subscription_accepts_collection(Some("people"), "people"));
        assert!(!subscription_accepts_collection(Some("people"), "devices"));
    }

    /// A subscription whose root sits behind a chain of `count` fragments.
    fn root_chain(count: usize) -> String {
        let mut document = String::from("subscription { ...F0 }");
        for i in 0..count {
            match i + 1 == count {
                true => document.push_str(&format!(
                    " fragment F{i} on Subscription {{ User {{ name }} }}"
                )),
                false => document.push_str(&format!(
                    " fragment F{i} on Subscription {{ ...F{} }}",
                    i + 1
                )),
            }
        }
        document
    }

    #[test]
    fn scoping_follows_the_node_fragment_nesting_limit() {
        let deep = root_chain(48);
        let raised = QueryLimits {
            max_fragment_nesting: 48,
            ..QueryLimits::default()
        };
        validate_subscription_with_limits(&deep, None, raised).unwrap();
        let scoped =
            subscription_to_scoped_query_with_limits(&deep, "bae-1", "cid-1", None, raised)
                .unwrap();
        assert!(scoped.contains("bae-1"), "{scoped}");

        let error = subscription_to_scoped_query(&deep, "bae-1", "cid-1", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than 32 deep"), "{error}");
        assert!(error.contains("--query-max-fragment-nesting"), "{error}");
        let error = subscription_to_scoped_query_with_limits(
            &root_chain(49),
            "bae-1",
            "cid-1",
            None,
            raised,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("more than 48 deep"), "{error}");
    }

    #[test]
    fn a_circular_fragment_is_refused_rather_than_looping() {
        let query = "subscription { ...A } fragment A on Subscription { ...B } \
                     fragment B on Subscription { ...A }";
        let error = validate_subscription(query, None).unwrap_err().to_string();
        assert!(
            error.contains(r#"Cannot spread fragment "A" within itself via B."#),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_fragment_is_named() {
        let error = validate_subscription("subscription { ...Missing }", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unknown fragment"), "{error}");
    }

    #[test]
    fn an_operation_name_selects_among_several_subscriptions() {
        let document = "subscription Watch { User { name } } \
                        subscription Other { Device { label } }";

        // Ambiguous without a name, on both paths.
        assert!(validate_subscription(document, None).is_err());
        assert!(subscription_to_scoped_query(document, "bae-1", "cid-1", None).is_err());

        validate_subscription(document, Some("Watch")).unwrap();
        let scoped =
            subscription_to_scoped_query(document, "bae-1", "cid-1", Some("Watch")).unwrap();
        assert!(scoped.contains("User"), "{scoped}");
        assert!(!scoped.contains("Device"), "{scoped}");

        let scoped =
            subscription_to_scoped_query(document, "bae-1", "cid-1", Some("Other")).unwrap();
        assert!(scoped.contains("Device"), "{scoped}");

        assert!(validate_subscription(document, Some("Missing")).is_err());
    }

    #[test]
    fn validation_agrees_with_scoping() {
        // Whatever validate_subscription accepts, scoping must handle. If the
        // two disagree, a document that opens a stream it can never fire
        // reaches the caller as silence.
        for query in [
            "subscription { User { name } }",
            "subscription { ...F } fragment F on Subscription { User { name } }",
            "subscription { ... on Subscription { User { name } } }",
            "subscription { _commits { cid } }",
            "subscription { COUNT(User: {}) }",
            r#"subscription { _documentUpdates(collection: "User") { head } }"#,
            "subscription { _cursor { User(order: {name: ASC}) { name } } }",
        ] {
            assert_eq!(
                validate_subscription(query, None).is_ok(),
                subscription_to_scoped_query(query, "bae-1", "cid-1", None).is_ok(),
                "disagreement for: {query}"
            );
        }
    }

    #[test]
    fn top_level_aggregate_subscriptions_are_refused_at_open_time() {
        for (name, query) in [
            ("COUNT", "subscription { COUNT(User: {}) }"),
            ("SUM", "subscription { SUM(User: {field: age}) }"),
            ("AVG", "subscription { AVG(User: {field: age}) }"),
            ("MIN", "subscription { MIN(User: {field: age}) }"),
            ("MAX", "subscription { MAX(User: {field: age}) }"),
        ] {
            let error = validate_subscription(query, None).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("Cannot query field \"{name}\" on type \"Subscription\"."),
                "for: {query}"
            );
            assert!(subscription_to_scoped_query(query, "bae-1", "cid-1", None).is_err());
        }
    }

    #[test]
    fn scoping_a_top_level_aggregate_fails_before_an_update_runs() {
        let query = "subscription { ...F } fragment F on Subscription { COUNT(User: {}) }";
        let error = validate_subscription(query, None).unwrap_err().to_string();
        assert_eq!(
            error,
            "Cannot query field \"COUNT\" on type \"Subscription\"."
        );
        let error = subscription_to_scoped_query(query, "bae-1", "cid-1", None)
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "Cannot query field \"COUNT\" on type \"Subscription\"."
        );
    }

    #[test]
    fn system_roots_without_subscription_scoping_are_refused_at_open_time() {
        for (name, query) in [
            (
                "_documentUpdates",
                r#"subscription { _documentUpdates(collection: "User") { head } }"#,
            ),
            (
                "_documentArrivals",
                r#"subscription { _documentArrivals(collection: "User") { head } }"#,
            ),
            (
                "_jsonConflicts",
                r#"subscription { _jsonConflicts(collection: "User") { field } }"#,
            ),
            (
                "_cursor",
                "subscription { _cursor { User(order: {name: ASC}) { name } } }",
            ),
            (
                "encrypted_User",
                "subscription { encrypted_User { docIDs } }",
            ),
            ("_join", "subscription { _join { name } }"),
            ("__typename", "subscription { __typename }"),
        ] {
            let error = validate_subscription(query, None).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("Cannot query field \"{name}\" on type \"Subscription\"."),
                "for: {query}"
            );
            assert!(subscription_to_scoped_query(query, "bae-1", "cid-1", None).is_err());
        }
    }

    fn parse_scoped_select(
        query: &str,
        variables: Option<&JsonValue>,
        operation_name: Option<&str>,
    ) -> crate::Select {
        match crate::query_parse::parse_request_with_variables(
            query,
            variables_to_map(variables).as_ref(),
            operation_name,
        )
        .expect("scoped query should parse")
        {
            ParsedOperation::Query { mut selects, .. } => {
                assert_eq!(selects.len(), 1);
                selects.remove(0)
            }
            other => panic!("expected scoped query, got {other:?}"),
        }
    }

    #[test]
    fn scopes_collection_subscription_by_event_doc_id_and_cid() {
        let scoped = subscription_to_scoped_query(
            r#"subscription { User(docID: "old-doc", filter: {active: {_eq: true}}) { _docID name } }"#,
            "event-doc",
            "event-cid",
            None,
        )
        .expect("subscription should scope");

        let select = parse_scoped_select(&scoped, None, None);
        assert_eq!(select.collection_name, "User");
        assert_eq!(select.doc_ids, Some(vec!["event-doc".to_string()]));
        assert_eq!(select.cid, Some(vec!["event-cid".to_string()]));
        assert!(select.filter.is_some());
    }

    #[test]
    fn scopes_commits_subscription_by_cid_without_dropping_doc_id() {
        let scoped = subscription_to_scoped_query(
            r#"subscription { _commits(docID: ["target-doc"], cid: ["old-cid"], depth: 3) { cid docID } }"#,
            "ignored-doc",
            "event-cid",
            None,
        )
        .expect("commit subscription should scope");

        let select = parse_scoped_select(&scoped, None, None);
        assert_eq!(select.collection_name, "_commits");
        assert_eq!(select.doc_ids, Some(vec!["target-doc".to_string()]));
        assert_eq!(select.cid, Some(vec!["event-cid".to_string()]));
        assert_eq!(select.depth, Some(3));
    }

    #[test]
    fn resolves_subscription_doc_ids_from_variables() {
        let query = r#"
            subscription WatchUser($id: ID!, $active: Boolean!) {
                User(docID: $id, filter: {active: {_eq: $active}}) {
                    _docID
                }
            }
        "#;
        let variables = json!({"id": "target-doc", "active": true});

        assert!(is_subscription_operation(
            query,
            Some(&variables),
            Some("WatchUser"),
        ));
        assert_eq!(
            subscription_doc_ids(query, Some(&variables), Some("WatchUser")),
            Some(vec!["target-doc".to_string()])
        );

        let scoped =
            subscription_to_scoped_query(query, "event-doc", "event-cid", Some("WatchUser"))
                .expect("subscription should scope");
        let select = parse_scoped_select(&scoped, Some(&variables), Some("WatchUser"));

        assert_eq!(select.doc_ids, Some(vec!["event-doc".to_string()]));
        assert_eq!(select.cid, Some(vec!["event-cid".to_string()]));
        assert!(select.filter.is_some());
    }
}
