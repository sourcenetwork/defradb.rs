//! Pinc serving and recovery cases driven directly through `PincPeer`.
//!
//! The testo action set does not expose detached signature or encryption block
//! CIDs, the exact CAR returned for a requested auxiliary block, or a CAR with
//! an unlinked local member. These cases therefore run once in-process instead
//! of through a `TestCase` client.

use std::sync::Arc;
use std::time::Duration;

use crypto::{Key, PrivateKey};
use db::{AutoCommitMutator, DB};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::{Block, RequestContext};
use defra_p2p_adapter::{PincPeer, PincPeerConfig};
use document::Document;
use p2p::access::AccessMode;
use query::DocMutator;
use storage::RegolithStore;

mod lifecycle;
mod recovery;
mod serving;

const DEADLINE: Duration = Duration::from_secs(10);

fn run<Body>(body: Body)
where
    Body: std::future::Future<Output = ()> + Send + 'static,
{
    workers::block_on(edge::testing::edge().spawn(body))
        .expect("the test thread waits")
        .expect("the test body completes");
}

async fn database(local: bool) -> Arc<DB> {
    database_with(local, false).await
}

async fn database_with(local: bool, branchable: bool) -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(
        &RequestContext::default(),
        &format!(
            "type User {} {} {{ name: String frozen: String @immutable }}",
            if local { "@local" } else { "" },
            if branchable { "@branchable" } else { "" },
        ),
    )
    .await
    .unwrap();
    db
}

async fn document(db: &Arc<DB>, encrypted: bool) -> query::mutator::CreateResult {
    let key = crypto::generate_ed25519().unwrap();
    let public = key.public_key();
    let context = RequestContext::default()
        .with_signing(Some(SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: key.raw_owned(),
            public_key_bytes: public.raw_owned(),
            public_key_hex: hex::encode(public.raw()),
            remote_signer: None,
            signing_authorization: None,
        }))
        .with_encryption(encrypted.then(|| defra_core::encryption::EncryptionConfig {
            encrypt_doc: false,
            encrypt_fields: vec!["name".into()],
        }));
    let mut doc = Document::new(db.get_collection("User").unwrap().unwrap().schema_arc());
    doc.set("name", "private").unwrap();
    doc.set("frozen", "fixed").unwrap();
    let mutator = AutoCommitMutator::new(db.clone());
    let prepared = mutator
        .prepare_write_as(&context, "User", doc, None)
        .await
        .unwrap();
    mutator.create_as(&context, "User", prepared).await.unwrap()
}

async fn peer(db: Arc<DB>, mode: AccessMode, bus: Arc<dyn events::Bus>) -> PincPeer {
    let endpoint = defra_pinc::PincEndpointConfig::new(
        defra_pinc::PeerSeeds::generate().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
    );
    let acp = Arc::new(acp::LocalDocumentACP::new(Arc::new(
        acp::MemoryAcpStore::new(),
    )));
    let mut config = PincPeerConfig::new(endpoint, acp, edge::testing::edge());
    config.access_mode = mode;
    config.load_persisted_collections = false;
    PincPeer::start(db.store().clone(), db, bus, config)
        .await
        .unwrap()
}
