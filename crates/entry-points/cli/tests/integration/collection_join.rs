//! `defradb client collection join` against a started node
//! (`defra.acp.branchable.join_existing`): one identity owns a branchable
//! collection's object, another joins it naming that owner, and each refusal
//! reaches the terminal in the requirement's words.

use std::path::Path;
use std::process::{Command, Output};

use crypto::Key;
use identity::Identity as _;
use serde_json::Value;

use super::doc_acp_server::{token, RunningNode, POLICY};

/// A caller's private key in hex, and its DID.
fn caller() -> (String, String) {
    let key = crypto::generate_ed25519().unwrap();
    let hex = hex::encode(key.raw());
    let did = identity::RawIdentity::from_private_key(key)
        .unwrap()
        .did()
        .unwrap()
        .to_string();
    (hex, did)
}

/// `defradb client collection join <args>` against `node`, as the identity
/// `key` names, or as nobody.
fn join(root: &Path, node: &RunningNode, key: Option<&str>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_defradb"));
    command.arg("--rootdir").arg(root.join("client")).args([
        "client",
        "--no-keyring",
        "--url",
        &node.url,
    ]);
    if let Some(key) = key {
        command.args(["--identity", key]);
    }
    command
        .args(["collection", "join"])
        .args(args)
        .output()
        .expect("run the client")
}

fn refused(output: &Output) -> String {
    assert!(!output.status.success(), "the join was not refused");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
async fn collection_join_adds_what_the_owner_owns_and_prints_each_refusal() {
    let root = tempfile::tempdir().unwrap();
    let node_key = hex::encode(crypto::generate_ed25519().unwrap().raw());
    let ((alice_key, alice), (bob_key, bob)) = (caller(), caller());
    let node = RunningNode::start(root.path(), &node_key).await;

    // Alice adds the policy and the collection, which registers its object
    // to her on the node's document ACP.
    let owner = node.client(&token(&alice_key, &node, "alice"));
    let policy = owner
        .acp_add_policy(POLICY, None)
        .await
        .expect("add policy")
        .policy_id;
    let sdl = format!(
        "type Ledger @branchable @policy(id: \"{policy}\", resource: \"users\") {{ entry: String }}"
    );
    owner.schema_add(&sdl, None).await.expect("add collection");

    // Bob joins it under Alice: the kept collection is verified and printed.
    let joined = join(
        root.path(),
        &node,
        Some(&bob_key),
        &["--owner", &alice, "--if-missing", &sdl],
    );
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let printed: Value = serde_json::from_slice(&joined.stdout).expect("a JSON list");
    assert_eq!(printed[0]["Name"], "Ledger", "{printed}");

    // From a file, the same.
    let file = root.path().join("ledger.graphql");
    std::fs::write(&file, &sdl).unwrap();
    let from_file = join(
        root.path(),
        &node,
        Some(&bob_key),
        &[
            "--owner",
            &alice,
            "--if-missing",
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(
        from_file.status.success(),
        "{}",
        String::from_utf8_lossy(&from_file.stderr)
    );

    // Under an owner that does not own it: refused, naming only what was sent.
    let wrong = refused(&join(
        root.path(),
        &node,
        Some(&bob_key),
        &["--owner", &bob, "--if-missing", &sdl],
    ));
    assert!(
        wrong.contains(&format!(
            "cannot join collection Ledger: no live collection object owned by {bob} under policy {policy}, resource users"
        )),
        "{wrong}"
    );
    assert!(!wrong.contains(&alice), "{wrong}");

    // Without `--if-missing` the collection that exists is refused.
    let exists = refused(&join(
        root.path(),
        &node,
        Some(&bob_key),
        &["--owner", &alice, &sdl],
    ));
    assert!(
        exists.contains("collection already exists. Name: Ledger"),
        "{exists}"
    );

    // No owner, a wildcard, and no identity.
    let missing = refused(&join(root.path(), &node, Some(&bob_key), &[&sdl]));
    assert!(
        missing.contains("joining an existing collection requires the DID of its owner"),
        "{missing}"
    );
    let wildcard = refused(&join(
        root.path(),
        &node,
        Some(&bob_key),
        &["--owner", "*", "--if-missing", &sdl],
    ));
    assert!(
        wildcard.contains("joining an existing collection requires one owner DID, not a wildcard"),
        "{wildcard}"
    );
    let nobody = refused(&join(
        root.path(),
        &node,
        None,
        &["--owner", &alice, "--if-missing", &sdl],
    ));
    assert!(
        nobody.contains("joining an existing collection requires an identity"),
        "{nobody}"
    );
}
