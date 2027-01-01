//! The related documents a view answers. They are stored values under the view's own
//! names, so no plan node gives them the names a query asks for.

use serde_json::{Map, Value as JsonValue};

use crate::mapper::{Requestable, Select};

/// Leaves in each row's related documents what `select` asks for, under its names.
pub(super) fn select_related_fields(rows: &mut [JsonValue], select: &Select) {
    let mut related = asked_for(select.fields.iter());
    related.retain(|asked| asked.stored != "GROUP" && asked.nested.is_some());
    for row in rows.iter_mut().filter_map(JsonValue::as_object_mut) {
        for asked in &related {
            if let (Some(value), Some(nested)) = (row.get_mut(asked.output), &asked.nested) {
                select_fields(value, nested);
            }
        }
    }
}

/// One key of an answered document.
struct Asked<'a> {
    stored: &'a str,
    output: &'a str,
    nested: Option<Vec<Asked<'a>>>,
}

/// Selections with the same output name are one key with the fields of them all.
fn asked_for<'a>(fields: impl Iterator<Item = &'a Requestable>) -> Vec<Asked<'a>> {
    let mut keys: Vec<(&Requestable, Vec<&Requestable>)> = Vec::new();
    for requestable in fields {
        let inner = match requestable {
            Requestable::Select(nested) => nested.fields.iter().collect(),
            _ => Vec::new(),
        };
        let known = keys
            .iter_mut()
            .find(|(first, _)| output_name(first) == output_name(requestable));
        match known {
            Some((_, fields)) => fields.extend(inner),
            None => keys.push((requestable, inner)),
        }
    }
    keys.into_iter()
        .map(|(requestable, inner)| Asked {
            stored: stored_name(requestable),
            output: output_name(requestable),
            nested: matches!(requestable, Requestable::Select(_))
                .then(|| asked_for(inner.into_iter())),
        })
        .collect()
}

fn select_fields(value: &mut JsonValue, fields: &[Asked<'_>]) {
    match value {
        JsonValue::Array(items) => {
            for item in items {
                select_fields(item, fields);
            }
        }
        JsonValue::Object(stored) => {
            let mut answer = Map::new();
            for (position, asked) in fields.iter().enumerate() {
                let asked_again = fields[position + 1..]
                    .iter()
                    .any(|later| later.stored == asked.stored);
                let value = if asked_again {
                    stored.get(asked.stored).cloned()
                } else {
                    stored.remove(asked.stored)
                };
                let Some(mut value) = value else {
                    continue;
                };
                if let Some(nested) = &asked.nested {
                    select_fields(&mut value, nested);
                }
                answer.insert(asked.output.to_owned(), value);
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
        _ => output_name(requestable),
    }
}

fn output_name(requestable: &Requestable) -> &str {
    match requestable {
        Requestable::Field(field) => field.output_name(),
        Requestable::Select(nested) => nested.field.output_name(),
        Requestable::Aggregate(aggregate) => aggregate.output_name(),
        Requestable::Similarity(similarity) => similarity.output_name(),
        Requestable::FullTextSearch(search) => search.output_name(),
    }
}
