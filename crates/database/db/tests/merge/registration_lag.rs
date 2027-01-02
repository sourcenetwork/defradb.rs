//! Vera holds no registration for two kinds of document: one added without
//! an identity, which has no owner, and one whose creator's registration
//! has not reached it yet (`proofs/tla/VeraObjectVisibility.tla`). The
//! document's signed first block tells them apart. A strict receiver takes
//! the first as public, with its updates, and registers nobody for it; it
//! holds the second until its registration lands and is then governed by
//! it. An unsigned document of a collection under a policy names nobody to
//! wait for and states nothing: it is refused.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::replica_support::{key, Chain, Embedder, Receiver, Source, POLICY, RESOURCE, USERS_SDL};
use acp::{DocumentPermission, DocumentRegistration, Identity};
use blockstore::Blockstore as _;
use bytes::Bytes;
use defra_core::block::Block;
use defra_core::merge::MergeOutcome;

fn public_absence() -> Arc<Chain> {
    let chain = Chain::new();
    chain.public_absence.store(true, Ordering::SeqCst);
    chain
}

#[test]
fn a_named_creators_document_waits_for_its_registration_and_is_then_governed() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered in local ACP"
            ),
            "never public while the creator's registration is on its way"
        );
        assert!(
            !receiver.holds(&doc).await,
            "nothing to read during the lag"
        );

        chain
            .as_node(&creator.did)
            .register_doc_object(&creator.did, POLICY, RESOURCE, &doc, &[])
            .await
            .unwrap();
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet readable by local node"
            ),
            "the registration governs it: the node holds no grant yet"
        );
        assert!(!receiver.holds(&doc).await);

        chain.grant(&doc, "reader", &node);
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert!(receiver.holds(&doc).await);
        assert_eq!(chain.owner(&doc), Some(creator.did));
    })
    .unwrap()
}

fn refused() -> MergeOutcome {
    MergeOutcome::rejected(MergeOutcome::UNSIGNED_UNDER_POLICY)
}

/// An unsigned genesis and an unsigned update are refused for good, whether
/// or not the document is registered.
#[test]
fn an_unsigned_document_of_a_policy_collection_is_refused() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::open().await;

        let (doc, genesis) = source.create_unsigned("Alice").await;
        assert_eq!(
            receiver.receive_anonymous(&source, &doc, &genesis).await,
            refused()
        );
        assert!(!receiver.holds(&doc).await, "never taken as public");

        let creator = key();
        let (doc, genesis) = source.create(&creator, "Bob").await;
        chain
            .as_node(&creator.did)
            .register_doc_object(&creator.did, POLICY, RESOURCE, &doc, &[])
            .await
            .unwrap();
        chain.grant(&doc, "reader", &node);
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        let update = source.unsigned(vec![genesis.0], 2).await;
        assert_eq!(receiver.receive(&source, &doc, &update).await, refused());
    })
    .unwrap()
}

/// The rule covers collections under a policy only, and every wired ACP
/// receiver, local or strict.
#[test]
fn an_unsigned_document_merges_without_a_policy_and_is_refused_under_one() {
    workers::block_on(async {
        const OPEN_SDL: &str = "type Users { name: String }";
        let chain = public_absence();
        let node = key().did;
        let acp = chain.as_node(&node);
        let receiver = Receiver::open_collection(OPEN_SDL, move |_| acp, None, true).await;
        let source = Source::with_sdl(OPEN_SDL).await;
        let (doc, genesis) = source.create_unsigned("Alice").await;
        assert_eq!(
            receiver.receive_anonymous(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        let update = source.unsigned(vec![genesis.0], 2).await;
        assert_eq!(
            receiver.receive_anonymous(&source, &doc, &update).await,
            MergeOutcome::Merged
        );

        let acp = chain.as_node(&node);
        let lenient = Receiver::open_with(move |_| acp, None, false).await;
        let source = Source::open().await;
        let (doc, genesis) = source.create_unsigned("Carol").await;
        assert_eq!(
            lenient.receive_anonymous(&source, &doc, &genesis).await,
            refused()
        );
        assert!(!lenient.holds(&doc).await);
    })
    .unwrap()
}

/// An update reaching the receiver ahead of its genesis: a signed one waits
/// with the genesis, an unsigned one is refused.
#[test]
fn a_named_creators_updates_wait_with_its_genesis() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        let signed = source.update(&creator, &doc, "Alicia").await;
        let receiver = Receiver::open(&chain, &node, None).await;
        assert_eq!(
            receiver.receive(&source, &doc, &signed).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered in local ACP"
            )
        );
        assert!(!receiver.holds(&doc).await);

        let unsigned = source.unsigned(vec![genesis.0], 2).await;
        let receiver = Receiver::open(&chain, &node, None).await;
        assert_eq!(receiver.receive(&source, &doc, &unsigned).await, refused());
        assert!(!receiver.holds(&doc).await);
    })
    .unwrap()
}

/// A document whose unsigned genesis a node stored before it ran strict
/// access is not migrated: its later signed changes wait for a registration,
/// and its unsigned ones are refused.
#[test]
fn an_unsigned_document_stored_before_strict_access_stays_held() {
    workers::block_on(async {
        let chain = public_absence();
        let receiver = Receiver::open_collection_without_acp(USERS_SDL).await;
        let source = Source::open().await;
        let (doc, genesis) = source.create_unsigned("Alice").await;
        assert_eq!(
            receiver.receive_anonymous(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );

        receiver.set_document_acp(chain.as_node(&receiver.identity));
        receiver.set_strict(true);
        let signed = source.update(&key(), &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &signed).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered in local ACP"
            )
        );
        let unsigned = source.unsigned(vec![genesis.0], 2).await;
        assert_eq!(receiver.receive(&source, &doc, &unsigned).await, refused());
    })
    .unwrap()
}

/// The registration state the receiver's provider gives `doc`.
async fn registration(receiver: &Receiver, doc: &str) -> DocumentRegistration {
    receiver
        .acp()
        .document_registration(POLICY, RESOURCE, doc)
        .await
        .unwrap()
}

/// Whether a stranger reads `doc` on the receiver.
async fn stranger_reads(receiver: &Receiver, doc: &str) -> bool {
    receiver
        .acp()
        .check_doc_access(
            &Identity::Authenticated(key().did),
            DocumentPermission::Read,
            POLICY,
            RESOURCE,
            doc,
        )
        .await
        .unwrap()
}

/// A document added without an identity on a node in Vera mode states in
/// its signed first block that it has no owner. A strict receiver merges it
/// at once, registers nobody, reads it as public, and takes every signed
/// update to it.
#[test]
fn a_document_that_states_no_owner_is_public_on_a_receiver_with_its_updates() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::in_vera_mode(&chain).await;
        let writer = key();

        let (doc, genesis) = source.create(&writer, "Alice").await;
        assert!(
            Block::from_dag_cbor(&genesis.1).unwrap().states_no_owner(),
            "the writer states the document has no owner"
        );
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert!(receiver.holds(&doc).await);
        assert_eq!(chain.owner(&doc), None, "nobody is registered for it");
        assert_eq!(
            registration(&receiver, &doc).await,
            DocumentRegistration::Public
        );
        assert!(stranger_reads(&receiver, &doc).await);

        let update = source.update(&key(), &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged,
            "a signed update by anybody"
        );
    })
    .unwrap()
}

/// The same document without the statement is one whose creator's
/// registration is awaited: a receiver that holds it, as after a replay its
/// replicator authorized, lets nobody read it until the registration lands.
#[test]
fn a_document_without_the_statement_is_not_read_before_its_registration() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::open().await;
        let creator = key();
        let (doc, _) = source.create(&creator, "Alice").await;

        assert_eq!(
            registration(&receiver, &doc).await,
            DocumentRegistration::Awaited
        );
        assert!(!stranger_reads(&receiver, &doc).await);
    })
    .unwrap()
}

/// An update that reaches a receiver ahead of the genesis of a document
/// with no owner lets the genesis merge first, and merges on the next try.
#[test]
fn an_update_ahead_of_a_genesis_that_states_no_owner_merges_after_it() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::in_vera_mode(&chain).await;
        let (doc, _) = source.create(&key(), "Alice").await;
        let update = source.update(&key(), &doc, "Alicia").await;

        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered; its genesis registers it first"
            )
        );
        assert!(receiver.holds(&doc).await, "its genesis merged");
        assert_eq!(registration(&receiver, &doc).await, DocumentRegistration::Public);
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}

/// `composite` with its statement flipped under the signature it carries,
/// stored on `source`; the document id the changed block names.
async fn with_statement_flipped(
    source: &Source,
    composite: &(cid::Cid, Bytes),
) -> (String, (cid::Cid, Bytes)) {
    let mut block = Block::from_dag_cbor(&composite.1).unwrap();
    block.no_owner = !block.no_owner;
    let cid = block.generate_cid().unwrap();
    let bytes = Bytes::from(block.to_dag_cbor().unwrap());
    source.blocks.put(&cid, &bytes).await.unwrap();
    (db::block::builder::derive_doc_id(&cid), (cid, bytes))
}

/// Whether a merge rejected the block for good because its signature does
/// not verify.
fn fails_its_signature(outcome: &MergeOutcome) -> bool {
    matches!(
        outcome,
        MergeOutcome::Rejected { reason } if reason.contains("signature verification failed")
    )
}

/// The signature covers the statement. A genesis the statement was removed
/// from, and one it was added to, fail signature verification and are not
/// merged: no peer can turn a public document into an owned one or an owned
/// one into a public one.
#[test]
fn a_genesis_whose_statement_was_altered_fails_its_signature() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;

        let stating = Source::in_vera_mode(&chain).await;
        let (_, stated) = stating.create(&key(), "Alice").await;
        let (doc, stripped) = with_statement_flipped(&stating, &stated).await;
        assert!(!Block::from_dag_cbor(&stripped.1).unwrap().no_owner);
        assert!(
            fails_its_signature(&receiver.receive(&stating, &doc, &stripped).await),
            "the statement was stripped"
        );
        assert!(!receiver.holds(&doc).await);

        let owning = Source::open().await;
        let (_, owned) = owning.create(&key(), "Bob").await;
        let (doc, added) = with_statement_flipped(&owning, &owned).await;
        assert!(Block::from_dag_cbor(&added.1).unwrap().states_no_owner());
        assert!(
            fails_its_signature(&receiver.receive(&owning, &doc, &added).await),
            "the statement was added"
        );
        assert!(!receiver.holds(&doc).await, "never taken as public");
    })
    .unwrap()
}

/// A document with no owner is never given one. The receiver's provider
/// refuses to register it, and a registration somebody makes under its id
/// on the deployment changes nothing here: it stays public and keeps taking
/// signed updates from signers that hold no grant.
#[test]
fn a_document_that_states_no_owner_is_never_given_one() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::in_vera_mode(&chain).await;
        let (doc, genesis) = source.create(&key(), "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );

        let claimant = key();
        let refused = receiver
            .acp()
            .register_doc_object(&claimant.did, POLICY, RESOURCE, &doc, &[])
            .await
            .expect_err("a document with no owner takes none");
        assert!(
            matches!(refused, acp::Error::UnownedDocument { .. }),
            "{refused:?}"
        );
        assert_eq!(chain.owner(&doc), None);

        chain
            .as_node(&claimant.did)
            .register_doc_object(&claimant.did, POLICY, RESOURCE, &doc, &[])
            .await
            .unwrap();
        assert_eq!(
            registration(&receiver, &doc).await,
            DocumentRegistration::Public
        );
        assert!(stranger_reads(&receiver, &doc).await);
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            None
        );
        let update = source.update(&key(), &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}

/// A receiver that registers the replicated documents of a collection as
/// its own actor registers nobody for one that states it has no owner, and
/// owes nothing on it.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis.no_owner")]
fn a_replica_registering_receiver_registers_nobody_for_a_document_with_no_owner() {
    workers::block_on(async {
        let chain = public_absence();
        let node = key().did;
        let ownership = Arc::new(Embedder {
            own: vec![node.clone()],
            nodes: vec![node.clone()],
        });
        let receiver = Receiver::open(&chain, &node, Some(ownership)).await;
        let source = Source::in_vera_mode(&chain).await;
        let (doc, genesis) = source.create(&key(), "Alice").await;

        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        receiver.settle(&doc).await.unwrap();
        assert_eq!(chain.owner(&doc), None);
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
        let update = source.update(&key(), &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}

/// The statement is made only by a node in Vera mode, only for a document
/// added without an identity, and only in a block that is signed; the node
/// that makes it records it, so the document is public there from its
/// commit on.
#[test]
fn only_a_signed_create_without_an_identity_in_vera_mode_states_no_owner() {
    workers::block_on(async {
        let chain = public_absence();
        let outside = Source::open().await;
        let (_, plain) = outside.create(&key(), "Alice").await;
        assert!(
            !Block::from_dag_cbor(&plain.1).unwrap().no_owner,
            "a node outside Vera mode states nothing"
        );

        let inside = Source::in_vera_mode(&chain).await;
        let (doc, stated) = inside.create(&key(), "Bob").await;
        let block = Block::from_dag_cbor(&stated.1).unwrap();
        assert!(block.states_no_owner() && block.signature.is_some());
        assert_eq!(
            inside
                .acp()
                .document_registration(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            DocumentRegistration::Public,
            "the writer recorded its own statement"
        );
        let update = inside.update(&key(), &doc, "Bobby").await;
        assert!(
            !Block::from_dag_cbor(&update.1).unwrap().no_owner,
            "only the first block states it"
        );

        let (unsigned_doc, unsigned) = inside.create_unsigned("Carol").await;
        assert!(
            !Block::from_dag_cbor(&unsigned.1).unwrap().no_owner,
            "a block with no signature states nothing"
        );
        assert_eq!(
            inside
                .acp()
                .document_registration(POLICY, RESOURCE, &unsigned_doc)
                .await
                .unwrap(),
            DocumentRegistration::Awaited
        );
    })
    .unwrap()
}

/// The transaction that stores a first block with the statement reads the
/// document as public before it commits, and so opens it to everyone there;
/// no other transaction does until the commit.
#[test]
fn a_statement_is_read_through_the_transaction_that_records_it() {
    workers::block_on(async {
        let chain = public_absence();
        let receiver = Receiver::open(&chain, &key().did, None).await;
        let acp = receiver.acp();
        let txn = receiver.db.new_txn(false).await.unwrap();
        acp.record_unowned(&txn.acpstore().unwrap(), POLICY, RESOURCE, "doc")
            .await
            .unwrap();
        let projection = txn.acp_registration_projection();

        for (through, public) in [(Some(&*projection), true), (None, false)] {
            assert_eq!(
                query::txn::document_registration_with_projection(
                    acp.as_ref(),
                    through,
                    POLICY,
                    RESOURCE,
                    "doc",
                )
                .await
                .unwrap()
                    == DocumentRegistration::Public,
                public
            );
            assert_eq!(
                query::txn::check_doc_access_with_projection(
                    acp.as_ref(),
                    through,
                    &Identity::Anonymous,
                    DocumentPermission::Update,
                    POLICY,
                    RESOURCE,
                    "doc",
                    false,
                )
                .await
                .unwrap(),
                public
            );
        }
        txn.discard().unwrap();
        assert_eq!(
            registration(&receiver, "doc").await,
            DocumentRegistration::Awaited,
            "a statement that did not commit records nothing"
        );
    })
    .unwrap()
}

/// A genesis the statement was added to, reached as the parent of a validly
/// signed update, is not merged either, and nothing is recorded for it.
#[test]
fn an_update_built_on_a_genesis_with_an_added_statement_is_not_merged() {
    workers::block_on(async {
        let chain = public_absence();
        let receiver = Receiver::open(&chain, &key().did, None).await;
        let owning = Source::open().await;
        let (_, owned) = owning.create(&key(), "Bob").await;
        let (doc, forged) = with_statement_flipped(&owning, &owned).await;
        let update = owning.composite(&key(), vec![forged.0], 2, 1).await;

        let outcome = receiver.try_receive(&owning, &doc, &update).await;
        assert!(!matches!(outcome, Ok(MergeOutcome::Merged)), "{outcome:?}");
        assert!(!receiver.holds(&doc).await);
        assert_eq!(
            registration(&receiver, &doc).await,
            DocumentRegistration::Awaited
        );
    })
    .unwrap()
}

/// A first block that states its document has no owner is never committed
/// for a document somebody creates: every peer would take a document with
/// an owner as public.
#[test]
fn a_statement_prepared_for_nobody_is_not_committed_for_a_creator() {
    workers::block_on(async {
        let chain = public_absence();
        let source = Source::in_vera_mode(&chain).await;
        let owner = key().did;
        let error = source
            .create_prepared_for_nobody_as(&key(), &owner, "Alice")
            .await
            .expect_err("the block says the document has no owner");
        assert!(
            error
                .to_string()
                .contains(&format!("states it has no owner, but {owner} creates it")),
            "{error}"
        );
    })
    .unwrap()
}
