//! An aggregate's selector, `AVG(books: {field: rating})`, against the input
//! type graphql-go generates for it: the argument it is given for, the keys it
//! may hold, and the fields `field` may name.

use schema::{CollectionVersion, FieldKind, ScalarKind};

use crate::date_maths::{has_date_field, WrittenDuration, UTC_NOW};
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
        || target.duration.is_some()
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
        return bare_field(collection, aggregate, target, siblings);
    }
    // A field of the collection named like the calculation leaves it no
    // `EARLIEST` or `LATEST` of its own to take arguments.
    if aggregate.is_date_extreme()
        && !whole
        && collection.field_by_name(aggregate.as_str()).is_some()
    {
        return not_aggregated(aggregate, &target.host_name, collection);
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
    let dates = aggregate.is_date_extreme();
    let host = match host(collections, collection, counts, &target.host_name, whole) {
        Ok(Some(host)) if dates && !matches!(host, Host::Documents(_)) => Err(NotAggregated),
        Ok(Some(host)) => Ok(host),
        Ok(None) => return Refusal::NONE,
        Err(error) => Err(error),
    };
    let host = match host {
        Ok(Host::Documents(documents)) if dates && !has_date_field(documents) => {
            return not_aggregated(aggregate, &target.host_name, collection)
        }
        Ok(host) => host,
        Err(NotAggregated) => return not_aggregated(aggregate, &target.host_name, collection),
    };
    let Some(written) = &target.written else {
        return Refusal::NONE;
    };
    if written.not_object {
        let suffix = if counts {
            "CountSelector"
        } else if dates {
            "DateSelector"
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
        .filter(|key| !host.defines(aggregate, key))
        .map(|key| format!("In field \"{key}\": Unknown field."))
        .collect();
    if let (Host::Documents(documents), true) = (&host, dates) {
        let expected = format!("{}DateFieldsArg", documents.name);
        let required = || format!("In field \"field\": Expected \"{expected}!\", found null.");
        match (&target.field_name, &written.printed_field) {
            (Some(name), printed) => {
                if !is_date(documents, name) {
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
    } else if let (Host::Documents(documents), false) = (&host, counts) {
        let has_duration = has_date_field(documents);
        let keys_both = has_duration
            && ["field", "duration"]
                .iter()
                .all(|name| written.keys.iter().any(|key| key == name));
        if keys_both {
            return Refusal::Argument(format!(
                "aggregate takes either field or duration, not both. Target: {}",
                target.host_name
            ));
        }
        if has_duration && written.keys.iter().any(|key| key == "duration") {
            let parts = written.duration.clone().unwrap_or_default();
            messages.extend(
                duration_messages(documents, &parts)
                    .map(|message| format!("In field \"duration\": {message}")),
            );
            return Refusal::Selector(messages);
        }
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

fn not_aggregated(
    aggregate: AggregateType,
    argument: &str,
    collection: &CollectionVersion,
) -> Refusal {
    Refusal::Argument(format!(
        "Unknown argument \"{argument}\" on field \"{}\" of type \"{}\".",
        aggregate.as_str(),
        collection.name
    ))
}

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
    fn defines(&self, aggregate: AggregateType, key: &str) -> bool {
        let counts = aggregate == AggregateType::Count;
        match (self, key) {
            (Self::Documents(documents), "duration") => {
                has_date_field(documents)
                    && matches!(
                        aggregate,
                        AggregateType::Sum
                            | AggregateType::Average
                            | AggregateType::Min
                            | AggregateType::Max
                    )
            }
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

/// Whether `<Collection>DateFieldsArg` lists `name`: a DateTime field.
pub(super) fn is_date(collection: &CollectionVersion, name: &str) -> bool {
    collection
        .field_by_name(name)
        .is_some_and(crate::date_maths::is_date_field)
}

/// Whether `<Collection>DurationArg` lists `name`: a DateTime field, or the
/// request's own time.
fn is_duration_end(collection: &CollectionVersion, name: &str) -> bool {
    name == UTC_NOW || is_date(collection, name)
}

/// What is wrong with the parts of a duration written as an aggregate's
/// `duration`, one message per part, in the order the input type lists them.
pub(super) fn duration_messages<'a>(
    collection: &'a CollectionVersion,
    written: &'a WrittenDuration,
) -> impl Iterator<Item = String> + 'a {
    let end = move |name: &'static str, part: &'a Option<String>| {
        let expected = format!("{}DurationArg", collection.name);
        match part {
            None => Some(format!(
                "In field \"{name}\": Expected \"{expected}!\", found null."
            )),
            Some(value) if !is_duration_end(collection, value) => Some(format!(
                "In field \"{name}\": Expected type \"{expected}\", found {value}."
            )),
            Some(_) => None,
        }
    };
    let unit = match &written.unit {
        None => Some("In field \"unit\": Expected \"DurationUnit!\", found null.".to_string()),
        Some(value) if crate::date_maths::DurationUnit::parse(value).is_none() => Some(format!(
            "In field \"unit\": Expected type \"DurationUnit\", found {value}."
        )),
        Some(_) => None,
    };
    let unknown = written
        .extra
        .iter()
        .map(|key| format!("In field \"{key}\": Unknown field."));
    unknown.chain(
        [end("from", &written.from), end("to", &written.to), unit]
            .into_iter()
            .flatten(),
    )
}

/// What is wrong with the arguments of a `DURATION` field, the first only: an
/// argument left out, or one whose value its type does not list.
pub(super) fn duration_field_error(
    collection: &CollectionVersion,
    written: &WrittenDuration,
) -> Option<String> {
    if !has_date_field(collection) {
        return Some(format!(
            "Cannot query field \"DURATION\" on type \"{}\".",
            collection.name
        ));
    }
    // A field of that name leaves the collection no calculation to take arguments.
    if collection.field_by_name("DURATION").is_some() {
        let first = [
            ("from", written.from.is_some()),
            ("to", written.to.is_some()),
            ("unit", written.unit.is_some()),
        ]
        .into_iter()
        .find_map(|(name, written)| written.then(|| name.to_string()))
        .or_else(|| written.extra.first().cloned())?;
        return Some(format!(
            "Unknown argument \"{first}\" on field \"DURATION\" of type \"{}\".",
            collection.name
        ));
    }
    if let Some(name) = written.extra.first() {
        return Some(format!(
            "Unknown argument \"{name}\" on field \"DURATION\" of type \"{}\".",
            collection.name
        ));
    }
    let expected = format!("{}DurationArg", collection.name);
    for (name, part) in [("from", &written.from), ("to", &written.to)] {
        match part {
            None => {
                return Some(format!(
                    "Field \"DURATION\" argument \"{name}\" of type \"{expected}!\" is required but not provided."
                ))
            }
            Some(value) if !is_duration_end(collection, value) => {
                return Some(format!(
                    "Argument \"{name}\" has invalid value {value}.\nExpected type \"{expected}\", found {value}."
                ))
            }
            Some(_) => {}
        }
    }
    match &written.unit {
        None => Some(
            "Field \"DURATION\" argument \"unit\" of type \"DurationUnit!\" is required but not provided."
                .to_string(),
        ),
        Some(value) if crate::date_maths::DurationUnit::parse(value).is_none() => Some(format!(
            "Argument \"unit\" has invalid value {value}.\nExpected type \"DurationUnit\", found {value}."
        )),
        Some(_) => None,
    }
}

/// What is wrong with asking for `DURATION` without arguments: the first of
/// them, left out, as graphql-go words it. A collection with no such
/// calculation has no such field to ask for.
pub(super) fn bare_duration_error(collection: &CollectionVersion) -> Option<String> {
    (has_date_field(collection) && collection.field_by_name("DURATION").is_none()).then(|| {
        format!(
            "Field \"DURATION\" argument \"from\" of type \"{}DurationArg!\" is required but not provided.",
            collection.name
        )
    })
}

/// `SUM(field: score)`, a Rust shorthand for the grouped documents' field.
fn bare_field(
    collection: &CollectionVersion,
    aggregate: AggregateType,
    target: &AggregateTarget,
    siblings: &[Requestable],
) -> Refusal {
    let counts = aggregate == AggregateType::Count;
    if aggregate.is_date_extreme() {
        if !has_date_field(collection) {
            return not_aggregated(aggregate, "field", collection);
        }
        return match &target.field_name {
            Some(name) if !is_date(collection, name) => {
                refused_field(name, &format!("{}DateFieldsArg", collection.name))
            }
            _ => Refusal::NONE,
        };
    }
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
/// written for it holds only the keys commits take: `limit`, `offset` and, over
/// whole commits, `field`.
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
        (None, "") if counts => Refusal::NONE,
        (None, "GROUP" | "_commits") if counts => commit_selector(counts, target),
        (None, host) if !reads(host) => Refusal::Argument(format!(
            "Unknown argument \"{host}\" on field \"{}\" of type \"Commit\".",
            aggregate.as_str()
        )),
        _ => commit_selector(counts, target),
    }
}

/// The keys of the selector written for a commit aggregate.
fn commit_selector(counts: bool, target: &AggregateTarget) -> Refusal {
    let Some(written) = target
        .written
        .as_ref()
        .filter(|_| !target.host_name.is_empty())
    else {
        return Refusal::NONE;
    };
    if written.not_object {
        let suffix = if counts {
            "CountSelector"
        } else {
            "NumericSelector"
        };
        return Refusal::Selector(vec![format!(
            "Expected \"Commit__{}__{suffix}\", found not an object.",
            target.host_name
        )]);
    }
    let whole = matches!(target.host_name.as_str(), "GROUP" | "_commits");
    Refusal::Selector(
        written
            .keys
            .iter()
            .filter(|key| match key.as_str() {
                "limit" | "offset" => false,
                "field" => counts || !whole,
                _ => true,
            })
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
            Requestable::Aggregate(aggregate) => {
                aggregate.output_name() == name && !aggregate.aggregate_type.is_date_extreme()
            }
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
