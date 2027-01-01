//! `POST /api/v0/collections/join` through the router, on a real database
//! (`defra.acp.branchable.join_existing`): a join under the owner answers 200
//! with the collections, a refusal 400 with the requirement's text, a
//! provider that did not answer 503, and one that failed to decide 500, in
//! autocommit and in an explicit transaction alike.

use std::sync::Arc;
use std::time::Duration;

use acp::{DocumentACP, DocumentPermission, Identity};
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, HOST};
use axum::http::{Request, StatusCode};
use db::{DbClient, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use defra_http::index_adapter::IndexAdapter;
use defra_http::{Server, ServerConfig};
use identity::{new_token, Did, Identity as _, RawIdentity};
use query::pooled::PooledExecutor;
use query::{QueryLimits, QueryRunner};
use serde_json::Value;
use storage::RegolithStore;
use tower::ServiceExt;

#[path = "collection_join/failing.rs"]
mod failing;

use failing::{Failing, Failure};

const NODE_HOST: &str = "localhost:9181";
const POLICY: &str = "p1";
const RESOURCE: &str = "ledger";
const LEDGER: &str =
    r#"type Ledger @branchable @policy(id: "p1", resource: "ledger") { entry: String }"#;

/// A caller with a key of its own, and the bearer it presents to the node.
struct Caller {
    did: Did,
    bearer: String,
}

fn caller() -> Caller {
    let identity = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let token = new_token(
        &identity,
        Duration::from_secs(300),
        Some(NODE_HOST.to_owned()),
        None,
    )
    .unwrap();
    Caller {
        did: identity.did().unwrap(),
        bearer: format!("Bearer {}", String::from_utf8(token).unwrap()),
    }
}

/// A node served through the router, deciding document access on `acp`.
struct Node {
    router: axum::Router,
    database: Arc<DB>,
    pool: workers::Pool,
}

impl Node {
    async fn on(acp: Arc<dyn DocumentACP>, store: Arc<RegolithStore>) -> Self {
        let pool = workers::Pool::start(workers::Config::unplaced(2)).unwrap();
        let database = Arc::new(
            DB::open_from_arc_with_options(
                store,
                db::DbOptions::new()
                    .with_development(true)
                    .with_pool(pool.clone()),
            )
            .await
            .unwrap(),
        );
        database.set_document_acp(acp.clone());
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&database)));
        let runner = QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(Arc::clone(&database)),
            DbCollectionProvider::new_arc(Arc::clone(&database)),
            Arc::clone(&registry),
        )
        .with_acp(acp.clone());
        let runner = PooledExecutor::wrap(Arc::new(runner), Some(&pool));
        let router =
            Server::from_arc_with_config(runner, ServerConfig::default(), edge::testing::edge())
                .with_client_arc(Arc::new(DbClient::new(
                    registry,
                    acp,
                    QueryLimits::default(),
                )))
                .with_index_arc(IndexAdapter::new_arc(Arc::clone(&database)))
                .with_pool(Some(pool.clone()))
                .router()
                .unwrap();
        Self {
            router,
            database,
            pool,
        }
    }

    /// A node on Local ACP, which decides a join in the adding transaction.
    async fn local() -> (Self, Arc<dyn DocumentACP>) {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store.clone()),
        )));
        (Self::on(acp.clone(), store).await, acp)
    }

    /// A node whose provider fails every registration read with `failure`.
    async fn failing(failure: Failure) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Self::on(Arc::new(Failing(failure)), store).await
    }

    /// The status and the JSON body of `request`.
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, body)
    }

    /// `POST /api/v0/collections/join` with `query`, as `caller`, in `tx`.
    async fn join(
        &self,
        caller: Option<&Caller>,
        query: &str,
        tx: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = Request::post(format!("/api/v0/collections/join{query}"))
            .header(HOST, NODE_HOST)
            .header("content-type", "text/plain");
        if let Some(caller) = caller {
            request = request.header(AUTHORIZATION, &caller.bearer);
        }
        if let Some(tx) = tx {
            request = request.header("x-defradb-tx", tx);
        }
        self.send(request.body(Body::from(LEDGER)).unwrap()).await
    }

    /// A transaction `caller` began, by its ID.
    async fn begin(&self, caller: &Caller) -> String {
        let request = Request::post("/api/v0/tx")
            .header(HOST, NODE_HOST)
            .header(AUTHORIZATION, &caller.bearer)
            .body(Body::empty())
            .unwrap();
        let (status, body) = self.send(request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id"].to_string()
    }

    async fn end(&self, caller: &Caller, tx: &str, how: &str) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(if how == "commit" { "POST" } else { "DELETE" })
            .uri(format!("/api/v0/tx/{tx}"))
            .header(HOST, NODE_HOST)
            .header(AUTHORIZATION, &caller.bearer)
            .body(Body::empty())
            .unwrap();
        self.send(request).await
    }

    fn has_ledger(&self) -> bool {
        self.database.get_collection("Ledger").unwrap().is_some()
    }

    fn stop(self) {
        drop(self.router);
        drop(self.database);
        self.pool.shutdown_blocking().unwrap();
    }
}

/// The collection ID [`LEDGER`] gives its collection, on any node.
async fn ledger_id() -> String {
    let scratch = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
    Arc::new(scratch)
        .add_collection(&defra_core::RequestContext::ambient(), LEDGER)
        .await
        .unwrap()
        .remove(0)
        .collection_id
}

/// A Local ACP node where `owner` holds the collection object of [`LEDGER`].
async fn node_with_ledger_owned_by(owner: &Caller) -> (Node, Arc<dyn DocumentACP>, String) {
    let (node, acp) = Node::local().await;
    let id = ledger_id().await;
    acp.register_object(&owner.did, POLICY, RESOURCE, &id)
        .await
        .unwrap();
    (node, acp, id)
}

fn owned_by(owner: &Caller) -> String {
    format!("?owner={}", owner.did)
}

fn not_verified(owner: &Caller) -> String {
    format!(
        "cannot join collection Ledger: no live collection object owned by {} under policy {POLICY}, resource {RESOURCE}",
        owner.did
    )
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn a_join_under_the_owner_answers_the_collection_and_keeps_it_if_missing() {
    let (alice, bob) = (caller(), caller());
    let (node, acp, id) = node_with_ledger_owned_by(&alice).await;

    let (status, body) = node.join(Some(&bob), &owned_by(&alice), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["Name"], "Ledger", "{body}");
    assert_eq!(body[0]["CollectionID"], id.as_str(), "{body}");
    assert!(node.has_ledger());

    // Again without `if-missing`: the collection exists.
    let (status, body) = node.join(Some(&bob), &owned_by(&alice), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "collection already exists. Name: Ledger");

    // With it, the kept collection is verified against the owner and returned.
    let kept = format!("{}&if-missing=true", owned_by(&alice));
    let (status, body) = node.join(Some(&bob), &kept, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["CollectionID"], id.as_str(), "{body}");
    let wrong = format!("{}&if-missing=true", owned_by(&bob));
    let (status, body) = node.join(Some(&bob), &wrong, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], not_verified(&bob).as_str());

    // Nothing was written on the provider.
    let owner = acp.get_doc_owner(POLICY, RESOURCE, &id).await.unwrap();
    assert_eq!(owner.as_ref(), Some(&alice.did));
    let reads = acp
        .check_doc_access(
            &Identity::Authenticated(bob.did.clone()),
            DocumentPermission::Read,
            POLICY,
            RESOURCE,
            &id,
        )
        .await
        .unwrap();
    assert!(!reads, "a join grants the joiner nothing");
    node.stop();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn a_refused_join_answers_400_with_the_requirements_text() {
    let (alice, bob, mallory) = (caller(), caller(), caller());
    let (node, _acp, _id) = node_with_ledger_owned_by(&alice).await;
    let tx = node.begin(&bob).await;

    for tx in [None, Some(tx.as_str())] {
        let cases = [
            (Some(&bob), owned_by(&mallory), not_verified(&mallory)),
            (
                Some(&bob),
                String::new(),
                "joining an existing collection requires the DID of its owner".to_owned(),
            ),
            (
                Some(&bob),
                "?owner=".to_owned(),
                "joining an existing collection requires the DID of its owner".to_owned(),
            ),
            (
                Some(&bob),
                "?owner=*".to_owned(),
                "joining an existing collection requires one owner DID, not a wildcard".to_owned(),
            ),
        ];
        for (who, query, message) in cases {
            let (status, body) = node.join(who, &query, tx).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query} in {tx:?}: {body}");
            assert_eq!(body["error"], message.as_str(), "{query} in {tx:?}");
            assert!(!node.has_ledger(), "{query} in {tx:?}");
        }
    }
    // Nobody asks: the node's identity is never lent to the request.
    let (status, body) = node.join(None, &owned_by(&alice), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "joining an existing collection requires an identity"
    );
    assert!(!node.has_ledger());

    // The refused statements left the transaction usable: it joins, and the
    // collection is there once it commits.
    let (status, body) = node.join(Some(&bob), &owned_by(&alice), Some(&tx)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!node.has_ledger(), "nothing is published before the commit");
    let (status, body) = node.end(&bob, &tx, "commit").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(node.has_ledger());
    node.stop();
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn a_provider_that_does_not_answer_is_503_and_one_that_fails_is_500() {
    let (alice, bob) = (caller(), caller());
    for (failure, expected, text) in [
        (
            Failure::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            "ACP provider unavailable: no answer",
        ),
        (
            Failure::Storage,
            StatusCode::INTERNAL_SERVER_ERROR,
            "the provider's store failed",
        ),
    ] {
        let node = Node::failing(failure).await;
        let (status, body) = node.join(Some(&bob), &owned_by(&alice), None).await;
        assert_eq!(status, expected, "autocommit: {body}");
        assert!(
            body["error"].as_str().unwrap_or_default().contains(text),
            "autocommit: {body}"
        );

        let tx = node.begin(&bob).await;
        let (status, body) = node.join(Some(&bob), &owned_by(&alice), Some(&tx)).await;
        assert_eq!(status, expected, "in a transaction: {body}");
        assert!(
            body["error"].as_str().unwrap_or_default().contains(text),
            "in a transaction: {body}"
        );
        let (status, body) = node.end(&bob, &tx, "discard").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!node.has_ledger());
        node.stop();
    }
}

/// `/api/v0/collections/join` is a static route, as `default`, `versions`,
/// `migrations` and `indexes` are: a collection named `join` is not reached
/// by name there, and its deeper routes still reach it.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn the_join_route_is_static_and_shadows_only_the_bare_name_of_a_collection_named_join() {
    let (node, _acp) = Node::local().await;
    node.database
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type join { title: String }",
        )
        .await
        .unwrap();
    let get = |path: &'static str| {
        node.send(
            Request::get(path)
                .header(HOST, NODE_HOST)
                .body(Body::empty())
                .unwrap(),
        )
    };

    // The bare name is the join endpoint, which takes only POST.
    let (status, body) = get("/api/v0/collections/join").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");
    // A POST there is a join, refused for its missing owner: no document of
    // the collection is created.
    let (status, body) = node.join(None, "", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "joining an existing collection requires the DID of its owner"
    );
    // The routes below the name still reach the collection.
    let (status, body) = get("/api/v0/collections/join/indexes").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::json!([]), "the collection has no index");
    node.stop();
}
