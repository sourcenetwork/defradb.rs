//! Mock query executor for testing HTTP routes.

use std::sync::Arc;

use async_trait::async_trait;
use kovan::Atom;
use serde_json::json;

use query::documents::Filter;
use query::error::{QueryError, Result, TransactionError};
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};
use query::TransactionHandle;

/// A truncate the mock was asked for: the collection and its filter.
type TruncateCall = (String, Option<Filter>);

/// A NAC relationship the mock holds: the relation and its target actor.
type NacRelationship = (String, String);

/// A collection NAC relationship the mock holds: collection, relation, target actor.
type NacCollectionRelationship = (String, String, String);

/// Mock executor for testing HTTP routes with pattern-matched query responses.
#[derive(Debug, Clone)]
pub struct MockQueryExecutor {
    schema_sdl: String,
    /// Each truncate asked for: the collection and its filter.
    truncated: Arc<Atom<Vec<TruncateCall>>>,
    /// The NAC relationships added, oldest first.
    nac_relationships: Arc<Atom<Vec<NacRelationship>>>,
    /// The collection NAC relationships added, oldest first.
    nac_collection_relationships: Arc<Atom<Vec<NacCollectionRelationship>>>,
    /// The transaction ID (if any) forwarded to each collection NAC relationship call.
    nac_collection_txns: Arc<Atom<Vec<Option<String>>>>,
    /// The identity each executed request acted as, oldest first.
    callers: Arc<Atom<Vec<Option<identity::Did>>>>,
    /// The node access control the core decides with, if any: none refuses
    /// nothing, as a node without NAC.
    node_access: Option<crate::mock::MockNodeAcpOperations>,
}

/// Mock executor for testing error paths. Schema errors are optional.
#[derive(Debug, Clone)]
pub struct FailingMockExecutor {
    schema_error: Option<String>,
    finished_txn: bool,
}

impl FailingMockExecutor {
    /// Create a mock that fails schema() calls.
    pub fn with_schema_error(msg: impl Into<String>) -> Self {
        Self {
            schema_error: Some(msg.into()),
            finished_txn: false,
        }
    }

    /// Create a mock whose every transaction is already finalized.
    pub fn with_finished_txn() -> Self {
        Self {
            schema_error: None,
            finished_txn: true,
        }
    }

    fn txn_error(&self) -> TransactionError {
        match self.finished_txn {
            true => TransactionError::AlreadyFinalized("mock transaction".to_owned()),
            false => TransactionError::not_supported("mock executor does not support transactions"),
        }
    }
}

#[async_trait]
impl QueryExecutor for FailingMockExecutor {
    fn abandon_txn(&self, _: &defra_core::RequestContext, _handle: &TransactionHandle) {}

    async fn add_collection_as(
        &self,
        _context: &defra_core::RequestContext,
        _sdl: &str,
        _if_exists: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        Err(self.txn_error().into())
    }

    async fn set_migration_as(
        &self,
        _context: &defra_core::RequestContext,
        _config: &str,
    ) -> query::Result<String> {
        Err(self.txn_error().into())
    }

    async fn execute(&self, _request: QueryRequest) -> QueryResponse {
        QueryResponse::error("execution failed")
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Err(TransactionError::not_supported("mock executor does not support transactions").into())
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("mock executor does not support transactions").into())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Err(TransactionError::not_supported("mock executor does not support transactions").into())
    }

    async fn schema(&self) -> Result<String> {
        match &self.schema_error {
            Some(msg) => Err(QueryError::internal(msg.clone())),
            None => Ok("type Query { ping: String }".to_string()),
        }
    }
}

impl MockQueryExecutor {
    /// Create a mock executor with default schema.
    pub fn new() -> Self {
        Self::with_schema(default_mock_schema())
    }

    /// Create with custom schema.
    pub fn with_schema(schema: impl Into<String>) -> Self {
        Self {
            schema_sdl: schema.into(),
            truncated: Arc::default(),
            nac_relationships: Arc::default(),
            nac_collection_relationships: Arc::default(),
            nac_collection_txns: Arc::default(),
            callers: Arc::default(),
            node_access: None,
        }
    }

    /// The core decides node access with `nac`, as a node's does: Go's
    /// refusal naming the first permission, in Go's order, the caller lacks.
    pub fn with_node_access(mut self, nac: crate::mock::MockNodeAcpOperations) -> Self {
        self.node_access = Some(nac);
        self
    }

    /// The truncates asked for, oldest first.
    pub fn truncated_collections(&self) -> Vec<TruncateCall> {
        self.truncated.load_clone()
    }

    /// The NAC relationships added, oldest first.
    pub fn nac_relationships(&self) -> Vec<NacRelationship> {
        self.nac_relationships.load_clone()
    }

    /// The collection NAC relationships currently held, oldest first.
    pub fn nac_collection_relationships(&self) -> Vec<NacCollectionRelationship> {
        self.nac_collection_relationships.load_clone()
    }

    /// The transaction ID forwarded to each collection NAC relationship call, oldest first.
    pub fn nac_collection_txns(&self) -> Vec<Option<String>> {
        self.nac_collection_txns.load_clone()
    }

    /// The identity each executed request acted as, oldest first.
    pub fn callers(&self) -> Vec<Option<identity::Did>> {
        self.callers.load_clone()
    }
}

impl Default for MockQueryExecutor {
    fn default() -> Self {
        Self::new()
    }
}

fn mock_collection_version(name: &str) -> schema::CollectionVersion {
    serde_json::from_value(json!({
        "Name": name,
        "VersionID": "mock-version-id",
        "CollectionID": "mock-collection-id",
    }))
    .expect("mock collection version should deserialize")
}

#[async_trait]
impl QueryExecutor for MockQueryExecutor {
    fn abandon_txn(&self, _: &defra_core::RequestContext, _handle: &TransactionHandle) {}

    async fn check_node_access_as(
        &self,
        context: &defra_core::RequestContext,
        permission: acp::nac::NodePermission,
    ) -> query::Result<()> {
        use crate::router::NodeAcpOperations;

        let Some(nac) = &self.node_access else {
            return Ok(());
        };
        let did = context
            .identity()
            .and_then(|did| identity::Did::new(did).ok())
            .unwrap_or_else(identity::Did::wildcard);
        for permission in permission.go_order() {
            if !nac
                .check_permission(&did, permission)
                .await
                .map_err(|error| TransactionError::operation(error.to_string()))?
            {
                return Err(TransactionError::operation(format!(
                    "not authorized to perform operation. Permission: {}",
                    permission.as_str()
                ))
                .into());
            }
        }
        Ok(())
    }

    async fn truncate_collection_as(
        &self,
        _context: &defra_core::RequestContext,
        name: &str,
        filter: Option<&Filter>,
    ) -> query::Result<()> {
        crate::mock::update_vec(&self.truncated, |calls| {
            calls.push((name.to_owned(), filter.cloned()))
        });
        Ok(())
    }

    async fn add_nac_actor_relationship_as(
        &self,
        _context: &defra_core::RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        let entry = (relation.to_owned(), target_actor.to_owned());
        Ok(crate::mock::update_vec(&self.nac_relationships, |held| {
            let existed = held.contains(&entry);
            if !existed {
                held.push(entry.clone());
            }
            existed
        }))
    }

    async fn add_nac_collection_relationship_as(
        &self,
        context: &defra_core::RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        let txn = context.txn().map(|id| id.to_string());
        crate::mock::update_vec(&self.nac_collection_txns, |txns| txns.push(txn.clone()));
        let entry = (
            collection.to_owned(),
            relation.to_owned(),
            target_actor.to_owned(),
        );
        Ok(crate::mock::update_vec(
            &self.nac_collection_relationships,
            |held| {
                let existed = held.contains(&entry);
                if !existed {
                    held.push(entry.clone());
                }
                existed
            },
        ))
    }

    async fn delete_nac_collection_relationship_as(
        &self,
        context: &defra_core::RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        let txn = context.txn().map(|id| id.to_string());
        crate::mock::update_vec(&self.nac_collection_txns, |txns| txns.push(txn.clone()));
        let entry = (
            collection.to_owned(),
            relation.to_owned(),
            target_actor.to_owned(),
        );
        Ok(crate::mock::update_vec(
            &self.nac_collection_relationships,
            |held| match held.iter().position(|item| item == &entry) {
                Some(index) => {
                    held.remove(index);
                    true
                }
                None => false,
            },
        ))
    }

    async fn add_dac_policy_as(
        &self,
        _context: &defra_core::RequestContext,
        _policy: &str,
        _nonce: Option<acp::PolicyNonce>,
    ) -> query::Result<String> {
        Ok("mock-policy-id".to_owned())
    }

    async fn add_collection_as(
        &self,
        _context: &defra_core::RequestContext,
        _sdl: &str,
        _if_exists: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        Ok(vec![mock_collection_version("MockCollection")])
    }

    async fn get_collections_as(
        &self,
        _context: &defra_core::RequestContext,
        _selector: &schema::CollectionSelector,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        Ok(vec![mock_collection_version("MockCollection")])
    }

    async fn set_migration_as(
        &self,
        _context: &defra_core::RequestContext,
        _config: &str,
    ) -> query::Result<String> {
        Ok("mock-transform-id".to_string())
    }

    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        crate::mock::update_vec(&self.callers, |callers| {
            callers.push(request.identity.clone())
        });
        let query = request.query.to_lowercase();

        if query.contains("users") {
            QueryResponse::success(json!({
                "users": [
                    {"_docID": "bae-123", "name": "Alice", "age": 30},
                    {"_docID": "bae-456", "name": "Bob", "age": 25}
                ]
            }))
        } else if query.contains("__schema") || query.contains("__type") {
            QueryResponse::success(json!({
                "__schema": {
                    "types": [],
                    "queryType": {"name": "Query"},
                    "mutationType": {"name": "Mutation"}
                }
            }))
        } else if query.contains("create") || query.contains("update") || query.contains("delete") {
            QueryResponse::success(json!({
                "_docID": "bae-new-789"
            }))
        } else {
            QueryResponse::success(json!({
                "data": null,
                "message": "Mock response"
            }))
        }
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Ok(TransactionHandle::new("mock-txn-001".to_string()))
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    async fn schema(&self) -> Result<String> {
        Ok(self.schema_sdl.clone())
    }
}

pub(crate) fn default_mock_schema() -> String {
    r#"
type User {
    _docID: ID!
    name: String!
    age: Int
    email: String
}

type Query {
    users: [User!]!
    user(_docID: ID!): User
}

type Mutation {
    create_User(input: UserInput!): User!
    update_User(_docID: ID!, input: UserInput!): User!
    delete_User(_docID: ID!): User!
}

input UserInput {
    name: String!
    age: Int
    email: String
}
"#
    .to_string()
}
