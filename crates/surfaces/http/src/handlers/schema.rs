//! Schema endpoint handlers.
//!
//! These handlers provide HTTP access to schema management:
//! - Add schema (POST /schema)
//! - Join existing collections (POST /collections/join)
//!
//! All endpoints enforce NAC permissions when NAC is enabled.

use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use rapidhash::RapidHashMap;

use crate::error::HttpError;
use crate::handlers::txn_header::txn_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;
use schema::CollectionVersion;

/// Add a schema (Go-compatible format).
///
/// POST /api/v0/collections
///
/// Body: SDL text (text/plain)
/// Returns: Array of created CollectionVersions
///
/// Query parameters:
/// - `if-missing` (optional, default false): if true, a collection that
///   already exists with the same definition is kept and returned, and one
///   with a different definition fails the request.
///
/// The core requires `CollectionPatch` permission when NAC is enabled.
pub async fn add_collection(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Query(params): Query<RapidHashMap<String, String>>,
    body: String,
) -> crate::Result<Json<Vec<CollectionVersion>>> {
    let if_exists = if_exists(&params)?;
    if let Some(context) = txn_context(&identity, &headers)? {
        let collections = state
            .executor
            .add_collection_as(&context, &body, if_exists)
            .await?;

        return Ok(Json(collections));
    }

    let collections = state
        .require_schema()?
        .add_collection(&identity.context(), &body, if_exists)
        .await?;

    Ok(Json(collections))
}

/// Join existing branchable collections another identity owns.
///
/// POST /api/v0/collections/join?owner=<DID>
///
/// Body: SDL text (text/plain)
/// Returns: Array of the joined CollectionVersions
///
/// Query parameters:
/// - `owner` (required): the DID that owns each collection object on the
///   document ACP provider. Nothing is registered: the collections are added
///   only when the provider holds their objects live under this owner.
/// - `if-missing` (optional, default false): as on `POST /api/v0/collections`;
///   a kept collection is verified against the owner too.
///
/// The core requires the same permission as `POST /api/v0/collections`.
pub async fn join_collection(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Query(params): Query<RapidHashMap<String, String>>,
    body: String,
) -> crate::Result<Json<Vec<CollectionVersion>>> {
    let if_exists = if_exists(&params)?;
    let join = defra_core::CollectionRegistration::JoinExisting {
        expected_owner: expected_owner(&params)?,
    };
    if let Some(context) = txn_context(&identity, &headers)? {
        let collections = state
            .executor
            .add_collection_as(
                &context.with_collection_registration(join),
                &body,
                if_exists,
            )
            .await?;

        return Ok(Json(collections));
    }

    let collections = state
        .require_schema()?
        .add_collection(
            &identity.context().with_collection_registration(join),
            &body,
            if_exists,
        )
        .await?;

    Ok(Json(collections))
}

/// The owner a join names: one DID, always given.
fn expected_owner(params: &RapidHashMap<String, String>) -> crate::Result<String> {
    match params.get("owner").map(|owner| owner.trim()) {
        None | Some("") => Err(HttpError::BadRequest(
            "joining an existing collection requires the DID of its owner".to_owned(),
        )),
        Some("*") => Err(HttpError::BadRequest(
            "joining an existing collection requires one owner DID, not a wildcard".to_owned(),
        )),
        Some(owner) => Ok(owner.to_owned()),
    }
}

fn if_exists(params: &RapidHashMap<String, String>) -> crate::Result<schema::IfExists> {
    let Some(raw) = params.get("if-missing") else {
        return Ok(schema::IfExists::Refuse);
    };
    match raw.parse::<bool>() {
        Ok(true) => Ok(schema::IfExists::KeepSame),
        Ok(false) => Ok(schema::IfExists::Refuse),
        Err(_) => Err(HttpError::BadRequest(format!(
            "'if-missing' must be true or false, got '{raw}'"
        ))),
    }
}

#[cfg(test)]
mod finished_txn_tests {
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue};
    use query::executor::QueryExecutor;

    use super::{add_collection, expected_owner, join_collection};
    use crate::error::HttpError;
    use crate::identity_extractor::ExtractIdentity;
    use crate::mock::FailingMockExecutor;
    use crate::router::AppStateBuilder;

    #[test]
    fn a_finished_transaction_answers_conflict() {
        let executor = Arc::new(FailingMockExecutor::with_finished_txn()) as Arc<dyn QueryExecutor>;
        let state = AppStateBuilder::new(executor, edge::testing::edge()).build();
        let mut headers = HeaderMap::new();
        headers.insert("x-defradb-tx", HeaderValue::from_static("1"));
        let result = edge::testing::edge()
            .block_on(add_collection(
                State(state),
                ExtractIdentity::anonymous(),
                headers,
                axum::extract::Query(Default::default()),
                "type User { name: String }".to_owned(),
            ))
            .unwrap();
        assert!(
            matches!(result, Err(HttpError::Conflict(_))),
            "{:?}",
            result.err()
        );
    }

    fn join(params: &[(&str, &str)]) -> crate::Result<()> {
        let executor = Arc::new(FailingMockExecutor::with_finished_txn()) as Arc<dyn QueryExecutor>;
        let state = AppStateBuilder::new(executor, edge::testing::edge()).build();
        let mut headers = HeaderMap::new();
        headers.insert("x-defradb-tx", HeaderValue::from_static("1"));
        let params = params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        edge::testing::edge()
            .block_on(join_collection(
                State(state),
                ExtractIdentity::anonymous(),
                headers,
                axum::extract::Query(params),
                "type Ledger @branchable { name: String }".to_owned(),
            ))
            .unwrap()
            .map(|_| ())
    }

    #[test]
    #[mantra_macros::req_test("defra.acp.branchable.join_existing")]
    fn a_join_without_one_owner_is_refused_before_anything_runs() {
        for (params, message) in [
            (
                &[][..],
                "joining an existing collection requires the DID of its owner",
            ),
            (
                &[("owner", " ")][..],
                "joining an existing collection requires the DID of its owner",
            ),
            (
                &[("owner", "*")][..],
                "joining an existing collection requires one owner DID, not a wildcard",
            ),
        ] {
            match join(params) {
                Err(HttpError::BadRequest(refusal)) => assert_eq!(refusal, message),
                other => panic!("{params:?}: {other:?}"),
            }
        }
        // With an owner the request reaches the transaction it names.
        let reached = join(&[("owner", "did:key:z6MkOwner"), ("if-missing", "true")]);
        assert!(
            matches!(reached, Err(HttpError::Conflict(_))),
            "{reached:?}"
        );
        let owner = expected_owner(
            &[("owner".to_owned(), " did:key:z6MkOwner ".to_owned())]
                .into_iter()
                .collect(),
        );
        assert_eq!(owner.unwrap(), "did:key:z6MkOwner");
    }
}
