use kovan::Atom;
use std::sync::Arc;

use acp::read_access::{check_doc_read_access, DocAccess, ObjectAccessChecker};
use async_trait::async_trait;

struct FakeChecker {
    doc_access: DocAccess,
    collection_access: DocAccess,
    calls: Arc<Atom<Vec<String>>>,
}

impl FakeChecker {
    fn new(doc_access: DocAccess, collection_access: DocAccess) -> Self {
        Self {
            doc_access,
            collection_access,
            calls: Arc::new(Atom::new(Vec::new())),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.load_clone()
    }
}

#[async_trait]
impl ObjectAccessChecker for FakeChecker {
    async fn object_access(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        object_id: &str,
    ) -> acp::Result<DocAccess> {
        self.calls.rcu(|calls| {
            let mut next = calls.clone();
            next.push(object_id.to_string());
            next
        });
        Ok(if object_id == "col1" {
            self.collection_access
        } else {
            self.doc_access
        })
    }
}

#[test]
fn branchable_public_doc_requires_collection_read() {
    workers::block_on(async {
        let checker = FakeChecker::new(
            DocAccess {
                has_access: true,
                explicit: false,
            },
            DocAccess {
                has_access: false,
                explicit: true,
            },
        );

        let allowed = check_doc_read_access(&checker, "policy1", "resource1", "col1", true, "doc1")
            .await
            .unwrap();

        assert!(!allowed);
        assert_eq!(checker.calls(), vec!["doc1", "col1"]);
    })
    .unwrap()
}

#[test]
fn branchable_explicit_doc_grant_wins_over_collection_denial() {
    workers::block_on(async {
        let checker = FakeChecker::new(
            DocAccess {
                has_access: true,
                explicit: true,
            },
            DocAccess {
                has_access: false,
                explicit: true,
            },
        );

        let allowed = check_doc_read_access(&checker, "policy1", "resource1", "col1", true, "doc1")
            .await
            .unwrap();

        assert!(allowed);
        assert_eq!(checker.calls(), vec!["doc1"]);
    })
    .unwrap()
}

#[test]
fn non_branchable_public_doc_does_not_check_collection() {
    workers::block_on(async {
        let checker = FakeChecker::new(
            DocAccess {
                has_access: true,
                explicit: false,
            },
            DocAccess {
                has_access: false,
                explicit: true,
            },
        );

        let allowed =
            check_doc_read_access(&checker, "policy1", "resource1", "col1", false, "doc1")
                .await
                .unwrap();

        assert!(allowed);
        assert_eq!(checker.calls(), vec!["doc1"]);
    })
    .unwrap()
}

#[test]
fn branchable_collection_level_commit_checks_collection_object() {
    workers::block_on(async {
        let checker = FakeChecker::new(
            DocAccess {
                has_access: false,
                explicit: true,
            },
            DocAccess {
                has_access: true,
                explicit: true,
            },
        );

        let allowed = check_doc_read_access(&checker, "policy1", "resource1", "col1", true, "")
            .await
            .unwrap();

        assert!(allowed);
        assert_eq!(checker.calls(), vec!["col1"]);
    })
    .unwrap()
}

#[test]
fn unregistered_private_document_requires_a_branchable_collection_grant() {
    workers::block_on(async {
        for branchable in [false, true] {
            for collection_allowed in [false, true] {
                let checker = FakeChecker::new(
                    DocAccess {
                        has_access: false,
                        explicit: false,
                    },
                    DocAccess {
                        has_access: collection_allowed,
                        explicit: true,
                    },
                );
                assert_eq!(
                    check_doc_read_access(
                        &checker,
                        "policy1",
                        "resource1",
                        "col1",
                        branchable,
                        "doc1"
                    )
                    .await
                    .unwrap(),
                    branchable && collection_allowed,
                );
                assert_eq!(
                    checker.calls(),
                    if branchable {
                        vec!["doc1", "col1"]
                    } else {
                        vec!["doc1"]
                    }
                );
            }
        }
    })
    .unwrap()
}

#[test]
fn local_unregistered_document_keeps_public_read_access() {
    workers::block_on(async {
        use acp::{DirectChecker, Identity, LocalDocumentACP, MemoryAcpStore};
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let checker = DirectChecker {
            acp: &acp,
            identity: &Identity::Anonymous,
        };
        let access = checker
            .object_access("policy", "resource", "doc")
            .await
            .unwrap();
        assert!(access.has_access);
        assert!(!access.explicit);
        assert!(
            check_doc_read_access(&checker, "policy", "resource", "collection", false, "doc")
                .await
                .unwrap()
        );
    })
    .unwrap()
}

/// Under a policy this node holds no view of, an object is nobody's: every
/// permission check answers no and the read rule serves it to nobody. It
/// was served as public before (`defra.acp.documents.unknown_unread`).
#[test]
#[mantra_macros::req_test("defra.acp.documents.unknown_unread")]
fn an_object_under_a_policy_with_no_view_is_nobodys() {
    workers::block_on(async {
        use acp::{
            DirectChecker, DocumentACP, DocumentPermission, Identity, PersistentZanzibarStore,
            ZanzibarDocumentACP,
        };
        let acp = ZanzibarDocumentACP::new(Arc::new(PersistentZanzibarStore::from_store(
            Arc::new(storage::RegolithStore::in_memory().unwrap()),
        )));
        assert!(!acp.logs_objects("policy").await.unwrap());
        let reader = Identity::Authenticated(
            identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap(),
        );
        for identity in [Identity::Anonymous, reader] {
            for permission in [
                DocumentPermission::Read,
                DocumentPermission::Update,
                DocumentPermission::Delete,
            ] {
                assert!(
                    !acp.check_doc_access(&identity, permission, "policy", "resource", "doc")
                        .await
                        .unwrap(),
                    "{permission:?}"
                );
            }
            let checker = DirectChecker {
                acp: &acp,
                identity: &identity,
            };
            assert!(
                !checker
                    .object_access("policy", "resource", "doc")
                    .await
                    .unwrap()
                    .has_access
            );
            for branchable in [false, true] {
                assert!(
                    !check_doc_read_access(
                        &checker,
                        "policy",
                        "resource",
                        "collection",
                        branchable,
                        "doc"
                    )
                    .await
                    .unwrap(),
                    "branchable: {branchable}"
                );
            }
        }
    })
    .unwrap()
}
