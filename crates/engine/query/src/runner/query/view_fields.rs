//! The related documents a view answers. They are stored values under the view's own
//! names, so no plan node gives them the names a query asks for.

use serde_json::{Map, Value as JsonValue};

use crate::mapper::{Requestable, Select};

/// Leaves in each row's related documents what `select` asks for, under its names.
pub(super) fn select_related_fields(rows: &mut [JsonValue], select: &Select) {
    for row in rows.iter_mut().filter_map(JsonValue::as_object_mut) {
        for requestable in &select.fields {
            let Requestable::Select(nested) = requestable else {
                continue;
            };
            if nested.field.name == "GROUP" {
                continue;
            }
            if let Some(related) = row.get_mut(nested.field.output_name()) {
                select_fields(related, nested);
            }
        }
    }
}

fn select_fields(value: &mut JsonValue, select: &Select) {
    match value {
        JsonValue::Array(items) => {
            for item in items {
                select_fields(item, select);
            }
        }
        JsonValue::Object(stored) => {
            let mut answer = Map::new();
            for (position, requestable) in select.fields.iter().enumerate() {
                let name = stored_name(requestable);
                let asked_again = select.fields[position + 1..]
                    .iter()
                    .any(|later| stored_name(later) == name);
                let value = if asked_again {
                    stored.get(name).cloned()
                } else {
                    stored.remove(name)
                };
                let Some(mut value) = value else {
                    continue;
                };
                let output = match requestable {
                    Requestable::Field(field) => field.output_name(),
                    Requestable::Select(nested) => {
                        select_fields(&mut value, nested);
                        nested.field.output_name()
                    }
                    _ => name,
                };
                answer.insert(output.to_owned(), value);
            }
            *stored = answer;
        }
        _ => {}
    }
}

/// The key `requestable` has in a stored document.
fn stored_name(requestable: &Requestable) -> &str {
    match requestable {
        Requestable::Field(field) => &field.name,
        Requestable::Select(nested) => &nested.field.name,
        Requestable::Aggregate(aggregate) => aggregate.output_name(),
        Requestable::Similarity(similarity) => similarity.output_name(),
        Requestable::FullTextSearch(search) => search.output_name(),
    }
}
