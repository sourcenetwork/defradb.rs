use std::cmp::Ordering;

use document::{CommitRow, Document};
use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::mapper::{OrderBy, OrderDirection, Requestable, Select};

use super::super::{DocFetcher, QueryRunner};

impl QueryRunner {
    /// Render a Document's fields as a JSON object using only the fields requested by a Select.
    pub(crate) fn render_document_fields(
        &self,
        doc: &Document,
        select: &Select,
    ) -> Result<serde_json::Map<String, JsonValue>> {
        let mut obj = serde_json::Map::new();
        for field in &select.fields {
            if let Requestable::Field(f) = field {
                let fname = &f.name;
                let output = f.output_name();
                if fname == "_docID" {
                    if let Some(id) = doc.id() {
                        obj.insert(output.to_string(), JsonValue::String(id.to_string()));
                    } else {
                        obj.insert(output.to_string(), JsonValue::Null);
                    }
                } else if fname == "__typename" {
                    obj.insert(
                        output.to_string(),
                        JsonValue::String(select.collection_name.clone()),
                    );
                } else if let Some(nv) = doc.get(fname) {
                    let json_val = crate::json_convert::normal_value_to_json(nv)?;
                    obj.insert(output.to_string(), json_val);
                } else {
                    obj.insert(output.to_string(), JsonValue::Null);
                }
            }
        }
        Ok(obj)
    }

    /// Adds the duration each `DURATION` of `select` measures on `doc`, as the
    /// document was when it was read.
    pub(crate) fn render_durations(
        &self,
        doc: &Document,
        select: &Select,
        obj: &mut serde_json::Map<String, JsonValue>,
    ) -> Result<()> {
        let now = self
            .request_time
            .unwrap_or_else(|| chrono::Utc::now().fixed_offset());
        for field in &select.fields {
            let Requestable::Duration(duration) = field else {
                continue;
            };
            let value = match &duration.spec {
                Some(spec) => {
                    let read = |end: &crate::date_maths::DurationEnd| match end {
                        crate::date_maths::DurationEnd::Field(name) => doc
                            .get(name)
                            .map(crate::json_convert::normal_value_to_json)
                            .transpose(),
                        crate::date_maths::DurationEnd::UtcNow => Ok(None),
                    };
                    let (from, to) = (read(&spec.from)?, read(&spec.to)?);
                    spec.evaluate(now, from.as_ref(), to.as_ref())
                        .and_then(serde_json::Number::from_f64)
                        .map_or(JsonValue::Null, JsonValue::Number)
                }
                None => JsonValue::Null,
            };
            obj.insert(duration.output_name().to_string(), value);
        }
        Ok(())
    }

    /// Fetch version (commit) data for a document.
    ///
    /// Returns an array of commit objects filtered to composite commits (fieldName = "_C")
    /// and rendered with the requested fields from the _version selection.
    pub(crate) async fn fetch_version_data(
        &self,
        fetcher: &dyn DocFetcher,
        doc_id: &str,
        version_select: &Select,
        collection_id: &str,
        target_cid: Option<&str>,
    ) -> Result<JsonValue> {
        use crate::fetcher::CommitsQueryOptions;

        // A CID query walks the whole history below that CID, as
        // `depth: -1` does. For all other cases (mutation results, regular
        // queries), None means unlimited DAG traversal from heads.
        let depth = if target_cid.is_some() {
            Some(u64::MAX)
        } else {
            None
        };

        let options = CommitsQueryOptions {
            doc_id: Some(doc_id.to_string()),
            cid: target_cid.map(|s| s.to_string()),
            depth,
            height_start: None,
            height_end: None,
            field_name: None,
        };

        let commits = fetcher.get_commits(&options).await?;

        // Filter to composite commits only (fieldName = "_C")
        // and render the requested fields
        let mut version_results: Vec<JsonValue> = Vec::new();

        for mut commit in commits {
            // Filter to composite commits
            let field_name = commit
                .get("fieldName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if field_name != "_C" {
                continue;
            }

            commit.set("collectionID", collection_id.to_string());
            let commit_json = self.render_commit(&commit, version_select)?;
            version_results.push(commit_json);
        }

        // Sort by height descending (newest first)
        version_results.sort_by(|a, b| {
            let h_a = a.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            let h_b = b.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            h_b.cmp(&h_a)
        });

        Ok(JsonValue::Array(version_results))
    }

    /// Render a commit document according to the _version selection fields.
    pub(super) fn render_commit(
        &self,
        commit: &CommitRow,
        version_select: &Select,
    ) -> Result<JsonValue> {
        let mut obj = serde_json::Map::new();

        for requestable in &version_select.fields {
            match requestable {
                Requestable::Field(f) => {
                    let field_name = &f.name;
                    let output_name = f.output_name();

                    if field_name == "__typename" {
                        obj.insert(output_name.to_string(), JsonValue::from(COMMIT_TYPE));
                    } else if let Some(value) = commit.get(field_name) {
                        let json_value = crate::json_convert::normal_value_to_json(value)
                            .unwrap_or(JsonValue::Null);
                        obj.insert(output_name.to_string(), json_value);
                    } else {
                        obj.insert(output_name.to_string(), JsonValue::Null);
                    }
                }
                Requestable::Select(nested) => {
                    let field_name = &nested.field.name;
                    let output_name = nested.field.output_name();

                    let rendered = match commit.get(field_name) {
                        Some(value) => crate::json_convert::normal_value_to_json(value)
                            .map_or(JsonValue::Null, |json| self.render_nested(&json, nested)),
                        None => missing_nested(field_name),
                    };
                    obj.insert(output_name.to_string(), rendered);
                }
                Requestable::Aggregate(agg) => {
                    let output_name = agg.output_name();
                    obj.insert(
                        output_name.to_string(),
                        self.compute_commit_aggregate(agg, commit, None),
                    );
                }
                Requestable::Similarity(_) => {
                    // Similarity is not applicable in commit context
                }
                Requestable::FullTextSearch(_) => {
                    // Full-text search is not applicable in commit context
                }
                Requestable::Duration(_) => {
                    // Durations are not applicable in commit context
                }
            }
        }

        Ok(JsonValue::Object(obj))
    }

    /// Render a nested selection (`links`, `heads`, `signature`) of a commit
    /// at any depth: a list keeps the items its filter matches, in its own
    /// order, each item rendered with the selection's own fields and nested
    /// selections.
    fn render_nested(&self, value: &JsonValue, select: &Select) -> JsonValue {
        match value {
            JsonValue::Array(items) => {
                let mut kept: Vec<&JsonValue> = items
                    .iter()
                    .filter(|item| {
                        select
                            .filter
                            .as_ref()
                            .is_none_or(|filter| self.json_item_matches_filter(item, filter))
                    })
                    .collect();
                if let Some(order_by) = &select.order_by {
                    kept.sort_by(|a, b| compare_by_order(a, b, order_by));
                }
                JsonValue::Array(
                    kept.into_iter()
                        .map(|item| self.render_nested_object(item, select))
                        .collect(),
                )
            }
            JsonValue::Object(_) => self.render_nested_object(value, select),
            _ => JsonValue::Null,
        }
    }

    fn render_nested_object(&self, item: &JsonValue, select: &Select) -> JsonValue {
        let type_name = nested_type_name(&select.field.name);
        let mut obj = serde_json::Map::new();
        for requestable in &select.fields {
            match requestable {
                Requestable::Field(field) if field.name == "__typename" => {
                    obj.insert(field.output_name().to_string(), JsonValue::from(type_name));
                }
                Requestable::Field(field) => {
                    let value = item.get(&field.name).cloned().unwrap_or(JsonValue::Null);
                    obj.insert(field.output_name().to_string(), value);
                }
                Requestable::Select(inner) => {
                    let value = item.get(&inner.field.name).map_or_else(
                        || missing_nested(&inner.field.name),
                        |value| self.render_nested(value, inner),
                    );
                    obj.insert(inner.field.output_name().to_string(), value);
                }
                Requestable::Aggregate(_)
                | Requestable::Similarity(_)
                | Requestable::FullTextSearch(_)
                | Requestable::Duration(_) => {}
            }
        }
        JsonValue::Object(obj)
    }
}

/// The GraphQL type of a `_version` entry and of its `links` and `heads`.
const COMMIT_TYPE: &str = "Commit";

/// The GraphQL type of a commit's nullable `signature` object.
const SIGNATURE_TYPE: &str = "Signature";

/// The GraphQL shape of a commit's nested field: `links` and `heads` are
/// lists of `Commit`, and `signature` is a nullable `Signature` object.
enum NestedKind {
    List,
    Object,
}

/// The shape the Commit schema gives to its nested field `field`.
fn nested_kind(field: &str) -> NestedKind {
    match field {
        "links" | "heads" | "GROUP" => NestedKind::List,
        "signature" => NestedKind::Object,
        _ => NestedKind::List,
    }
}

/// The value a commit renders for a nested field it holds no data for: an
/// empty list for a list field, and `null` for a nullable object field.
pub(super) fn missing_nested(field: &str) -> JsonValue {
    match nested_kind(field) {
        NestedKind::List => JsonValue::Array(Vec::new()),
        NestedKind::Object => JsonValue::Null,
    }
}

/// The GraphQL type of a commit's nested selection named `field`.
fn nested_type_name(field: &str) -> &'static str {
    match nested_kind(field) {
        NestedKind::List => COMMIT_TYPE,
        NestedKind::Object => SIGNATURE_TYPE,
    }
}

/// Order two nested items by `order_by`'s conditions, first condition
/// first; a missing or null value sorts before any other.
fn compare_by_order(a: &JsonValue, b: &JsonValue, order_by: &OrderBy) -> Ordering {
    order_by
        .conditions
        .iter()
        .map(|condition| {
            let ordering = match (
                value_at(a, &condition.fields),
                value_at(b, &condition.fields),
            ) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (Some(JsonValue::Number(x)), Some(JsonValue::Number(y))) => {
                    crate::plan::aggregate::compare_numbers(x, y)
                }
                (Some(JsonValue::String(x)), Some(JsonValue::String(y))) => x.cmp(y),
                (Some(x), Some(y)) => x.to_string().cmp(&y.to_string()),
            };
            match condition.direction {
                OrderDirection::Asc => ordering,
                OrderDirection::Desc => ordering.reverse(),
            }
        })
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// The non-null value at `path` inside `item`, if there is one.
fn value_at<'item>(item: &'item JsonValue, path: &[String]) -> Option<&'item JsonValue> {
    path.iter()
        .try_fold(item, |value, field| value.get(field))
        .filter(|value| !value.is_null())
}
