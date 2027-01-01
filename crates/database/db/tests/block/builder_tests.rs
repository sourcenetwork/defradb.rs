use blockstore::Blockstore;
use blockstore::DefraBlockstore;
use cid::Cid;
use crypto::keys::Key;
use crypto::PrivateKey;
use db::block::builder::compute_signature;
use db::block::builder::*;
use defra_core::block::Block;
use defra_core::block::CompositeDeltaPayload;
use defra_core::block::CrdtDelta;
use defra_core::encryption::EncryptionConfig;
use defra_core::BlobValue;
use document::Document;
use document::NormalValue;
use std::sync::Arc;
use storage::RegolithStore;

fn make_test_blockstore() -> Arc<DefraBlockstore> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    Arc::new(DefraBlockstore::new(store, false))
}

#[test]
fn test_build_blocks_creates_proper_structure() {
    workers::block_on(async {
        let mut doc = Document::new(crate::common::schema::open_collection(&["name", "age"]));
        doc.set("name", NormalValue::String("Alice".to_string()))
            .unwrap();
        doc.set("age", NormalValue::Int(30)).unwrap();

        let blockstore = make_test_blockstore();
        let collection_version_id = "bafyreihsneodeja4lfer5puptim3lkwvketyckrmkhfpgxm67ch5wenjwq";

        let result = build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &crate::common::schema::version(collection_version_id),
            &blockstore,
        )
        .await
        .unwrap();

        // Should have created 2 field blocks (name, age)
        assert_eq!(result.field_cids.len(), 2);
        assert!(!result.doc_id.is_empty());

        // Composite block should be in blockstore
        let stored = blockstore.get(&result.cid).await.unwrap();
        assert!(stored.is_some());

        // Each field block should be in blockstore
        for field_cid in &result.field_cids {
            let stored = blockstore.get(field_cid).await.unwrap();
            assert!(stored.is_some());
        }
    })
    .unwrap()
}

#[test]
fn test_build_blocks_derives_doc_id_from_genesis_cid() {
    workers::block_on(async {
        let mut doc = Document::new(crate::common::schema::open_collection(&["name"]));
        doc.set("name", NormalValue::String("Dana".to_string()))
            .unwrap();
        let blockstore = make_test_blockstore();

        let result = build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &crate::common::schema::version("schema-v1"),
            &blockstore,
        )
        .await
        .unwrap();
        assert_eq!(result.doc_id, derive_doc_id(&result.cid));
        assert!(result.doc_id.starts_with("bae-"));
    })
    .unwrap()
}

/// A Blob document's ID follows the one rule every document's does: it names
/// the genesis composite, so equal bytes give one ID and other bytes another.
#[test]
fn test_blob_doc_id_names_its_genesis_composite() {
    workers::block_on(async {
        async fn built(bytes: &[u8]) -> (String, String) {
            let mut doc = Document::new(crate::common::schema::open_collection(&["audio"]));
            doc.set(
                "audio",
                NormalValue::Blob(BlobValue::inline(bytes.to_vec())),
            )
            .unwrap();
            let result = build_blocks_from_document(
                &storage::Crdts::default(),
                &doc,
                &crate::common::schema::version("schema-v1"),
                &make_test_blockstore(),
            )
            .await
            .unwrap();
            (derive_doc_id(&result.cid), result.doc_id)
        }

        let (genesis, talk) = built(b"talk.wav").await;
        assert_eq!(talk, genesis);
        assert_eq!(talk, built(b"talk.wav").await.1);
        assert_ne!(talk, built(b"talk.wav ").await.1);
    })
    .unwrap()
}

#[test]
fn test_blob_block_data_keeps_its_bytes() {
    workers::block_on(async {
        let bytes = b"talk.wav".to_vec();
        let mut doc = Document::new(crate::common::schema::open_collection(&["audio"]));
        doc.set("audio", NormalValue::Blob(BlobValue::inline(bytes.clone())))
            .unwrap();
        let blockstore = make_test_blockstore();
        let result = build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &crate::common::schema::version("schema-v1"),
            &blockstore,
        )
        .await
        .unwrap();

        // A block carries the value whole, so a peer that receives it has the
        // bytes and needs no other block to read them.
        let field_bytes = blockstore
            .get(&result.field_cids[0])
            .await
            .unwrap()
            .unwrap();
        let field_block = Block::from_dag_cbor(&field_bytes).unwrap();
        let CrdtDelta::Lww(delta) = &field_block.delta else {
            panic!("a Blob field is an LWW block: {:?}", field_block.delta);
        };
        let blob = BlobValue::from_cbor(&delta.data).unwrap();
        assert_eq!(blob.inline_bytes(), Some(bytes.as_slice()));
        assert_eq!(blob, BlobValue::inline(bytes));
    })
    .unwrap()
}

#[test]
fn test_field_block_contains_lww_delta() {
    workers::block_on(async {
        let mut doc = Document::new(crate::common::schema::open_collection(&["name"]));
        doc.set("name", NormalValue::String("Bob".to_string()))
            .unwrap();

        let blockstore = make_test_blockstore();
        let collection_version_id = "schema-v1";

        let result = build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &crate::common::schema::version(collection_version_id),
            &blockstore,
        )
        .await
        .unwrap();

        // Get the field block
        let field_cid = &result.field_cids[0];
        let field_bytes = blockstore.get(field_cid).await.unwrap().unwrap();

        // Decode and verify it's an LWW block
        let field_block = Block::from_dag_cbor(&field_bytes).unwrap();
        match &field_block.delta {
            CrdtDelta::Lww(payload) => {
                assert_eq!(payload.field_name, "name");
                assert_eq!(payload.collection_version_id, collection_version_id);
                assert_eq!(payload.priority, 1);
            }
            _ => panic!("Expected LWW delta"),
        }
    })
    .unwrap()
}

#[test]
fn test_composite_block_has_field_links() {
    workers::block_on(async {
        let mut doc = Document::new(crate::common::schema::open_collection(&["name", "age"]));
        doc.set("name", NormalValue::String("Charlie".to_string()))
            .unwrap();
        doc.set("age", NormalValue::Int(25)).unwrap();

        let blockstore = make_test_blockstore();

        let result = build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &crate::common::schema::version("schema-v1"),
            &blockstore,
        )
        .await
        .unwrap();

        // Decode the composite block
        let composite_block = Block::from_dag_cbor(&result.block).unwrap();

        // Verify it's a Composite delta
        match &composite_block.delta {
            CrdtDelta::Composite(payload) => {
                assert_eq!(payload.status, 1); // Active
                assert_eq!(payload.priority, 1);
            }
            _ => panic!("Expected Composite delta"),
        }

        // Verify links to field blocks
        let links = composite_block.links.as_ref().expect("Should have links");
        assert_eq!(links.len(), 2);

        // Links should reference field CIDs
        let link_cids: Vec<Cid> = links.iter().map(|l| l.link).collect();
        for field_cid in &result.field_cids {
            assert!(link_cids.contains(field_cid));
        }
    })
    .unwrap()
}

#[test]
fn test_compute_document_blocks_places_encryption_metadata_in_blockstore_entries() {
    let mut doc = Document::new(crate::common::schema::open_collection(&["secret"]));
    doc.set("secret", NormalValue::String("classified".to_string()))
        .unwrap();

    let enc = EncryptionConfig {
        encrypt_doc: false,
        encrypt_fields: vec!["secret".to_string()],
    };

    let computed = compute_document_blocks(
        &storage::Crdts::default(),
        &doc,
        &crate::common::schema::version("schema-v1"),
        DocRef::new(1, 1),
        Some(&enc),
        None,
    )
    .expect("blocks should compute");

    assert!(
        computed.blockstore_entries.len() >= 3,
        "encryption metadata should be included in blockstore entries alongside field and composite blocks"
    );
}

#[test]
fn test_proof_profile_builders_hash_creates_and_updates_with_blake2s() {
    use defra_core::BlockCidProfile;

    workers::block_on(async {
        let mut schema = crate::common::schema::parsed("type Entry { title: String }");
        schema.proof_history = true;
        let mut doc = Document::new(Arc::new(schema.clone()));
        doc.set("title", NormalValue::String("first".into()))
            .unwrap();
        let identity = DocRef::new(1, 1);
        let computed = compute_document_blocks(
            &storage::Crdts::default(),
            &doc,
            &schema,
            identity,
            None,
            None,
        )
        .unwrap();
        let profile = BlockCidProfile::Blake2s256;
        for (key, bytes) in &computed.blockstore_entries {
            let cid = Cid::try_from(key.as_slice()).unwrap();
            blockstore::verify_dag_block_cid(&cid, bytes, profile).unwrap();
        }
        assert!(compute_document_blocks(
            &storage::Crdts::default(),
            &doc,
            &schema,
            identity,
            Some(&EncryptionConfig {
                encrypt_doc: true,
                encrypt_fields: vec![]
            }),
            None,
        )
        .is_err());

        let db = db::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let blocks = txn.blockstore().unwrap();
        let heads = txn.headstore().unwrap();
        let created = write_document_blocks(
            &blocks, &heads, &doc, &schema, identity, None, None, None, None,
        )
        .await
        .unwrap();
        assert_eq!(created.cid, computed.block_result.cid);
        doc.set_id(document::DocID::from_string(&created.doc_id).unwrap());
        doc.set("title", NormalValue::String("second".into()))
            .unwrap();
        let updated = write_document_blocks(
            &blocks,
            &heads,
            &doc,
            &schema,
            identity,
            Some(&["title".to_owned()].into_iter().collect()),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        for cid in std::iter::once(updated.cid).chain(updated.field_cids) {
            let raw = blocks.get(&cid.to_bytes()).await.unwrap().unwrap();
            blockstore::verify_dag_block_cid(&cid, &raw, profile).unwrap();
        }
        assert_ne!(created.cid, updated.cid);
    })
    .unwrap();
}

struct LocalSecp256r1Signer {
    private_key: crypto::Secp256r1PrivateKey,
}

impl defra_core::signing::RemoteSigner for LocalSecp256r1Signer {
    fn sign_sync(
        &self,
        data: &[u8],
        _authorization: Option<&defra_core::signing::SigningAuthorization>,
    ) -> defra_core::Result<Vec<u8>> {
        self.private_key.sign(data).map_err(|error| {
            defra_core::Error::RemoteSigning(format!("remote sign failed: {}", error))
        })
    }
}

#[test]
fn test_compute_signature_rejects_local_secp256r1_block_signing() {
    let private_key = crypto::generate_secp256r1().expect("should generate secp256r1 key");
    let public_key = private_key.public_key();

    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema-v1".to_string(),
            status: 1,
            priority: 1,
        }),
        Vec::new(),
        Vec::new(),
    );

    let signer = defra_core::signing::SigningConfig {
        key_type: defra_core::signing::SigningKeyType::Secp256r1,
        private_key_bytes: defra_core::signing::SigningConfig::private_key_bytes_from_slice(
            private_key.raw(),
        ),
        public_key_bytes: public_key.raw_owned(),
        public_key_hex: hex::encode(public_key.raw()),
        remote_signer: None,
        signing_authorization: None,
    };

    let err = compute_signature(&block, &signer)
        .expect_err("secp256r1 block signing must be rejected for Go parity");
    assert!(
        err.to_string().contains("secp256r1")
            || err.to_string().contains("ES256")
            || err.to_string().contains("secp256k1"),
        "unexpected error: {err}"
    );
}

/// The Go-verifiable policy is process-global, so tests that move it cannot run
/// beside each other.
async fn go_verifiable_gate() -> regolith::sync::MutexGuard<'static, ()> {
    static GATE: regolith::sync::Mutex<()> = regolith::sync::Mutex::new(());
    let guard = GATE.lock().await;
    defra_core::block::go_verifiable_policy::reset_for_test();
    guard
}

/// Denied by default. A Go peer refuses `ES256`, so a node that has not opted in
/// must not put such a block on the wire. This is the guard #1456 removed.
#[test]
fn test_compute_signature_refuses_remote_secp256r1_without_the_gate() {
    workers::block_on(async {
        let _serial = go_verifiable_gate().await;

        let private_key = crypto::generate_secp256r1().expect("should generate secp256r1 key");
        let public_key = private_key.public_key();
        let public_key_hex = hex::encode(public_key.raw());

        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema-v1".to_string(),
                status: 1,
                priority: 1,
            }),
            Vec::new(),
            Vec::new(),
        );

        let signer = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Secp256r1,
            private_key_bytes: Vec::new(),
            public_key_bytes: public_key.raw_owned(),
            public_key_hex,
            remote_signer: Some(Arc::new(LocalSecp256r1Signer { private_key })),
            signing_authorization: None,
        };

        let error = compute_signature(&block, &signer)
            .expect_err("a type Go cannot verify must be refused by default");
        assert!(
            error
                .to_string()
                .contains("DEFRA_ALLOW_NON_GO_VERIFIABLE_SIGNING"),
            "the refusal must name the way to allow it: {error}"
        );
    })
    .unwrap()
}

#[test]
fn test_compute_signature_signs_remote_secp256r1_once_the_gate_is_open() {
    workers::block_on(async {
        let _serial = go_verifiable_gate().await;
        defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

        let private_key = crypto::generate_secp256r1().expect("should generate secp256r1 key");
        let public_key = private_key.public_key();
        let public_key_hex = hex::encode(public_key.raw());

        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema-v1".to_string(),
                status: 1,
                priority: 1,
            }),
            Vec::new(),
            Vec::new(),
        );

        let signer = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Secp256r1,
            private_key_bytes: Vec::new(),
            public_key_bytes: public_key.raw_owned(),
            public_key_hex: public_key_hex.clone(),
            remote_signer: Some(Arc::new(LocalSecp256r1Signer { private_key })),
            signing_authorization: None,
        };

        let (_cid, sig_cbor) = compute_signature(&block, &signer)
            .expect("a delegated secp256r1 signature must be produced")
            .expect("a composite block is signed");

        let signature = defra_core::block::Signature::from_dag_cbor(&sig_cbor)
            .expect("the signature block must decode");
        assert_eq!(
            signature.header.sig_type,
            defra_core::block::SignatureType::ES256
        );
        assert_eq!(
            signature.header.identity,
            public_key_hex.clone().into_bytes()
        );

        let block_bytes = block.to_dag_cbor().expect("block encodes");
        let recovered = crypto::public_key_from_string(crypto::KeyType::Secp256r1, &public_key_hex)
            .expect("the identity in the header must resolve to a P-256 key");
        assert!(
            recovered
                .verify(&block_bytes, &signature.value)
                .expect("verification must not error"),
            "the delegated signature must verify against the block bytes"
        );
    })
    .unwrap()
}

struct CapturingRemoteSigner {
    private_key: crypto::Ed25519PrivateKey,
    seen_authorization: Arc<kovan::AtomOption<defra_core::signing::SigningAuthorization>>,
}

impl defra_core::signing::RemoteSigner for CapturingRemoteSigner {
    fn sign_sync(
        &self,
        data: &[u8],
        authorization: Option<&defra_core::signing::SigningAuthorization>,
    ) -> defra_core::Result<Vec<u8>> {
        match authorization {
            Some(authorization) => self.seen_authorization.store_some(authorization.clone()),
            None => self.seen_authorization.store_none(),
        }
        self.private_key.sign(data).map_err(|error| {
            defra_core::Error::RemoteSigning(format!("remote sign failed: {}", error))
        })
    }
}

struct LocalMlDsaSigner {
    private_key: crypto::keys::ml_dsa::MlDsa65PrivateKey,
    signs_over: Option<Vec<u8>>,
}

impl defra_core::signing::RemoteSigner for LocalMlDsaSigner {
    fn sign_sync(
        &self,
        data: &[u8],
        _authorization: Option<&defra_core::signing::SigningAuthorization>,
    ) -> defra_core::Result<Vec<u8>> {
        self.private_key
            .sign(self.signs_over.as_deref().unwrap_or(data))
            .map_err(|error| defra_core::Error::RemoteSigning(error.to_string()))
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.ml_dsa_verified")]
fn remote_ml_dsa_signatures_are_verified_before_emission() {
    workers::block_on(async {
        let _serial = go_verifiable_gate().await;
        defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

        let seed = [41; 32];
        let private_key = crypto::keys::ml_dsa::MlDsa65PrivateKey::from_bytes(&seed).unwrap();
        let public_key = private_key.public_key();
        let public_bytes = public_key.raw_owned();
        let public_hex = hex::encode(&public_bytes);
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema-v1".to_string(),
                status: 1,
                priority: 1,
            }),
            Vec::new(),
            Vec::new(),
        );
        let signer = |signs_over| defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::MlDsa65,
            private_key_bytes: Vec::new(),
            public_key_bytes: public_bytes.clone(),
            public_key_hex: public_hex.clone(),
            remote_signer: Some(Arc::new(LocalMlDsaSigner {
                private_key: crypto::keys::ml_dsa::MlDsa65PrivateKey::from_bytes(&seed).unwrap(),
                signs_over,
            })),
            signing_authorization: None,
        };

        let (_cid, sig_cbor) = compute_signature(&block, &signer(None))
            .expect("a valid remote ML-DSA-65 signature must be emitted")
            .expect("a composite block is signed");
        let signature = defra_core::block::Signature::from_dag_cbor(&sig_cbor).unwrap();
        assert_eq!(
            signature.header.sig_type,
            defra_core::block::SignatureType::MlDsa65
        );
        assert!(public_key
            .verify(&block.to_dag_cbor().unwrap(), &signature.value)
            .unwrap());

        let error = compute_signature(&block, &signer(Some(b"different block bytes".to_vec())))
            .expect_err("a remote signature over other bytes must be refused before emission");
        assert!(
            error.to_string().contains("signature verification failed"),
            "unexpected error: {error}"
        );

        let mut unnamed = signer(None);
        unnamed.public_key_bytes = Vec::new();
        unnamed.public_key_hex = String::new();
        assert!(
            matches!(
                compute_signature(&block, &unnamed),
                Err(db::Error::SignatureVerification(_))
            ),
            "a signature nobody can check must be refused before emission"
        );
    })
    .unwrap();
}

#[test]
fn test_compute_signature_passes_signing_authorization_to_remote_signer() {
    let private_key = crypto::generate_ed25519().expect("should generate ed25519 key");
    let public_key = private_key.public_key();
    let seen_authorization = Arc::new(kovan::AtomOption::none());

    let block = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema-v1".to_string(),
            status: 1,
            priority: 1,
        }),
        Vec::new(),
        Vec::new(),
    );

    let signer = defra_core::signing::SigningConfig {
        key_type: defra_core::signing::SigningKeyType::Ed25519,
        private_key_bytes: Vec::new(),
        public_key_bytes: public_key.raw_owned(),
        public_key_hex: hex::encode(public_key.raw()),
        remote_signer: Some(Arc::new(CapturingRemoteSigner {
            private_key,
            seen_authorization: seen_authorization.clone(),
        })),
        signing_authorization: Some(defra_core::signing::SigningAuthorization::Policy {
            policy_id: "policy-1".to_string(),
            resource: "transcript".to_string(),
            object_id: "transcript".to_string(),
            permission: "writer".to_string(),
        }),
    };

    compute_signature(&block, &signer)
        .expect("signature should succeed")
        .expect("composite block should be signed");

    assert_eq!(
        seen_authorization.load().map(|seen| seen.clone()),
        signer.signing_authorization
    );
}

/// A block-write failure becomes a query error naming the write, and a missing
/// input stays a request for it, so the statement can fetch it and run again.
#[test]
fn a_build_error_keeps_a_missing_input_and_names_the_write() {
    use db::block::builder::BuildError;
    let request = query::prepared::PreparedInputRequest::new(
        query::prepared::PreparedInputKind::Signature,
        b"block".as_slice(),
    );
    match BuildError::NeedsInput(request.clone()).into_query_error_in("failed to write") {
        query::error::QueryError::NeedsInput(asked) => assert_eq!(asked, request),
        other => panic!("expected an input request, got {other:?}"),
    }
    let error = BuildError::Message("disk full".to_string()).into_query_error_in("failed to write");
    assert!(
        !matches!(error, query::error::QueryError::NeedsInput(_)),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("failed to write: disk full"),
        "{error}"
    );
}
