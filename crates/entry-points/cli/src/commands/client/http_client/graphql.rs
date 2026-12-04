//! GraphQL and schema HTTP client methods

use serde_json::Value as JsonValue;

use query::{parse_request, ParsedOperation};

use super::types::GraphQLRequest;
use super::{HttpClient, MAX_RETRIES};
use crate::error::Result;

impl HttpClient {
    /// Execute a GraphQL query
    pub async fn graphql(
        &self,
        query: &str,
        variables: Option<JsonValue>,
        txn_id: Option<String>,
    ) -> Result<super::GraphQLResponse> {
        let request = GraphQLRequest {
            query: query.to_string(),
            variables,
            operation_name: None,
            txn_id: None,
        };

        let url = format!("{}/api/v0/graphql", self.base_url);
        let body = serde_json::to_string(&request)?;
        // A statement in a transaction commits nothing; outside one, only a
        // mutation can. Go reads the transaction from this header alone.
        let commits = txn_id.is_none() && is_write(query);
        let response = match txn_id {
            Some(id) => self.post_json_text(&url, &body, &id).await?,
            None => {
                self.send_with_retries("POST", &url, Some(&body), MAX_RETRIES, commits, commits)
                    .await?
            }
        };

        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }

        let mut response: super::GraphQLResponse = response.json().await?;
        response.commits = commits;
        Ok(response)
    }

    pub async fn schema(&self) -> Result<String> {
        let url = format!("{}/api/v0/collections", self.base_url);
        self.request_text("GET", &url, None).await
    }

    /// Add a schema definition (SDL text)
    pub async fn schema_add(&self, sdl: &str, txn_id: Option<&str>) -> Result<JsonValue> {
        self.post_schema(sdl, txn_id, "").await
    }

    /// [`Self::schema_add`], keeping a collection that exists with the same
    /// definition and refusing one that exists with another.
    pub async fn schema_add_if_missing(
        &self,
        sdl: &str,
        txn_id: Option<&str>,
    ) -> Result<JsonValue> {
        self.post_schema(sdl, txn_id, "?if-missing=true").await
    }

    async fn post_schema(&self, sdl: &str, txn_id: Option<&str>, query: &str) -> Result<JsonValue> {
        let url = format!("{}/api/v0/collections{query}", self.base_url);
        let response = self.post_text(&url, sdl, txn_id).await?;

        if !response.status().is_success() {
            return Err(Self::extract_error(response).await);
        }

        response.json().await
    }
}

/// Whether a GraphQL request can change data. A malformed mutation is still
/// treated as a write: if it reached a server, a lost answer may follow a
/// committed effect.
fn is_write(query: &str) -> bool {
    match parse_request(query) {
        Ok(ParsedOperation::Mutation { .. }) => true,
        Ok(ParsedOperation::Export(plan)) => plan.is_mutation(),
        Ok(_) => false,
        Err(_) => query.trim_start().starts_with("mutation"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_export_mutation_is_a_write() {
        assert!(super::is_write(
            r#"mutation { add_Book(input: {title: "A"}) { _docID } }"#
        ));
        assert!(super::is_write(
            r#"mutation { add_Book(input: {title: "A"}) { _docID @export(as: "id") } }"#
        ));
        assert!(!super::is_write(
            r#"query { Book { title @export(as: "t") } }"#
        ));
    }
}
