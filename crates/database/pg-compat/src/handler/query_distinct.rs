use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::PgWireResult;
use rapidhash::{HashSetExt, RapidHashSet};

use crate::bridge::SqlStatement;
use crate::encode;

use super::{pg_error, DefraQueryHandler};

impl DefraQueryHandler {
    pub(super) async fn handle_distinct(
        &self,
        inner: SqlStatement,
        collection: &schema::CollectionVersion,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let graphql = match inner {
            SqlStatement::Query(g) => g,
            _ => {
                return Err(pg_error(
                    "0A000",
                    "DISTINCT only supported on simple SELECT".into(),
                ));
            }
        };

        let table_name = super::extract_table_name_from_graphql(&graphql);
        let response = self.execute_graphql(&graphql, txn_id, caller).await?;

        if response.has_errors() {
            return Err(pg_error("XX000", super::format_errors(&response.errors)));
        }

        let data = match &response.data {
            Some(d) => d,
            None => return Ok(encode::encode_empty_response("SELECT 0")),
        };

        let docs = match data.get(&table_name) {
            Some(serde_json::Value::Array(arr)) => arr,
            _ => return Ok(encode::encode_empty_response("SELECT 0")),
        };

        // Deduplicate documents
        let mut seen = RapidHashSet::new();
        let deduped: Vec<serde_json::Value> = docs
            .iter()
            .filter(|doc| {
                let key = doc.to_string();
                seen.insert(key)
            })
            .cloned()
            .collect();

        let fields_str = super::extract_fields_from_graphql(&graphql);
        let requested = encode::extract_requested_fields(&fields_str);
        encode::encode_response(&deduped, collection, &requested)
    }
}
