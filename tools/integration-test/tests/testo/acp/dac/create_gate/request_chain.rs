//! The creates of one request form a chain in the policy's log, so a create
//! sees the creates its request made before it: a page may link to a page
//! created earlier in the same list, never to one created after it.
//!
//! The linked page's ID is learnt on a first node, `db0`; a second node,
//! `db1`, with the same identity, policy and collections, gives the same
//! content the same ID, so one request there can name a page it creates.

use integration_test::actions::{AddCollection, AddDACPolicy, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::common::{sdl, Action, CLIENTS};

/// A page may be created under a folder or under a page the creator may read.
const WIKI: &str = r#"
name: wiki
resources:
- name: folder
  permissions:
  - name: read
  - name: share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
- name: page
  permissions:
  - name: read
  - name: share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
  relations:
  - name: folder
    types:
    - folder
  - name: parent
    types:
    - page
  collection:
    create: folder->read + parent->read
"#;

const SCHEMA: &str = r#"
    type Folder @policy(id: "{wiki}", resource: "folder") {
        name: String
    }
    type Page @policy(id: "{wiki}", resource: "page") {
        title: String
        folder: Folder @immutable @policy(relation: "folder")
        parent: Page @immutable @policy(relation: "parent")
    }
"#;

/// The page `R` under the folder, then `C` under `R`.
const R: &str = r#"{title: "R", folder: "{folder}"}"#;
const C: &str = r#"{title: "C", parent: "{r}"}"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(1),
        ..Default::default()
    }
}

/// `node` with the wiki policy, its collections and the folder `F`, whose
/// ID the first node's capture names `folder`.
fn wiki_on(node: &str) -> Vec<Action> {
    let policy = format!("wiki_{node}");
    let folder = if node == "db0" {
        captures([("folder", "/data/add_Folder/0/_docID")])
    } else {
        captures([])
    };
    vec![
        NewNode {
            node_identity_seed: Some(7),
            common: Common {
                node: Some(node.into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: WIKI.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([(policy.as_str(), "/policyID")]),
                ..on(node)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: sdl(
                &SCHEMA.replace("{wiki}", &format!("{{{policy}}}")),
                &[policy.as_str()],
            ),
            common: on(node),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Folder(input: {name: "F"}) { _docID } }"#.into(),
            common: Common {
                capture: folder,
                ..on(node)
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// `db0` learns `R`'s ID as `r`; `db1` is ready for one request.
fn two_wikis() -> Vec<Action> {
    let mut actions = wiki_on("db0");
    actions.push(
        Request {
            request: sdl(
                &format!("mutation {{ add_Page(input: {R}) {{ _docID }} }}"),
                &["folder"],
            ),
            common: Common {
                capture: captures([("r", "/data/add_Page/0/_docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    actions.extend(wiki_on("db1"));
    actions
}

/// One `add_Page` request on `db1` with `pages` in order.
fn add_pages(pages: &[&str], expected_data: Value, expected_error: Option<&str>) -> Action {
    Request {
        request: sdl(
            &format!(
                "mutation {{ add_Page(input: [{}]) {{ title }} }}",
                pages.join(", ")
            ),
            &["folder", "r"],
        ),
        expected_data,
        expected_error: expected_error.map(Into::into),
        common: on("db1"),
        ..Default::default()
    }
    .into()
}

fn pages(expected: Value) -> Action {
    Request {
        request: Text::from("query { Page(order: {title: ASC}) { title } }"),
        expected_data: json!({ "Page": expected }),
        common: on("db1"),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.request_chain")]
fn a_create_may_link_to_a_document_created_earlier_in_the_same_request() {
    let mut actions = two_wikis();
    actions.extend([
        add_pages(
            &[R, C],
            json!({ "add_Page": [{ "title": "R" }, { "title": "C" }] }),
            None,
        ),
        pages(json!([{ "title": "C" }, { "title": "R" }])),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.request_chain")]
fn a_create_before_the_document_it_links_to_is_refused() {
    let mut actions = two_wikis();
    actions.extend([
        add_pages(
            &[C, R],
            Value::Null,
            Some("not authorized to create document "),
        ),
        pages(json!([])),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
