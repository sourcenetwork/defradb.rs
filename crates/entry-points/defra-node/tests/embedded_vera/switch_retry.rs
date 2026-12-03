//! Retrying owed Vera registrations after a takeover when the first drain fails
//! transiently, and keeping final refusals final (`defra.acp.owed_drain_retry`).

use std::time::Duration;

use acp::{DocumentACP as _, DocumentPermission, Identity, OwedCount, OwedState, OwedWhat};
use defra_node::{EmbeddedVeraDevice, Node, QueryRequest};

use super::switching::{certify, device, eventually, identity, pair, until_settled, vera};
use super::{chain_reads, create_user, created, users, POLICY, STRANGER};

/// A book's author is an `author` the creator must be allowed to publish
/// for (`create: author->publish`).
const LIBRARY: &str = "\
name: library
resources:
  - name: author
    permissions:
      - name: read
        expr: writer + reader
      - name: update
        expr: writer
      - name: delete
        expr: writer
      - name: publish
        expr: writer
    relations:
      - name: writer
        types:
          - actor
      - name: reader
        types:
          - actor
  - name: book
    permissions:
      - name: read
        expr: author->read
      - name: update
        expr: editor
      - name: delete
        expr: editor
    relations:
      - name: author
        types:
          - author
      - name: editor
        types:
          - actor
    collection:
      create: author->publish
";

fn library(policy: &str) -> String {
    format!(
        r#"
        type Author @policy(id: "{policy}", resource: "author") {{
            name: String
        }}
        type Book @governed(root: "library") @policy(id: "{policy}", resource: "book") {{
            title: String
            author: Author @immutable @policy(relation: "author")
        }}
        "#
    )
}

fn add(collection: &str, input: &str, creator: &identity::Did) -> QueryRequest {
    QueryRequest::new(format!(
        "mutation {{ add_{collection}(input: {{{input}}}) {{ _docID }} }}"
    ))
    .with_identity(Some(creator.clone()))
}

fn created_in(response: defra_node::QueryResponse, collection: &str) -> String {
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.expect("data")[format!("add_{collection}")][0]["_docID"]
        .as_str()
        .expect("document ID")
        .to_owned()
}

fn owner(node: &Node) -> identity::Did {
    identity::Did::new(node.vera_acp().unwrap().self_did().unwrap()).unwrap()
}

async fn owed(node: &Node, actor: &identity::Did) -> Vec<acp::OwedEntry> {
    node.with_identity(actor.clone())
        .owed_acp(actor.as_str())
        .await
        .expect("what is owed")
}

async fn chain_reads_resource(
    node: &Node,
    who: &identity::Did,
    policy: &str,
    resource: &str,
    doc: &str,
) -> bool {
    node.vera_acp()
        .expect("vera.rs document ACP")
        .check_doc_access(
            &Identity::Authenticated(who.clone()),
            DocumentPermission::Read,
            policy,
            resource,
            doc,
        )
        .await
        .expect("access decision")
}

#[test]
#[mantra_macros::req_test("defra.acp.owed_drain_retry")]
fn a_registration_whose_first_drain_after_takeover_fails_once_lands_without_a_restart() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [laptop_device, phone_device] = pair();
        let deployment = identity().deal(laptop_device.listen).expect("deployment");
        let laptop = device(
            directories[0].path(),
            42,
            laptop_device.listen,
            EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment.clone()),
                switching: laptop_device.switching(),
            },
        )
        .await;
        let phone = device(
            directories[1].path(),
            43,
            phone_device.listen,
            EmbeddedVeraDevice::Backup {
                record: deployment.record().to_vec(),
                active: laptop_device.listen,
                switching: phone_device.switching(),
            },
        )
        .await;

        let laptop_owner = owner(&laptop);
        let phone_owner = owner(&phone);
        let stranger = identity::Did::new(STRANGER).unwrap();
        let policy = laptop
            .vera_acp()
            .unwrap()
            .add_policy(laptop_owner.as_str(), POLICY, None)
            .await
            .expect("policy");
        eventually("the phone reads the laptop's policy", || async {
            phone.add_collection(&users(&policy)).await.is_ok()
        })
        .await;

        // Creating on the backup leaves the registration owed.
        let doc = created(
            phone
                .execute_request(create_user("owed", &phone_owner))
                .await,
        );
        assert_eq!(
            phone.owed_acp_count().await.expect("owed count"),
            OwedCount {
                retryable_registrations: 1,
                parked_registrations: 0,
                retryable_changes: 0,
                parked_changes: 0,
            }
        );
        assert!(!chain_reads(&phone, &phone_owner, &policy, &doc).await);

        // Laptop stops; phone takes over while submissions fail transiently
        // (as if the node is not yet proposing). Holding the fault until after
        // the intermediate assertions avoids any race with the 1s drainer
        // backoff under heavy CI load.
        laptop.shutdown().await.expect("laptop shutdown");
        drop(laptop);
        let change = until_settled(|| vera(&phone).takeover_change()).await;
        vera(&phone).fail_submissions(true);
        phone
            .take_over_embedded_vera(deployment.keys().clone(), certify(change))
            .await
            .expect("take-over succeeds even when the first drain fails transiently");

        // Immediately after takeover, the failed first drain leaves the
        // registration owed and visible in the count.
        assert!(
            vera(&phone).failed_submissions() >= 1,
            "first drain after takeover must have hit the transient failure"
        );
        let right_after = phone.owed_acp_count().await.expect("owed count");
        assert_eq!(
            right_after,
            OwedCount {
                retryable_registrations: 1,
                parked_registrations: 0,
                retryable_changes: 0,
                parked_changes: 0,
            }
        );
        let entries = owed(&phone, &phone_owner).await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].what, OwedWhat::Registration);
        assert_eq!(entries[0].state, OwedState::Staged);
        assert!(!chain_reads(&phone, &phone_owner, &policy, &doc).await);

        // Release the transient fault: without a restart, explicit redrive, or
        // acting on the object, the background drainer retries after its
        // bounded backoff and settles the registration.
        vera(&phone).fail_submissions(false);
        eventually("the registration lands on automatic retry", || async {
            phone.owed_acp_count().await.expect("owed count").total() == 0
        })
        .await;
        assert!(owed(&phone, &phone_owner).await.is_empty());
        assert!(chain_reads(&phone, &phone_owner, &policy, &doc).await);
        assert!(!chain_reads(&phone, &stranger, &policy, &doc).await);
        assert_eq!(
            phone
                .vera_acp()
                .unwrap()
                .get_doc_owner(&policy, "users", &doc)
                .await
                .expect("owner"),
            Some(phone_owner)
        );
        phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.owed_drain_retry")]
fn a_final_create_refusal_after_takeover_stays_final_and_is_not_retried() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [laptop_device, phone_device] = pair();
        let deployment = identity().deal(laptop_device.listen).expect("deployment");
        let laptop = device(
            directories[0].path(),
            42,
            laptop_device.listen,
            EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment.clone()),
                switching: laptop_device.switching(),
            },
        )
        .await;
        let phone = device(
            directories[1].path(),
            43,
            phone_device.listen,
            EmbeddedVeraDevice::Backup {
                record: deployment.record().to_vec(),
                active: laptop_device.listen,
                switching: phone_device.switching(),
            },
        )
        .await;

        let laptop_owner = owner(&laptop);
        let phone_owner = owner(&phone);
        let policy = laptop
            .vera_acp()
            .unwrap()
            .add_policy(laptop_owner.as_str(), LIBRARY, None)
            .await
            .expect("policy");
        laptop
            .add_collection(&library(&policy))
            .await
            .expect("collection");
        let author = created_in(
            laptop
                .execute_request(add("Author", r#"name: "Frank""#, &laptop_owner))
                .await,
            "Author",
        );
        eventually("the laptop settles the author", || async {
            owed(&laptop, &laptop_owner).await.is_empty()
        })
        .await;
        laptop
            .document_acp()
            .add_actor_relationship(
                &laptop_owner,
                &phone_owner,
                &policy,
                "author",
                &author,
                "writer",
                &[],
            )
            .await
            .expect("grant writer");

        eventually("the phone reads the library policy", || async {
            phone.add_collection(&library(&policy)).await.is_ok()
        })
        .await;
        eventually("the phone sees its writer grant on author", || async {
            chain_reads_resource(&phone, &phone_owner, &policy, "author", &author).await
        })
        .await;

        // While authorized, phone (as backup) creates a gated book: it commits
        // locally with its registration owed.
        let book = created_in(
            phone
                .execute_request(add(
                    "Book",
                    &format!(r#"title: "Heretics", author: "{author}""#),
                    &phone_owner,
                ))
                .await,
            "Book",
        );
        assert_eq!(
            phone
                .owed_acp_count()
                .await
                .expect("owed count")
                .retryable_registrations,
            1
        );

        // Laptop revokes phone's publish permission and phone observes it
        // before taking over, so Vera refuses the create for good.
        laptop
            .document_acp()
            .delete_actor_relationship(
                &laptop_owner,
                &phone_owner,
                &policy,
                "author",
                &author,
                "writer",
                &[],
            )
            .await
            .expect("revoke writer");
        eventually("the phone observes its revocation on author", || async {
            !chain_reads_resource(&phone, &phone_owner, &policy, "author", &author).await
        })
        .await;

        laptop.shutdown().await.expect("laptop shutdown");
        drop(laptop);
        let change = until_settled(|| vera(&phone).takeover_change()).await;
        phone
            .take_over_embedded_vera(deployment.keys().clone(), certify(change))
            .await
            .expect("take-over");

        // The refusal is final: parked once, zero retryable left.
        let count = phone.owed_acp_count().await.expect("owed count");
        assert_eq!(
            count,
            OwedCount {
                retryable_registrations: 0,
                parked_registrations: 1,
                retryable_changes: 0,
                parked_changes: 0,
            }
        );
        let entries = owed(&phone, &phone_owner).await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].object, book);
        assert!(matches!(entries[0].state, OwedState::Refused { .. }));
        assert_eq!(entries[0].attempts, 1);
        assert!(!entries[0].sendable);

        // Wait past the initial drainer backoff: the final refusal stays final
        // and is never retried automatically.
        edge::testing::edge()
            .sleep(Duration::from_millis(1500))
            .await;
        let after_wait = owed(&phone, &phone_owner).await;
        assert_eq!(after_wait.len(), 1, "{after_wait:?}");
        assert_eq!(after_wait[0].attempts, 1);
        assert!(matches!(after_wait[0].state, OwedState::Refused { .. }));
        assert_eq!(
            phone.owed_acp_count().await.expect("owed count"),
            OwedCount {
                retryable_registrations: 0,
                parked_registrations: 1,
                retryable_changes: 0,
                parked_changes: 0,
            }
        );
        phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}
