//! The client API reads a signed block in the caller's transaction, so a
//! block the transaction wrote and has not committed is found.

use std::sync::Arc;

use acp::{LocalDocumentACP, MemoryAcpStore};
use crypto::{Key, PrivateKey};
use db::{Client, DbClient, DbTransactionRegistry, DB};
use defra_core::signing::{set_signing_config, SigningConfig, SigningKeyType};
use defra_core::{RequestContext, TxnId};
use document::Document;
use query::fetcher::CommitsQueryOptions;
use query::txn::TransactionRegistry;
use query::{QueryExecutor, QueryLimits, QueryRunner};
use storage::RegolithStore;

use crate::common::owned::in_txn;

/// Sign every write with a new Ed25519 key; its public key in hex.
fn sign_writes() -> String {
    let key = crypto::generate_ed25519().unwrap();
    let public_key = key.public_key();
    let public_key_hex = hex::encode(public_key.raw());
    set_signing_config(Some(SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw_owned(),
        public_key_bytes: public_key.raw_owned(),
        public_key_hex: public_key_hex.clone(),
        remote_signer: None,
        signing_authorization: None,
    }));
    public_key_hex
}

#[test]
fn a_block_written_in_the_callers_transaction_is_read_before_it_commits() {
    workers::block_on(async {
        let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let users = database
            .add_collection(&RequestContext::ambient(), "type User { name: String }")
            .await
            .unwrap();
        let runner: Arc<dyn QueryExecutor> = Arc::new(QueryRunner::new(
            db::AutoCommitFetcher::new(Arc::clone(&database)),
            users,
        ));
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&database)));
        let client = DbClient::new(
            Arc::clone(&registry),
            runner,
            Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()))),
            QueryLimits::default(),
        );

        let outside = RequestContext::ambient();
        let handle = registry.begin_as(&outside, false).await.unwrap();
        let signer = sign_writes();
        // A signed block of the create, as the transaction sees it.
        let cid = in_txn(&registry, &handle, {
            let database = Arc::clone(&database);
            move |txn| {
                Box::pin(async move {
                    let collection = database.get_collection("User").unwrap().unwrap();
                    let mut doc = Document::new(collection.schema_arc());
                    doc.set("name", "John").unwrap();
                    let created = txn
                        .doc_mutator()
                        .expect("mutator")
                        .create("User", doc)
                        .await
                        .unwrap();
                    let commits = txn
                        .doc_fetcher()
                        .get_commits(&CommitsQueryOptions {
                            doc_id: Some(created.doc_id.to_string()),
                            ..Default::default()
                        })
                        .await
                        .unwrap();
                    commits
                        .iter()
                        .find(|row| row.get("signature").is_some())
                        .and_then(|row| row.get("cid")?.as_str().map(str::to_owned))
                        .unwrap_or_else(|| panic!("no signed block in {commits:?}"))
                })
            }
        })
        .await;
        set_signing_config(None);
        let in_txn = outside
            .clone()
            .with_txn(Some(handle.as_str().parse::<TxnId>().unwrap()));

        assert!(
            client.signed_block_bytes(&outside, &cid).await.is_err(),
            "outside the transaction the block is not written yet"
        );
        let (_, signature) = client
            .signed_block_bytes(&in_txn, &cid)
            .await
            .expect("the transaction sees the block it wrote");
        let signature = defra_core::block::Signature::from_dag_cbor(&signature).unwrap();
        assert_eq!(
            signature.header.identity,
            signer.into_bytes(),
            "the block comes with the signature this node made"
        );
    })
    .unwrap();
}
