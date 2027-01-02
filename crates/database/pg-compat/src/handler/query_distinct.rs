use chrono::{DateTime, FixedOffset};
use futures::Sink;
use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::api::{ClientInfo, Type};
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use rapidhash::{HashSetExt, RapidHashSet};
use serde_json::Value;

use crate::bridge::SqlStatement;
use crate::encode;

use super::{pg_error, DefraQueryHandler};

#[derive(PartialEq, Eq, Hash)]
enum Cell<'a> {
    Instant(DateTime<FixedOffset>),
    Value(&'a Value),
}

// Compare the same columns that will be sent to the client. Only keys
// normalize offsets: the result borrows the first original row in each group.
fn distinct_rows<'a>(docs: &'a [Value], fields: &[(String, Type)]) -> PgWireResult<Vec<&'a Value>> {
    let mut seen = RapidHashSet::new();
    let mut rows = Vec::new();
    let mut key = Vec::with_capacity(fields.len());
    for doc in docs {
        key.clear();
        for (name, ty) in fields {
            let value = doc.get(name).unwrap_or(&Value::Null);
            let cell = if *ty == Type::TIMESTAMPTZ && !value.is_null() {
                let instant = value
                    .as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .ok_or_else(|| pg_error("22007", "invalid timestamp in DISTINCT key".into()))?;
                Cell::Instant(instant)
            } else {
                Cell::Value(value)
            };
            key.push(cell);
        }
        if !seen.contains(&key) {
            seen.insert(std::mem::take(&mut key));
            rows.push(doc);
        }
    }
    Ok(rows)
}

impl DefraQueryHandler {
    pub(super) async fn handle_distinct<C>(
        &self,
        inner: SqlStatement,
        _client: &mut C,
        txn_id: Option<String>,
        caller: Option<Caller>,
    ) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        let graphql = match &inner {
            SqlStatement::Query(g) => g.clone(),
            _ => {
                return Err(pg_error(
                    "0A000",
                    "DISTINCT only supported on simple SELECT".into(),
                ));
            }
        };

        let table_name = super::extract_table_name_from_graphql(&graphql);
        let collection = self
            .collections
            .get_collection(&table_name)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?;
        let blobs = collection
            .as_ref()
            .map(|c| crate::blob::blob_fields(c))
            .unwrap_or_default();
        let query = crate::blob::select_bytes(&graphql, &blobs);
        let mut response = self
            .execute_graphql(query.as_ref(), txn_id.as_deref(), caller.as_ref())
            .await?;

        if response.has_errors() {
            return Err(pg_error("XX000", super::format_errors(&response.errors)));
        }

        let data = match &mut response.data {
            Some(d) => d,
            None => return Ok(encode::encode_empty_response("SELECT 0")),
        };

        let docs = match data.get_mut(&table_name) {
            Some(serde_json::Value::Array(arr)) => arr,
            _ => return Ok(encode::encode_empty_response("SELECT 0")),
        };
        crate::blob::rows_to_bytea(docs, &blobs);
        let Some(col) = collection else {
            return Err(pg_error(
                "42P01",
                format!("relation \"{}\" does not exist", table_name),
            ));
        };

        let fields_str = super::extract_fields_from_graphql(&graphql);
        let requested = encode::extract_requested_fields(&fields_str);
        let fields = encode::resolve_fields(&col, &requested);
        let rows = distinct_rows(docs, &fields)?;
        encode::encode_rows(rows.into_iter(), &fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.distinct_instant")]
    fn distinct_preserves_the_representative_and_rejects_invalid_timestamps() {
        let fields = [("stamp".into(), Type::TIMESTAMPTZ)];
        let docs = [
            json!({"id": 1, "stamp": "2025-01-01T14:00:00+02:00"}),
            json!({"id": 2, "stamp": "2025-01-01T12:00:00Z"}),
            json!({"id": 3}),
            json!({"id": 4, "stamp": null}),
            json!({"id": 5, "stamp": "not a timestamp"}),
        ];
        assert_eq!(
            distinct_rows(&docs[..4], &fields).unwrap(),
            [&docs[0], &docs[2]]
        );
        let Err(PgWireError::UserError(error)) = distinct_rows(&docs, &fields) else {
            panic!("an unreadable instant must fail the whole projection")
        };
        assert_eq!(error.code, "22007");
        assert_eq!(error.message, "invalid timestamp in DISTINCT key");
    }
}
