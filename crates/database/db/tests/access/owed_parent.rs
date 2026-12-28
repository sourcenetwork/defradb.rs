//! A create in a gated collection under a parent whose registration this node
//! still owes the external provider (`defra.acp.create_gate.owed_parent`).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use acp::policy_yaml::{build_policy, parse_policy_yaml};
use acp::{MemoryZanzibarStore, StorePolicyOptions, ZanzibarStore as _};
use db::DacPolicies;
use identity::Did;
use query::{QueryExecutor as _, QueryResponse, TransactionHandle};
use storage::RegolithStore;

use super::external_registration::{alice, mallory, request, RemoteAcp, POLICY};
use super::external_staging::Staging;

const LIBRARY: &str = r#"
name: library
resources:
  - name: author
    relations:
      - name: publisher
        types: [actor]
    permissions:
      - name: read
      - name: update
      - name: delete
      - name: publish
        expr: publisher
  - name: book
    relations:
      - name: author
        types: [author]
    permissions:
      - name: read
        expr: author->read
      - name: update
        expr: author->update
      - name: delete
        expr: author->delete
    collection:
      create: author->publish
"#;

const SCHEMA: &str = r#"
    type Author @policy(id: "remote-policy", resource: "author") { name: String }
    type Book @governed(root: "library") @policy(id: "remote-policy", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
"#;

struct Library(Staging);

impl Library {
    async fn open() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let staging = Staging::on(store, RemoteAcp::new(), true).await;
        let held = Arc::new(MemoryZanzibarStore::new());
        let mut library = build_policy(&parse_policy_yaml(LIBRARY).unwrap(), 1).unwrap();
        library.id = POLICY.into();
        held.store_policy_with_options(&library, &StorePolicyOptions::new())
            .await
            .unwrap();
        staging
            .node
            .db
            .set_dac_policies(Arc::new(DacPolicies::local(held)));
        staging
            .node
            .db
            .add_collection(&defra_core::RequestContext::ambient(), SCHEMA)
            .await
            .unwrap();
        Self(staging)
    }

    async fn run(
        &self,
        mutation: &str,
        actor: Did,
        handle: Option<&TransactionHandle>,
    ) -> QueryResponse {
        let request = request(&format!("mutation {{ {mutation} }}"), Some(actor));
        match handle {
            Some(handle) => self.0.node.runner.execute_in_txn(request, handle).await,
            None => self.0.node.runner.execute(request).await,
        }
    }

    async fn author(&self, actor: Did, handle: Option<&TransactionHandle>) -> String {
        let made = self
            .run(
                r#"add_Author(input: {name: "Frank"}) { _docID }"#,
                actor,
                handle,
            )
            .await;
        id(&made, "add_Author")
    }

    async fn book(
        &self,
        author: &str,
        actor: Did,
        handle: Option<&TransactionHandle>,
    ) -> QueryResponse {
        self.run(
            &format!(r#"add_Book(input: {{title: "Dune", author: "{author}"}}) {{ _docID }}"#),
            actor,
            handle,
        )
        .await
    }

    /// An author alice makes while the provider is away.
    async fn owed_author(&self) -> String {
        self.0.remote.down.store(true, Ordering::SeqCst);
        let author = self.author(alice(), None).await;
        self.0.remote.down.store(false, Ordering::SeqCst);
        assert_eq!(self.0.remote.owner(&author), None);
        author
    }
}

fn id(response: &QueryResponse, field: &str) -> String {
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.as_ref().unwrap()[field][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn assert_refused(response: &QueryResponse, why: &str) {
    assert!(
        response
            .errors
            .iter()
            .any(|error| error.message.contains("may not create book/")),
        "{why}: {response:?}"
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_child_and_its_parent_are_created_in_one_transaction() {
    workers::block_on(async {
        let library = Library::open().await;
        let handle = library.0.begin().await;
        let author = library.author(alice(), Some(&handle)).await;
        assert_refused(
            &library.book(&author, mallory(), Some(&handle)).await,
            "a stranger in the same transaction",
        );
        let book = id(
            &library.book(&author, alice(), Some(&handle)).await,
            "add_Book",
        );
        library.0.commit(&handle).await;
        assert_eq!(library.0.remote.owner(&author), Some(alice()));
        assert_eq!(library.0.remote.owner(&book), Some(alice()));
        assert_eq!(library.0.remote.lists(), [vec![author, book]]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_child_is_created_under_a_committed_parent_the_provider_was_not_told_of() {
    workers::block_on(async {
        let library = Library::open().await;
        let author = library.owed_author().await;
        assert_refused(&library.book(&author, mallory(), None).await, "a stranger");
        library.0.remote.down.store(true, Ordering::SeqCst);
        let book = id(&library.book(&author, alice(), None).await, "add_Book");
        library.0.remote.down.store(false, Ordering::SeqCst);
        let settled = library.0.gate.redrive_owed().await.unwrap();
        assert_eq!((settled.settled, settled.failed), (2, 0), "{settled:?}");
        assert_eq!(library.0.remote.owner(&author), Some(alice()));
        assert_eq!(library.0.remote.owner(&book), Some(alice()));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_parent_the_provider_refused_or_nobody_can_register_admits_no_child() {
    workers::block_on(async {
        let refused = Library::open().await;
        refused
            .0
            .remote
            .refuse_registration
            .store(true, Ordering::SeqCst);
        let author = refused.author(alice(), None).await;
        assert_refused(
            &refused.book(&author, alice(), None).await,
            "a refused registration",
        );

        let failed = Library::open().await;
        failed
            .0
            .remote
            .garble_registration
            .store(true, Ordering::SeqCst);
        let author = failed.author(alice(), None).await;
        assert_refused(
            &failed.book(&author, alice(), None).await,
            "a failed registration",
        );

        // The node holds no key for alice, and her request carries nothing.
        let unproved = Library::open().await;
        unproved.0.remote.credentials.store(true, Ordering::SeqCst);
        let handle = unproved.0.begin().await;
        let author = unproved.author(alice(), Some(&handle)).await;
        assert_refused(
            &unproved.book(&author, alice(), Some(&handle)).await,
            "a registration without authority",
        );
    })
    .unwrap();
}

/// The provider archives a deleted document's object, as vera.rs does: the
/// archive owed on the parent denies its creator too.
#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_deleted_owed_parent_admits_no_child() {
    workers::block_on(async {
        let library = Library::open().await;
        library.0.remote.archives.store(true, Ordering::SeqCst);
        let handle = library.0.begin().await;
        let author = library.author(alice(), Some(&handle)).await;
        let deleted = library
            .run(
                &format!(r#"delete_Author(docID: "{author}") {{ _docID }}"#),
                alice(),
                Some(&handle),
            )
            .await;
        assert!(!deleted.has_errors(), "{:?}", deleted.errors);
        assert_refused(
            &library.book(&author, alice(), Some(&handle)).await,
            "a parent deleted in the transaction",
        );
    })
    .unwrap();
}

/// The decision reads the parent's record, so a registration that settles
/// before the commit makes the create decide again on certified state.
#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_parent_settled_meanwhile_conflicts_the_create() {
    workers::block_on(async {
        let library = Library::open().await;
        let author = library.owed_author().await;
        let handle = library.0.begin().await;
        id(
            &library.book(&author, alice(), Some(&handle)).await,
            "add_Book",
        );
        assert_eq!(library.0.gate.redrive_owed().await.unwrap().settled, 1);
        let error = library.0.node.runner.commit_txn(&handle).await.unwrap_err();
        assert!(format!("{error:?}").contains("Conflict"), "{error:?}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.vera")]
fn a_refused_gated_create_is_not_read_through_its_commits() {
    workers::block_on(async {
        for archive in [false, true] {
        let library = Library::open().await;
        library.0.remote.archives.store(true, Ordering::SeqCst);
        let author = library.owed_author().await;
        library.0.remote.down.store(true, Ordering::SeqCst);
        let book = id(&library.book(&author, alice(), None).await, "add_Book");
        library.0.remote.down.store(false, Ordering::SeqCst);
        if archive {
        let deleted = library
            .run(
                &format!(r#"delete_Book(docID: "{book}") {{ _docID }}"#),
                alice(),
                None,
            )
            .await;
        assert_eq!(id(&deleted, "delete_Book"), book);
        }
        library.0.remote.refuse_object(&book);
        let report = library.0.gate.redrive_owed().await.unwrap();
        assert_eq!(report.failed, 1, "{report:?}");
        let query = format!(r#"{{ Book(docID: "{book}") {{ title }} _commits(docID: "{book}") {{ docID fieldName delta }} }}"#);
        let result = library.0.node.runner.execute(request(&query, Some(alice()))).await;
        assert!(!result.has_errors(), "{:?}", result.errors);
        let data = result.data.unwrap();
        for field in ["Book", "_commits"] {
            assert_eq!(data[field], serde_json::json!([]), "{field}, archived: {archive}");
        }
        }
    })
    .unwrap();
}
