use integration_test::{for_each_runtime, DefraClient, TestCluster};
use serde_json::json;

async fn backup_restore_test(cluster: TestCluster) {
    let client = cluster.client(0);

    // 1. Deploy 2 schemas
    client
        .schema_add("type User { name: String }")
        .expect("failed to add User schema");
    client
        .schema_add("type Post { title: String }")
        .expect("failed to add Post schema");

    // 2. Create 2 Users and 3 Posts
    let alice = client
        .query(r#"mutation { add_User(input: {name: "Alice"}) { _docID name } }"#)
        .expect("create Alice");
    let alice_id = alice["add_User"][0]["_docID"]
        .as_str()
        .expect("missing Alice _docID")
        .to_string();

    let bob = client
        .query(r#"mutation { add_User(input: {name: "Bob"}) { _docID name } }"#)
        .expect("create Bob");
    let bob_id = bob["add_User"][0]["_docID"]
        .as_str()
        .expect("missing Bob _docID")
        .to_string();

    client
        .query(r#"mutation { add_Post(input: {title: "Hello World"}) { _docID } }"#)
        .expect("create post 1");
    client
        .query(r#"mutation { add_Post(input: {title: "Rust Tips"}) { _docID } }"#)
        .expect("create post 2");
    client
        .query(r#"mutation { add_Post(input: {title: "P2P Guide"}) { _docID } }"#)
        .expect("create post 3");

    // Build backup paths inside the node's rootdir
    let node_dir = cluster.nodes[0].rootdir.to_str().unwrap().to_string();
    let node_url = cluster.nodes[0].http_addr.as_str();
    let full_path = format!("{}/full.json", node_dir);
    let users_path = format!("{}/users.json", node_dir);

    // 3. The JSON backups an import reads: every collection, and Users only.
    // Export writes block backups (`defra.backup.car.export`), which this
    // JSON import does not read.
    let users = json!([
        {"_docID": alice_id, "name": "Alice"},
        {"_docID": bob_id, "name": "Bob"},
    ]);
    let posts = json!([
        {"title": "Hello World"},
        {"title": "Rust Tips"},
        {"title": "P2P Guide"},
    ]);
    std::fs::write(
        &full_path,
        json!({"User": users, "Post": posts}).to_string(),
    )
    .expect("write full.json");
    std::fs::write(&users_path, json!({ "User": users }).to_string()).expect("write users.json");

    // 5. Truncate both collections
    client
        .collection_truncate("User")
        .expect("truncate User failed");
    client
        .collection_truncate("Post")
        .expect("truncate Post failed");

    // 6. Verify both empty
    let empty_users = client
        .query("query { User { _docID } }")
        .expect("query users after truncate");
    assert_eq!(
        empty_users["User"].as_array().expect("not array").len(),
        0,
        "expected 0 users after truncate"
    );

    let empty_posts = client
        .query("query { Post { _docID } }")
        .expect("query posts after truncate");
    assert_eq!(
        empty_posts["Post"].as_array().expect("not array").len(),
        0,
        "expected 0 posts after truncate"
    );

    // 7. Import full backup
    backup_import(&client, node_url, &full_path).expect("backup_import full failed");

    // 8. Verify restored data
    assert_restored_users(&client, &[(&alice_id, "Alice"), (&bob_id, "Bob")]);

    let restored_posts = client
        .query("query { Post(order: {title: ASC}) { _docID title } }")
        .expect("query posts after restore");
    let posts = restored_posts["Post"].as_array().expect("posts not array");
    assert_eq!(posts.len(), 3, "expected 3 posts after restore");

    for (post, title) in posts.iter().zip(["Hello World", "P2P Guide", "Rust Tips"]) {
        assert_eq!(post["title"], title);
    }

    // 9. Truncate User only
    client
        .collection_truncate("User")
        .expect("truncate User for partial restore");

    // 10. Partial restore (Users only)
    backup_import(&client, node_url, &users_path).expect("backup_import users failed");

    // 11. Verify: 2 users restored, 3 posts untouched
    assert_restored_users(&client, &[(&alice_id, "Alice"), (&bob_id, "Bob")]);

    let final_posts = client
        .query("query { Post(order: {title: ASC}) { _docID title } }")
        .expect("query posts after partial restore");
    assert_eq!(
        final_posts, restored_posts,
        "partial restore must leave posts unchanged"
    );
}

fn assert_restored_users(client: &DefraClient, expected: &[(&str, &str)]) {
    let restored = client
        .query("query { User(order: {name: ASC}) { _docID name } }")
        .expect("query users after restore");
    let users = restored["User"].as_array().expect("users not array");
    assert_eq!(users.len(), expected.len());

    // JSON import recreates genesis blocks, so signed DocIDs may change.
    // Original IDs must still resolve as aliases of the restored documents.
    for (user, (original_id, name)) in users.iter().zip(expected) {
        assert_eq!(user["name"], *name);
        let by_original_id = client
            .query(&format!(
                r#"query {{ User(docID: "{original_id}") {{ _docID name }} }}"#
            ))
            .expect("query restored user by original ID");
        assert_eq!(by_original_id["User"], json!([user]));
        let filtered = client
            .query(&format!(
                r#"query {{ User(docID: "{original_id}", filter: {{name: {{_neq: "{name}"}}}}) {{ _docID name }} }}"#
            ))
            .expect("query restored user with non-matching filter");
        assert_eq!(filtered["User"], json!([]));
    }
}

fn backup_import(client: &DefraClient, node_url: &str, file: &str) -> Result<String, String> {
    exec(client, node_url, &["client", "backup", "import", file])
}

/// Runs `args` through the CLI against the node at `node_url`. The node runs
/// in development mode, so it serves backups to every caller.
fn exec(client: &DefraClient, node_url: &str, args: &[&str]) -> Result<String, String> {
    let mut command = integration_test::cli_command(client.binary_path());
    command.arg("--url").arg(node_url);
    let output = command.args(args).output().map_err(|err| err.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "command failed (exit {}): stderr={}, stdout={}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        ))
    }
}

for_each_runtime!(backup_restore, backup_restore_test, .with_development());
