//! Replicated documents a receiving node registers with a remote ACP
//! provider (`proofs/tla/ReplicaRegistration.tla`): a creator on another
//! deployment, whose document nobody would register, and the creator's later
//! changes, merged through the full ACP merge handler under strict access.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::replica_support::{
    is_retry, key, Chain, Embedder, Receiver, Source, POLICY, RESOURCE, USERS_SDL,
};
use defra_core::merge::MergeOutcome;

fn embedder(own: Vec<identity::Did>, nodes: Vec<identity::Did>) -> Arc<Embedder> {
    Arc::new(Embedder { own, nodes })
}

#[test]
fn a_foreign_creators_row_merges_once_the_receiver_registers_it_and_its_changes_follow() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, Some(embedder(vec![], vec![]))).await;
        assert_ne!(
            receiver.identity, node,
            "the node's identity is not its provider's actor"
        );
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        receiver.settle(&doc).await.unwrap();
        assert_eq!(
            chain.owner(&doc),
            Some(node.clone()),
            "the receiver registers as its actor"
        );
        assert!(chain.holds(&doc, "writer", &creator.did));
        assert_eq!(
            receiver.owed(&doc).await,
            acp::ReplicaOwed::default(),
            "the marker goes"
        );

        let update = source.update(&creator, &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
        let delete = source.delete(&creator, &doc).await;
        assert_eq!(
            receiver.receive(&source, &doc, &delete).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            chain.owner(&doc),
            Some(node),
            "a merged delete never unregisters"
        );
        assert!(receiver
            .acp()
            .is_doc_registered(POLICY, RESOURCE, &doc)
            .await
            .unwrap());
    })
    .unwrap()
}

#[test]
fn the_creators_update_while_the_unit_is_owed_is_put_back_and_then_merges() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, Some(embedder(vec![], vec![]))).await;
        let source = Source::open().await;
        let creator = key();
        chain.hold_registrations.store(true, Ordering::SeqCst);

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(chain.owner(&doc), None);
        let owed = receiver.owed(&doc).await;
        assert_eq!(owed.registration, Some(node.clone()));
        assert_eq!(owed.creator, Some(creator.did.clone()));
        assert!(owed.creator_grants);

        let update = source.update(&creator, &doc, "Alicia").await;
        let outcome = receiver.receive(&source, &doc, &update).await;
        assert!(
            is_retry(&outcome),
            "a change while the unit is owed waits: {outcome:?}"
        );

        // The registration lands; the creator's write grant does not yet.
        chain.hold("writer");
        chain.hold_registrations.store(false, Ordering::SeqCst);
        let outcome = receiver.receive(&source, &doc, &update).await;
        assert!(
            is_retry(&outcome),
            "the grants are part of the unit: {outcome:?}"
        );
        assert_eq!(chain.owner(&doc), Some(node));
        assert!(receiver.owed(&doc).await.creator_grants);

        chain.release("writer");
        let mut outcome = receiver.receive(&source, &doc, &update).await;
        if is_retry(&outcome) {
            outcome = receiver.receive(&source, &doc, &update).await;
        }
        assert_eq!(outcome, MergeOutcome::Merged);
    })
    .unwrap()
}

#[test]
fn another_signers_change_waits_while_the_receivers_registration_is_owed() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, Some(embedder(vec![], vec![]))).await;
        let source = Source::open().await;
        let (creator, writer) = (key(), key());
        chain.hold_registrations.store(true, Ordering::SeqCst);

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        let update = source.update(&writer, &doc, "Mallory").await;
        let outcome = receiver.receive(&source, &doc, &update).await;
        assert!(
            is_retry(&outcome),
            "the node's stand-in decides nobody: {outcome:?}"
        );
    })
    .unwrap()
}

#[test]
fn a_same_deployment_creators_row_is_never_registered_by_the_receiver() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let creator = key();
        let receiver = Receiver::open(
            &chain,
            &node,
            Some(embedder(vec![creator.did.clone()], vec![])),
        )
        .await;
        let source = Source::open().await;

        let (doc, genesis) = source.create(&creator, "Alice").await;
        let outcome = receiver.receive(&source, &doc, &genesis).await;
        assert!(
            is_retry(&outcome),
            "it waits for its creator's own registration: {outcome:?}"
        );
        assert_eq!(chain.owner(&doc), None);
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());

        // The creator's own node registers it; the replica then merges.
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
        assert_eq!(chain.owner(&doc), Some(creator.did));
    })
    .unwrap()
}

#[test]
fn an_unlisted_collection_waits_for_a_registration_as_before() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, None).await;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered in local ACP"
            )
        );
        assert_eq!(chain.owner(&doc), None);
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
    })
    .unwrap()
}

#[test]
fn an_update_reaching_the_receiver_before_its_genesis_registers_through_the_genesis() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, Some(embedder(vec![], vec![]))).await;
        let source = Source::open().await;
        let creator = key();

        let (doc, _) = source.create(&creator, "Alice").await;
        let update = source.update(&creator, &doc, "Alicia").await;
        let outcome = receiver.receive(&source, &doc, &update).await;
        assert!(
            is_retry(&outcome),
            "the update waits for its genesis' unit: {outcome:?}"
        );
        receiver.settle(&doc).await.unwrap();
        assert_eq!(
            chain.owner(&doc),
            Some(node),
            "the genesis merged and registered"
        );
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}

/// The refusal parks the change rather than rejecting it for good
/// (`proofs/tla/ParkedMerge.tla`; `parked_refusals.rs` covers the re-drive).
#[test]
fn a_revoked_writers_later_update_is_parked() {
    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let receiver = Receiver::open(&chain, &node, Some(embedder(vec![], vec![]))).await;
        let source = Source::open().await;
        let (creator, writer) = (key(), key());

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        receiver.settle(&doc).await.unwrap();
        chain.grant(&doc, "writer", &writer.did);
        let first = source.update(&writer, &doc, "Bob").await;
        assert_eq!(
            receiver.receive(&source, &doc, &first).await,
            MergeOutcome::Merged
        );

        chain.revoke(&doc, "writer", &writer.did);
        let second = source.update(&writer, &doc, "Bobby").await;
        let outcome = receiver.receive(&source, &doc, &second).await;
        assert!(crate::replica_support::is_parked(&outcome), "{outcome:?}");
    })
    .unwrap()
}

/// Two receivers of one deployment both register the same foreign document.
/// The provider takes the first; the second's grants, which it cannot give,
/// are discarded with a note, and it waits for the owner's: the creator's
/// update there is put back, never refused, until the owner's grant lands.
#[test]
fn a_second_receiver_waits_for_the_owners_grants_and_never_refuses_the_creator() {
    workers::block_on(async {
        let chain = Chain::new();
        let (first_actor, second_actor) = (key().did, key().did);
        let nodes = vec![first_actor.clone(), second_actor.clone()];
        let first =
            Receiver::open(&chain, &first_actor, Some(embedder(vec![], nodes.clone()))).await;
        let second = Receiver::open(&chain, &second_actor, Some(embedder(vec![], nodes))).await;
        let source = Source::open().await;
        let creator = key();
        chain.hold_registrations.store(true, Ordering::SeqCst);
        chain.hold("writer");

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            first.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            second.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );

        chain.hold_registrations.store(false, Ordering::SeqCst);
        // The creator's write grant cannot land yet: the settlement says so.
        assert!(first.settle(&doc).await.is_err());
        second.settle(&doc).await.unwrap();
        assert_eq!(chain.owner(&doc), Some(first_actor.clone()));
        let owed = second.owed(&doc).await;
        assert!(
            owed.adopted && owed.registration.is_none() && !owed.creator_grants,
            "{owed:?}"
        );
        let discarded = second
            .acp()
            .owed_entries(acp::outbox::OwedFilter::Actor(&second_actor))
            .await
            .unwrap();
        assert!(
            discarded
                .iter()
                .any(|entry| format!("{entry:?}").contains("another actor holds")),
            "{discarded:?}"
        );

        let update = source.update(&creator, &doc, "Alicia").await;
        let outcome = second.receive(&source, &doc, &update).await;
        assert!(
            is_retry(&outcome),
            "the creator waits for the owner's grant: {outcome:?}"
        );

        chain.release("writer");
        first.settle(&doc).await.unwrap();
        assert!(chain.holds(&doc, "writer", &creator.did));
        assert_eq!(
            second.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
        second.settle(&doc).await.unwrap();
        assert_eq!(second.owed(&doc).await, acp::ReplicaOwed::default());
    })
    .unwrap()
}

/// A receiver that sees the genesis only after another registered the
/// document, while the creator's write grant is still owed there, waits for
/// it too.
#[test]
fn a_receiver_that_sees_the_genesis_after_another_registered_it_waits_for_the_owners_grant() {
    workers::block_on(async {
        let chain = Chain::new();
        let (first_actor, second_actor) = (key().did, key().did);
        let nodes = vec![first_actor.clone(), second_actor.clone()];
        let first =
            Receiver::open(&chain, &first_actor, Some(embedder(vec![], nodes.clone()))).await;
        let second = Receiver::open(&chain, &second_actor, Some(embedder(vec![], nodes))).await;
        let source = Source::open().await;
        let creator = key();
        chain.hold("writer");

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            first.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert!(first.settle(&doc).await.is_err(), "the write grant is held");
        assert!(chain.holds(&doc, "reader", &second_actor));

        assert_eq!(
            second.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert!(second.owed(&doc).await.adopted);
        let update = source.update(&creator, &doc, "Alicia").await;
        assert!(is_retry(&second.receive(&source, &doc, &update).await));

        chain.release("writer");
        first.settle(&doc).await.unwrap();
        assert_eq!(
            second.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
    })
    .unwrap()
}

/// The host's genesis read access opt-in for `Users`: a receiver on a local
/// provider registers the genesis signer. The source's genesis sets no
/// immutable field, so an addressed opt-in names no reader.
struct OptIn(db::GenesisReadAccess);

#[async_trait::async_trait]
impl db::DocumentMutationProjector for OptIn {
    fn genesis_read_access(
        &self,
        collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<db::GenesisReadAccess> {
        (collection == "Users").then(|| self.0.clone())
    }

    async fn reconcile(&self, _: &db::DocumentMutationContext<'_>) -> db::Result<()> {
        Ok(())
    }

    async fn project(
        &self,
        _: &db::DocumentMutationContext<'_>,
        _: &str,
        _: &str,
    ) -> db::Result<()> {
        Ok(())
    }
}

async fn local_receiver(access: Option<db::GenesisReadAccess>) -> Receiver {
    let receiver = Receiver::open_with(
        |store| {
            Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
                acp::PersistentZanzibarStore::from_store(store),
            )))
        },
        Some(embedder(vec![], vec![])),
        false,
    )
    .await;
    if let Some(access) = access {
        receiver
            .db
            .set_document_projector(
                Arc::new(OptIn(access)),
                receiver.acp(),
                receiver.identity.clone(),
            )
            .unwrap();
    }
    receiver
}

/// With a local provider every signed genesis of a protected collection
/// registers its signer as owner, whether or not the host opted the
/// collection into genesis read access. The opt-in only decides the initial
/// reader.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_registers_a_replica_without_opting_it_in() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(creator.did.clone())
        );
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
        assert!(reads(&receiver, &doc, acp::Identity::Authenticated(creator.did)).await);
        assert!(!reads(&receiver, &doc, acp::Identity::Anonymous).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_registers_an_existing_unregistered_replica_before_judging_an_update() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(USERS_SDL).await;
        let source = Source::open().await;
        let owner = key();
        let attacker = key();
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );

        let acp = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(receiver.db.store().clone()),
        )));
        receiver.set_document_acp(acp);

        let refused = source.update(&attacker, &doc, "Mallory").await;
        assert_eq!(
            receiver.receive(&source, &doc, &refused).await,
            MergeOutcome::rejected(format!(
                "signer {} lacks update permission on protected document {doc}",
                attacker.did
            ))
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(owner.did)
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_signing_local_provider_registers_the_signer_of_a_create_without_a_creator() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::in_local_mode().await;
        let signer = key();

        let (doc, genesis) = source.create(&signer, "Alice").await;
        assert_eq!(
            source
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(signer.did.clone()),
            "the creating node registers the signing identity"
        );
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(signer.did.clone()),
            "the receiver registers the same verified signer"
        );
        assert!(reads(&receiver, &doc, acp::Identity::Authenticated(signer.did)).await);
        assert!(!reads(&receiver, &doc, acp::Identity::Anonymous).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_checks_replicated_updates_against_the_owner_policy() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let owner = key();
        let attacker = key();

        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        let allowed = source.update(&owner, &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &allowed).await,
            MergeOutcome::Merged
        );
        let refused = source.update(&attacker, &doc, "Mallory").await;
        assert_eq!(
            receiver.receive(&source, &doc, &refused).await,
            MergeOutcome::rejected(format!(
                "signer {} lacks update permission on protected document {doc}",
                attacker.did
            ))
        );

        receiver
            .acp()
            .add_actor_relationship(
                &identity::Did::new(owner.did.clone()).unwrap(),
                &identity::Did::new(attacker.did.clone()).unwrap(),
                POLICY,
                RESOURCE,
                &doc,
                "reader",
                &[],
            )
            .await
            .unwrap();
        assert!(reads(&receiver, &doc, acp::Identity::Authenticated(attacker.did)).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_waits_for_a_genesis_and_refuses_unsigned_changes() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let owner = key();

        let (doc, genesis) = source.create(&owner, "Alice").await;
        let update = source.update(&owner, &doc, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered; its genesis registers it first"
            )
        );
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );

        let unsigned = source.unsigned(vec![genesis.0], 3).await;
        assert_eq!(
            receiver.receive(&source, &doc, &unsigned).await,
            MergeOutcome::rejected(MergeOutcome::UNSIGNED_UNDER_LOCAL_POLICY)
        );
        let (unsigned_doc, unsigned_genesis) = source.create_unsigned("Unsigned").await;
        assert_eq!(
            receiver
                .receive_anonymous(&source, &unsigned_doc, &unsigned_genesis)
                .await,
            MergeOutcome::rejected(MergeOutcome::UNSIGNED_UNDER_LOCAL_POLICY)
        );
        assert!(!receiver.holds(&unsigned_doc).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_registers_an_empty_signed_genesis() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let owner = key();
        let (doc, genesis) = source.create_empty(&owner).await;

        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(owner.did)
        );
        assert!(receiver.holds(&doc).await);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_keeps_a_restored_owner_instead_of_registering_the_genesis_signer() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let signer = key();
        let restored_owner = key();
        let (doc, genesis) = source.create(&signer, "Alice").await;
        receiver
            .acp()
            .register_doc_object(&restored_owner.did, POLICY, RESOURCE, &doc, &[])
            .await
            .unwrap();

        assert_eq!(
            receiver
                .receive_restore(&source, &doc, &genesis, signer.did.as_str())
                .await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(restored_owner.did)
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_registers_the_signer_when_a_restore_carries_no_owner() {
    workers::block_on(async {
        let receiver = local_receiver(None).await;
        let source = Source::open().await;
        let signer = key();
        let (doc, genesis) = source.create(&signer, "Alice").await;

        assert_eq!(
            receiver
                .receive_restore(&source, &doc, &genesis, signer.did.as_str())
                .await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(signer.did)
        );
    })
    .unwrap();
}

/// With a local provider a collection the host opted into genesis read
/// access behaves as before: the replicated genesis registers its signer
/// inside the merge.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_registers_an_opted_in_genesis_signer() {
    workers::block_on(async {
        let receiver = local_receiver(Some(db::GenesisReadAccess::AddressedBy(
            "addressee".to_owned(),
        )))
        .await;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(creator.did)
        );
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
        assert!(
            !reads(&receiver, &doc, acp::Identity::Anonymous).await,
            "an addressed opt-in whose genesis names nobody grants no reader"
        );
    })
    .unwrap()
}

/// A no-owner genesis registers nobody even when the host opted its collection
/// into genesis read access. With no owner or reader registered, the replica is
/// public on a non-branchable collection.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis.no_owner")]
#[mantra_macros::req_test("defra.acp.vera_mode.no_owner")]
fn a_local_provider_registers_nobody_for_a_no_owner_genesis_and_reads_it_publicly() {
    workers::block_on(async {
        for access in [
            db::GenesisReadAccess::AddressedBy("addressee".to_owned()),
            db::GenesisReadAccess::Public,
        ] {
            let receiver = local_receiver(Some(access)).await;
            let chain = Chain::new();
            chain.public_absence.store(true, Ordering::SeqCst);
            let source = Source::in_vera_mode(&chain).await;
            let (doc, genesis) = source.create(&key(), "Alice").await;
            assert!(defra_core::Block::from_dag_cbor(&genesis.1)
                .unwrap()
                .states_no_owner());

            assert_eq!(
                receiver.receive(&source, &doc, &genesis).await,
                MergeOutcome::Merged
            );
            assert_eq!(
                receiver
                    .acp()
                    .get_doc_owner(POLICY, RESOURCE, &doc)
                    .await
                    .unwrap(),
                None,
                "the receiver registers nobody"
            );
            assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
            assert!(reads(&receiver, &doc, acp::Identity::Authenticated(key().did)).await);
            assert!(reads(&receiver, &doc, acp::Identity::Anonymous).await);

            let update = source.update(&key(), &doc, "Alicia").await;
            assert_eq!(
                receiver.receive(&source, &doc, &update).await,
                MergeOutcome::Merged,
                "a no-owner document stays public for later signed updates"
            );
        }
    })
    .unwrap()
}

async fn reads(receiver: &Receiver, doc: &str, identity: acp::Identity) -> bool {
    receiver
        .acp()
        .check_doc_access(
            &identity,
            acp::DocumentPermission::Read,
            POLICY,
            RESOURCE,
            doc,
        )
        .await
        .unwrap()
}

/// A public opt-in grants everyone read access with the registration even
/// when the genesis carries no Immutable block, as the source's does not.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_local_provider_grants_a_public_opt_in_to_everyone_without_an_immutable_block() {
    workers::block_on(async {
        let receiver = local_receiver(Some(db::GenesisReadAccess::Public)).await;
        let source = Source::open().await;
        let creator = key();

        let (doc, genesis) = source.create(&creator, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            receiver
                .acp()
                .get_doc_owner(POLICY, RESOURCE, &doc)
                .await
                .unwrap(),
            Some(creator.did)
        );
        assert!(reads(&receiver, &doc, acp::Identity::Authenticated(key().did)).await);
        assert!(reads(&receiver, &doc, acp::Identity::Anonymous).await);
    })
    .unwrap()
}

#[test]
fn an_unavailable_membership_lookup_never_authorizes_replica_registration() {
    struct Membership {
        available: std::sync::atomic::AtomicBool,
        local: identity::Did,
    }

    #[async_trait::async_trait]
    impl db::merge::ReplicaOwnership for Membership {
        fn is_own_actor(&self, _: &str, _: &identity::Did) -> bool {
            false
        }

        async fn allows_foreign_registration(
            &self,
            _: &schema::CollectionVersion,
            actor: &identity::Did,
            _: &dyn acp::DocumentACP,
        ) -> db::Result<bool> {
            if !self.available.load(Ordering::SeqCst) {
                return Err(db::Error::DocumentAcp(acp::Error::ProviderUnavailable(
                    "membership is offline".into(),
                )));
            }
            Ok(actor != &self.local)
        }

        fn creator_grants(
            &self,
            _: &str,
            creator: &identity::Did,
            _: &str,
        ) -> Vec<acp::ReplicaGrant> {
            vec![acp::ReplicaGrant::new(
                "writer",
                acp::Subject::Entity(creator.clone()),
            )]
        }
    }

    workers::block_on(async {
        let chain = Chain::new();
        let node = key().did;
        let local = key();
        let foreign = key();
        let membership = Arc::new(Membership {
            available: false.into(),
            local: local.did.clone(),
        });
        let receiver = Receiver::open(&chain, &node, Some(membership.clone())).await;
        let source = Source::open().await;
        let (doc, genesis) = source.create(&foreign, "foreign").await;
        assert!(is_retry(&receiver.receive(&source, &doc, &genesis).await));
        assert_eq!(receiver.owed(&doc).await, acp::ReplicaOwed::default());
        assert_eq!(chain.owner(&doc), None);
        membership.available.store(true, Ordering::SeqCst);
        let (own_doc, own_genesis) = source.create(&local, "local").await;
        assert!(is_retry(
            &receiver.receive(&source, &own_doc, &own_genesis).await
        ));
        assert_eq!(receiver.owed(&own_doc).await, acp::ReplicaOwed::default());
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        receiver.settle(&doc).await.unwrap();
        assert_eq!(chain.owner(&doc), Some(node));
        assert!(chain.holds(&doc, "writer", &foreign.did));
    })
    .unwrap()
}

const BRANCHABLE_USERS_SDL: &str =
    r#"type Users @branchable @policy(id: "replica-policy", resource: "users") { name: String }"#;

fn install_local_acp(receiver: &Receiver) {
    receiver.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
        acp::PersistentZanzibarStore::from_store(receiver.db.store().clone()),
    ))));
}

async fn owner_of(receiver: &Receiver, doc: &str) -> Option<identity::Did> {
    receiver
        .acp()
        .get_doc_owner(POLICY, RESOURCE, doc)
        .await
        .unwrap()
}

fn lacks_update(by: &identity::Did, doc: &str) -> MergeOutcome {
    MergeOutcome::rejected(format!(
        "signer {by} lacks update permission on protected document {doc}"
    ))
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_restore_judges_a_change_to_a_held_unregistered_document_as_a_peers() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(USERS_SDL).await;
        let source = Source::open().await;
        let (owner, stranger) = (key(), key());
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        install_local_acp(&receiver);

        let unsigned = source.unsigned(vec![genesis.0], 2).await;
        assert_eq!(
            receiver
                .receive_restore(&source, &doc, &unsigned, owner.did.as_str())
                .await,
            MergeOutcome::rejected(format!(
                "signer unsigned lacks update permission on protected document {doc}"
            ))
        );
        let refused = source.update(&stranger, &doc, "Mallory").await;
        assert_eq!(
            receiver
                .receive_restore(&source, &doc, &refused, owner.did.as_str())
                .await,
            lacks_update(&stranger.did, &doc)
        );
        assert_eq!(owner_of(&receiver, &doc).await, Some(owner.did));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_genesis_in_a_batch_does_not_stand_for_the_later_change_to_its_document() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(USERS_SDL).await;
        let source = Source::open().await;
        let (owner, stranger) = (key(), key());
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        install_local_acp(&receiver);

        let refused = source.update(&stranger, &doc, "Mallory").await;
        let outcomes = receiver
            .receive_changes(&source, &doc, &[genesis, refused])
            .await;
        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[1], lacks_update(&stranger.did, &doc));
        assert_eq!(owner_of(&receiver, &doc).await, Some(owner.did));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_change_a_collection_block_carries_is_judged_by_the_stored_owner() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(BRANCHABLE_USERS_SDL).await;
        let source = Source::with_sdl(BRANCHABLE_USERS_SDL).await;
        let (owner, stranger) = (key(), key());
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        install_local_acp(&receiver);

        let refused = source.composite(&stranger, vec![genesis.0], 2, 1).await;
        let outcome = receiver.receive_linked(&source, &refused).await;
        assert_ne!(outcome, MergeOutcome::Merged, "the carried change merged");
        assert!(!receiver.has_head(&doc, &refused).await);

        let allowed = source.composite(&owner, vec![genesis.0], 2, 1).await;
        assert_eq!(
            receiver.receive_linked(&source, &allowed).await,
            MergeOutcome::Merged
        );
        assert!(receiver.has_head(&doc, &allowed).await);
        assert_eq!(owner_of(&receiver, &doc).await, Some(owner.did));
    })
    .unwrap();
}

/// A signature block the node cannot read says nothing about the genesis's
/// signer, so the change is tried again rather than refused for good.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_change_is_tried_again_while_the_stored_signature_cannot_be_read() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(USERS_SDL).await;
        let source = Source::open().await;
        let owner = key();
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        install_local_acp(&receiver);
        let signature = receiver.lose_signature(&genesis).await;

        let update = source.update(&owner, &doc, "Alicia").await;
        assert!(matches!(
            receiver.try_receive(&source, &doc, &update).await,
            Err(db::merge::merge_handler::MergeError::Storage(_))
        ));
        receiver.put_block(&signature).await;
        assert_eq!(
            receiver.receive(&source, &doc, &update).await,
            MergeOutcome::Merged
        );
        assert_eq!(owner_of(&receiver, &doc).await, Some(owner.did));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn the_owner_of_a_history_longer_than_one_merge_turn_is_registered() {
    workers::block_on(async {
        let receiver = Receiver::open_without_acp_at_merge_depth(2).await;
        let source = Source::open().await;
        let (owner, stranger) = (key(), key());
        let (doc, genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &doc, &genesis).await,
            MergeOutcome::Merged
        );
        for revision in 0..5 {
            let update = source
                .update(&owner, &doc, &format!("Alice {revision}"))
                .await;
            assert_eq!(
                receiver.receive(&source, &doc, &update).await,
                MergeOutcome::Merged
            );
        }
        install_local_acp(&receiver);

        let refused = source.update(&stranger, &doc, "Mallory").await;
        assert_eq!(
            receiver.receive(&source, &doc, &refused).await,
            lacks_update(&stranger.did, &doc)
        );
        assert_eq!(owner_of(&receiver, &doc).await, Some(owner.did));
    })
    .unwrap();
}

/// A held document of a registered `@branchable` collection gets its signer as
/// owner, as a genesis that arrives after the registration does.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_registered_branchable_collection_keeps_no_held_document_unowned() {
    workers::block_on(async {
        let receiver = Receiver::open_collection_without_acp(BRANCHABLE_USERS_SDL).await;
        let source = Source::with_sdl(BRANCHABLE_USERS_SDL).await;
        let (owner, collection_owner) = (key(), key());
        let (held, held_genesis) = source.create(&owner, "Alice").await;
        assert_eq!(
            receiver.receive(&source, &held, &held_genesis).await,
            MergeOutcome::Merged
        );
        install_local_acp(&receiver);
        receiver
            .acp()
            .register_doc_object(
                &collection_owner.did,
                POLICY,
                RESOURCE,
                receiver.collection_id(),
                &[],
            )
            .await
            .unwrap();

        let (fresh, fresh_genesis) = source.create(&owner, "Bob").await;
        assert_eq!(
            receiver.receive(&source, &fresh, &fresh_genesis).await,
            MergeOutcome::Merged
        );
        let update = source.update(&owner, &held, "Alicia").await;
        assert_eq!(
            receiver.receive(&source, &held, &update).await,
            MergeOutcome::Merged
        );
        assert_eq!(owner_of(&receiver, &fresh).await, Some(owner.did.clone()));
        assert_eq!(owner_of(&receiver, &held).await, Some(owner.did));
    })
    .unwrap();
}
