//! A node whose document policy is published and signed by a held key, so its
//! relationships are a log the node judges, as every real wiring's are: the
//! fixture for tests of access decisions on documents.

use std::sync::Arc;

use acp::DocumentACP;
use crypto::PrivateKey as _;
use db::{
    AutoCommitMutator, DacPolicies, DbCollectionProvider, DbTransactionRegistry, DocRelationship,
    DocumentRelationships, LensedAutoCommitFetcher, DB,
};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::RequestContext;
use identity::Did;
use query::{QueryExecutor, QueryRequest, QueryResponse, QueryRunner};
use serde_json::Value;
use storage::RegolithStore;

/// The key that publishes the policy; tests create documents with it.
pub const OWNER: u8 = 1;

/// A key no grant names.
pub const STRANGER: u8 = 5;

/// Readers through a `reader` grant; only the owner writes.
pub const READERS: &str = r#"
name: readers
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
    permissions:
      - name: read
        expr: reader
      - name: share
        expr: reader
      - name: decrypt
        expr: reader
      - name: finalize
      - name: update
      - name: delete
"#;

/// The secp256k1 signing key `[byte; 32]` and its DID.
pub fn key(byte: u8) -> (SigningConfig, String) {
    let private = crypto::Secp256k1PrivateKey::from_bytes(&[byte; 32]).unwrap();
    let public = private.public_key();
    let config = SigningConfig {
        key_type: SigningKeyType::Secp256k1,
        private_key_bytes: vec![byte; 32],
        public_key_hex: public.to_hex_string(),
        public_key_bytes: public.raw().to_vec(),
        remote_signer: None,
        signing_authorization: None,
    };
    let did = public.did().unwrap();
    (config, did)
}

/// The DID of key `byte`.
pub fn did(byte: u8) -> Did {
    Did::new(key(byte).1).unwrap()
}

/// A request by the holder of key `byte`, carrying the key.
pub fn signed_by(byte: u8) -> RequestContext {
    let (config, did) = key(byte);
    RequestContext::default()
        .with_identity(Some(did))
        .with_signing(Some(config))
}

/// How a request reaches the database: on a transaction of its own, as a
/// node serves it, or through the auto-committing fetcher alone.
#[derive(Clone, Copy, Debug)]
pub enum Path {
    Registry,
    AutoCommit,
}

/// A query runner on `db`, deciding through `acp`.
pub fn runner(
    db: &Arc<DB<RegolithStore>>,
    path: Path,
    acp: Arc<dyn DocumentACP>,
) -> Box<dyn QueryExecutor> {
    let fetcher = LensedAutoCommitFetcher::new(db.clone());
    let provider = DbCollectionProvider::new_arc(db.clone());
    let mutator = Arc::new(AutoCommitMutator::new(db.clone()));
    match path {
        Path::Registry => Box::new(
            QueryRunner::with_arc_registry_and_provider(
                fetcher,
                provider,
                Arc::new(DbTransactionRegistry::new(db.clone())),
            )
            .with_mutator(mutator)
            .with_acp(acp),
        ),
        Path::AutoCommit => Box::new(
            QueryRunner::with_provider(fetcher, provider)
                .with_mutator(mutator)
                .with_acp(acp),
        ),
    }
}

/// `query` as the holder of key `byte`, signing with it, or as nobody.
pub fn request(query: &str, byte: Option<u8>) -> QueryRequest {
    let mut request = QueryRequest::new(query);
    if let Some(byte) = byte {
        request.identity = Some(did(byte));
        request.context = signed_by(byte);
    }
    request
}

/// The data of a response that must have no errors.
pub fn data(query: &str, response: QueryResponse) -> Value {
    assert!(response.errors.is_empty(), "{query}: {:?}", response.errors);
    response.data.unwrap()
}

pub struct Logged {
    pub store: Arc<RegolithStore>,
    pub db: Arc<DB<RegolithStore>>,
    pub acp: Arc<dyn DocumentACP>,
    /// The policy's ID.
    pub policy: String,
}

impl Logged {
    /// A node on which [`OWNER`] published `policy` and added `sdl`, where
    /// `{policy}` stands for the policy's ID.
    pub async fn new(policy: &str, sdl: &str) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store.clone()),
        )));
        db.set_document_acp(acp.clone());
        db.set_dac_policies(Arc::new(DacPolicies::local(Arc::new(
            acp::PersistentZanzibarStore::from_store(store.clone()),
        ))));
        assert!(db.relationships_logged());
        let policy = db
            .add_dac_policy_as(&signed_by(OWNER), policy)
            .await
            .unwrap();
        db.add_collection(&signed_by(OWNER), &sdl.replace("{policy}", &policy))
            .await
            .unwrap();
        Self {
            store,
            db,
            acp,
            policy,
        }
    }

    /// A runner on `path` deciding through the node's own document ACP.
    pub fn runner(&self, path: Path) -> Box<dyn QueryExecutor> {
        runner(&self.db, path, self.acp.clone())
    }

    /// `query` on its own transaction, as the holder of key `byte`.
    pub async fn run(&self, query: &str, byte: Option<u8>) -> Value {
        self.run_on(Path::Registry, query, byte).await
    }

    /// `query` on `path`, as the holder of key `byte`.
    pub async fn run_on(&self, path: Path, query: &str, byte: Option<u8>) -> Value {
        data(query, self.runner(path).execute(request(query, byte)).await)
    }

    /// The `_docID` of the one document `mutation` (an `add_<collection>`)
    /// created as the holder of key `byte`.
    pub async fn add(&self, collection: &str, input: &str, byte: u8) -> String {
        let query = format!("mutation {{ add_{collection}(input: {input}) {{ _docID }} }}");
        let created = self.run(&query, Some(byte)).await;
        created[format!("add_{collection}")][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn update(&self, collection: &str, doc: &str, input: &str, byte: u8) {
        let query = format!(
            r#"mutation {{ update_{collection}(docID: "{doc}", input: {input}) {{ _docID }} }}"#
        );
        let updated = self.run(&query, Some(byte)).await;
        assert_eq!(updated[format!("update_{collection}")][0]["_docID"], doc);
    }

    pub async fn delete(&self, collection: &str, doc: &str, byte: u8) {
        let query = format!(r#"mutation {{ delete_{collection}(docID: "{doc}") {{ _docID }} }}"#);
        let deleted = self.run(&query, Some(byte)).await;
        assert_eq!(deleted[format!("delete_{collection}")][0]["_docID"], doc);
    }

    fn relationships(&self) -> DocumentRelationships<RegolithStore> {
        DocumentRelationships::new(
            Arc::new(DbTransactionRegistry::new(self.db.clone())),
            self.acp.clone(),
        )
    }

    /// The holder of key `by` gives key `to` the `relation` on `doc`.
    pub async fn grant(&self, collection: &str, doc: &str, relation: &str, by: u8, to: u8) {
        self.relationships()
            .add_as(
                &signed_by(by),
                &key(by).1,
                DocRelationship {
                    collection,
                    doc_id: doc,
                    relation,
                    target: &key(to).1,
                },
            )
            .await
            .unwrap();
    }

    /// The holder of key `by` takes `relation` on `doc` from key `from`.
    pub async fn revoke(&self, collection: &str, doc: &str, relation: &str, by: u8, from: u8) {
        assert!(self
            .relationships()
            .delete_as(
                &signed_by(by),
                &key(by).1,
                DocRelationship {
                    collection,
                    doc_id: doc,
                    relation,
                    target: &key(from).1,
                },
            )
            .await
            .unwrap());
    }
}
