//! A document whose signed first block states it has no owner, through the
//! gate in front of a provider in Vera mode.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use storage::RegolithStore;

use super::*;
use crate::dac::DocumentACP;
use crate::identity::Identity;
use crate::permission::DocumentPermission;
use crate::DocumentRegistration;

const POLICY: &str = "policy";
const RESOURCE: &str = "users";
const DOC: &str = "doc";

/// A provider in Vera mode that answers one registration state for every
/// object, names an owner for a live one, and grants nobody.
struct Vera {
    answer: AtomicU8,
    archived: AtomicBool,
}

const STATES: [DocumentRegistration; 4] = [
    DocumentRegistration::Live,
    DocumentRegistration::Public,
    DocumentRegistration::Awaited,
    DocumentRegistration::Closed,
];

impl Vera {
    fn answering(answer: DocumentRegistration) -> Self {
        let vera = Self {
            answer: AtomicU8::new(0),
            archived: AtomicBool::new(false),
        };
        vera.answer(answer);
        vera
    }

    fn archived(answer: DocumentRegistration) -> Self {
        let vera = Self::answering(answer);
        vera.archived.store(true, Ordering::SeqCst);
        vera
    }

    fn answer(&self, answer: DocumentRegistration) {
        let index = STATES.iter().position(|state| *state == answer).unwrap();
        self.answer.store(index as u8, Ordering::SeqCst);
    }

    fn answered(&self) -> DocumentRegistration {
        STATES[usize::from(self.answer.load(Ordering::SeqCst))]
    }
}

#[async_trait]
impl DocumentACP for Vera {
    fn vera_mode(&self) -> bool {
        true
    }

    async fn document_registration(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<DocumentRegistration> {
        Ok(self.answered())
    }

    async fn register_doc_object(
        &self,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &[crate::DerivedRelationship],
    ) -> Result<()> {
        self.answer(DocumentRegistration::Live);
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
        Ok(self.answered() == DocumentRegistration::Live)
    }

    async fn is_doc_archived(&self, _: &str, _: &str, _: &str) -> Result<bool> {
        Ok(self.archived.load(Ordering::SeqCst))
    }

    async fn get_doc_owner(&self, _: &str, _: &str, _: &str) -> Result<Option<Did>> {
        Ok((self.answered() == DocumentRegistration::Live).then(|| did("did:key:claimant")))
    }

    async fn check_doc_access(
        &self,
        _: &Identity,
        _: DocumentPermission,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    async fn add_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn gate(answer: DocumentRegistration) -> (Arc<Vera>, ExternalDocumentAcp) {
    let provider = Arc::new(Vera::answering(answer));
    let gate = ExternalDocumentAcp::new(
        provider.clone(),
        Arc::new(RegolithStore::in_memory().unwrap()),
    );
    (provider, gate)
}

/// Record, in a committed transaction, that [`DOC`]'s first block states it
/// has no owner.
async fn record(gate: &ExternalDocumentAcp) {
    let txn = gate.begin(false).await.unwrap();
    let view = txn.acpstore();
    gate.record_unowned(&view, POLICY, RESOURCE, DOC)
        .await
        .unwrap();
    drop(view);
    txn.commit().await.unwrap();
}

async fn state(gate: &ExternalDocumentAcp) -> DocumentRegistration {
    gate.document_registration(POLICY, RESOURCE, DOC)
        .await
        .unwrap()
}

async fn reads(gate: &ExternalDocumentAcp) -> bool {
    gate.check_doc_access(
        &Identity::Authenticated(did("did:key:stranger")),
        DocumentPermission::Read,
        POLICY,
        RESOURCE,
        DOC,
    )
    .await
    .unwrap()
}

/// Without the record, an object the provider holds no registration for
/// waits: it is not public and nobody is granted anything on it.
#[test]
fn an_absent_document_without_the_record_waits() {
    workers::block_on(async {
        let (_, gate) = gate(DocumentRegistration::Awaited);
        assert_eq!(state(&gate).await, DocumentRegistration::Awaited);
        assert!(!reads(&gate).await);
        assert!(!gate
            .is_doc_unregistered(POLICY, RESOURCE, DOC)
            .await
            .unwrap());
        assert!(!gate
            .is_doc_registered_or_public(POLICY, RESOURCE, DOC)
            .await
            .unwrap());
    })
    .unwrap()
}

/// With the record, the same object is public and open to everyone.
#[test]
fn an_absent_document_with_the_record_is_public() {
    workers::block_on(async {
        let (_, gate) = gate(DocumentRegistration::Awaited);
        record(&gate).await;
        assert_eq!(state(&gate).await, DocumentRegistration::Public);
        assert!(reads(&gate).await);
        assert!(gate
            .is_doc_unregistered(POLICY, RESOURCE, DOC)
            .await
            .unwrap());
        assert!(gate
            .is_doc_registered_or_public(POLICY, RESOURCE, DOC)
            .await
            .unwrap());
    })
    .unwrap()
}

/// A registration somebody made under the document's id on the provider
/// gives it no owner here: it stays public, names no owner and holds no
/// registration, and the gate refuses to register it itself.
#[test]
fn a_document_with_the_record_is_never_given_an_owner() {
    workers::block_on(async {
        let (provider, gate) = gate(DocumentRegistration::Awaited);
        record(&gate).await;
        let refused = gate
            .register_doc_object(&did("did:key:claimant"), POLICY, RESOURCE, DOC, &[])
            .await
            .expect_err("a document with no owner takes none");
        assert_eq!(
            refused.to_string(),
            "document doc was added without an owner and is public: it cannot be registered to \
             did:key:claimant"
        );
        assert_eq!(provider.answered(), DocumentRegistration::Awaited);

        provider.answer(DocumentRegistration::Live);
        assert_eq!(state(&gate).await, DocumentRegistration::Public);
        assert!(
            reads(&gate).await,
            "the provider grants nobody, the record everybody"
        );
        assert!(!gate.is_doc_registered(POLICY, RESOURCE, DOC).await.unwrap());
        assert_eq!(
            gate.get_doc_owner(POLICY, RESOURCE, DOC).await.unwrap(),
            None
        );
    })
    .unwrap()
}

/// A retired policy closes the document, record or not.
#[test]
fn a_retired_policy_stays_closed_with_the_record() {
    workers::block_on(async {
        let (_, gate) = gate(DocumentRegistration::Closed);
        record(&gate).await;
        assert_eq!(state(&gate).await, DocumentRegistration::Closed);
        assert!(!reads(&gate).await);
    })
    .unwrap()
}

/// An archive somebody made under a document id this node ignores does not
/// close the public document, while the same answer without an archive does.
#[test]
fn an_archive_of_an_ignored_registration_does_not_close_the_document() {
    workers::block_on(async {
        let provider = Arc::new(Vera::archived(DocumentRegistration::Closed));
        let gate =
            ExternalDocumentAcp::new(provider, Arc::new(RegolithStore::in_memory().unwrap()));
        record(&gate).await;
        assert_eq!(state(&gate).await, DocumentRegistration::Public);
        assert!(reads(&gate).await);
        assert!(gate
            .is_doc_registered_or_public(POLICY, RESOURCE, DOC)
            .await
            .unwrap());
    })
    .unwrap()
}

/// A provider outside Vera mode keeps no record: a document nobody
/// registered is public there without one.
#[test]
fn a_provider_outside_vera_mode_keeps_no_record() {
    workers::block_on(async {
        struct Elsewhere(Vera);

        #[async_trait]
        impl DocumentACP for Elsewhere {
            async fn register_doc_object(
                &self,
                identity: &Did,
                policy: &str,
                resource: &str,
                doc: &str,
                relationships: &[crate::DerivedRelationship],
            ) -> Result<()> {
                self.0
                    .register_doc_object(identity, policy, resource, doc, relationships)
                    .await
            }

            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> Result<bool> {
                Ok(false)
            }

            async fn check_doc_access(
                &self,
                _: &Identity,
                _: DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> Result<bool> {
                Ok(false)
            }

            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> Result<bool> {
                Ok(false)
            }

            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> Result<bool> {
                Ok(false)
            }

            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> Result<()> {
                Ok(())
            }
        }

        let gate = ExternalDocumentAcp::new(
            Arc::new(Elsewhere(Vera::answering(DocumentRegistration::Awaited))),
            Arc::new(RegolithStore::in_memory().unwrap()),
        );
        assert!(!gate.vera_mode());
        record(&gate).await;
        gate.register_doc_object(&did("did:key:owner"), POLICY, RESOURCE, DOC, &[])
            .await
            .expect("nothing was recorded, so the document takes an owner");
    })
    .unwrap()
}

/// A DocID that is not canonical names no registration, so whatever the
/// provider would answer, the gate refuses the text instead.
#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn a_doc_id_that_is_not_canonical_is_refused() {
    const SPELLED: &str = "bae-0F8FAD5B-D9CB-469F-A165-70867728950E";
    workers::block_on(async {
        for answer in STATES {
            let (_, gate) = gate(answer);
            let registration = gate.document_registration(POLICY, RESOURCE, SPELLED).await;
            let access = gate
                .check_doc_access(
                    &Identity::Anonymous,
                    DocumentPermission::Read,
                    POLICY,
                    RESOURCE,
                    SPELLED,
                )
                .await;
            let named = gate
                .check_named_permission(&did("did:key:stranger"), "read", POLICY, RESOURCE, SPELLED)
                .await;
            for refused in [
                registration.map(|_| ()),
                access.map(|_| ()),
                named.map(|_| ()),
            ] {
                assert!(
                    matches!(refused, Err(crate::Error::NonCanonicalDocId(_))),
                    "{answer:?}: {refused:?}"
                );
            }
        }
    })
    .unwrap()
}
