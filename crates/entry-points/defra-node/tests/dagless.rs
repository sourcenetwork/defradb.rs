//! A `@dagless` collection through the node's production path: each document
//! is its current value only, and reads and writes behave as without the
//! directive, except that history and deleted documents are gone.

use std::future::Future;
use std::path::Path;

use defra_node::{Node, QueryRequest};
use events::EventName;
use serde_json::{json, Value};

const SDL: &str = r#"type User @dagless {
    email: String @index(unique: true)
    city: String @index
    name: String
    visits: Int @crdt(type: pcounter)
}"#;

fn wait<F>(future: F) -> F::Output
where
    F: Future,
{
    workers::block_on(future).unwrap()
}

fn open(dir: &Path) -> Node {
    wait(Node::builder().data_path(dir).build()).unwrap()
}

fn run(node: &Node, request: &str) -> Value {
    let response = wait(node.execute(request));
    assert!(
        response.errors.is_empty(),
        "{request}: {:?}",
        response.errors
    );
    response.data.unwrap()
}

fn refused(node: &Node, request: &str) -> String {
    let response = wait(node.execute(request));
    assert!(!response.errors.is_empty(), "{request} was accepted");
    format!("{:?}", response.errors)
}

fn create(node: &Node, email: &str, city: &str, name: &str) -> String {
    let data = run(
        node,
        &format!(
            r#"mutation {{ create_User(input: {{email: "{email}", city: "{city}", name: "{name}", visits: 1}}) {{ _docID }} }}"#
        ),
    );
    data["create_User"][0]["_docID"].as_str().unwrap().into()
}

fn update(node: &Node, id: &str, input: &str) {
    let data = run(
        node,
        &format!(r#"mutation {{ update_User(docID: "{id}", input: {{{input}}}) {{ _docID }} }}"#),
    );
    assert_eq!(data["update_User"].as_array().unwrap().len(), 1);
}

fn users(node: &Node, args: &str) -> Value {
    run(
        node,
        &format!("query {{ User{args} {{ email city name visits }} }}"),
    )["User"]
        .take()
}

fn count(node: &Node, args: &str) -> usize {
    users(node, args).as_array().unwrap().len()
}

#[test]
fn documents_read_write_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path());
    wait(node.add_collection(SDL)).unwrap();

    let mut events = node.subscribe(&[EventName::Update]);
    let ada = create(&node, "ada@x", "Ottawa", "Zoe");
    let bob = create(&node, "bob@x", "Ottawa", "Bob");
    assert!(events.try_recv().is_ok(), "a create publishes its update");

    let same = refused(
        &node,
        r#"mutation { create_User(input: {email: "ada@x", city: "Ottawa", name: "Zoe", visits: 1}) { _docID } }"#,
    );
    assert!(same.contains("already exists"), "{same}");
    let taken = refused(
        &node,
        r#"mutation { create_User(input: {email: "ada@x", city: "Paris"}) { _docID } }"#,
    );
    assert!(taken.contains("unique"), "{taken}");
    let taken = refused(
        &node,
        &format!(
            r#"mutation {{ update_User(docID: "{bob}", input: {{email: "ada@x"}}) {{ _docID }} }}"#
        ),
    );
    assert!(taken.contains("unique"), "{taken}");

    // A last-write-wins tie falls to the larger value, so a write of a
    // smaller one shows that each update sits above the last.
    for name in ["Yan", "Max", "Abe", "Abe", "Aaa"] {
        update(&node, &ada, &format!(r#"name: "{name}""#));
    }
    update(&node, &ada, r#"city: "Gatineau", visits: 4"#);
    let expected = json!([{"email": "ada@x", "city": "Gatineau", "name": "Aaa", "visits": 5}]);
    let by_id = format!(r#"(docID: "{ada}")"#);
    let check = |node: &Node| {
        assert_eq!(users(node, &by_id), expected);
        assert_eq!(
            users(node, r#"(filter: {email: {_eq: "ada@x"}})"#),
            expected
        );
        assert_eq!(
            users(node, r#"(filter: {city: {_eq: "Gatineau"}})"#),
            expected
        );
        assert_eq!(users(node, r#"(filter: {name: {_eq: "Aaa"}})"#), expected);
        assert_eq!(count(node, r#"(filter: {city: {_eq: "Ottawa"}})"#), 1);
        assert_eq!(count(node, ""), 2);
        for id in [&ada, &bob] {
            let commits = run(
                node,
                &format!(r#"query {{ _commits(docID: "{id}") {{ cid }} }}"#),
            );
            assert_eq!(commits["_commits"], json!([]));
        }
    };
    check(&node);
    wait(node.shutdown()).unwrap();
    drop(node);

    let node = open(dir.path());
    check(&node);
    update(&node, &ada, r#"name: "AAA""#);
    assert_eq!(users(&node, &by_id)[0]["name"], "AAA");
    update(&node, &ada, r#"name: null"#);
    assert_eq!(users(&node, &by_id)[0]["name"], Value::Null);
    wait(node.shutdown()).unwrap();
}

#[test]
fn a_delete_removes_the_document_and_frees_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path());
    wait(node.add_collection(SDL)).unwrap();
    let ada = create(&node, "ada@x", "Ottawa", "Ada");
    create(&node, "bob@x", "Ottawa", "Bob");

    let delete = format!(r#"mutation {{ delete_User(docID: "{ada}") {{ _docID }} }}"#);
    assert_eq!(
        run(&node, &delete)["delete_User"].as_array().unwrap().len(),
        1
    );
    assert_eq!(count(&node, &format!(r#"(docID: "{ada}")"#)), 0);
    assert_eq!(count(&node, r#"(filter: {email: {_eq: "ada@x"}})"#), 0);
    assert_eq!(count(&node, r#"(filter: {city: {_eq: "Ottawa"}})"#), 1);
    assert_eq!(count(&node, "(showDeleted: true)"), 1);
    assert_eq!(run(&node, &delete)["delete_User"], json!([]));

    assert_eq!(create(&node, "ada@x", "Ottawa", "Ada"), ada);
    assert_eq!(count(&node, r#"(filter: {email: {_eq: "ada@x"}})"#), 1);

    // By filter, several documents in one mutation.
    let gone = run(
        &node,
        r#"mutation { delete_User(filter: {city: {_eq: "Ottawa"}}) { _docID } }"#,
    );
    assert_eq!(gone["delete_User"].as_array().unwrap().len(), 2);
    assert_eq!(count(&node, ""), 0);

    // A truncate finds documents by their stored values, not their heads.
    create(&node, "ada@x", "Ottawa", "Ada");
    run(&node, "mutation { truncate_User }");
    assert_eq!(count(&node, ""), 0);
    create(&node, "ada@x", "Ottawa", "Ada");
    assert_eq!(count(&node, ""), 1);
    wait(node.shutdown()).unwrap();
}

#[test]
fn an_explicit_transaction_reads_its_own_writes_and_commits_them_together() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path());
    wait(node.add_collection(SDL)).unwrap();
    let ada = create(&node, "ada@x", "Ottawa", "Ada");
    let bob = create(&node, "bob@x", "Ottawa", "Bob");

    let handle = wait(node.new_txn(false)).unwrap().detach();
    let txn = node.with_transaction(handle);
    for request in [
        format!(
            r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Zed"}}) {{ _docID }} }}"#
        ),
        format!(
            r#"mutation {{ update_User(docID: "{ada}", input: {{name: "Abe", visits: 2}}) {{ _docID }} }}"#
        ),
        format!(r#"mutation {{ delete_User(docID: "{bob}") {{ _docID }} }}"#),
        r#"mutation { create_User(input: {email: "bob@x", city: "Paris"}) { _docID } }"#.into(),
    ] {
        let response = wait(txn.execute_request(QueryRequest::new(request.as_str())));
        assert!(
            response.errors.is_empty(),
            "{request}: {:?}",
            response.errors
        );
    }
    let by_name = r#"(filter: {name: {_eq: "Abe"}})"#;
    assert_eq!(count(&node, by_name), 0);
    assert_eq!(count(&node, r#"(filter: {city: {_eq: "Ottawa"}})"#), 2);
    wait(txn.commit()).unwrap();
    assert_eq!(users(&node, by_name)[0]["visits"], json!(3));
    assert_eq!(count(&node, r#"(filter: {city: {_eq: "Ottawa"}})"#), 1);
    assert_eq!(count(&node, r#"(filter: {email: {_eq: "bob@x"}})"#), 1);
    wait(node.shutdown()).unwrap();
}

#[test]
fn concurrent_updates_of_one_document_lose_nothing() {
    const WRITERS: usize = 8;
    const EACH: usize = 20;
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path());
    wait(node.add_collection(SDL)).unwrap();
    let id = create(&node, "ada@x", "c0", "n");

    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (node, id) = (&node, &id);
            scope.spawn(move || {
                for round in 0..EACH {
                    let request = format!(
                        r#"mutation {{ update_User(docID: "{id}", input: {{city: "w{writer}-{round}", visits: 1}}) {{ _docID }} }}"#
                    );
                    // An update that ran out of attempts wrote nothing.
                    loop {
                        let errors = wait(node.execute(&request)).errors;
                        if errors.is_empty() {
                            break;
                        }
                        let errors = format!("{errors:?}");
                        assert!(errors.contains("TXN_RETRY_EXHAUSTED"), "{errors}");
                    }
                }
            });
        }
    });
    let row = users(&node, "")[0].clone();
    assert_eq!(row["visits"], json!(1 + WRITERS * EACH));
    // The index names the city the document kept, and only that one.
    let city = row["city"].as_str().unwrap();
    assert_eq!(
        count(&node, &format!(r#"(filter: {{city: {{_eq: "{city}"}}}})"#)),
        1
    );
    assert_eq!(count(&node, r#"(filter: {city: {_like: "w%"}})"#), 1);
    // A write after the race still wins.
    update(&node, &id, r#"city: "a""#);
    assert_eq!(users(&node, "")[0]["city"], "a");
    wait(node.shutdown()).unwrap();
}

#[test]
fn what_needs_history_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path());
    for sdl in [
        "type A @dagless @branchable { name: String }",
        "type B @dagless @retention(maxDepth: 2) { name: String }",
        "type C @dagless { name: String @crdt(type: text) }",
    ] {
        let error = wait(node.add_collection(sdl)).err().map(|e| e.to_string());
        assert!(
            error
                .as_ref()
                .is_some_and(|e| e.contains("needs the commit history")),
            "{sdl}: {error:?}"
        );
    }
    wait(node.add_collection(SDL)).unwrap();
    let error = refused(
        &node,
        r#"mutation { create_User(encrypt: true, input: {email: "e"}) { _docID } }"#,
    );
    assert!(
        error.contains("keeps no commit history, which field encryption needs"),
        "{error}"
    );
    wait(node.shutdown()).unwrap();
}
