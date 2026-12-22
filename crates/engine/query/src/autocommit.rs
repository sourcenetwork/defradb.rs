//! Runs a request in a transaction of its own from the boundary that received
//! it: remote inputs are prepared and resolved there, between attempts, never
//! on a database worker.

use crate::executor::{QueryExecutor, QueryRequest, QueryResponse, QueryResponseError};

/// Runs `request` on `executor`. A conflict is returned after its one attempt;
/// an attempt that needs a remote input runs again once the input is local. No
/// attempt starts once the request's authorization has expired.
pub async fn execute(executor: &dyn QueryExecutor, request: QueryRequest) -> QueryResponse {
    let mut prepared = match executor.prepare_request(&request).await {
        Ok(prepared) => prepared,
        Err(error) => return QueryResponse::error(QueryResponseError::from_query_error(error)),
    };
    loop {
        if !request.context.authorization_valid_now() {
            return QueryResponse::error("request authorization expired before dispatch");
        }
        let response = executor
            .execute_prepared(request.clone(), prepared.clone())
            .await;
        let Some(input) = response.retry_input() else {
            return response;
        };
        match executor
            .resolve_retry_input(&request, prepared.clone(), input)
            .await
        {
            Ok(Some(updated)) => prepared = Some(updated),
            Ok(None) => {
                return QueryResponse::error(
                    "retry input resolution returned no preparation capsule",
                )
            }
            Err(error) => return QueryResponse::error(QueryResponseError::from_query_error(error)),
        }
    }
}
