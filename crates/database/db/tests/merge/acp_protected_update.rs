//! Updates to a registered protected document, merged through the full ACP
//! merge handler under local and strict ACP. The in-memory ACP supplies the
//! decisions.

use acp::DocumentACP;
use acp::LocalDocumentACP;
use acp::MemoryAcpStore;
use blockstore::Blockstore as _;
use blockstore::DefraBlockstore;
use cid::Cid;
use crypto::PrivateKey as _;
use db::database::DB;
use db::merge::acp_merge_handler::AcpMergeHandler;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::Block;
use defra_core::block::CollectionDeltaPayload;
use defra_core::block::CompositeDeltaPayload;
use defra_core::block::CrdtDelta;
use defra_core::block::DAGLink;
use defra_core::block::Signature;
use defra_core::block::SignatureHeader;
use defra_core::block::SignatureType;
use defra_core::merge::BlockMetadata;
use defra_core::merge::MergeBlock;
use defra_core::merge::MergeHandler;
use defra_core::merge::MergeOutcome;
use document::Document;
use document::NormalValue;
use identity::Did;
use std::sync::Arc;
use storage::RegolithStore;

const USERS_SDL: &str = r#"type Users @policy(id: "policy-1", resource: "users") { name: String }"#;

fn users_collection() -> schema::CollectionVersion {
    crate::common::schema::parsed(USERS_SDL)
}

fn users_version_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().version_id);
    &ID
}

fn users_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| users_collection().collection_id);
    &ID
}

type Blocks = DefraBlockstore;

struct Signer {
    key: crypto::Ed25519PrivateKey,
    did: String,
}

fn signer() -> Signer {
    let key = crypto::generate_ed25519().unwrap();
    let did = key.public_key().did().unwrap();
    Signer { key, did }
}

struct Fixture {
    handler: AcpMergeHandler,
    strict: bool,
    blockstore: Arc<Blocks>,
    doc_id: String,
    genesis: Cid,
}

async fn signed(mut block: Block, signer: &Signer, blockstore: &Blocks) -> (Cid, Vec<u8>) {
    let value = signer.key.sign(&block.to_dag_cbor().unwrap()).unwrap();
    let signature = Signature::new(
        SignatureHeader::new(
            SignatureType::EdDSA,
            hex::encode(signer.key.public_key().raw()).into_bytes(),
        ),
        value,
    );
    let signature_cid = signature.generate_cid().unwrap();
    blockstore
        .put(&signature_cid, &signature.to_dag_cbor().unwrap())
        .await
        .unwrap();
    block.signature = Some(signature_cid);
    let bytes = block.to_dag_cbor().unwrap();
    (block.generate_cid().unwrap(), bytes)
}

impl Fixture {
    /// A replicated document registered to `owner` in the node's ACP.
    async fn new(owner: &Signer, strict: bool) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let users = db.get_collection("Users").unwrap().unwrap().schema_arc();
        let blockstore = Arc::new(DefraBlockstore::new(store, false));
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let handler = AcpMergeHandler::new(Arc::new(DbMergeHandler::new(db, blockstore.clone())))
            .with_document_acp(acp.clone());

        let mut doc = Document::new(users);
        doc.set("name", NormalValue::String("Alice".to_string()))
            .unwrap();
        let built = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &users_collection(),
            &blockstore,
        )
        .await
        .unwrap();
        let mut composite = Block::from_dag_cbor(&built.block).unwrap();
        let mut links = Vec::new();
        for link in composite.links.take().unwrap() {
            let bytes = blockstore.get(&link.link).await.unwrap().unwrap();
            let field = Block::from_dag_cbor(&bytes).unwrap();
            let (cid, bytes) = signed(field, owner, &blockstore).await;
            blockstore.put(&cid, &bytes).await.unwrap();
            links.push(DAGLink::new(link.name, cid));
        }
        composite.links = Some(links);
        let (genesis, genesis_bytes) = signed(composite, owner, &blockstore).await;
        blockstore.put(&genesis, &genesis_bytes).await.unwrap();
        let genesis_block = Block::from_dag_cbor(&genesis_bytes).unwrap();
        let doc_id = handler
            .inner()
            .resolve_composite_doc_id(&genesis, &genesis_block, 0)
            .await
            .unwrap();
        // Strict mode must see registration before accepting replicated history.
        acp.register_doc_object(
            &Did::new(owner.did.clone()).unwrap(),
            "policy-1",
            "users",
            &doc_id,
            &[],
        )
        .await
        .unwrap();
        let outcome = handler
            .handle_block(
                &genesis,
                &genesis_bytes,
                BlockMetadata::normal(&doc_id, users_collection_id(), &owner.did, None, false),
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);
        // The fixture's genesis is unsigned, which a strict node refuses:
        // the node holds it from before, and the tests judge its updates.
        handler.set_strict_replicated_doc_access(strict);

        Self {
            handler,
            strict,
            blockstore,
            doc_id,
            genesis,
        }
    }

    /// A composite update stored in the blockstore, as a fetched ancestor is.
    async fn update(&self, heads: Vec<Cid>, priority: u64, signer: &Signer) -> (Cid, Vec<u8>) {
        self.composite(heads, priority, 1, signer).await
    }

    async fn composite(
        &self,
        heads: Vec<Cid>,
        priority: u64,
        status: u8,
        signer: &Signer,
    ) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority,
                status,
            }),
            heads,
            vec![],
        );
        let (cid, bytes) = signed(block, signer, &self.blockstore).await;
        self.blockstore.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    async fn merge(
        &self,
        (cid, bytes): &(Cid, Vec<u8>),
        creator: &str,
        explicit: bool,
    ) -> MergeOutcome {
        self.handler
            .handle_block(
                cid,
                bytes,
                BlockMetadata::normal(
                    &self.doc_id,
                    users_collection_id(),
                    creator,
                    Some("peer"),
                    explicit,
                ),
            )
            .await
            .unwrap()
    }

    fn denied(&self, signer: &Signer) -> MergeOutcome {
        self.refused(format!(
            "signer {} lacks update permission on protected document {}",
            signer.did, self.doc_id
        ))
    }

    /// A signed refusal: rejected under local ACP, parked under strict
    /// (remote) ACP, whose refusals a later grant can lift.
    fn refused(&self, reason: String) -> MergeOutcome {
        if self.strict {
            MergeOutcome::retryable_skip(format!("parked: {reason}"))
        } else {
            MergeOutcome::rejected(reason)
        }
    }
}

#[test]
fn explicit_replay_does_not_bypass_update_permission() {
    workers::block_on(async {
        for strict in [false, true] {
            let owner = signer();
            let attacker = signer();
            let fixture = Fixture::new(&owner, strict).await;

            let hijack = fixture.update(vec![fixture.genesis], 2, &attacker).await;

            assert_eq!(
                fixture.merge(&hijack, &owner.did, true).await,
                fixture.denied(&attacker)
            );
        }
    })
    .unwrap()
}

#[test]
fn ancestor_is_judged_by_its_own_signer() {
    workers::block_on(async {
        for strict in [false, true] {
            let owner = signer();
            let attacker = signer();
            let fixture = Fixture::new(&owner, strict).await;

            let (ancestor, _) = fixture.update(vec![fixture.genesis], 2, &attacker).await;
            let child = fixture.update(vec![ancestor], 3, &owner).await;
            assert_eq!(
                fixture.merge(&child, &owner.did, false).await,
                fixture.denied(&attacker)
            );

            let sanctioned = fixture.update(vec![fixture.genesis], 2, &owner).await;
            assert_eq!(
                fixture.merge(&sanctioned, &owner.did, false).await,
                MergeOutcome::Merged
            );
        }
    })
    .unwrap()
}

#[test]
fn composite_linked_from_collection_block_is_judged_by_its_own_signer() {
    workers::block_on(async {
        for strict in [false, true] {
            let owner = signer();
            let attacker = signer();
            let fixture = Fixture::new(&owner, strict).await;

            let (hijack, _) = fixture.update(vec![fixture.genesis], 2, &attacker).await;
            let payload = CollectionDeltaPayload {
                collection_version_id: users_version_id().to_string(),
                priority: 1,
            };
            let carrier = Block::new(
                CrdtDelta::Collection(payload.clone()),
                vec![],
                vec![DAGLink::new(&fixture.doc_id, hijack)],
            );
            let carrier_cid = carrier.generate_cid().unwrap();
            let mut metadata = BlockMetadata::normal(
                &fixture.doc_id,
                users_collection_id(),
                &owner.did,
                Some("peer"),
                false,
            );
            metadata.verified_creator = Some(owner.did.clone());

            let outcome = fixture
                .handler
                .inner()
                .process_collection_delta(&carrier_cid, &carrier, &payload, &metadata, 0)
                .await
                .unwrap();

            assert_eq!(outcome, fixture.denied(&attacker));
        }
    })
    .unwrap()
}

#[test]
fn batch_ancestor_is_judged_by_its_own_signer() {
    workers::block_on(async {
        for strict in [false, true] {
            let owner = signer();
            let attacker = signer();
            let fixture = Fixture::new(&owner, strict).await;

            let (ancestor, _) = fixture.update(vec![fixture.genesis], 2, &attacker).await;
            let (cid, bytes) = fixture.update(vec![ancestor], 3, &owner).await;
            let results = fixture
                .handler
                .handle_block_batch(&[MergeBlock {
                    cid,
                    block_data: bytes::Bytes::from(bytes),
                    doc_id: fixture.doc_id.clone(),
                    collection_id: users_collection_id().to_string(),
                    creator: owner.did.clone(),
                    sender_peer: Some("peer".to_string()),
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    verified_creator: None,
                }])
                .await;

            assert_eq!(results.len(), 1);
            assert_eq!(
                results.into_iter().next().unwrap().unwrap(),
                fixture.denied(&attacker)
            );
        }
    })
    .unwrap()
}

#[test]
fn unsigned_update_and_delete_are_refused() {
    workers::block_on(async {
        for strict in [false, true] {
            for status in [1, 2] {
                let owner = signer();
                let fixture = Fixture::new(&owner, strict).await;
                let block = Block::new(
                    CrdtDelta::Composite(CompositeDeltaPayload {
                        collection_version_id: users_version_id().to_string(),
                        priority: 2,
                        status,
                    }),
                    vec![fixture.genesis],
                    vec![],
                );
                assert_eq!(
                    fixture
                        .merge(
                            &(block.generate_cid().unwrap(), block.to_dag_cbor().unwrap()),
                            &owner.did,
                            true,
                        )
                        .await,
                    MergeOutcome::rejected(MergeOutcome::UNSIGNED_UNDER_POLICY)
                );
            }
        }
    })
    .unwrap()
}

#[test]
fn strict_recovered_update_uses_verified_signer_not_claimed_creator() {
    workers::block_on(async {
        let owner = signer();
        let attacker = signer();
        let fixture = Fixture::new(&owner, true).await;
        let hijack = fixture.update(vec![fixture.genesis], 2, &attacker).await;
        let recovered = fixture
            .handler
            .recover_block_metadata(&hijack.0, &hijack.1)
            .await
            .unwrap()
            .expect("recover signed composite");
        assert_eq!(
            recovered.verified_creator.as_deref(),
            Some(attacker.did.as_str())
        );
        assert_eq!(
            fixture
                .handler
                .handle_block(
                    &hijack.0,
                    &hijack.1,
                    BlockMetadata::recovered(
                        &recovered.doc_id,
                        &recovered.collection_id,
                        &recovered.creator,
                        recovered.verified_creator.clone(),
                    ),
                )
                .await
                .unwrap(),
            fixture.denied(&attacker)
        );
    })
    .unwrap()
}

#[test]
fn strict_signed_delete_checks_delete_permission() {
    workers::block_on(async {
        let owner = signer();
        let attacker = signer();
        let fixture = Fixture::new(&owner, true).await;
        let denied = fixture
            .composite(vec![fixture.genesis], 2, 2, &attacker)
            .await;
        assert_eq!(
            fixture.merge(&denied, &owner.did, true).await,
            fixture.refused(format!(
                "signer {} lacks delete permission on protected document {}",
                attacker.did, fixture.doc_id,
            ))
        );
        let allowed = fixture.composite(vec![fixture.genesis], 2, 2, &owner).await;
        assert_eq!(
            fixture.merge(&allowed, &owner.did, false).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}
