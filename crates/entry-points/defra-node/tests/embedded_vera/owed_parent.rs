//! A gated create under a parent whose registration this node still owes its
//! Vera deployment: one made in the same transaction, or committed and not
//! settled. What the creating transactions recorded of the parent decides
//! it (`acp::owed_create`); Vera decides again at registration.

use std::path::Path;
use std::time::Duration;

use acp::{DocumentACP as _, RemotePolicies as _};
use defra_node::{Node, QueryRequest, QueryResponse};
use identity::Did;
use vera::vera_rs::{caller_delegation, DelegationSigner as _, Ed25519Signer};

use super::switch_gated::{add, created, library, LIBRARY};
use super::switching::{eventually, vera};
use super::{node, STRANGER};

struct Library {
    node: Node,
    owner: Did,
    policy: String,
    _directory: tempfile::TempDir,
}

/// An actor whose key the node does not hold.
struct Caller {
    did: Did,
    signer: Ed25519Signer,
}

impl Caller {
    fn new() -> Self {
        let key =
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
        let signer = Ed25519Signer::from_slice(&key.private_key_bytes()).expect("key");
        Self {
            did: Did::new(signer.did()).unwrap(),
            signer,
        }
    }
}

impl Library {
    async fn open() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (node, owner, policy) = Self::start(directory.path()).await;
        Self {
            node,
            owner,
            policy,
            _directory: directory,
        }
    }

    async fn start(directory: &Path) -> (Node, Did, String) {
        let node = Box::pin(node(directory)).await;
        let vera = node.vera_acp().expect("vera.rs document ACP").clone();
        let owner = Did::new(vera.self_did().expect("actor DID")).unwrap();
        let policy = vera
            .add_policy(owner.as_str(), LIBRARY, None)
            .await
            .expect("policy");
        node.add_collection(&library(&policy))
            .await
            .expect("collections");
        (node, owner, policy)
    }

    /// Run `request` as `caller`, under a delegation it signs.
    async fn run_as(&self, caller: &Caller, request: QueryRequest) -> QueryResponse {
        let audience = self
            .node
            .vera_acp()
            .unwrap()
            .light_client_status()
            .expect("status")
            .delegation
            .expect("a vera.rs node names its delegation audience");
        let delegation = caller_delegation(&caller.signer, &audience, Duration::from_secs(300))
            .await
            .expect("delegation");
        self.node
            .with_identity(caller.did.clone())
            .with_bearer(delegation)
            .execute_request(request)
            .await
    }

    /// Every submission to the chain fails until `down` is false.
    fn chain_is_away(&self, down: bool) {
        vera(&self.node).fail_submissions(down);
    }

    async fn holds(&self, resource: &str, doc: &str) -> Option<Did> {
        self.node
            .vera_acp()
            .unwrap()
            .get_doc_owner(&self.policy, resource, doc)
            .await
            .expect("owner")
    }

    async fn settled(&self) {
        eventually("nothing is owed", || async {
            self.node
                .owed_acp_count()
                .await
                .expect("owed count")
                .total()
                == 0
        })
        .await;
    }
}

fn author(name: &str, creator: &Did) -> QueryRequest {
    add("Author", &format!(r#"name: "{name}""#), creator)
}

fn book(title: &str, author: &str, creator: &Did) -> QueryRequest {
    add(
        "Book",
        &format!(r#"title: "{title}", author: "{author}""#),
        creator,
    )
}

fn refused(response: &QueryResponse) {
    assert!(response.has_errors(), "created: {:?}", response.data);
    let said = format!("{:?}", response.errors);
    assert!(said.contains("may not create"), "{said}");
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_child_is_created_in_the_transaction_that_creates_its_parent() {
    workers::block_on(async {
        let library = Library::open().await;
        let transaction = library.node.new_txn(false).await.unwrap();
        let parent = created(
            transaction
                .execute_request(author("Frank", &library.owner))
                .await,
            "Author",
        );
        let child = created(
            transaction
                .execute_request(book("Dune", &parent, &library.owner))
                .await,
            "Book",
        );
        transaction.commit().await.expect("commit");
        library.settled().await;
        for (resource, doc) in [("author", &parent), ("book", &child)] {
            assert_eq!(
                library.holds(resource, doc).await,
                Some(library.owner.clone()),
                "{resource}"
            );
        }
        library.node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_child_is_created_while_its_committed_parent_is_still_owed() {
    workers::block_on(async {
        let library = Library::open().await;
        library.chain_is_away(true);
        let parent = created(
            library
                .node
                .execute_request(author("Frank", &library.owner))
                .await,
            "Author",
        );
        assert_eq!(library.holds("author", &parent).await, None);
        // Several, so that some have a key before their parent's.
        let mut children = Vec::new();
        for title in ["Dune", "Heretics", "Chapterhouse", "Messiah"] {
            children.push(created(
                library
                    .node
                    .execute_request(book(title, &parent, &library.owner))
                    .await,
                "Book",
            ));
        }
        library.chain_is_away(false);
        library.settled().await;
        for child in &children {
            assert_eq!(
                library.holds("book", child).await,
                Some(library.owner.clone())
            );
        }
        library.node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn an_actor_the_creator_granted_creates_under_the_owed_parent() {
    workers::block_on(async {
        let library = Library::open().await;
        let agent = Caller::new();
        library.chain_is_away(true);
        let transaction = library.node.new_txn(false).await.unwrap();
        let parent = created(
            transaction
                .execute_request(author("Frank", &library.owner))
                .await,
            "Author",
        );
        refused(
            &transaction
                .execute_request(book("early", &parent, &agent.did))
                .await,
        );
        transaction
            .acting_for(library.owner.clone())
            .change_dac_actor_relationship("Author", &parent, "writer", agent.did.as_str(), false)
            .await
            .expect("staged grant");
        transaction.commit().await.expect("commit");
        let child = created(
            library
                .run_as(&agent, book("Dune", &parent, &agent.did))
                .await,
            "Book",
        );
        library.chain_is_away(false);
        library.settled().await;
        assert_eq!(
            library.holds("book", &child).await,
            Some(agent.did.clone()),
            "registered after the grant it rests on"
        );
        library.node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.owed_parent")]
fn a_stranger_creates_nothing_under_an_owed_parent() {
    workers::block_on(async {
        let library = Library::open().await;
        let stranger = Did::new(STRANGER).unwrap();
        library.chain_is_away(true);
        let transaction = library.node.new_txn(false).await.unwrap();
        let parent = created(
            transaction
                .execute_request(author("Frank", &library.owner))
                .await,
            "Author",
        );
        refused(
            &transaction
                .execute_request(book("forged", &parent, &stranger))
                .await,
        );
        transaction.commit().await.expect("commit");
        refused(
            &library
                .node
                .execute_request(book("forged", &parent, &stranger))
                .await,
        );
        library.chain_is_away(false);
        library.node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}
