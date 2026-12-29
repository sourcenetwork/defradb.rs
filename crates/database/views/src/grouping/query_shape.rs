//! The query's scope, derived from the shape of its stored select alone
//! (`defra.view.grouping.query_scope`, `ViewInputScope.derive`).
//!
//! The select is the view definition's `QuerySource.Query`, Go's
//! `request.Select` JSON. Nothing here reads a source collection: a
//! view-only peer holds none, and decides the scope as a maintaining node
//! does. Where the select alone cannot tell a relation from a field of the
//! root document, it is taken as a relation, so a view is never taken as
//! Single when it may read another document.

use query::mapper::FilterOp;
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// The parts of a query's shape its scope depends on (`ViewInputScope.Shape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueryShape {
    /// It reads related documents: a relation selected or filtered on.
    pub relations: bool,
    /// How many selections hold an aggregate over related documents.
    pub hosts: usize,
    /// It has a `groupBy`.
    pub group_by: bool,
    /// A top-level aggregate over the whole collection, or an `order`,
    /// `limit` or `offset` on the view's query.
    pub whole: bool,
}

/// The query's scope (`ViewInputScope.Query`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryScope {
    /// One output per source document.
    Single,
    /// Keyed by the root document.
    Root,
    /// Keyed by the one document its aggregates hang off.
    Host,
    /// Keyed by the tuple of the documents its aggregates hang off.
    HostTuple {
        /// How many selections hold aggregates.
        hosts: usize,
    },
    /// Keyed by the `groupBy` values.
    GroupBy,
    /// Potentially every document.
    All,
}

impl QueryShape {
    /// Reads the shape of a stored select.
    pub fn of(select: &Value) -> Result<Self> {
        let name = select.get("Name").and_then(Value::as_str).unwrap_or("");
        let fields = fields_of(select)?;
        let whole = ["OrderBy", "Limit", "Offset"]
            .iter()
            .any(|key| is_set(select, key))
            || fields
                .iter()
                .any(|field| aggregate_targets(field).any(|host| host == name));
        let mut shape = Self {
            relations: filter_reads_relation(select),
            hosts: 0,
            group_by: is_set(select, "GroupBy"),
            whole,
        };
        shape.visit(fields)?;
        Ok(shape)
    }

    /// Counts the selections holding aggregates, and notes relations, in
    /// `fields` and every relation selection under them.
    fn visit(&mut self, fields: &[Value]) -> Result<()> {
        let mut hosts_here = false;
        for field in fields {
            if field.get("Targets").is_some() {
                hosts_here = true;
            } else if field
                .get("Name")
                .and_then(Value::as_str)
                .is_some_and(is_relation_id)
            {
                self.relations = true;
            } else if field.get("Fields").is_some() {
                if !is_system_selection(field) {
                    self.relations = true;
                }
                self.relations |= filter_reads_relation(field);
                self.visit(fields_of(field)?)?;
            }
        }
        if hosts_here {
            self.hosts += 1;
        }
        Ok(())
    }

    /// The scope this shape gives, taking the first row that applies, in
    /// this order: whole collection, `groupBy`, several hosts, one host,
    /// relations, Single (`ViewInputScope.derive`).
    pub fn scope(&self) -> QueryScope {
        if self.whole {
            QueryScope::All
        } else if self.group_by {
            QueryScope::GroupBy
        } else if self.hosts >= 2 {
            QueryScope::HostTuple { hosts: self.hosts }
        } else if self.hosts == 1 {
            QueryScope::Host
        } else if self.relations {
            QueryScope::Root
        } else {
            QueryScope::Single
        }
    }
}

/// The scope of a stored select.
pub fn query_scope(select: &Value) -> Result<QueryScope> {
    Ok(QueryShape::of(select)?.scope())
}

fn fields_of(select: &Value) -> Result<&[Value]> {
    select
        .get("Fields")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(Error::MissingSourceFields)
}

fn is_set(select: &Value, key: &str) -> bool {
    select.get(key).is_some_and(|value| !value.is_null())
}

/// The hosts an aggregate field names; nothing for any other field.
fn aggregate_targets(field: &Value) -> impl Iterator<Item = &str> {
    field
        .get("Targets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|target| target.get("HostName").and_then(Value::as_str))
}

/// `_version` and `GROUP` select what the root document or its `groupBy`
/// group already holds, never another document.
fn is_system_selection(field: &Value) -> bool {
    field
        .get("Name")
        .and_then(Value::as_str)
        .is_some_and(|name| name.starts_with('_') || name == "GROUP")
}

/// Whether `name` is a relation's ID field, `_<relation>ID`. The side of the
/// relation that stores the link holds the ID itself, and the other side reads
/// it from the related document; the name does not say which side this is.
fn is_relation_id(name: &str) -> bool {
    name != "_docID"
        && name
            .strip_prefix('_')
            .and_then(|name| name.strip_suffix("ID"))
            .is_some_and(|relation| !relation.is_empty())
}

/// Whether a selection's filter reaches past a field of its own document.
fn filter_reads_relation(select: &Value) -> bool {
    select
        .get("Filter")
        .and_then(|filter| filter.get("Conditions"))
        .and_then(Value::as_object)
        .is_some_and(document_conditions_reach)
}

/// Conditions on a document: logical operators over more of them, or a
/// field's conditions under its name.
fn document_conditions_reach(conditions: &Map<String, Value>) -> bool {
    conditions
        .iter()
        .any(|(key, value)| match FilterOp::parse(key) {
            Some(op) if op.is_logical() => nested(value).any(document_conditions_reach),
            _ => is_relation_id(key) || nested(value).any(field_conditions_reach),
        })
}

/// Conditions on one field: operators compare its value, and any other key
/// descends into what it holds, a related document's field or a JSON path.
fn field_conditions_reach(conditions: &Map<String, Value>) -> bool {
    conditions
        .iter()
        .any(|(key, value)| match FilterOp::parse(key) {
            Some(op) if op.is_logical() || op.is_array_element_op() => {
                nested(value).any(field_conditions_reach)
            }
            Some(_) => false,
            None => true,
        })
}

/// The condition objects a value holds: itself, or each of a list's.
fn nested(value: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    let items: &[Value] = match value {
        Value::Array(items) => items,
        other => std::slice::from_ref(other),
    };
    items.iter().filter_map(Value::as_object)
}
