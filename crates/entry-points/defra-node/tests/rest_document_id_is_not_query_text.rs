//! `GET /collections/{name}/document/{id}` reads one document of the
//! collection it names, whatever the `id` holds and however the collection's
//! fields are named: an identity that may read only its own collection reads
//! no other through it.
#![cfg(feature = "http")]

use std::path::Path;
use std::time::Duration;

use acp::nac::NodePermission;
use defra_node::{HttpConfig, Node, QueryRequest};
use identity::{Did, Identity as _, RawIdentity};
use storage::corekv::Key as _;

const POLICY: &str = r#"
description: a test policy which marks a collection in a database as a resource
name: test
resources:
- name: vault
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

struct Caller {
    identity: RawIdentity,
    did: Did,
}

fn caller() -> Caller {
    let identity = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let did = identity.did().unwrap();
    Caller { identity, did }
}

impl Caller {
    fn token(&self, address: &str) -> String {
        let token = identity::new_token(
            &self.identity,
            Duration::from_secs(60),
            Some(address.to_owned()),
            None,
        )
        .unwrap();
        String::from_utf8(token).unwrap()
    }
}

/// Percent-encodes everything but unreserved characters, as a client does
/// to put any text in a path segment.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// A node with Alice's `Notes`, Bob's `Secrets` and Bob's `Vault`, which only
/// Bob may read, served over HTTP.
struct Fixture {
    node: Node,
    owner: Caller,
    alice: Caller,
    address: String,
    notes_id: String,
    secret_id: String,
    vault_id: String,
    client: net::http::Client,
}

impl Fixture {
    async fn new(data_path: Option<&Path>) -> Self {
        let (owner, alice, bob) = (caller(), caller(), caller());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let mut builder = Node::builder()
            .with_node_acp_owner(owner.did.to_string())
            .with_http(HttpConfig::with_listener(listener).unwrap());
        if let Some(path) = data_path {
            builder = builder.data_path(path);
        }
        let node = builder.build().await.unwrap();
        // Each may create a collection, which makes it that collection's
        // owner and no one else's: neither is granted to read documents.
        for who in [&alice, &bob] {
            node.nac_manager()
                .add_permission_grant(&owner.did, &who.did, NodePermission::CollectionCreate)
                .await
                .unwrap();
        }
        node.nac_manager()
            .add_permission_grant(&owner.did, &alice.did, NodePermission::CollectionPatch)
            .await
            .unwrap();
        node.with_identity(alice.did.clone())
            .add_collection("type Notes { title: String }")
            .await
            .unwrap();
        node.with_identity(bob.did.clone())
            .add_collection("type Secrets { title: String }")
            .await
            .unwrap();
        let add = |who: &Caller, mutation: &str| {
            node.execute_request(QueryRequest::new(mutation).with_identity(Some(who.did.clone())))
        };
        let notes = add(
            &alice,
            r#"mutation { add_Notes(input: {title: "mine"}) { _docID } }"#,
        )
        .await;
        assert!(!notes.has_errors(), "{:?}", notes.errors);
        let secrets = add(
            &bob,
            r#"mutation { add_Secrets(input: {title: "bob's"}) { _docID } }"#,
        )
        .await;
        assert!(!secrets.has_errors(), "{:?}", secrets.errors);
        // A collection under document access control that only Bob's
        // documents are related to.
        let policy = node
            .with_identity(owner.did.clone())
            .add_dac_policy(POLICY, None)
            .await
            .unwrap();
        node.with_identity(bob.did.clone())
            .add_collection(&format!(
                r#"type Vault @policy(id: "{policy}", resource: "vault") {{ title: String }}"#
            ))
            .await
            .unwrap();
        let vault = add(
            &bob,
            r#"mutation { add_Vault(input: {title: "bob's vault"}) { _docID } }"#,
        )
        .await;
        assert!(!vault.has_errors(), "{:?}", vault.errors);
        let id_of = |response: query::QueryResponse, key: &str| -> String {
            response.data.unwrap()[key][0]["_docID"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let (notes_id, secret_id, vault_id) = (
            id_of(notes, "add_Notes"),
            id_of(secrets, "add_Secrets"),
            id_of(vault, "add_Vault"),
        );
        let client = net::http::Client::builder(edge::testing::edge())
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        Self {
            node,
            owner,
            alice,
            address,
            notes_id,
            secret_id,
            vault_id,
            client,
        }
    }

    /// The status and body of Alice's read of document `id` of `collection`.
    async fn read(&self, collection: &str, id: &str) -> (u16, String) {
        let response = self
            .client
            .get(format!(
                "http://{}/api/v0/collections/{collection}/document/{}",
                self.address,
                encoded(id)
            ))
            .bearer_auth(self.alice.token(&self.address))
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    /// The status and body of Alice's collection patch `patch`.
    async fn patch(&self, patch: &serde_json::Value) -> (u16, String) {
        let response = self
            .client
            .patch(format!("http://{}/api/v0/collections", self.address))
            .bearer_auth(self.alice.token(&self.address))
            .json(&serde_json::json!({ "Patch": patch.to_string() }))
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    /// Text that would be a query of its own if it were pasted into one.
    fn query_text(&self) -> String {
        format!(
            r#"title }} Notes: Secrets(docID: "{}") {{ title"#,
            self.secret_id
        )
    }
}

fn add_field(name: &str) -> serde_json::Value {
    serde_json::json!([{
        "op": "add",
        "path": "/Notes/Fields/-",
        "value": {"Name": name, "Kind": "String"}
    }])
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_document_id_in_the_path_is_never_part_of_the_query_it_reads_with() {
    edge::testing::edge()
        .block_on(async {
            let fixture = Fixture::new(None).await;
            let (notes_id, secret_id, vault_id) =
                (&fixture.notes_id, &fixture.secret_id, &fixture.vault_id);

            // What Alice may and may not read through the route as it is meant.
            let (status, body) = fixture.read("Notes", notes_id).await;
            assert_eq!(status, 200, "{body}");
            let (status, body) = fixture.read("Secrets", secret_id).await;
            assert!(status == 401 || status == 404, "{status} {body}");
            assert!(!body.contains("bob's"), "{body}");

            // Text that would be a query of its own if it were not quoted: of
            // another collection, one under document access control, and the
            // same collection.
            let ids = [
                format!(
                    r#"none") @skip(if: true) {{ _docID }} Notes: Secrets(docID: "{secret_id}"#
                ),
                format!(r#"none") {{ _docID }} Notes: Secrets(docID: "{secret_id}"#),
                format!(r#"{notes_id}") {{ _docID }} Notes: Secrets(docID: "{secret_id}"#),
                // Alice may not read `Vault`, and an unquoted id would be refused
                // by that too: this one holds without the quoting.
                format!(r#"none") @skip(if: true) {{ _docID }} Notes: Vault(docID: "{vault_id}"#),
                format!(r#"none") @skip(if: true) {{ _docID }} Notes: Notes(docID: "{notes_id}"#),
            ];
            for id in ids {
                let (status, body) = fixture.read("Notes", &id).await;
                assert_eq!(status, 404, "{id}: {body}");
                assert!(!body.contains("title"), "{id}: {body}");
            }
            fixture.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_field_of_a_collection_is_named_by_a_graphql_name() {
    edge::testing::edge()
        .block_on(async {
            let fixture = Fixture::new(None).await;

            let (status, body) = fixture.patch(&add_field(&fixture.query_text())).await;
            assert_eq!(status, 422, "{body}");
            assert!(body.contains("Names must match"), "{body}");
            for name in ["a b", "1st", "caf\u{e9}"] {
                let (status, body) = fixture.patch(&add_field(name)).await;
                assert_eq!(status, 422, "{name}: {body}");
            }

            // Nothing was added: the owner's read is still of its own
            // document and of the field it had.
            let (status, body) = fixture.read("Notes", &fixture.notes_id).await;
            assert_eq!(status, 200, "{body}");
            assert!(body.contains("mine"), "{body}");
            assert!(!body.contains("bob's"), "{body}");

            // The same patch with a name is accepted, so the permission to
            // patch was not what refused the others.
            let (status, body) = fixture.patch(&add_field("nickname")).await;
            assert_eq!(status, 200, "{body}");
            fixture.node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// Stores `name` as a field of `Notes` the way no definition entry point
/// does, as a store written by another version might hold it.
async fn store_field_of_notes(fixture: &Fixture, name: &str) {
    let database = fixture.node.database();
    let mut version = database
        .get_collection("Notes")
        .unwrap()
        .unwrap()
        .schema()
        .clone();
    let id = version.fields.len().to_string();
    version.fields.push(schema::FieldDescription::new(
        id,
        name,
        schema::FieldKind::string(),
        schema::CType::LwwRegister,
    ));
    let txn = database.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &storage::keys::systemstore::CollectionKey::new(&version.version_id).bytes(),
            &serde_json::to_vec(&version).unwrap(),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    database.reload_cache().await.unwrap();
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_refused_for_a_name_is_unprocessable_whatever_the_name_says() {
    edge::testing::edge()
        .block_on(async {
            for name in ["not found", "already exists", "permission denied"] {
                let fixture = Fixture::new(None).await;
                store_field_of_notes(&fixture, name).await;
                let (status, body) = fixture.patch(&add_field("nickname")).await;
                assert_eq!(status, 422, "{name}: {body}");
                assert!(body.contains("Names must match"), "{name}: {body}");
                fixture.node.shutdown().await.unwrap();
            }
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_stored_field_name_that_is_not_a_graphql_name_is_not_read_with() {
    edge::testing::edge()
        .block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let fixture = Fixture::new(Some(directory.path())).await;
            store_field_of_notes(&fixture, &fixture.query_text()).await;

            // The read is refused for the name, and reads nothing of
            // another collection.
            let (status, body) = fixture.read("Notes", &fixture.notes_id).await;
            assert_eq!(status, 400, "{body}");
            assert!(body.contains("Names must match"), "{body}");
            assert!(!body.contains("bob's"), "{body}");

            // A patch of a collection that holds such a name is refused as a
            // patch is for a name, and the name is not read with.
            let (status, body) = fixture.patch(&add_field("nickname")).await;
            assert_eq!(status, 422, "{body}");
            assert!(body.contains("Names must match"), "{body}");

            // The store still opens, and the collections that hold no such
            // name read as before.
            let owner = fixture.owner.did.clone();
            let closed = fixture.node;
            closed.shutdown().await.unwrap();
            drop(closed);
            let node = Node::builder()
                .with_node_acp_owner(owner.to_string())
                .data_path(directory.path())
                .build()
                .await
                .unwrap();
            let response = node
                .execute_request(
                    QueryRequest::new("query { Secrets { title } }")
                        .with_identity(Some(owner.clone())),
                )
                .await;
            assert!(!response.has_errors(), "{:?}", response.errors);
            node.shutdown().await.unwrap();
        })
        .unwrap()
}
