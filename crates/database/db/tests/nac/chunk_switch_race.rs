//! A chunk embedding switch on a protected source decides the caller's
//! `bypass-dac` from the switch transaction's own snapshot, not from the NAC
//! status the manager holds in memory.
//!
//! Two manager handles share one NAC store, as a node and a second handle
//! over its data do: one handle changes NAC, the other is the database's and
//! keeps whatever status it last read. A switch decides on the snapshot, so
//! the handle's stale status changes nothing.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::nac::NodePermission;
use acp::PersistentZanzibarStore;
use async_trait::async_trait;
use db::nac::NacConfig;
use db::{AutoCommitMutator, DbOptions, NacManager, DB};
use defra_core::RequestContext;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use serde_json::{json, Value};
use storage::corekv::{
    private::Sealed, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptValue,
    RetryOptions, Store, Txn,
};
use storage::RegolithStore;

use crate::common::http::HttpServer;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const CALLER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

fn did(value: &str) -> identity::Did {
    identity::Did::new(value).unwrap()
}

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}

/// One NAC manager handle over `store`, with `config`.
fn manager(
    store: &Arc<RegolithStore>,
    config: NacConfig,
) -> Arc<NacManager<PersistentZanzibarStore>> {
    Arc::new(NacManager::new_bound(
        Arc::new(PersistentZanzibarStore::from_store(Arc::clone(store))),
        config,
    ))
}

fn enabled() -> NacConfig {
    NacConfig::new().with_enabled()
}

/// A model answering 3 dimensions for `m1` and 2 for any other model, counting
/// every request it answers.
fn counting_embedder() -> (HttpServer, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    let server = HttpServer::start(
        &["/embeddings", "/api/embed", "/api/embeddings"],
        move |request| {
            counted.fetch_add(1, Ordering::SeqCst);
            let dimensions = if request.body["model"] == json!("m1") {
                3
            } else {
                2
            };
            let vector = |text: &str| {
                let mut values = vec![0.0f32; dimensions];
                values[0] = (text.len() as f32).max(1.0);
                values[1] = 1.0;
                values
            };
            if let Some(prompt) = request.body["prompt"].as_str() {
                return json!({ "embedding": vector(prompt) });
            }
            let inputs: Vec<Value> = match &request.body["input"] {
                Value::String(text) => vec![json!(text)],
                Value::Array(texts) => texts.clone(),
                _ => vec![json!("")],
            };
            let data: Vec<Value> = inputs
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    json!({ "index": index, "embedding": vector(text.as_str().unwrap_or("")) })
                })
                .collect();
            json!({ "data": data })
        },
    );
    (server, requests)
}

fn protected_sdl(url: &str) -> String {
    format!(
        r#"
        type Article @policy(id: "policy", resource: "users") {{
            title: String
            body: String @chunk(maxChars: 64)
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m1", url: "{url}") @index(vector: {{dimensions: 3}})
        }}
        "#
    )
}

/// The switch the tests run: provider, model, URL and dimensions all change,
/// so a completed switch is visible in the active collection's schema.
fn switch_patch(url: &str) -> String {
    format!(
        r#"[
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Provider","value":"ollama"}},
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/Model","value":"m2"}},
            {{"op":"replace","path":"/Article__body_chunk/VectorEmbeddings/0/URL","value":"{url}"}},
            {{"op":"replace","path":"/Article__body_chunk/Indexes/1/KindDescription/Dimensions","value":2}}
        ]"#
    )
}

/// The node the switch runs on: its store, the database over it with
/// `database_nac` installed, and the model.
struct Node {
    db: Arc<DB>,
    server: HttpServer,
    requests: Arc<AtomicUsize>,
}

async fn node(store: &Arc<RegolithStore>, database_nac: Arc<dyn db::NacManagerApi>) -> Node {
    let (server, requests) = counting_embedder();
    let db = Arc::new(DB::from_arc_with_options(Arc::clone(store), DbOptions::default()).unwrap());
    db.set_nac_manager(database_nac);
    let created = db
        .add_collection(&acting(OWNER), &protected_sdl(&server.url()))
        .await
        .expect("protected schema");
    let article = created
        .into_iter()
        .find(|version| version.name == "Article")
        .expect("Article");
    let mut doc = Document::new(std::sync::Arc::new(article));
    doc.set("title", NormalValue::String("secret".into()))
        .unwrap();
    doc.set("body", NormalValue::String("Protected paragraph.".into()))
        .unwrap();
    AutoCommitMutator::new(Arc::clone(&db))
        .create_as(&acting(OWNER), "Article", doc)
        .await
        .expect("protected article");
    Node {
        db,
        server,
        requests,
    }
}

impl Node {
    fn switched(&self) -> bool {
        switched(&self.db)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// Whether the switch committed: the active chunk collection now embeds with
/// `m2` at 2 dimensions.
fn switched(db: &Arc<DB>) -> bool {
    let chunks = db
        .get_collection("Article__body_chunk")
        .unwrap()
        .expect("chunk collection");
    chunks
        .schema()
        .vector_embeddings
        .iter()
        .any(|embedding| embedding.model == "m2")
}

/// A grant on `subject` for each of `permissions`, made by the owner through
/// the handle that holds the store's committed state.
async fn grant(
    nac: &NacManager<PersistentZanzibarStore>,
    subject: &str,
    permissions: &[NodePermission],
) {
    for &permission in permissions {
        nac.add_permission_grant(&did(OWNER), &did(subject), permission)
            .await
            .unwrap();
    }
}

/// A NAC status that committed before the switch began is the status the
/// switch's snapshot reads. The database's manager never loaded that change
/// and still reads NAC as not configured, so a decision made on the manager's
/// own status would refuse the switch before its transaction ever decided.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_bypass_holder_switches_when_the_database_manager_never_loaded_nac() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        // The handle that sets NAC up, and grants the caller everything the
        // switch needs.
        let owner_nac = manager(&store, enabled());
        owner_nac.initialize(Some(&did(OWNER))).await.unwrap();
        grant(
            &owner_nac,
            CALLER,
            &[
                NodePermission::CollectionPatch,
                NodePermission::DocumentRead,
                NodePermission::DacBypass,
            ],
        )
        .await;
        // The database's handle: bound to the same store, never loaded, so
        // `is_enabled` answers from the status it was built with.
        let database_nac = manager(&store, enabled());
        let node = node(&store, database_nac).await;
        // On this branch the article's chunk vector is owed, so count only the switch's requests.
        let before = node.requests();

        let switched = node
            .db
            .patch_collection(&acting(CALLER), &switch_patch(&node.server.url()), None)
            .await;
        assert!(
            switched.is_ok(),
            "the caller holds bypass-dac, so the switch commits: {switched:?}"
        );
        assert!(node.switched(), "the switch replaced the embedding");
        assert!(
            node.requests() > before,
            "the switch asked the model for the replacement vectors"
        );
    })
    .unwrap();
}

/// A status change that committed before the switch began is the status the
/// switch's snapshot decides on. The database's manager still holds the
/// enabled status it loaded, and a decision made on that copy would read the
/// disabled store's `bypass-dac` as held and commit the switch for a caller
/// that does not hold it.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_caller_without_bypass_dac_is_refused_once_the_committed_status_disabled_nac() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        // The database's handle loads the enabled status, as a node does at
        // startup, and never sees the disable the other handle commits.
        let database_nac = manager(&store, enabled());
        database_nac.initialize(Some(&did(OWNER))).await.unwrap();
        grant(
            &database_nac,
            CALLER,
            &[
                NodePermission::CollectionPatch,
                NodePermission::DocumentRead,
            ],
        )
        .await;
        let node = node(&store, database_nac).await;
        let before = node.requests();

        let owner_nac = manager(&store, enabled());
        owner_nac
            .disable_as(&db::NacCaller {
                identity: Some(did(OWNER)),
                node: None,
            })
            .await
            .unwrap();

        let switched = node
            .db
            .patch_collection(&acting(CALLER), &switch_patch(&node.server.url()), None)
            .await;
        assert!(
            matches!(switched, Err(db::Error::NotAuthorized { ref permission }) if permission == "bypass-dac"),
            "a caller without bypass-dac is refused by the switch's snapshot: {switched:?}"
        );
        assert!(!node.switched(), "the switch left the generation alone");
        assert_eq!(
            node.requests(),
            before,
            "the refusal comes before the model sees protected text"
        );
    })
    .unwrap();
}

/// A store that runs its script once, at the first allocation a switch makes:
/// after the switch's authorization read and before its commit.
struct RacingStore {
    inner: Arc<RegolithStore>,
    script: Arc<Script>,
}

impl Sealed for RacingStore {}

#[async_trait]
impl Store for RacingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.script.run().await;
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

/// What another handle commits while the switch is open.
enum Change {
    /// NAC is turned off.
    Disable,
    /// The caller's `bypass-dac` is revoked.
    Revoke,
}

struct Script {
    nac: Arc<NacManager<PersistentZanzibarStore>>,
    change: Change,
    armed: AtomicBool,
}

impl Script {
    /// Runs the change once, when armed.
    async fn run(&self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        match self.change {
            Change::Disable => {
                self.nac
                    .disable_as(&db::NacCaller {
                        identity: Some(did(OWNER)),
                        node: None,
                    })
                    .await
                    .expect("disable NAC");
            }
            Change::Revoke => {
                self.nac
                    .remove_permission_grant(&did(OWNER), &did(CALLER), NodePermission::DacBypass)
                    .await
                    .expect("revoke bypass-dac");
            }
        }
    }
}

/// The switch's store: a [`RacingStore`] over `store`, with `script` armed to
/// commit `change` at the switch's first allocation. Returns the database and
/// the model.
async fn racing_node(
    owner_nac: Arc<NacManager<PersistentZanzibarStore>>,
    store: &Arc<RegolithStore>,
    change: Change,
) -> (Arc<DB>, HttpServer, Arc<Script>) {
    let script = Arc::new(Script {
        nac: Arc::clone(&owner_nac),
        change,
        armed: AtomicBool::new(false),
    });
    let (server, _requests) = counting_embedder();
    let db = Arc::new(
        DB::from_arc_with_options(
            Arc::new(RacingStore {
                inner: Arc::clone(store),
                script: Arc::clone(&script),
            }),
            DbOptions::default(),
        )
        .unwrap(),
    );
    let database_nac = manager(store, enabled());
    database_nac.initialize(Some(&did(OWNER))).await.unwrap();
    db.set_nac_manager(database_nac);
    let created = db
        .add_collection(&acting(OWNER), &protected_sdl(&server.url()))
        .await
        .expect("protected schema");
    let article = created
        .into_iter()
        .find(|version| version.name == "Article")
        .expect("Article");
    let mut doc = Document::new(Arc::new(article));
    doc.set("title", NormalValue::String("secret".into()))
        .unwrap();
    doc.set("body", NormalValue::String("Protected paragraph.".into()))
        .unwrap();
    AutoCommitMutator::new(Arc::clone(&db))
        .create_as(&acting(OWNER), "Article", doc)
        .await
        .expect("protected article");
    (db, server, script)
}

/// A NAC status change that commits while the switch's transaction is open
/// fails that transaction's commit, because the decision read the status and
/// the grant in it. The switch runs again and decides on what committed: NAC
/// is off, so no `bypass-dac` grant is held there, and the caller is refused.
/// A decision made on the manager's own status would still read the enabled
/// status it holds and grant every permission the disabled snapshot answers.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_nac_change_that_commits_first_is_decided_again_and_refuses_the_switch() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let owner_nac = manager(&store, enabled());
        owner_nac.initialize(Some(&did(OWNER))).await.unwrap();
        grant(
            &owner_nac,
            CALLER,
            &[
                NodePermission::CollectionPatch,
                NodePermission::DocumentRead,
                NodePermission::DacBypass,
            ],
        )
        .await;
        let (db, server, script) =
            racing_node(Arc::clone(&owner_nac), &store, Change::Disable).await;

        script.armed.store(true, Ordering::SeqCst);
        let outcome = db
            .patch_collection(&acting(CALLER), &switch_patch(&server.url()), None)
            .await;
        assert!(
            matches!(outcome, Err(db::Error::NotAuthorized { ref permission }) if permission == "bypass-dac"),
            "the re-run decides on the disabled status and refuses the switch: {outcome:?}"
        );
        assert!(!script.armed.load(Ordering::SeqCst), "the disable ran");
        assert_eq!(
            owner_nac.status().await,
            acp::nac::NacStatus::DisabledTemporarily,
            "the disable committed"
        );
    })
    .unwrap();
}

/// The same race on a revoke: the caller's `bypass-dac` is revoked while the
/// switch's transaction is open. The commit loses the read, the attempt runs
/// again, and the re-run finds the grant gone and refuses the switch. A
/// decision made only on the manager's copy would still read the grant it
/// loaded as held.
#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch")]
fn a_revoke_that_commits_first_is_decided_again_and_refuses_the_switch() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let owner_nac = manager(&store, enabled());
        owner_nac.initialize(Some(&did(OWNER))).await.unwrap();
        grant(
            &owner_nac,
            CALLER,
            &[
                NodePermission::CollectionPatch,
                NodePermission::DocumentRead,
                NodePermission::DacBypass,
            ],
        )
        .await;
        let (db, server, script) =
            racing_node(Arc::clone(&owner_nac), &store, Change::Revoke).await;

        script.armed.store(true, Ordering::SeqCst);
        let outcome = db
            .patch_collection(&acting(CALLER), &switch_patch(&server.url()), None)
            .await;
        assert!(
            matches!(outcome, Err(db::Error::NotAuthorized { ref permission }) if permission == "bypass-dac"),
            "the re-run decides on the revoke and refuses the switch: {outcome:?}"
        );
        assert!(!script.armed.load(Ordering::SeqCst), "the revoke ran");
        assert!(
            !owner_nac
                .check_permission(&did(CALLER), NodePermission::DacBypass)
                .await
                .unwrap(),
            "the revoke committed"
        );
    })
    .unwrap();
}
