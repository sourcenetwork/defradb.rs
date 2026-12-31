//! An aggregate's selector, `AVG(books: {field: rating})`, against the input
//! type graphql-go generates for it: the argument it is given for, the keys it
//! may hold, and the fields `field` may name.

use schema::{CollectionVersion, FieldKind, ScalarKind};

use crate::mapper::{AggregateTarget, AggregateType, Requestable, Select};

use super::shape::Collections;

/// What is wrong with a selector, its filter aside.
pub(super) enum Refusal {
    /// The aggregate takes no such argument.
    Argument(String),
    /// Messages about the selector's own keys, none when they are all valid.
    Selector(Vec<String>),
}

impl Refusal {
    const NONE: Self = Self::Selector(Vec::new());
}

/// What an aggregate's argument selects from, which decides its input type.
enum Host<'a> {
    /// Documents: a collection, `GROUP`, or a relation.
    Documents(&'a CollectionVersion),
    /// The elements of a scalar list.
    Elements,
    /// One number of the document, whose selector is always empty.
    Number,
    /// The document's commits, which only `COUNT` takes.
    Version,
}

/// Whether `target` has anything to check: a `COUNT` of a grouping or of every
/// commit whose keys all count selectors have does not.
pub(super) fn needs_check(aggregate: AggregateType, target: &AggregateTarget) -> bool {
    aggregate != AggregateType::Count
        || !matches!(target.host_name.as_str(), "" | "GROUP" | "_version")
        || target.field_name.is_some()
        || has_own_keys(target)
}

/// Whether `target` holds more than the keys every count selector has.
fn has_own_keys(target: &AggregateTarget) -> bool {
    target.filter.is_some()
        || target.written.as_ref().is_some_and(|written| {
            written.not_object
                || written
                    .keys
                    .iter()
                    .any(|key| !matches!(key.as_str(), "limit" | "offset"))
        })
}

/// Checks `target`, an argument of `aggregate` on `collection`, whose
/// selection is `siblings`. `whole` says the aggregate is a request's root, so
/// its argument is the collection. A host whose collection is not loaded is
/// left alone.
pub(super) fn check<'a>(
    collections: &Collections<'a>,
    collection: &'a CollectionVersion,
    aggregate: AggregateType,
    target: &AggregateTarget,
    siblings: &[Requestable],
    whole: bool,
) -> Refusal {
    let counts = aggregate == AggregateType::Count;
    if target.host_name.is_empty() {
        return bare_field(collection, counts, target, siblings);
    }
    // What a related collection could refuse is in the keys, so a plain count
    // of a list does not load it.
    if counts
        && !whole
        && !has_own_keys(target)
        && collection
            .field_by_name(&target.host_name)
            .is_some_and(|field| field.kind.is_array())
    {
        return Refusal::NONE;
    }
    let host = match host(collections, collection, counts, &target.host_name, whole) {
        Ok(Some(host)) => host,
        Ok(None) => return Refusal::NONE,
        Err(NotAggregated) => {
            return Refusal::Argument(format!(
                "Unknown argument \"{}\" on field \"{}\" of type \"{}\".",
                target.host_name,
                aggregate.as_str(),
                collection.name
            ))
        }
    };
    let Some(written) = &target.written else {
        return Refusal::NONE;
    };
    if written.not_object {
        let suffix = if counts {
            "CountSelector"
        } else {
            "NumericSelector"
        };
        let of = match &host {
            Host::Documents(documents) => documents.name.clone(),
            _ => format!("{}__{}", collection.name, target.host_name),
        };
        return Refusal::Selector(vec![format!(
            "Expected \"{of}__{suffix}\", found not an object."
        )]);
    }
    let mut messages: Vec<String> = written
        .keys
        .iter()
        .filter(|key| !host.defines(counts, key))
        .map(|key| format!("In field \"{key}\": Unknown field."))
        .collect();
    if let (Host::Documents(documents), false) = (&host, counts) {
        let expected = format!("{}NumericFieldsArg", documents.name);
        let required = || format!("In field \"field\": Expected \"{expected}!\", found null.");
        match (&target.field_name, &written.printed_field) {
            (Some(name), printed) => {
                let grouped =
                    target.host_name == "GROUP" && names_inner_number(siblings, documents, name);
                if !is_number(documents, name) && !grouped {
                    messages.push(format!(
                        "In field \"field\": Expected type \"{expected}\", found {}.",
                        printed.as_deref().unwrap_or(name)
                    ));
                }
            }
            (None, None) => messages.push(required()),
            (None, Some(printed)) => messages.push(if printed == "null" {
                required()
            } else {
                format!("In field \"field\": Expected type \"{expected}\", found {printed}.")
            }),
        }
    }
    Refusal::Selector(messages)
}

/// The argument names a field a numeric aggregate takes no argument for.
struct NotAggregated;

fn host<'a>(
    collections: &Collections<'a>,
    collection: &'a CollectionVersion,
    counts: bool,
    name: &str,
    whole: bool,
) -> Result<Option<Host<'a>>, NotAggregated> {
    if whole || name == "GROUP" {
        return Ok(Some(Host::Documents(collection)));
    }
    if name == "_version" {
        return if counts {
            Ok(Some(Host::Version))
        } else {
            Err(NotAggregated)
        };
    }
    let Some(field) = collection.field_by_name(name) else {
        return Err(NotAggregated);
    };
    match &field.kind {
        // One related document is nothing to calculate over.
        kind if kind.is_relation() && kind.is_array() => {
            Ok(collections.related(collection, kind).map(Host::Documents))
        }
        FieldKind::ScalarArray(array) if counts || holds_numbers(array.element_kind()) => {
            Ok(Some(Host::Elements))
        }
        FieldKind::Scalar(scalar) if !counts && holds_numbers(*scalar) => Ok(Some(Host::Number)),
        _ => Err(NotAggregated),
    }
}

impl Host<'_> {
    /// Whether the selector's input type has `key`.
    fn defines(&self, counts: bool, key: &str) -> bool {
        match (self, key) {
            (Self::Number, _) => false,
            (_, "limit" | "offset") => true,
            (Self::Version, _) => false,
            (_, "filter") => true,
            (Self::Documents(_), "groupBy") => counts,
            (Self::Documents(_), "field") => !counts,
            (_, "order") => !counts,
            _ => false,
        }
    }
}

/// `SUM(field: score)`, a Rust shorthand for the grouped documents' field.
fn bare_field(
    collection: &CollectionVersion,
    counts: bool,
    target: &AggregateTarget,
    siblings: &[Requestable],
) -> Refusal {
    match &target.field_name {
        Some(name)
            if !counts
                && !is_number(collection, name)
                && !names_inner_number(siblings, collection, name) =>
        {
            refused_field(name, &format!("{}NumericFieldsArg", collection.name))
        }
        _ => Refusal::NONE,
    }
}

/// Checks an aggregate over commits, a Rust extension: what it reads, named by
/// `field` or by the argument itself, is one its enum lists, and the selector
/// written for it holds only the keys commits take: `field`, `limit` and
/// `offset`.
pub(super) fn check_commits(aggregate: AggregateType, target: &AggregateTarget) -> Refusal {
    let counts = aggregate == AggregateType::Count;
    let reads = |name: &str| match name {
        "heads" | "links" => counts,
        "height" | "delta" => !counts,
        _ => false,
    };
    match (&target.field_name, target.host_name.as_str()) {
        (Some(name), _) if !reads(name) => refused_field(
            name,
            if counts {
                "commitCountFieldArg"
            } else {
                "commitNumericFieldArg"
            },
        ),
        (Some(_), host) if !names_commits(host) => unknown_argument(aggregate, host),
        (None, "") if counts => Refusal::NONE,
        (None, "GROUP" | "_commits") if counts => commit_selector(target),
        (None, host) if !reads(host) => unknown_argument(aggregate, host),
        _ => commit_selector(target),
    }
}

/// Whether an aggregate over commits that has a `field` may be given for
/// `host`: commits, a part of one, or nothing in `SUM(field: height)`.
fn names_commits(host: &str) -> bool {
    matches!(
        host,
        "" | "GROUP" | "_commits" | "_version" | "heads" | "links" | "height" | "delta"
    )
}

fn unknown_argument(aggregate: AggregateType, host: &str) -> Refusal {
    Refusal::Argument(format!(
        "Unknown argument \"{host}\" on field \"{}\" of type \"Commit\".",
        aggregate.as_str()
    ))
}

/// The keys of the selector written for a commit aggregate.
fn commit_selector(target: &AggregateTarget) -> Refusal {
    let Some(written) = target
        .written
        .as_ref()
        .filter(|_| !target.host_name.is_empty())
    else {
        return Refusal::NONE;
    };
    if written.not_object {
        return Refusal::Selector(vec!["Expected a selector, found not an object.".into()]);
    }
    Refusal::Selector(
        written
            .keys
            .iter()
            .filter(|key| !matches!(key.as_str(), "field" | "limit" | "offset"))
            .map(|key| format!("In field \"{key}\": Unknown field."))
            .collect(),
    )
}

fn refused_field(name: &str, expected: &str) -> Refusal {
    Refusal::Argument(format!(
        "Argument \"field\" has invalid value {name}.\nExpected type \"{expected}\", found {name}."
    ))
}

/// Whether a value of `kind` can be a number. A `JSON` value can, and one that
/// is adds to the result, a Rust extension Go's enum leaves out.
fn holds_numbers(kind: ScalarKind) -> bool {
    kind.is_numeric() || kind.base_kind() == ScalarKind::NillableJson
}

/// Whether `<Collection>NumericFieldsArg` lists `name`, `JSON` aside.
fn is_number(collection: &CollectionVersion, name: &str) -> bool {
    collection.field_by_name(name).is_some_and(
        |field| matches!(&field.kind, FieldKind::Scalar(scalar) if holds_numbers(*scalar)),
    )
}

/// Whether `name` is an aggregate the inner `GROUP` selects, or the alias of a
/// number it selects, which an outer aggregate over `GROUP` may read. Reading
/// an alias is a Rust extension.
fn names_inner_number(
    siblings: &[Requestable],
    collection: &CollectionVersion,
    name: &str,
) -> bool {
    let inner = |select: &Select| {
        select.fields.iter().any(|field| match field {
            Requestable::Aggregate(aggregate) => aggregate.output_name() == name,
            Requestable::Field(field) => {
                field.output_name() == name && is_number(collection, &field.name)
            }
            _ => false,
        })
    };
    siblings.iter().any(|sibling| {
        matches!(sibling, Requestable::Select(select) if select.collection_name == "GROUP" && inner(select))
    })
}
