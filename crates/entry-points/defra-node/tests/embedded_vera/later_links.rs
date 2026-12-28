//! What a node's own Vera deployment answers when a document of a gated
//! collection is linked to a further object after its create. Vera decides
//! such a link as a create, as the local engine does
//! (`defra.acp.create_gate.link`), so it is refused where the create would be.

use std::time::Duration;

use acp::{DocumentACP as _, DocumentPermission, Identity, RemotePolicies as _, Subject};
use vera::vera_rs::{caller_delegation, DelegationSigner as _, Ed25519Signer};

use super::node;
use super::switch_gated::{add, created, library, LIBRARY};

#[test]
fn vera_refuses_a_link_to_an_object_its_owner_may_not_create_under() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let node = node(directory.path()).await;
        let vera = node.vera_acp().expect("vera.rs document ACP").clone();
        let mallory = identity::Did::new(vera.self_did().expect("actor DID")).unwrap();
        let policy = vera
            .add_policy(mallory.as_str(), LIBRARY, None)
            .await
            .expect("policy");
        node.add_collection(&library(&policy))
            .await
            .expect("collections");

        // Alice, whose key the node does not hold, registers her own author.
        let key =
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
        let signer = Ed25519Signer::from_slice(&key.private_key_bytes()).expect("key");
        let alice = identity::Did::new(signer.did()).unwrap();
        let audience = vera
            .light_client_status()
            .expect("status")
            .delegation
            .expect("a vera.rs node names its delegation audience");
        let delegation = caller_delegation(&signer, &audience, Duration::from_secs(120))
            .await
            .expect("delegation");
        let theirs = created(
            node.with_identity(alice.clone())
                .with_bearer(delegation)
                .execute_request(add("Author", r#"name: "Alice""#, &alice))
                .await,
            "Author",
        );
        assert_eq!(
            vera.get_doc_owner(&policy, "author", &theirs)
                .await
                .expect("owner"),
            Some(alice.clone()),
            "the chain holds Alice's author"
        );

        // Mallory may not create a book under it.
        let refused = node
            .execute_request(add(
                "Book",
                &format!(r#"title: "forged", author: "{theirs}""#),
                &mallory,
            ))
            .await;
        assert!(refused.has_errors(), "{:?}", refused.data);

        // She creates one under her own author, and links it to Alice's.
        let own = created(
            node.execute_request(add("Author", r#"name: "Mallory""#, &mallory))
                .await,
            "Author",
        );
        let book = created(
            node.execute_request(add(
                "Book",
                &format!(r#"title: "forged", author: "{own}""#),
                &mallory,
            ))
            .await,
            "Book",
        );
        let reads = || async {
            vera.check_doc_access(
                &Identity::Authenticated(alice.clone()),
                DocumentPermission::Read,
                &policy,
                "book",
                &book,
            )
            .await
            .expect("access decision")
        };
        assert!(!reads().await);
        let refused = vera
            .add_relationship(
                &mallory,
                Subject::entity_set("author", &theirs, ""),
                &policy,
                "book",
                &book,
                "author",
                &[],
            )
            .await
            .expect_err("Vera refuses the link");
        assert!(
            refused
                .to_string()
                .contains("the create of its collection refuses it"),
            "{refused}"
        );
        assert!(
            !reads().await,
            "nothing was linked: the book is not filed under Alice's author"
        );
        drop(vera);
        node.shutdown().await.expect("shutdown");
    })
    .unwrap();
}
