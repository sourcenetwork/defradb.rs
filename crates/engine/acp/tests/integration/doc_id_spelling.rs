//! An engine asked about a document by a DocID that is not canonical refuses:
//! no object of that text is registered, so answering would call the document
//! public.

use std::sync::Arc;

use acp::{
    check_doc_read_access, DirectChecker, DocumentACP, DocumentPermission, Error, Identity,
    LocalDocumentACP, MemoryAcpStore, MemoryZanzibarStore, ZanzibarDocumentACP,
};
use identity::Did;

const UUID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn an_access_check_refuses_a_doc_id_that_is_not_canonical() {
    let local = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
    let zanzibar = ZanzibarDocumentACP::new(Arc::new(MemoryZanzibarStore::new()));
    let actor = Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
    let canonical = format!("bae-{UUID}");
    let spellings = [
        format!("bae-{}", UUID.to_ascii_uppercase()),
        format!("bae-{}", UUID.replace('-', "")),
        format!("bae-{{{UUID}}}"),
        format!("bae-urn:uuid:{UUID}"),
        format!("f01-{UUID}"),
    ];
    workers::block_on(async {
        for acp in [&local as &dyn DocumentACP, &zanzibar] {
            for spelling in &spellings {
                let checked = acp
                    .check_doc_access(
                        &Identity::Anonymous,
                        DocumentPermission::Update,
                        "policy",
                        "users",
                        spelling,
                    )
                    .await;
                assert!(
                    matches!(&checked, Err(Error::NonCanonicalDocId(id)) if id == spelling),
                    "{spelling}: {checked:?}"
                );
                assert_eq!(
                    checked.unwrap_err().to_string(),
                    format!("document ID {spelling} is not in its canonical form")
                );
            }
        }
        // Only the Zanzibar engine evaluates named permissions.
        for spelling in &spellings {
            let named = zanzibar
                .check_named_permission(&actor, "read", "policy", "users", spelling)
                .await;
            assert!(
                matches!(named, Err(Error::NonCanonicalDocId(_))),
                "{spelling}: {named:?}"
            );
        }
        // The canonical text, and an object that is no DocID, are answered.
        for object in [canonical.as_str(), "users-collection"] {
            let allowed = local
                .check_doc_access(
                    &Identity::Anonymous,
                    DocumentPermission::Update,
                    "policy",
                    "users",
                    object,
                )
                .await
                .unwrap();
            assert!(allowed, "{object} is registered by nobody");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn the_read_rule_refuses_a_doc_id_that_is_not_canonical() {
    let local = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
    let zanzibar = ZanzibarDocumentACP::new(Arc::new(MemoryZanzibarStore::new()));
    let owner = Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
    let canonical = format!("bae-{UUID}");
    let spelled = format!("bae-{}", UUID.to_ascii_uppercase());
    workers::block_on(async {
        for acp in [&local as &dyn DocumentACP, &zanzibar] {
            acp.register_doc_object(&owner, "policy", "users", &canonical, &[])
                .await
                .unwrap();
            let registration = acp.document_registration("policy", "users", &spelled).await;
            assert!(
                matches!(registration, Err(Error::NonCanonicalDocId(_))),
                "{registration:?}"
            );
            let checker = DirectChecker {
                acp,
                identity: &Identity::Anonymous,
            };
            let read = |doc_id: &str| {
                let doc_id = doc_id.to_owned();
                let checker = &checker;
                async move {
                    check_doc_read_access(checker, "policy", "users", "collection", false, &doc_id)
                        .await
                }
            };
            assert!(
                matches!(read(&spelled).await, Err(Error::NonCanonicalDocId(_))),
                "a spelling of a private document is not answered as public"
            );
            assert!(!read(&canonical).await.unwrap());
            // Its owner is still answered under the canonical text.
            assert!(acp
                .check_doc_access(
                    &Identity::Authenticated(owner.clone()),
                    DocumentPermission::Read,
                    "policy",
                    "users",
                    &canonical,
                )
                .await
                .unwrap());
        }
    })
    .unwrap()
}
