//! A relationship added after the create, through a relation the resource's
//! `create` follows, is decided as a create under the object it names
//! (`proofs/lean/CreateDecision.lean`, `linkAdmits`).

use std::sync::Arc;

use acp::nac::NodeACP;
use acp::policy_yaml::{build_policy, parse_policy_yaml};
use acp::{
    DerivedRelationship, DocumentACP, DocumentPermission, Error, Identity, PersistentZanzibarStore,
    Subject, ZanzibarDocumentACP, ZanzibarStore,
};
use datastore::BasicTxn;
use identity::Did;
use storage::RegolithStore;

const LIBRARY: &str = r#"
name: library
resources:
  - name: author
    relations:
      - name: publisher
        types: [actor]
    permissions:
      - name: publish
        expr: publisher
      - name: read
      - name: update
      - name: delete
  - name: shelf
    relations:
      - name: keeper
        types: [actor]
    permissions:
      - name: fill
        expr: keeper
      - name: read
      - name: update
      - name: delete
  - name: book
    relations:
      - name: author
        types: [author]
      - name: shelf
        types: [shelf]
      - name: related
        types: [author]
      - name: curator
        types: [actor]
        manages: [author]
    permissions:
      - name: read
        expr: author->publish
      - name: update
      - name: delete
    collection:
      create: CREATE
"#;

struct Library {
    store: Arc<RegolithStore>,
    persistent: Arc<PersistentZanzibarStore>,
    acp: ZanzibarDocumentACP,
    policy: String,
}

fn did(name: &str) -> Did {
    Did::new(format!("did:key:{name}")).unwrap()
}

fn object(resource: &str, id: &str) -> Subject {
    Subject::entity_set(resource, id, "")
}

fn derived(relation: &str, id: &str) -> DerivedRelationship {
    DerivedRelationship {
        relation: relation.to_owned(),
        target_resource: relation.to_owned(),
        target_doc_id: id.to_owned(),
    }
}

impl Library {
    /// The writer owns author `own` and shelf `mine`; the stranger owns author
    /// `foreign` and shelf `theirs`.
    async fn new(create: &str) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let persistent = Arc::new(PersistentZanzibarStore::from_store(store.clone()));
        let yaml = LIBRARY.replace("CREATE", create);
        let policy = build_policy(&parse_policy_yaml(&yaml).unwrap(), 1).unwrap();
        persistent.store_policy(&policy).await.unwrap();
        let library = Self {
            store,
            acp: ZanzibarDocumentACP::new(persistent.clone()),
            persistent,
            policy: policy.id,
        };
        for (owner, resource, id) in [
            ("writer", "author", "own"),
            ("stranger", "author", "foreign"),
            ("writer", "shelf", "mine"),
            ("stranger", "shelf", "theirs"),
        ] {
            library.register(owner, resource, id, &[]).await;
        }
        library
    }

    async fn register(
        &self,
        owner: &str,
        resource: &str,
        id: &str,
        relationships: &[DerivedRelationship],
    ) {
        self.acp
            .register_doc_object(&did(owner), &self.policy, resource, id, relationships)
            .await
            .unwrap();
    }

    async fn link(&self, actor: &str, relation: &str, target: Subject) -> acp::Result<bool> {
        self.acp
            .add_relationship(
                &did(actor),
                target,
                &self.policy,
                "book",
                "dune",
                relation,
                &[],
            )
            .await
    }

    async fn unlink(&self, actor: &str, relation: &str, target: Subject) -> acp::Result<bool> {
        self.acp
            .delete_relationship(
                &did(actor),
                target,
                &self.policy,
                "book",
                "dune",
                relation,
                &[],
            )
            .await
    }

    async fn grant(&self, owner: &str, resource: &str, id: &str, relation: &str, to: &str) {
        self.acp
            .add_actor_relationship(
                &did(owner),
                &did(to),
                &self.policy,
                resource,
                id,
                relation,
                &[],
            )
            .await
            .unwrap();
    }

    async fn stranger_reads(&self) -> bool {
        self.acp
            .check_doc_access(
                &Identity::Authenticated(did("stranger")),
                DocumentPermission::Read,
                &self.policy,
                "book",
                "dune",
            )
            .await
            .unwrap()
    }
}

fn refusal(result: acp::Result<bool>) -> String {
    match result {
        Err(error @ Error::LinkNotAuthorized(_)) => error.to_string(),
        other => panic!("expected a refused link, got {other:?}"),
    }
}

fn run<Test>(test: Test)
where
    Test: std::future::Future<Output = ()>,
{
    workers::block_on(test).unwrap();
}

#[test]
fn an_owner_links_only_objects_it_may_create_under() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;

        let foreign = refusal(
            library
                .link("writer", "author", object("author", "foreign"))
                .await,
        );
        assert_eq!(
            foreign,
            "permission denied: did:key:writer may not link book/dune through relation \
             'author': its collection's create requires 'author->publish'"
        );
        let absent = refusal(
            library
                .link("writer", "author", object("author", "absent"))
                .await,
        );
        assert_eq!(foreign, absent, "a refusal does not say what exists");
        assert!(!library.stranger_reads().await);

        library
            .grant("stranger", "author", "foreign", "publisher", "writer")
            .await;
        assert!(library
            .link("writer", "author", object("author", "foreign"))
            .await
            .unwrap());
        assert!(library.stranger_reads().await);
    });
}

#[test]
fn a_cleared_link_is_decided_again() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        assert!(library
            .unlink("writer", "author", object("author", "own"))
            .await
            .unwrap());
        refusal(
            library
                .link("writer", "author", object("author", "foreign"))
                .await,
        );
        assert!(library
            .link("writer", "author", object("author", "own"))
            .await
            .unwrap());
        assert!(!library
            .link("writer", "author", object("author", "own"))
            .await
            .unwrap());
    });
}

#[test]
fn a_manager_of_the_relation_needs_the_right_as_well() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        library
            .link("writer", "curator", Subject::entity(did("curator")))
            .await
            .unwrap();
        refusal(
            library
                .link("curator", "author", object("author", "foreign"))
                .await,
        );
        library
            .grant("stranger", "author", "foreign", "publisher", "curator")
            .await;
        assert!(library
            .link("curator", "author", object("author", "foreign"))
            .await
            .unwrap());
        assert!(matches!(
            library
                .link("stranger", "author", object("author", "foreign"))
                .await,
            Err(Error::NotOwner { .. } | Error::NotManager { .. })
        ));
    });
}

#[test]
fn only_an_object_is_a_link() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        for subject in [
            Subject::entity_set("author", "own", "publisher"),
            Subject::entity(did("writer")),
            Subject::entity(Did::wildcard()),
        ] {
            assert_eq!(
                refusal(library.link("writer", "author", subject).await),
                "permission denied: did:key:writer may not link book/dune through relation \
                 'author': its collection's create requires 'author->publish'"
            );
        }
    });
}

#[test]
fn a_link_keeps_the_other_relations_of_the_create() {
    run(async {
        let both = Library::new("author->publish & shelf->fill").await;
        both.register(
            "writer",
            "book",
            "dune",
            &[derived("author", "own"), derived("shelf", "mine")],
        )
        .await;
        both.register("writer", "author", "second", &[]).await;
        assert!(both
            .link("writer", "author", object("author", "second"))
            .await
            .unwrap());
        refusal(
            both.link("writer", "author", object("author", "foreign"))
                .await,
        );
        refusal(
            both.link("writer", "shelf", object("shelf", "theirs"))
                .await,
        );

        let without = Library::new("author->publish - shelf->fill").await;
        without
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        refusal(
            without
                .link("writer", "shelf", object("shelf", "mine"))
                .await,
        );
        assert!(without
            .link("writer", "shelf", object("shelf", "theirs"))
            .await
            .unwrap());
    });
}

#[test]
fn owning_the_document_opens_no_branch_of_the_create() {
    run(async {
        for create in [
            "owner + author->publish",
            "author->publish + owner",
            "update + author->publish",
        ] {
            let library = Library::new(create).await;
            library
                .register("writer", "book", "dune", &[derived("author", "own")])
                .await;
            refusal(
                library
                    .link("writer", "author", object("author", "foreign"))
                    .await,
            );
        }
    });
}

#[test]
fn a_union_over_two_relations_admits_through_either_as_a_create_does() {
    run(async {
        let library = Library::new("author->publish + shelf->fill").await;
        library
            .register(
                "writer",
                "book",
                "dune",
                &[derived("author", "own"), derived("shelf", "mine")],
            )
            .await;
        assert!(library
            .link("writer", "author", object("author", "foreign"))
            .await
            .unwrap());
    });
}

#[test]
fn a_relation_the_create_does_not_follow_is_free() {
    run(async {
        let gated = Library::new("author->publish").await;
        gated
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        assert!(gated
            .link("writer", "related", object("author", "foreign"))
            .await
            .unwrap());

        let open = Library::new(r#""*""#).await;
        open.register("writer", "book", "dune", &[]).await;
        assert!(open
            .link("writer", "author", object("author", "foreign"))
            .await
            .unwrap());
    });
}

#[test]
fn a_link_is_decided_in_its_transaction() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        library
            .grant("stranger", "author", "foreign", "publisher", "writer")
            .await;

        let txn = BasicTxn::new(library.store.as_ref(), 1, false)
            .await
            .unwrap();
        let bound = library.acp.bind_transaction(txn.acpstore()).unwrap();
        bound
            .register_doc_object(&did("writer"), &library.policy, "author", "new", &[])
            .await
            .unwrap();
        for author in ["new", "foreign"] {
            assert!(bound
                .add_relationship(
                    &did("writer"),
                    object("author", author),
                    &library.policy,
                    "book",
                    "dune",
                    "author",
                    &[],
                )
                .await
                .unwrap());
        }

        library
            .acp
            .delete_actor_relationship(
                &did("stranger"),
                &did("writer"),
                &library.policy,
                "author",
                "foreign",
                "publisher",
                &[],
            )
            .await
            .unwrap();
        drop(bound);
        assert!(
            txn.commit().await.is_err(),
            "a revocation that commits first aborts the link it would refuse"
        );
        assert!(!library.stranger_reads().await);
    });
}

#[test]
fn a_node_administrator_is_held_to_the_same_rule() {
    run(async {
        let library = Library::new("author->publish").await;
        library
            .register("writer", "book", "dune", &[derived("author", "own")])
            .await;
        let admin = did("admin");
        NodeACP::new(library.persistent.clone())
            .enable(&admin)
            .await
            .unwrap();
        let change = |id: &'static str| {
            let (library, admin) = (&library, &admin);
            async move {
                let txn = BasicTxn::new(library.store.as_ref(), 1, false)
                    .await
                    .unwrap();
                let changed = library
                    .acp
                    .change_node_admin_relationship(
                        txn.acpstore(),
                        admin,
                        object("author", id),
                        &library.policy,
                        "book",
                        "dune",
                        "author",
                        false,
                    )
                    .await;
                txn.commit().await.unwrap();
                changed
            }
        };
        refusal(change("foreign").await);
        library
            .grant("stranger", "author", "foreign", "publisher", "admin")
            .await;
        assert!(change("foreign").await.unwrap());
        assert!(library.stranger_reads().await);
    });
}
