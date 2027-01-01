//! What a client may ask of the documents a view answers.

use std::sync::Arc;

use schema::{CollectionVersion, FieldDescription};
use serde_json::Value;

use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select};
use crate::plain_fields::field_exists_in;
use crate::planner::{PlanResult, Planner};

impl Planner {
    /// Plans a client's request. Only the request is checked: a view stored with a source
    /// that names a missing field must stay readable.
    pub(crate) fn plan_request(&self, select: &Select) -> Result<PlanResult> {
        if let Some(view) = self.collections.get(&select.collection_name) {
            if let Some(source) = &view.query {
                for requestable in &select.fields {
                    if let Requestable::Select(nested) = requestable {
                        if !field_exists_in(view, &nested.field.name) {
                            return Err(QueryError::undefined_field(
                                &nested.field.name,
                                &view.name,
                            ));
                        }
                    }
                }
                self.check_related_fields(select, view, &[&source.query])?;
            }
        }
        self.plan_with_index_info(select)
    }

    /// Checks the fields `select` asks of the types `host` relates to. `source` holds the
    /// parts of the view's source query that give the host's documents.
    fn check_related_fields(
        &self,
        select: &Select,
        host: &CollectionVersion,
        source: &[&Value],
    ) -> Result<()> {
        for requestable in &select.fields {
            let Requestable::Select(nested) = requestable else {
                continue;
            };
            let name = &nested.field.name;
            let given: Vec<&Value> = given_fields(source)
                .filter(|given| schema::returned_name(given) == name)
                .collect();
            let Some(field) = relation_named(host, &given, name) else {
                continue;
            };
            let collections = self.collections.values().map(Arc::as_ref);
            let Some(related) = schema::related_collection(host, &field.kind, collections) else {
                continue;
            };
            for asked in &nested.fields {
                let name = match asked {
                    Requestable::Field(field) => &field.name,
                    Requestable::Select(inner) => &inner.field.name,
                    _ => continue,
                };
                if !answers(related, &given, name) {
                    return Err(QueryError::undefined_field(name, &related.name));
                }
            }
            self.check_related_fields(nested, related, &given)?;
        }
        Ok(())
    }
}

/// The field of `host` that `name` answers. `given` is what the source gives under it.
fn relation_named<'a>(
    host: &'a CollectionVersion,
    given: &[&Value],
    name: &str,
) -> Option<&'a FieldDescription> {
    // A view and a type made for one have the answered names. A collection has its own,
    // and the source may have renamed them.
    let has_answered_names = host.is_embedded_only || host.query.is_some();
    let source_name = given
        .first()
        .filter(|_| !has_answered_names)
        .and_then(|given| given.get("Name"))
        .and_then(Value::as_str);
    source_name
        .and_then(|name| host.field_by_name(name))
        .or_else(|| host.field_by_name(name))
}

fn answers(related: &CollectionVersion, given: &[&Value], name: &str) -> bool {
    field_exists_in(related, name)
        || is_relation_id(related, name)
        // A type made for the view declares all it answers. A collection doesn't know the
        // names this view's source gives its fields.
        || (!related.is_embedded_only
            && given_fields(given).any(|given| schema::returned_name(given) == name))
}

fn is_relation_id(related: &CollectionVersion, name: &str) -> bool {
    name.strip_prefix('_')
        .and_then(|name| name.strip_suffix("ID"))
        .and_then(|relation| related.field_by_name(relation))
        .is_some_and(|field| field.kind.is_relation() && !field.kind.is_array())
}

fn given_fields<'a>(source: &'a [&'a Value]) -> impl Iterator<Item = &'a Value> {
    source
        .iter()
        .filter_map(|select| select.get("Fields").and_then(Value::as_array))
        .flatten()
}
