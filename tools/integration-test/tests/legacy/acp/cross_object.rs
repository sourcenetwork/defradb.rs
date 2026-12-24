//! Cross-object (collection-level) ACP — end-to-end over the live HTTP stack.
//!
//! A grant of a link relation naming an object, seeded through the public
//! HTTP relationship API, is not a link: `parent->read` follows only the
//! links a document's create carries through its `@policy(relation:)`
//! fields, as the policy's relationship log reads them
//! (`defra.acp.documents.read_decided_by_the_policy`):
//!
//! 1. A `directory` reader is granted to alice.
//! 2. A `file#parent@directory:<dir>` grant is added over HTTP (target string
//!    `directory:<dir_id>` parsed at the edge into a structured subject).
//! 3. A `File` query still does not return the file to alice; a stranger
//!    stays denied.
//! 4. Revoking the grant changes nothing.

use integration_test::{generate_identity, TestCluster};

/// Two-resource filesystem policy: `file.read` inherits from its parent
/// directory via the cross-object TTU `parent->read`.
fn fs_policy() -> &'static str {
    r#"
name: filesystem
description: cross-object filesystem policy
resources:
  - name: directory
    permissions:
      - name: read
        expr: reader
      - name: share
        expr: reader
      - name: decrypt
        expr: reader
      - name: finalize
      - name: update
        expr: reader
      - name: delete
    relations:
      - name: reader
        types:
          - actor
  - name: file
    permissions:
      - name: read
        expr: reader + parent->read
      - name: share
        expr: reader + parent->read
      - name: decrypt
        expr: reader + parent->read
      - name: finalize
      - name: update
        expr: reader
      - name: delete
    relations:
      - name: reader
        types:
          - actor
      - name: parent
        types:
          - directory
"#
}

fn fs_schema(policy_id: &str) -> String {
    format!(
        r#"type Directory @policy(id: "{pid}", resource: "directory") {{ name: String }}
type File @policy(id: "{pid}", resource: "file") {{ title: String }}"#,
        pid = policy_id
    )
}

fn extract_policy_id(value: &serde_json::Value) -> Option<String> {
    value["PolicyID"]
        .as_str()
        .or_else(|| value["policyID"].as_str())
        .map(|s| s.to_string())
}

fn file_count(node: &integration_test::DefraClient, key: &str) -> usize {
    node.query_with_identity("query { File { _docID title } }", key)
        .expect("query File")["File"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0)
}

async fn a_parent_grant_naming_an_object_is_no_link(cluster: TestCluster) {
    let node = cluster.client(0);
    let owner = generate_identity(node.binary_path()).expect("owner");
    let alice = generate_identity(node.binary_path()).expect("alice");
    let bob = generate_identity(node.binary_path()).expect("bob");

    let policy = node
        .acp_policy_add(fs_policy(), &owner.private_key_hex)
        .expect("add fs policy");
    let policy_id = extract_policy_id(&policy).expect("policy id");
    node.schema_add_with_identity(&fs_schema(&policy_id), &owner.private_key_hex)
        .expect("add fs schema");

    let dir = node
        .query_with_identity(
            r#"mutation { add_Directory(input: {name: "team"}) { _docID } }"#,
            &owner.private_key_hex,
        )
        .expect("create directory");
    let dir_id = dir["add_Directory"][0]["_docID"]
        .as_str()
        .expect("dir _docID")
        .to_string();

    let file = node
        .query_with_identity(
            r#"mutation { add_File(input: {title: "report"}) { _docID } }"#,
            &owner.private_key_hex,
        )
        .expect("create file");
    let file_id = file["add_File"][0]["_docID"]
        .as_str()
        .expect("file _docID")
        .to_string();

    // alice is a reader on the directory only.
    node.acp_relationship_add(
        "Directory",
        &dir_id,
        "reader",
        &alice.did,
        &owner.private_key_hex,
    )
    .expect("grant alice reader on directory");

    // Before the cross-object edge: directory access must NOT leak to the file.
    assert_eq!(
        file_count(&node, &alice.private_key_hex),
        0,
        "alice must not see the file before the parent edge exists"
    );

    // Seed the cross-object parent edge through the HTTP relationship API. The
    // target `directory:<dir_id>` is parsed at the edge into a structured
    // cross-object subject.
    let parent_target = format!("directory:{}", dir_id);
    node.acp_relationship_add(
        "File",
        &file_id,
        "parent",
        &parent_target,
        &owner.private_key_hex,
    )
    .expect("seed cross-object parent edge");

    // The grant names the directory but is no link: alice reaches nothing.
    assert_eq!(
        file_count(&node, &alice.private_key_hex),
        0,
        "a parent grant naming the directory must not pass its read on"
    );
    // A stranger with no grant stays denied through the cone.
    assert_eq!(
        file_count(&node, &bob.private_key_hex),
        0,
        "bob has no grant and must remain denied"
    );

    // Revoke the parent grant: still nothing.
    node.acp_relationship_delete(
        "File",
        &file_id,
        "parent",
        &parent_target,
        &owner.private_key_hex,
    )
    .expect("revoke cross-object parent edge");
    assert_eq!(
        file_count(&node, &alice.private_key_hex),
        0,
        "revoking the parent grant must leave alice without access"
    );
}

// Rust-only: collection-level / cross-object ACP is unimplemented in Go
// (sourcenetwork/defradb#3883), so there is no Go-parity variant.
#[nuclei::test]
async fn rust_a_parent_grant_naming_an_object_is_no_link() {
    edge::compat(async {
        let cluster = TestCluster::builder()
            .rust_nodes(1)
            .with_acp_local()
            .build()
            .await
            .unwrap();
        a_parent_grant_naming_an_object_is_no_link(cluster).await;
    })
    .await;
}
