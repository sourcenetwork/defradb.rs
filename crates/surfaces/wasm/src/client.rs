//! DefraClient - the main WASM client interface.
//!
//! Provides a high-level API for browser applications to interact with DefraDB.
//! This wraps the `db` crate's `DB` type with a JavaScript-friendly interface.

mod collection_ops;

use std::sync::Arc;

use wasm_bindgen::prelude::*;

use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use events::Bus;
use query::runner::QueryRunner;
use query::{
    parse_request_with_limits, ParsedOperation, QueryError, QueryLimits, TransactionError,
};
use query::{QueryExecutor, QueryRequest};
use rapidhash::RapidHashMap;
use storage::RegolithStore;

type WasmRunner = QueryRunner;

use crate::bindings::{config_from_js, to_js, ClientConfig, ExecRequestOptions};
use crate::collection_js::collections_to_js;
use crate::document_changes::DocumentChanges;
use crate::error::{Result, WasmError};
use crate::identity::ClientIdentity;

/// DefraDB client for browser applications.
///
/// This client wraps the core `db::DB` type and provides a simplified interface for:
/// - Schema management
/// - GraphQL queries and mutations
/// - Document storage with CRDT support
/// - Merkle proof verification
///
/// # Example (JavaScript)
///
/// ```javascript
/// import init, { DefraClient } from 'defra-wasm';
///
/// await init();
/// const client = await DefraClient.create({ dbName: 'my-db' });
///
/// await client.addCollection(`
///   type User {
///     name: String
///     email: String
///   }
/// `);
///
/// const collections = client.getCollections();
/// console.log(collections);
///
/// await client.close();
/// ```
#[wasm_bindgen]
pub struct DefraClient {
    store: Option<Arc<RegolithStore>>,
    db: Option<Arc<DB>>,
    runner: Option<WasmRunner>,
    pub(crate) event_bus: Arc<events::ChannelBus>,
    pub(crate) identity: Option<ClientIdentity>,
    deferred_drain: futures::future::AbortHandle,
    deferred_drain_done: Option<futures::channel::oneshot::Receiver<()>>,
    vector_sweep: futures::future::AbortHandle,
    vector_sweep_done: Option<futures::channel::oneshot::Receiver<()>>,
    closed: bool,
}

#[wasm_bindgen]
impl DefraClient {
    /// Create a new DefraDB client.
    ///
    /// # Configuration
    ///
    /// Pass a JavaScript object with:
    /// - `dbName`: the OPFS directory the store lives in (optional)
    /// - `privateKey`, `keyType`: a key to author with (optional)
    /// - `requireSyncHandles`: fail instead of falling back to the
    ///   in-memory mirror when OPFS synchronous access handles are refused,
    ///   so a Worker taking over a database can retry (optional)
    ///
    /// # Example
    ///
    /// ```javascript
    /// const client = await DefraClient.create({ dbName: 'defradb' });
    /// ```
    #[wasm_bindgen(js_name = create)]
    pub async fn create(config: JsValue) -> crate::Result<DefraClient> {
        Self::new_impl(config).await
    }

    /// Add a GraphQL schema definition.
    ///
    /// Parses and validates the SDL, then registers the collections.
    ///
    /// # Example
    ///
    /// ```javascript
    /// await client.addCollection(`
    ///   type User {
    ///     name: String
    ///     email: String
    ///   }
    ///
    ///   type Post {
    ///     title: String
    ///     content: String
    ///   }
    /// `);
    /// ```
    #[wasm_bindgen(js_name = addCollection)]
    pub async fn add_collection(&mut self, sdl: &str) -> crate::Result<JsValue> {
        self.add_collection_impl(sdl, schema::IfExists::Refuse)
            .await
    }

    /// [`addCollection`](Self::add_collection), for a page that adds its
    /// schema on every load: a collection that exists with the same
    /// definition is kept and listed as if added, and one that exists with
    /// a different definition rejects.
    #[wasm_bindgen(js_name = addCollectionIfMissing)]
    pub async fn add_collection_if_missing(&mut self, sdl: &str) -> crate::Result<JsValue> {
        self.add_collection_impl(sdl, schema::IfExists::KeepSame)
            .await
    }

    /// Execute a GraphQL request, a query or a mutation, as Go's `execRequest`
    /// does.
    ///
    /// Resolves to `{ gql: { data, errors? } }`. A failed request does not
    /// reject: `data` is `null` and `errors` lists `{ message }` objects.
    /// `opts` takes `variables`, an object of values for the request's
    /// variables, and `txnId`, a transaction from `txnBegin` to run it in; any
    /// other key rejects, since this client has no per-request identity or
    /// operation name to honour.
    ///
    /// # Example
    ///
    /// ```javascript
    /// const { gql } = await client.execRequest(`{
    ///   User {
    ///     name
    ///     email
    ///   }
    /// }`);
    /// ```
    #[wasm_bindgen(js_name = execRequest)]
    pub async fn exec_request(&self, request: &str, opts: JsValue) -> crate::Result<JsValue> {
        self.exec_request_impl(request, opts).await
    }

    /// Begin a transaction and resolve to its ID. Pass the ID as `txnId` to
    /// `execRequest`, then end it with `txnCommit` or `txnDiscard`.
    #[wasm_bindgen(js_name = txnBegin)]
    pub async fn txn_begin(&self, read_only: bool) -> crate::Result<String> {
        self.txn_begin_impl(read_only).await
    }

    /// Make the writes of transaction `id` durable and end it.
    #[wasm_bindgen(js_name = txnCommit)]
    pub async fn txn_commit(&self, id: &str) -> crate::Result<()> {
        self.txn_end_impl(id, true).await
    }

    /// Drop the writes of transaction `id` and end it.
    #[wasm_bindgen(js_name = txnDiscard)]
    pub async fn txn_discard(&self, id: &str) -> crate::Result<()> {
        self.txn_end_impl(id, false).await
    }

    /// Author with a key this client holds, given as hex.
    ///
    /// Every block written afterwards is signed with it, and the key never
    /// leaves the tab: a server merging these blocks derives their owner from
    /// the signature and cannot produce one itself. Returns the DID of the key.
    ///
    /// # Example
    ///
    /// ```javascript
    /// const did = client.setIdentity(privateKeyHex, 'ed25519');
    /// ```
    #[wasm_bindgen(js_name = setIdentity)]
    pub fn set_identity(&mut self, private_key_hex: &str, key_type: &str) -> crate::Result<String> {
        self.ensure_open()?;
        let identity = ClientIdentity::from_private_key(private_key_hex, key_type)?;
        let did = identity.did().to_string();
        self.identity = Some(identity);
        Ok(did)
    }

    /// The DID this client authors as, or `undefined` when it holds no key.
    #[wasm_bindgen]
    pub fn did(&self) -> Option<String> {
        self.identity.as_ref().map(|id| id.did().to_string())
    }

    /// Notifications of documents changing in this client, by a local write
    /// or a merge from a peer. See [`DocumentChanges`].
    #[wasm_bindgen(js_name = documentChanges)]
    pub fn document_changes(&self) -> crate::Result<DocumentChanges> {
        self.ensure_open()?;
        Ok(DocumentChanges::new(
            self.event_bus.subscribe_document_changes(),
        ))
    }

    /// A JWT proving possession of this client's key, for `audience` — the host
    /// of the node's HTTP API it will be sent to, which is what that node checks
    /// it against.
    #[wasm_bindgen(js_name = authToken)]
    pub fn auth_token(&self, audience: Option<String>) -> crate::Result<String> {
        self.ensure_open()?;
        self.identity
            .as_ref()
            .ok_or(WasmError::Identity("client holds no key".into()))?
            .auth_token(audience)
    }

    /// Get the version object for every registered collection.
    ///
    /// This data-only client returns snapshots with Go's
    /// `CollectionVersion` JavaScript shape. Go's `getCollections` instead
    /// returns collection handles with methods.
    #[wasm_bindgen(js_name = getCollections)]
    pub fn get_collections(&self) -> crate::Result<JsValue> {
        self.get_collections_impl()
    }

    /// Persist pending data to OPFS.
    ///
    /// Call this to flush in-memory LevelDB data to the browser's
    /// Origin Private File System. Without calling persist, data only
    /// lives in memory and will be lost if the tab is closed.
    ///
    /// # Example
    ///
    /// ```javascript
    /// // Persist on visibility change (tab going to background)
    /// document.addEventListener('visibilitychange', () => {
    ///     if (document.visibilityState === 'hidden') {
    ///         client.persist();
    ///     }
    /// });
    ///
    /// // Or on a timer
    /// setInterval(() => client.persist(), 10000);
    /// ```
    #[wasm_bindgen]
    pub async fn persist(&self) -> crate::Result<()> {
        self.persist_impl().await
    }

    /// Close the client and release resources.
    ///
    /// After closing, the client cannot be used.
    #[wasm_bindgen]
    pub async fn close(&mut self) -> crate::Result<()> {
        self.close_impl().await
    }
}

// Internal implementation methods
impl DefraClient {
    // The LevelDB-backed database and its mutator are not `Send`, since wasm
    // drops those bounds for the single-threaded browser runtime. Sharing them
    // by `Arc` is what the query runner expects, and there are no threads to
    // send them across.
    #[allow(clippy::arc_with_non_send_sync)]
    async fn new_impl(config: JsValue) -> Result<Self> {
        let config: ClientConfig = if config.is_undefined() || config.is_null() {
            ClientConfig::default()
        } else {
            config_from_js(config)?
        };

        // The page's thread is the pool's one worker, driven by the event
        // loop; it polls the store's I/O queue between its tasks.
        let pool = edge::page_pool(storage::with_worker_io(workers::Config::default()))
            .map_err(WasmError::WorkerStart)?;

        // A regolith store on the origin-private filesystem, which is the
        // only filesystem this target has.
        let db_name = config.db_name.as_deref().unwrap_or("defradb");
        let store = Arc::new(
            RegolithStore::open_opfs_with(db_name, config.require_sync_handles)
                .await
                .map_err(|e| WasmError::Storage(format!("Failed to open store: {}", e)))?,
        );

        // Create the database
        let event_bus = Arc::new(events::ChannelBus::new());
        let mut db = DB::from_arc_with_options(
            Arc::clone(&store),
            db::DbOptions::default().with_pool(pool.clone()),
        )
        .map_err(|e| WasmError::Storage(format!("Failed to create database: {}", e)))?;
        db.set_event_bus(event_bus.clone());

        // Load existing collections from storage
        db.load_collections()
            .await
            .map_err(|e| WasmError::Storage(format!("Failed to load collections: {}", e)))?;

        let db = Arc::new(db);
        let (deferred_drain, registration) = futures::future::AbortHandle::new_pair();
        let (drain_done, drain_finished) = futures::channel::oneshot::channel();
        wasm_bindgen_futures::spawn_local({
            let drain = DB::run_owed_work(Arc::downgrade(&db), |every| {
                gloo_timers::future::TimeoutFuture::new(
                    u32::try_from(every.as_millis()).unwrap_or(u32::MAX),
                )
            });
            async move {
                let _ = futures::future::Abortable::new(drain, registration).await;
                let _ = drain_done.send(());
            }
        });
        // The vector index sweep runs on the same page worker as everything
        // else, in bounded slices that yield, so a rebuild never monopolises
        // the page.
        let (vector_sweep, sweep_registration) = futures::future::AbortHandle::new_pair();
        let (sweep_done, sweep_finished) = futures::channel::oneshot::channel();
        wasm_bindgen_futures::spawn_local({
            let sweep = DB::run_vector_rebuild_sweep(Arc::downgrade(&db), |after| {
                gloo_timers::future::TimeoutFuture::new(
                    u32::try_from(after.as_millis()).unwrap_or(u32::MAX),
                )
            });
            async move {
                let _ = futures::future::Abortable::new(sweep, sweep_registration).await;
                let _ = sweep_done.send(());
            }
        });
        let document_acp: Arc<dyn acp::DocumentACP> =
            Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
                acp::PersistentZanzibarStore::from_store(Arc::clone(db.store())),
            )));
        let runner = build_runner(&db, &document_acp);

        let identity = match (config.private_key.as_deref(), config.key_type.as_deref()) {
            (Some(private_key), key_type) => Some(ClientIdentity::from_private_key(
                private_key,
                key_type.unwrap_or("ed25519"),
            )?),
            (None, _) => None,
        };

        Ok(Self {
            store: Some(store),
            db: Some(db),
            runner: Some(runner),
            event_bus,
            identity,
            deferred_drain,
            deferred_drain_done: Some(drain_finished),
            vector_sweep,
            vector_sweep_done: Some(sweep_finished),
            closed: false,
        })
    }

    /// Who document ACP sees as the caller: the identity this client authors as.
    fn caller(&self) -> Option<identity::Did> {
        self.identity
            .as_ref()
            .and_then(|identity| identity::Did::new(identity.did()).ok())
    }

    pub(crate) fn ensure_open(&self) -> Result<&Arc<DB>> {
        if self.closed {
            return Err(WasmError::Closed);
        }
        self.db.as_ref().ok_or(WasmError::NotInitialized)
    }

    async fn persist_impl(&self) -> Result<()> {
        let _ = self.ensure_open()?;
        let store = self.store.as_ref().ok_or(WasmError::NotInitialized)?;
        store
            .persist()
            .await
            .map_err(|e| WasmError::Storage(format!("Persist failed: {}", e)))?;
        Ok(())
    }

    async fn add_collection_impl(
        &mut self,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> Result<JsValue> {
        let db = self.ensure_open()?;

        let added = db
            .add_collection_with(&defra_core::RequestContext::default(), sdl, if_exists)
            .await
            .map_err(|source| WasmError::Schema(Box::new(source)))?
            .into_iter()
            .map(|collection| collection.name)
            .collect::<Vec<_>>();

        // Persist to OPFS so schema definitions survive page refresh
        self.persist_impl().await?;

        to_js(&serde_json::json!({
            "collectionsAdded": added,
        }))
    }

    /// The context the transactions of this client run in: the identity it
    /// authors as owns them.
    fn txn_context(&self) -> defra_core::RequestContext {
        defra_core::RequestContext::default().with_identity(
            self.identity
                .as_ref()
                .map(|identity| identity.did().to_owned()),
        )
    }

    fn runner(&self) -> Result<&WasmRunner> {
        self.runner.as_ref().ok_or(WasmError::NotInitialized)
    }

    async fn txn_begin_impl(&self, read_only: bool) -> Result<String> {
        self.ensure_open()?;
        let handle = self
            .runner()?
            .begin_txn_as(&self.txn_context(), read_only)
            .await
            .map_err(|e| WasmError::Query(e.to_string()))?;
        Ok(handle.to_string())
    }

    async fn txn_end_impl(&self, id: &str, commit: bool) -> Result<()> {
        self.ensure_open()?;
        let handle: query::TransactionHandle = id
            .parse()
            .map_err(|e: TransactionError| WasmError::Query(e.to_string()))?;
        let context = self.txn_context();
        let runner = self.runner()?;
        let ended = if commit {
            runner.commit_txn_as(&context, &handle).await
        } else {
            runner.discard_txn_as(&context, &handle).await
        };
        ended.map_err(|e| WasmError::Query(e.to_string()))?;
        if commit {
            self.persist_impl().await?;
        }
        Ok(())
    }

    async fn run_in_txn(
        &self,
        id: &str,
        request: &str,
        variables: Option<&RapidHashMap<String, serde_json::Value>>,
    ) -> std::result::Result<serde_json::Value, QueryError> {
        let handle: query::TransactionHandle = id
            .parse()
            .map_err(|e: TransactionError| QueryError::execution(e.to_string()))?;
        let runner = self
            .runner
            .as_ref()
            .ok_or_else(|| QueryError::execution("client is not initialized"))?;
        let context = self
            .txn_context()
            .with_signing(self.identity.as_ref().map(ClientIdentity::signing_config));
        let mut query = query::QueryRequest::new(request)
            .with_context(context)
            .with_identity(self.caller());
        if let Some(variables) = variables {
            query = query.with_variables(serde_json::to_value(variables).unwrap_or_default());
        }
        let response = runner.execute_in_txn(query, &handle).await;
        match response.errors.first() {
            Some(error) => Err(QueryError::execution(error.message.clone())),
            None => Ok(response.data.unwrap_or_default()),
        }
    }

    async fn exec_request_impl(&self, request: &str, opts: JsValue) -> Result<JsValue> {
        self.ensure_open()?;
        let opts = ExecRequestOptions::from_js(opts)?;
        let outcome = match opts.txn_id.as_deref() {
            Some(id) => self.run_in_txn(id, request, opts.variables.as_ref()).await,
            None => self.run_request(request, opts.variables.as_ref()).await,
        };
        let response = match outcome {
            Ok(data) => serde_json::json!({ "gql": { "data": data } }),
            Err(e) => serde_json::json!({
                "gql": { "data": null, "errors": [{ "message": e.to_string() }] },
            }),
        };
        to_js(&response)
    }

    async fn run_request(
        &self,
        request: &str,
        variables: Option<&RapidHashMap<String, serde_json::Value>>,
    ) -> std::result::Result<serde_json::Value, QueryError> {
        if request.trim().is_empty() {
            return Err(QueryError::execution("Empty request string"));
        }
        let runner = self
            .runner
            .as_ref()
            .ok_or_else(|| QueryError::execution("client is not initialized"))?;
        let operation =
            parse_request_with_limits(request, variables, None, QueryLimits::default())?;
        let write = matches!(&operation, ParsedOperation::Mutation { .. })
            || matches!(&operation, ParsedOperation::Export(plan) if plan.is_mutation());
        if write {
            // Local writes are signed with the client's key; blocks
            // arriving from peers never are.
            let context = defra_core::RequestContext::default()
                .with_signing(self.identity.as_ref().map(ClientIdentity::signing_config));
            runner
                .for_request(context)
                .execute_mutation_with_identity_and_vars(request, self.caller(), variables)
                .await
        } else {
            let mut request = QueryRequest::new(request).with_identity(self.caller());
            request.variables = variables.map(|variables| {
                serde_json::Value::Object(
                    variables
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect(),
                )
            });
            let response = runner.execute(request).await;
            if let Some(error) = response.errors.into_iter().next() {
                return Err(QueryError::execution(error.message));
            }
            Ok(response.data.unwrap_or(serde_json::Value::Null))
        }
    }

    fn get_collections_impl(&self) -> Result<JsValue> {
        let db = self.ensure_open()?;

        // Get collection names from the database
        let names = db
            .list_collections()
            .map_err(|e| WasmError::Storage(format!("Failed to list collections: {}", e)))?;

        let mut collections = Vec::new();
        for name in names {
            if let Some(col) = db.get_collection(&name).map_err(|e| {
                WasmError::Storage(format!("Failed to get collection '{}': {}", name, e))
            })? {
                collections.push(col);
            }
        }

        collections_to_js(collections.iter().map(|col| col.schema()))
    }

    async fn close_impl(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }

        self.event_bus.close();

        // Drop runner first — it holds Arc<DB> refs via fetcher, mutator, and provider
        self.runner = None;
        self.deferred_drain.abort();
        // A sweep that outlived its database would rebuild against a closed
        // store.
        self.vector_sweep.abort();
        // Each task holds the database while it is suspended, and aborting
        // only asks it to stop. Wait for both to drop their references before
        // taking the database apart.
        if let Some(done) = self.deferred_drain_done.take() {
            let _ = done.await;
        }
        if let Some(done) = self.vector_sweep_done.take() {
            let _ = done.await;
        }

        let store = self.store.take();
        if let Some(db) = self.db.take() {
            match Arc::try_unwrap(db) {
                Ok(db) => {
                    db.close().await.map_err(|e| {
                        WasmError::Storage(format!("Failed to close database: {}", e))
                    })?;
                }
                Err(arc) => {
                    // Other references exist — persist to avoid data loss, then drop our ref
                    web_sys::console::warn_1(
                        &format!(
                            "Cannot close DB exclusively ({} refs), persisting before release",
                            Arc::strong_count(&arc)
                        )
                        .into(),
                    );
                    if let Some(store) = store {
                        store.persist().await.map_err(|e| {
                            WasmError::Storage(format!("Persist failed during close: {}", e))
                        })?;
                    }
                }
            }
        }

        // The page's pool is not this client's to stop: every client on the
        // page shares its one worker, which lives as long as the page.
        self.closed = true;
        Ok(())
    }
}

// Nothing here is Send on wasm32, and nothing needs to be.
#[allow(clippy::arc_with_non_send_sync)]
fn build_runner(db: &Arc<DB>, document_acp: &Arc<dyn acp::DocumentACP>) -> WasmRunner {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(db))))
    .with_collection_truncator(db::DbCollectionTruncator::new_arc(Arc::clone(db)))
    .with_acp(Arc::clone(document_acp))
}

/// Test shorthand over `execRequest`: the response with its `gql` layer
/// peeled off, and a failed request as `Err`.
#[cfg(test)]
impl DefraClient {
    pub(crate) async fn query(&self, request: &str) -> std::result::Result<JsValue, JsValue> {
        let response: serde_json::Value =
            crate::bindings::from_js(self.exec_request(request, JsValue::UNDEFINED).await?)
                .map_err(JsValue::from)?;
        let gql = &response["gql"];
        match gql["errors"][0]["message"].as_str() {
            Some(message) => Err(JsValue::from_str(message)),
            None => to_js(&serde_json::json!({ "data": gql["data"], "errors": [] }))
                .map_err(JsValue::from),
        }
    }

    pub(crate) async fn mutate(&self, request: &str) -> std::result::Result<JsValue, JsValue> {
        self.query(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::from_js;
    use crypto::keys::{Key as _, PrivateKey as _};
    use wasm_bindgen_test::*;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    #[mantra_macros::req_test("defra.wasm.schema_introspection")]
    async fn browser_fragment_schema_metadata_is_preserved() {
        let mut client = DefraClient::create(test_config("fragment_schema_metadata"))
            .await
            .unwrap();
        client
            .add_collection("type User { name: String }")
            .await
            .unwrap();
        for condition in ["Ordering", "UserFilterArg", "UserField"] {
            let error = client
                .query(&format!(
                    "{{ __typename ... on {condition} {{ __typename }} }}"
                ))
                .await
                .unwrap_err()
                .as_string()
                .unwrap();
            assert!(
                error.contains(&format!(
                    "Fragment cannot condition non composite type \"{condition}\""
                )),
                "{error}"
            );
        }
        for condition in ["User", "Mutation"] {
            let response = client.runner.as_ref().unwrap().execute(query::QueryRequest::new(format!(
                "query A {{ __typename }} query B {{ __type(name: \"User\") {{ ... on {condition} {{ __typename }} }} }}"
            )).with_operation_name("A")).await;
            assert_eq!(response.errors.len(), 1, "{response:?}");
            assert!(
                response.errors[0]
                    .message
                    .contains(&format!("can never be of type \"{condition}\"")),
                "{response:?}"
            );
        }
        client.close().await.unwrap();
    }

    /// Create a client with a unique db name to isolate tests from OPFS state.
    fn test_config(name: &str) -> JsValue {
        serde_wasm_bindgen::to_value(&ClientConfig {
            db_name: Some(name.to_string()),
            ..Default::default()
        })
        .unwrap()
    }

    /// A client that authors with a key of its own, and that key's hex.
    async fn client_with_identity(name: &str) -> (DefraClient, String) {
        let private_key = crypto::generate_ed25519().unwrap();
        let private_key_hex = private_key.to_hex_string();
        let config = serde_wasm_bindgen::to_value(&ClientConfig {
            db_name: Some(name.to_string()),
            private_key: Some(private_key_hex.clone()),
            key_type: Some("ed25519".into()),
            ..Default::default()
        })
        .unwrap();
        let client = DefraClient::create(config).await.unwrap();
        (client, private_key_hex)
    }

    /// The signer identity of every signed block this client holds, grouped
    /// by document: Go's `PublicKey().String()`, the hex-encoded public key.
    async fn signing_keys_by_document(client: &DefraClient) -> Vec<Vec<String>> {
        let result = client
            .query("query { _commits { docID signature { identity } } }")
            .await
            .unwrap();
        let result: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        let mut by_document: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for commit in result["data"]["_commits"].as_array().unwrap() {
            let keys = by_document
                .entry(commit["docID"].as_str().unwrap().to_string())
                .or_default();
            if let Some(identity) = commit["signature"]["identity"].as_str() {
                keys.push(identity.to_string());
            }
        }
        by_document.into_values().collect()
    }

    /// The same, for a client holding exactly one document.
    async fn signing_keys(client: &DefraClient) -> Vec<String> {
        signing_keys_by_document(client).await.remove(0)
    }

    async fn create_one_document(client: &mut DefraClient) {
        client
            .add_collection("type User { name: String }")
            .await
            .unwrap();
        client
            .mutate(r#"mutation { create_User(input: {name: "Alice"}) { _docID } }"#)
            .await
            .unwrap();
    }

    #[wasm_bindgen_test]
    async fn an_empty_transaction_id_is_an_error_not_a_trap() {
        let client = DefraClient::create(test_config("txn_empty_id"))
            .await
            .unwrap();
        assert!(client.txn_commit("").await.is_err());
        assert!(client.txn_discard("").await.is_err());
    }

    #[wasm_bindgen_test]
    async fn a_client_signs_what_it_authors_with_its_own_key() {
        let (mut client, private_key_hex) = client_with_identity("signing_authored").await;
        let public_key_hex =
            crypto::private_key_from_string(crypto::KeyType::Ed25519, &private_key_hex)
                .unwrap()
                .public_key()
                .to_hex_string();

        create_one_document(&mut client).await;

        let keys = signing_keys(&client).await;
        assert!(!keys.is_empty(), "the document must carry a signature");
        assert!(
            keys.iter().all(|key| *key == public_key_hex),
            "every signature must be made with this client's key"
        );
        client.close().await.unwrap();
    }

    /// The node signs for a caller whose key it holds; a client that holds its
    /// own signs for itself, and `did()` names who that is.
    #[wasm_bindgen_test]
    async fn a_client_reports_the_did_it_authors_as() {
        let (mut client, _) = client_with_identity("signing_did").await;
        let did = client.did().expect("a client with a key has a DID");
        assert!(did.starts_with("did:key:"), "unexpected DID: {did}");
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn without_a_key_a_client_authors_unsigned_blocks() {
        let mut client = DefraClient::create(test_config("signing_none"))
            .await
            .unwrap();
        assert!(client.did().is_none());

        create_one_document(&mut client).await;

        assert!(
            signing_keys(&client).await.is_empty(),
            "a client with no key must not sign"
        );
        client.close().await.unwrap();
    }

    /// The token has to name the same DID the blocks are signed with, or a
    /// node's HTTP API would see a different caller than the one that authored.
    #[wasm_bindgen_test]
    async fn a_minted_token_names_the_same_did_the_blocks_carry() {
        let (mut client, _) = client_with_identity("signing_token").await;
        let token = client.auth_token(Some("example.test:9181".into())).unwrap();

        let caller = identity::auth::verify_bearer(&token, &["example.test:9181"]).unwrap();
        assert_eq!(
            caller.did.to_string(),
            client.did().unwrap(),
            "the token and the blocks must name one identity"
        );
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn a_client_without_a_key_cannot_mint_a_token() {
        let client = DefraClient::create(test_config("signing_no_token"))
            .await
            .unwrap();
        assert!(client.auth_token(None).is_err());
    }

    /// `mutate` takes `&self`, so a page can start a second one before the
    /// first resolves. Each carries the signing config in its own request
    /// context, with no lock between them; this pins the outcome.
    #[wasm_bindgen_test]
    async fn concurrent_mutations_are_each_signed() {
        let (mut client, _) = client_with_identity("signing_concurrent").await;
        client
            .add_collection("type User { name: String }")
            .await
            .unwrap();

        let (first, second) = futures::join!(
            client.mutate(r#"mutation { create_User(input: {name: "Alice"}) { _docID } }"#),
            client.mutate(r#"mutation { create_User(input: {name: "Bob"}) { _docID } }"#),
        );
        first.unwrap();
        second.unwrap();

        let by_document = signing_keys_by_document(&client).await;
        assert_eq!(by_document.len(), 2, "both documents must exist");
        assert!(
            by_document.iter().all(|keys| !keys.is_empty()),
            "an interleaved mutation must not lose its signature"
        );
        client.close().await.unwrap();
    }

    /// Two clients on one page sign with their own keys, even when their
    /// mutations run at once on the page's one thread: each request carries
    /// its client's key, where a key shared through the thread would let one
    /// mutation sign with the other's, or with none.
    #[wasm_bindgen_test]
    async fn mutations_of_two_clients_at_once_each_sign_with_their_own_key() {
        let (mut first, first_key) = client_with_identity("signing_two_first").await;
        let (mut second, second_key) = client_with_identity("signing_two_second").await;
        for client in [&mut first, &mut second] {
            client
                .add_collection("type User { name: String }")
                .await
                .unwrap();
        }

        let (alice, bob) = futures::join!(
            first.mutate(r#"mutation { create_User(input: {name: "Alice"}) { _docID } }"#),
            second.mutate(r#"mutation { create_User(input: {name: "Bob"}) { _docID } }"#),
        );
        alice.unwrap();
        bob.unwrap();

        for (client, private_key_hex) in [(&first, first_key), (&second, second_key)] {
            let public_key_hex =
                crypto::private_key_from_string(crypto::KeyType::Ed25519, &private_key_hex)
                    .unwrap()
                    .public_key()
                    .to_hex_string();
            let keys = signing_keys(client).await;
            assert!(!keys.is_empty(), "every document must carry a signature");
            assert!(
                keys.iter().all(|key| *key == public_key_hex),
                "each client signs with its own key"
            );
        }
        first.close().await.unwrap();
        second.close().await.unwrap();
    }

    /// A browser generating its key with WebCrypto exports a JWK whose `d` is
    /// the 32-byte seed, so that is what a caller has in hand. It names the
    /// same identity as the 64-byte form this codebase stores.
    #[wasm_bindgen_test]
    async fn an_ed25519_seed_names_the_same_identity_as_the_full_key() {
        let private_key = crypto::generate_ed25519().unwrap();
        let full = private_key.raw().to_vec();
        assert_eq!(full.len(), 64, "the stored form is seed || public key");
        let seed = &full[..32];

        let mut client = DefraClient::create(test_config("signing_seed"))
            .await
            .unwrap();
        let from_seed = client.set_identity(&hex::encode(seed), "ed25519").unwrap();
        let from_full = client.set_identity(&hex::encode(&full), "ed25519").unwrap();
        assert_eq!(from_seed, from_full);

        // And it signs: the seed is a whole key here, not just an identifier.
        client
            .add_collection("type User { name: String }")
            .await
            .unwrap();
        client.set_identity(&hex::encode(seed), "ed25519").unwrap();
        client
            .mutate(r#"mutation { create_User(input: {name: "Alice"}) { _docID } }"#)
            .await
            .unwrap();
        let expected = private_key.public_key().to_hex_string();
        let keys = signing_keys(&client).await;
        assert!(!keys.is_empty() && keys.iter().all(|key| *key == expected));
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn a_key_of_the_wrong_length_is_still_refused() {
        let mut client = DefraClient::create(test_config("signing_short"))
            .await
            .unwrap();
        assert!(client
            .set_identity(&hex::encode([7u8; 16]), "ed25519")
            .is_err());
        client.close().await.unwrap();
    }

    /// Better to refuse the key than to mint a token with it and fail every
    /// write: block signing needs a remote signer for secp256r1.
    #[wasm_bindgen_test]
    async fn a_key_that_cannot_sign_in_a_browser_is_refused() {
        let mut client = DefraClient::create(test_config("signing_r1"))
            .await
            .unwrap();
        let private_key = crypto::generate_secp256r1().unwrap();
        assert!(client
            .set_identity(&private_key.to_hex_string(), "secp256r1")
            .is_err());
        client.close().await.unwrap();
    }

    /// A closed client holds no database, so changing what it would author or
    /// minting a credential for it is a mistake worth reporting.
    #[wasm_bindgen_test]
    async fn a_closed_client_refuses_identity_and_token_operations() {
        let (mut client, private_key_hex) = client_with_identity("signing_closed").await;
        client.close().await.unwrap();

        assert!(client.set_identity(&private_key_hex, "ed25519").is_err());
        assert!(client.auth_token(None).is_err());
        // Reading back who it was is still fine.
        assert!(client.did().is_some());
    }

    #[wasm_bindgen_test]
    async fn test_client_creation() {
        let client = DefraClient::create(test_config("test_creation"))
            .await
            .unwrap();
        assert!(!client.closed);
    }

    #[wasm_bindgen_test]
    async fn a_snake_case_config_key_is_rejected() {
        let config = js_sys::JSON::parse(r#"{"db_name":"test_snake_case"}"#).unwrap();
        assert!(DefraClient::create(config).await.is_err());
    }

    /// Tests run on the page's main thread, where browsers refuse synchronous
    /// access handles. Requiring them must fail the open rather than mount
    /// the mirror, and must leave nothing held that stops the same database
    /// opening without the requirement.
    #[wasm_bindgen_test]
    async fn a_client_that_requires_sync_handles_is_refused_off_a_worker() {
        let required = serde_wasm_bindgen::to_value(&ClientConfig {
            db_name: Some("test_require_sync_handles".to_string()),
            require_sync_handles: true,
            ..Default::default()
        })
        .unwrap();
        let refused = match DefraClient::create(required).await {
            Ok(_) => panic!("a client requiring sync handles opened off a worker"),
            Err(error) => JsValue::from(error).as_string().unwrap_or_default(),
        };
        assert!(
            refused.contains("sync access handles"),
            "the refusal should name the requirement: {refused}"
        );

        let client = DefraClient::create(test_config("test_require_sync_handles"))
            .await
            .unwrap();
        assert!(!client.closed);
    }

    /// A write names its document in the next batch, marked local, and closing
    /// the client ends the stream with null rather than leaving it pending.
    #[wasm_bindgen_test]
    async fn a_local_write_arrives_as_a_document_change() {
        let mut client = DefraClient::create(test_config("test_document_changes"))
            .await
            .unwrap();
        client
            .add_collection("type Note { text: String }")
            .await
            .unwrap();
        let mut changes = client.document_changes().unwrap();

        let created = client
            .mutate(r#"mutation { add_Note(input: {text: "hello"}) { _docID } }"#)
            .await
            .unwrap();
        let created: serde_json::Value = serde_wasm_bindgen::from_value(created).unwrap();
        let added = &created["data"]["add_Note"];
        let doc_id = added[0]["_docID"]
            .as_str()
            .or_else(|| added["_docID"].as_str())
            .unwrap_or_else(|| panic!("no _docID in {created}"))
            .to_string();

        let batch: serde_json::Value =
            serde_wasm_bindgen::from_value(changes.next_batch().await.unwrap()).unwrap();
        let change = batch["changes"]
            .as_array()
            .and_then(|all| all.iter().find(|change| change["docId"] == doc_id.as_str()))
            .unwrap_or_else(|| panic!("{doc_id} is not in {batch}"));
        assert_eq!(change["local"], true, "a write here is local: {batch}");

        client.close().await.unwrap();
        assert!(
            changes.next_batch().await.unwrap().is_null(),
            "a closed client ends its change stream"
        );
    }

    #[wasm_bindgen_test]
    async fn test_close_is_idempotent() {
        let mut client = DefraClient::create(test_config("test_close_idem"))
            .await
            .unwrap();
        client.close().await.unwrap();
        assert!(client.closed);
        client.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    async fn test_query_after_close_fails() {
        let mut client = DefraClient::create(test_config("test_query_closed"))
            .await
            .unwrap();
        client.close().await.unwrap();
        let result = client.query("{ User { name } }").await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_persist_after_close_fails() {
        let mut client = DefraClient::create(test_config("test_persist_closed"))
            .await
            .unwrap();
        client.close().await.unwrap();
        let result = client.persist().await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_mutate_no_schema_fails() {
        let client = DefraClient::create(test_config("test_mutate_no_schema"))
            .await
            .unwrap();
        let result = client
            .mutate(r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#)
            .await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_empty_mutation_fails() {
        let client = DefraClient::create(test_config("test_empty_mut"))
            .await
            .unwrap();
        let result = client.mutate("").await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_mutate_after_close_fails() {
        let mut client = DefraClient::create(test_config("test_mut_closed"))
            .await
            .unwrap();
        client.close().await.unwrap();
        let result = client
            .mutate(r#"mutation { add_User(input: {name: "Alice"}) { _docID } }"#)
            .await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_empty_query_fails() {
        let client = DefraClient::create(test_config("test_empty_q"))
            .await
            .unwrap();
        let result = client.query("").await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_empty_query_whitespace_fails() {
        let client = DefraClient::create(test_config("test_ws_q")).await.unwrap();
        let result = client.query("   ").await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_fresh_db_has_no_user_collections() {
        let client = DefraClient::create(test_config("test_fresh_db"))
            .await
            .unwrap();
        let result = client.get_collections().unwrap();
        let collections: Vec<serde_json::Value> = serde_wasm_bindgen::from_value(result).unwrap();
        // A fresh DB should have no user-defined collections (may have system ones)
        let user_types: Vec<_> = collections
            .iter()
            .filter(|c| !c["Name"].as_str().unwrap().starts_with('_'))
            .collect();
        assert!(
            user_types.is_empty(),
            "Fresh DB should have no user collections, found: {:?}",
            user_types.iter().map(|c| &c["Name"]).collect::<Vec<_>>()
        );
    }

    #[wasm_bindgen_test]
    async fn test_add_collection_and_get_collections() {
        let mut client = DefraClient::create(test_config("test_add_collection"))
            .await
            .unwrap();

        let sdl = "type User { name: String, email: String }";
        client.add_collection(sdl).await.unwrap();

        let result = client.get_collections().unwrap();
        let collections: Vec<serde_json::Value> = serde_wasm_bindgen::from_value(result).unwrap();
        let user_col = collections.iter().find(|c| c["Name"] == "User");
        assert!(user_col.is_some(), "User collection should exist");
        assert!(user_col.unwrap()["Fields"].as_array().unwrap().len() >= 2);
    }

    #[mantra_macros::req_test("defra.wasm.collection_objects")]
    #[wasm_bindgen_test]
    async fn test_get_collections_returns_gos_js_collection_objects() {
        let mut client = DefraClient::create(test_config("test_go_collection_objects"))
            .await
            .unwrap();
        client
            .add_collection(
                "type User {
                    name: String
                    points: Int @crdt(type: pcounter)
                    high: Int @default(value: 9007199254740993)
                    low: Int @default(value: -9007199254740993)
                }",
            )
            .await
            .unwrap();

        let result = client.get_collections().unwrap();
        let user = js_sys::Array::from(&result)
            .iter()
            .find(|c| {
                js_sys::Reflect::get(c, &"Name".into())
                    .unwrap()
                    .as_string()
                    .as_deref()
                    == Some("User")
            })
            .unwrap();
        let keys: Vec<String> = js_sys::Object::keys(&user.clone().into())
            .iter()
            .map(|key| key.as_string().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "Name",
                "VersionID",
                "CollectionID",
                "CollectionSet",
                "Query",
                "PreviousVersion",
                "Fields",
                "Indexes",
                "EncryptedIndexes",
                "Policy",
                "IsActive",
                "ViewStorage",
                "ViewHeadMerge",
                "ViewSourceRetention",
                "IsBranchable",
                "IsEmbeddedOnly",
                "IsPlaceholder",
                "VectorEmbeddings",
            ]
        );
        assert!(js_sys::Reflect::get(&user, &"Policy".into())
            .unwrap()
            .is_null());

        let fields = js_sys::Reflect::get(&user, &"Fields".into()).unwrap();
        let fields = js_sys::Array::from(&fields);
        for (name, expected) in [
            ("high", 9_007_199_254_740_992.0),
            ("low", -9_007_199_254_740_992.0),
        ] {
            let field = fields
                .iter()
                .find(|field| {
                    js_sys::Reflect::get(field, &"Name".into())
                        .unwrap()
                        .as_string()
                        .as_deref()
                        == Some(name)
                })
                .unwrap();
            let value = js_sys::Reflect::get(&field, &"DefaultValue".into()).unwrap();
            assert_eq!(value.as_f64(), Some(expected));
        }

        let user: serde_json::Value = serde_wasm_bindgen::from_value(user).unwrap();
        let points = user["Fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["Name"] == "points")
            .unwrap();
        assert_eq!(points["Kind"], 4);
        assert_eq!(points["Typ"], 5);
    }

    #[wasm_bindgen_test]
    async fn test_add_collection_invalid_sdl_fails() {
        let mut client = DefraClient::create(test_config("test_bad_sdl"))
            .await
            .unwrap();
        let result = client.add_collection("not valid graphql {{{{").await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_add_collection_rejects_invalid_self_relation_primaries() {
        let mut client = DefraClient::create(test_config("test_invalid_self_relations"))
            .await
            .unwrap();

        for sdl in [
            r#"
                type ZeroPrimary {
                    boss: ZeroPrimary @relation(name: "boss_minion")
                    minion: ZeroPrimary @relation(name: "boss_minion")
                }
            "#,
            r#"
                type BothPrimary {
                    boss: BothPrimary @primary @relation(name: "boss_minion")
                    minion: BothPrimary @primary @relation(name: "boss_minion")
                }
            "#,
        ] {
            let error = client.add_collection(sdl).await.unwrap_err();
            assert!(JsValue::from(error)
                .as_string()
                .unwrap()
                .contains("relation name is not unique within collection"));
        }

        let collections: Vec<serde_json::Value> =
            serde_wasm_bindgen::from_value(client.get_collections().unwrap()).unwrap();
        assert!(collections
            .iter()
            .all(|collection| collection["Name"] != "ZeroPrimary"
                && collection["Name"] != "BothPrimary"));
    }

    #[wasm_bindgen_test]
    async fn test_add_duplicate_schema_fails() {
        let mut client = DefraClient::create(test_config("test_dup_schema"))
            .await
            .unwrap();

        let sdl = "type Item { name: String }";
        client.add_collection(sdl).await.unwrap();
        let result = client.add_collection(sdl).await;
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    async fn test_add_multiple_schemas() {
        let mut client = DefraClient::create(test_config("test_multi_schema"))
            .await
            .unwrap();

        client
            .add_collection("type Book { title: String }")
            .await
            .unwrap();
        client
            .add_collection("type Author { name: String }")
            .await
            .unwrap();

        let result = client.get_collections().unwrap();
        let collections: Vec<serde_json::Value> = serde_wasm_bindgen::from_value(result).unwrap();
        let names: Vec<&str> = collections
            .iter()
            .map(|c| c["Name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Book"), "Book collection should exist");
        assert!(names.contains(&"Author"), "Author collection should exist");
    }

    #[wasm_bindgen_test]
    async fn test_query_empty_collection() {
        let mut client = DefraClient::create(test_config("test_query_empty"))
            .await
            .unwrap();

        client
            .add_collection("type Product { name: String, price: Int }")
            .await
            .unwrap();

        let result = client.query("{ Product { name price } }").await.unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        assert!(response.get("data").is_some());
    }

    #[wasm_bindgen_test]
    async fn test_persist_succeeds() {
        let mut client = DefraClient::create(test_config("test_persist_ok"))
            .await
            .unwrap();

        client
            .add_collection("type Note { text: String }")
            .await
            .unwrap();

        client.persist().await.unwrap();
    }

    // --- Mutation integration tests ---

    #[wasm_bindgen_test]
    async fn test_create_and_query_document() {
        let mut client = DefraClient::create(test_config("test_create_query"))
            .await
            .unwrap();
        client
            .add_collection("type User { name: String, age: Int }")
            .await
            .unwrap();

        let result = client
            .mutate(r#"mutation { add_User(input: {name: "Alice", age: 30}) { _docID name age } }"#)
            .await
            .unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        assert!(
            response.get("data").is_some(),
            "Mutation should return data"
        );

        let result = client.query("{ User { name age } }").await.unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        let data_str = response["data"].to_string();
        assert!(
            data_str.contains("Alice"),
            "Query should find Alice, got: {}",
            data_str
        );
        assert!(
            data_str.contains("30"),
            "Query should find age 30, got: {}",
            data_str
        );
    }

    #[wasm_bindgen_test]
    async fn test_create_multiple_documents() {
        let mut client = DefraClient::create(test_config("test_create_multi"))
            .await
            .unwrap();
        client
            .add_collection("type Person { name: String }")
            .await
            .unwrap();

        client
            .mutate(r#"mutation { add_Person(input: {name: "Bob"}) { _docID } }"#)
            .await
            .unwrap();
        client
            .mutate(r#"mutation { add_Person(input: {name: "Carol"}) { _docID } }"#)
            .await
            .unwrap();

        let result = client.query("{ Person { name } }").await.unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        let data_str = response["data"].to_string();
        assert!(
            data_str.contains("Bob"),
            "Should find Bob, got: {}",
            data_str
        );
        assert!(
            data_str.contains("Carol"),
            "Should find Carol, got: {}",
            data_str
        );
    }

    #[wasm_bindgen_test]
    async fn test_create_returns_doc_id() {
        let mut client = DefraClient::create(test_config("test_create_docid"))
            .await
            .unwrap();
        client
            .add_collection("type Widget { label: String }")
            .await
            .unwrap();

        let result = client
            .mutate(r#"mutation { add_Widget(input: {label: "test"}) { _docID } }"#)
            .await
            .unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        let data_str = response["data"].to_string();
        assert!(
            data_str.contains("_docID"),
            "Mutation result should include _docID, got: {}",
            data_str
        );
    }

    #[wasm_bindgen_test]
    async fn test_create_persist_reopen_query() {
        // Create a doc, persist, close, reopen, and verify data survives
        let db_name = "test_create_persist_reopen";

        {
            let mut client = DefraClient::create(test_config(db_name)).await.unwrap();
            client
                .add_collection("type Task { title: String }")
                .await
                .unwrap();
            client
                .mutate(r#"mutation { add_Task(input: {title: "Survive"}) { _docID } }"#)
                .await
                .unwrap();
            // a mutation auto-persists, but explicit persist for clarity
            client.persist().await.unwrap();
            client.close().await.unwrap();
        }

        // Reopen the same database
        let client = DefraClient::create(test_config(db_name)).await.unwrap();

        let result = client.query("{ Task { title } }").await.unwrap();
        let response: serde_json::Value = serde_wasm_bindgen::from_value(result).unwrap();
        let data_str = response["data"].to_string();
        assert!(
            data_str.contains("Survive"),
            "Data should survive persist→close→reopen, got: {}",
            data_str
        );
    }

    #[wasm_bindgen_test]
    async fn exec_request_wraps_data_in_gql() {
        let mut client = DefraClient::create(test_config("exec_request_shape"))
            .await
            .unwrap();
        client
            .add_collection("type Note { text: String }")
            .await
            .unwrap();
        let created: serde_json::Value = from_js(
            client
                .exec_request(
                    r#"mutation { add_Note(input: {text: "hi"}) { text } }"#,
                    JsValue::UNDEFINED,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(created["gql"]["data"]["add_Note"][0]["text"], "hi");
        assert!(created["gql"].get("errors").is_none());
        let read: serde_json::Value = from_js(
            client
                .exec_request("{ Note { text } }", JsValue::UNDEFINED)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(read["gql"]["data"]["Note"][0]["text"], "hi");
    }

    #[wasm_bindgen_test]
    async fn exec_request_reports_failure_in_gql_errors() {
        let client = DefraClient::create(test_config("exec_request_errors"))
            .await
            .unwrap();
        let response: serde_json::Value = from_js(
            client
                .exec_request("{ Missing { name } }", JsValue::UNDEFINED)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(response["gql"]["data"].is_null());
        assert!(response["gql"]["errors"][0]["message"].is_string());
    }

    #[wasm_bindgen_test]
    async fn exec_request_in_txn_is_invisible_outside_until_commit() {
        let mut client = DefraClient::create(test_config("exec_request_txn"))
            .await
            .unwrap();
        client
            .add_collection("type Note { text: String }")
            .await
            .unwrap();
        let id = client.txn_begin(false).await.unwrap();
        let opts = js_sys::Object::new();
        js_sys::Reflect::set(&opts, &"txnId".into(), &id.clone().into()).unwrap();
        client
            .exec_request(
                r#"mutation { add_Note(input: {text: "a"}) { text } }"#,
                opts.into(),
            )
            .await
            .unwrap();
        let outside: serde_json::Value = serde_wasm_bindgen::from_value(
            client
                .exec_request("{ Note { text } }", JsValue::UNDEFINED)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(outside["gql"]["data"]["Note"], serde_json::json!([]));
        client.txn_commit(&id).await.unwrap();
        let after: serde_json::Value = serde_wasm_bindgen::from_value(
            client
                .exec_request("{ Note { text } }", JsValue::UNDEFINED)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after["gql"]["data"]["Note"].as_array().unwrap().len(), 1);
    }

    #[wasm_bindgen_test]
    async fn exec_request_rejects_unsupported_options() {
        let client = DefraClient::create(test_config("exec_request_opts"))
            .await
            .unwrap();
        let opts = js_sys::Object::new();
        js_sys::Reflect::set(&opts, &"operationName".into(), &"Q".into()).unwrap();
        assert!(client
            .exec_request("{ Note { text } }", opts.into())
            .await
            .is_err());
    }
}
